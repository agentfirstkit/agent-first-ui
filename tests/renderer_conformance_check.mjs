// Checks the renderer conformance fixtures without running a renderer: every
// case validates against schema.json, every message it hands the renderer is
// one the session sends (`#/$defs/SessionMessage` of the catalog) unless the
// step expects the renderer to refuse it, every fault it expects carries a code
// of the catalog's FaultCode, and the cases
// and the contract name each other correctly, and the theme suite's manifest
// lists its files by their bytes. Run from the crate root.
//
//   node tests/renderer_conformance_check.mjs [SPEC]
//
// SPEC is the spec directory to check, `spec` by default; the package gate
// points it at the spec of the unpacked crate, which is all an implementer in
// another language has.
//
// The validator below implements the subset of JSON Schema that schema.json
// uses (type, enum, const, required, properties, additionalProperties, items,
// minItems, uniqueItems, minLength, minimum, maximum, pattern, oneOf, $ref), so
// the check needs no package. The catalog is read by a second validator, of the
// subset the catalog's `$comment` says it is written in.
import { createHash } from 'node:crypto';
import { readFileSync, readdirSync } from 'node:fs';
import { join, basename } from 'node:path';

const spec = process.argv[2] ?? 'spec';
const root = join(spec, 'afui-view-v1/conformance/renderer');
const contractPath = join(spec, 'afui-view-v1/renderer-contract.md');
const schema = JSON.parse(readFileSync(join(root, 'schema.json'), 'utf8'));
const catalog = JSON.parse(readFileSync(join(spec, 'afui-view-v1/catalog.json'), 'utf8'));
const errors = [];
const fail = (where, message) => errors.push({ where, message });

function typeOf(value) {
  if (value === null) return 'null';
  if (Array.isArray(value)) return 'array';
  if (Number.isInteger(value)) return 'integer';
  return typeof value;
}
const isType = (value, type) => type === 'number' ? typeof value === 'number' : typeOf(value) === type;
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);

function resolve(ref) {
  if (!ref.startsWith('#/')) throw new Error(`unsupported $ref ${ref}`);
  return ref.slice(2).split('/').reduce((node, key) => node[key], schema);
}

// Returns the list of problems of `value` against `node`, each with its path.
function validate(node, value, path = '') {
  if (node === true || (typeof node === 'object' && Object.keys(node).length === 0)) return [];
  if (node.$ref) return validate(resolve(node.$ref), value, path);
  const problems = [];
  const add = message => problems.push(`${path || '/'}: ${message}`);
  if (node.oneOf) {
    const matching = node.oneOf.filter(option => validate(option, value, path).length === 0);
    if (matching.length !== 1) add(`matches ${matching.length} of the oneOf alternatives, needs exactly one`);
    if (matching.length === 0) {
      // Say why the closest alternative failed.
      const best = node.oneOf.map(option => validate(option, value, path)).sort((a, b) => a.length - b.length)[0];
      problems.push(...best.map(line => `  closest alternative: ${line}`));
    }
    return problems;
  }
  if ('const' in node && !same(node.const, value)) add(`must be ${JSON.stringify(node.const)}`);
  if (node.enum && !node.enum.some(option => same(option, value))) add(`must be one of ${JSON.stringify(node.enum)}`);
  if (node.type) {
    const types = Array.isArray(node.type) ? node.type : [node.type];
    if (!types.some(type => isType(value, type))) { add(`must be of type ${types.join(' or ')}, is ${typeOf(value)}`); return problems; }
  }
  if (typeof value === 'string') {
    if (node.minLength !== undefined && [...value].length < node.minLength) add('is too short');
    if (node.pattern && !new RegExp(node.pattern, 'u').test(value)) add(`must match ${node.pattern}`);
  }
  if (typeof value === 'number') {
    if (node.minimum !== undefined && value < node.minimum) add(`must be at least ${node.minimum}`);
    if (node.maximum !== undefined && value > node.maximum) add(`must be at most ${node.maximum}`);
  }
  if (Array.isArray(value)) {
    if (node.minItems !== undefined && value.length < node.minItems) add(`needs at least ${node.minItems} items`);
    if (node.uniqueItems && new Set(value.map(item => JSON.stringify(item))).size !== value.length) add('items must be unique');
    if (node.items) value.forEach((item, index) => problems.push(...validate(node.items, item, `${path}/${index}`)));
  }
  if (value && typeof value === 'object' && !Array.isArray(value)) {
    for (const key of node.required ?? []) if (!Object.hasOwn(value, key)) add(`is missing ${key}`);
    for (const [key, item] of Object.entries(value)) {
      if (node.properties && Object.hasOwn(node.properties, key)) problems.push(...validate(node.properties[key], item, `${path}/${key}`));
      else if (node.additionalProperties === false) add(`has the unknown property ${key}`);
    }
  }
  return problems;
}

// ---- the catalog's subset of JSON Schema draft 2020-12, with the catalog's formats
const ANNOTATIONS = new Set(['$comment', 'default', 'description', 'discriminator', 'examples', 'return_type', 'title']);
const isLeap = year => year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0);
function isDate(text) {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(text);
  if (!match) return false;
  const [year, month, day] = match.slice(1).map(Number);
  const longest = [31, isLeap(year) ? 29 : 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][month - 1];
  return longest !== undefined && day >= 1 && day <= longest;
}
const isTime = text => {
  const match = /^(\d{2}):(\d{2}):(\d{2})(\.\d+)?(Z|z|[+-](\d{2}):(\d{2}))$/.exec(text);
  return Boolean(match) && Number(match[1]) <= 23 && Number(match[2]) <= 59 && Number(match[3]) <= 60
    && (match[6] === undefined || (Number(match[6]) <= 23 && Number(match[7]) <= 59));
};
const FORMATS = {
  date: isDate,
  time: isTime,
  'date-time': text => { const at = text.search(/[Tt]/); return at > 0 && isDate(text.slice(0, at)) && isTime(text.slice(at + 1)); },
  uri: text => { try { new URL(text); return true; } catch { return false; } },
  "json-pointer": path => typeof path === "string" && (path === "" || (path.startsWith("/") && !/~(?![01])/u.test(path))),
  "opaque-key": name => typeof name === "string" && name.length > 0 && new TextEncoder().encode(name).length <= 256 && !/[\u0000-\u0020\u007f-\u009f\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000\ud800-\udfff]/u.test(name),
  'literal-key': text => !text.startsWith('@') || text.startsWith('@@'),
};
const KNOWN = new Set([...ANNOTATIONS, '$ref', 'type', 'const', 'enum', 'properties', 'propertyNames', 'required', 'additionalProperties',
  'unevaluatedProperties', 'items', 'minItems', 'minProperties', 'minLength', 'minimum', 'exclusiveMinimum', 'maximum', 'format',
  'allOf', 'anyOf', 'oneOf', 'not', 'if', 'then']);
// Whether `value` holds to `node` of the catalog, and the properties of it that `node` evaluated.
function judge(node, value) {
  const evaluated = new Set();
  const fail = why => ({ ok: false, evaluated, why });
  const merge = result => { for (const key of result.evaluated) evaluated.add(key); return result; };
  for (const key of Object.keys(node)) if (!KNOWN.has(key)) return fail(`the keyword ${key} is not in the catalog's subset`);
  if (node.$ref) {
    const target = node.$ref.slice(2).split('/').reduce((place, key) => place?.[key], catalog);
    if (!node.$ref.startsWith('#/') || !target) return fail(`${node.$ref} leads nowhere`);
    const result = merge(judge(target, value));
    if (!result.ok) return fail(result.why);
  }
  if (node.type) {
    const types = Array.isArray(node.type) ? node.type : [node.type];
    if (!types.some(type => isType(value, type))) return fail(`is not ${types.join(' or ')}`);
  }
  if ('const' in node && !same(node.const, value)) return fail(`is not ${JSON.stringify(node.const)}`);
  if (node.enum && !node.enum.some(option => same(option, value))) return fail('is none of the enumerated values');
  if (typeof value === 'string') {
    if (node.minLength !== undefined && [...value].length < node.minLength) return fail('is too short');
    if (node.format && !FORMATS[node.format]?.(value)) return fail(`is not a ${node.format}`);
  }
  if (typeof value === 'number') {
    if (node.minimum !== undefined && value < node.minimum) return fail(`is below ${node.minimum}`);
    if (node.exclusiveMinimum !== undefined && value <= node.exclusiveMinimum) return fail(`is not above ${node.exclusiveMinimum}`);
    if (node.maximum !== undefined && value > node.maximum) return fail(`is above ${node.maximum}`);
  }
  if (Array.isArray(value)) {
    if (node.minItems !== undefined && value.length < node.minItems) return fail(`has fewer than ${node.minItems} items`);
    if (node.items) for (const [index, item] of value.entries()) {
      const result = judge(node.items, item);
      if (!result.ok) return fail(`/${index} ${result.why}`);
    }
  }
  const isObject = value !== null && typeof value === 'object' && !Array.isArray(value);
  if (isObject) {
    if (node.minProperties !== undefined && Object.keys(value).length < node.minProperties) return fail('has too few properties');
    for (const key of node.required ?? []) if (!Object.hasOwn(value, key)) return fail(`lacks ${key}`);
    for (const [key, item] of Object.entries(value)) {
      if (node.properties && Object.hasOwn(node.properties, key)) {
        evaluated.add(key);
        // A renderer reads any `variant` as a hint, which a session of a later minor version may name (R-VARIANT-1).
        if (key === 'variant' && typeof item === 'string') continue;
        const result = judge(node.properties[key], item);
        if (!result.ok) return fail(`/${key} ${result.why}`);
      } else if (node.additionalProperties === false) return fail(`has the unknown property ${key}`);
      else if (node.additionalProperties && node.additionalProperties !== true) {
        evaluated.add(key);
        const result = judge(node.additionalProperties, item);
        if (!result.ok) return fail(`/${key} ${result.why}`);
      }
      if (node.propertyNames) {
        const result = judge(node.propertyNames, key);
        if (!result.ok) return fail(`/${key} ${result.why}`);
      }
    }
  }
  for (const branch of node.allOf ?? []) {
    const result = merge(judge(branch, value));
    if (!result.ok) return fail(result.why);
  }
  if (node.anyOf) {
    const held = node.anyOf.map(branch => judge(branch, value)).filter(result => result.ok);
    if (!held.length) return fail('holds to none of anyOf');
    held.forEach(merge);
  }
  if (node.oneOf) {
    const results = node.oneOf.map(branch => judge(branch, value));
    const held = results.filter(result => result.ok);
    if (held.length !== 1) return fail(held.length ? 'holds to more than one of oneOf' : `holds to none of oneOf (${results.map(result => result.why).join('; ')})`);
    merge(held[0]);
  }
  if (node.not && judge(node.not, value).ok) return fail('holds to what is ruled out');
  if (node.if) {
    const condition = judge(node.if, value);
    if (condition.ok) {
      merge(condition);
      const result = merge(judge(node.then, value));
      if (!result.ok) return fail(result.why);
    }
  }
  if (isObject && node.unevaluatedProperties === false) {
    const extra = Object.keys(value).find(key => !evaluated.has(key));
    if (extra !== undefined) return fail(`has the unknown property ${extra}`);
  }
  return { ok: true, evaluated, why: '' };
}

// The contract's normative requirements.
function readContract() {
  const rules = new Set();
  const paragraphs = readFileSync(contractPath, 'utf8').split('\n');
  for (let index = 0; index < paragraphs.length; index++) {
    const line = paragraphs[index];
    const match = /^\*\*(R-[A-Z]+-[0-9]+)\*\*/.exec(line);
    if (!match) continue;
    const id = match[1];
    let text = line;
    for (let next = index + 1; next < paragraphs.length && paragraphs[next].trim() !== ''; next++) text += ' ' + paragraphs[next];
    if (rules.has(id)) fail(contractPath, `${id} is defined twice`);
    if (!/\bMUST\b/.test(text)) fail(contractPath, `${id} does not contain MUST`);
    rules.add(id);
  }
  return rules;
}

// The kinds of message a renderer receives, which the catalog's `session` table names.
const wireKeys = new Set(Object.keys(catalog.session));
// The codes a fault may carry, which the catalog's `FaultCode` names.
const faultCodes = new Set(catalog.$defs.FaultCode.enum);
function findWireKeys(value, path, found) {
  if (Array.isArray(value)) value.forEach((item, index) => findWireKeys(item, `${path}/${index}`, found));
  else if (value && typeof value === 'object') {
    for (const [key, item] of Object.entries(value)) {
      if (wireKeys.has(key)) found.push(`${path}/${key}`);
      findWireKeys(item, `${path}/${key}`, found);
    }
  }
}

const rules = readContract();
const covered = new Map([...rules.keys()].map(id => [id, []]));
const seen = new Set();
let caseCount = 0;
for (const name of readdirSync(join(root, 'kept')).sort()) {
  const file = join('kept', name);
  if (!name.endsWith('.json')) { fail(file, 'is not a JSON file'); continue; }
  let fixture;
  try { fixture = JSON.parse(readFileSync(join(root, file), 'utf8')); }
  catch (error) { fail(file, `is not valid JSON: ${error.message}`); continue; }
  caseCount++;
  for (const problem of validate(schema, fixture)) fail(file, problem);
  if (fixture.id !== basename(name, '.json')) fail(file, `id ${fixture.id} must be the file name`);
  if (seen.has(fixture.id)) fail(file, `id ${fixture.id} is used twice`);
  seen.add(fixture.id);
  for (const id of fixture.covers ?? []) {
    if (!rules.has(id)) { fail(file, `covers ${id}, which the contract does not define`); continue; }
    covered.get(id).push(fixture.id);
  }
  const found = [];
  for (const [index, step] of (fixture.steps ?? []).entries()) {
    const { payload, ...rest } = step;
    findWireKeys(rest, `${file} step ${index}`, found);
  }
  for (const where of found) fail(file, `${where} is a wire name outside a receive payload`);
  for (const [index, step] of (fixture.steps ?? []).entries()) {
    // A case hands the renderer only what a session sends, except where the step is the renderer refusing it.
    const refuses = step.expect?.faulted === true || (step.expect?.reports ?? []).some(report => report.severity === 'fatal');
    if (step.op === 'receive' && !refuses) {
      const result = judge({ $ref: '#/$defs/SessionMessage' }, step.payload);
      if (!result.ok) fail(file, `step ${index} sends what the session does not: ${result.why}`);
    }
    for (const report of step.expect?.reports ?? []) {
      if (report.code !== undefined && !faultCodes.has(report.code)) fail(file, `step ${index} expects a report with ${report.code}, which is not a FaultCode of the catalog`);
    }
  }
}
// The theme conformance suite covers the presentation rules with its sample views and interaction cases.
const themeRoot = join(spec, 'afui-view-v1/conformance/theme');
for (const directory of ['views', 'interaction']) {
  for (const name of readdirSync(join(themeRoot, directory)).sort().filter(name => name.endsWith('.json'))) {
    const file = join(themeRoot, directory, name);
    for (const id of JSON.parse(readFileSync(file, 'utf8')).covers ?? []) {
      if (!rules.has(id)) fail(file, `covers ${id}, which the contract does not define`);
      else covered.get(id).push(file);
    }
  }
}
for (const [id, cases] of covered) if (cases.length === 0) fail(contractPath, `${id} is covered by no case`);

// The theme manifest lists every file of the suite by the hash of its bytes, and nothing else is in the suite.
const themeManifest = JSON.parse(readFileSync(join(themeRoot, 'manifest.json'), 'utf8'));
const themeListed = new Set();
const { catalog_version: _, ...themeFiles } = themeManifest;
for (const entry of Object.values(themeFiles).flat()) {
  themeListed.add(entry.path);
  let bytes;
  try { bytes = readFileSync(join(themeRoot, entry.path)); }
  catch { fail(join(themeRoot, 'manifest.json'), `lists ${entry.path}, which is missing`); continue; }
  if (createHash('sha256').update(bytes).digest('hex') !== entry.sha256) fail(join(themeRoot, entry.path), 'does not match its hash in the manifest');
}
for (const directory of ['cases', 'themes', 'views', 'interaction']) {
  for (const name of readdirSync(join(themeRoot, directory)).filter(name => name.endsWith('.json'))) {
    if (!themeListed.has(`${directory}/${name}`)) fail(join(themeRoot, directory, name), 'is not listed in the manifest');
  }
}

const report = { cases: caseCount, rules: rules.size, errors };
process.stdout.write(JSON.stringify(report, null, 2) + '\n');
process.exit(errors.length === 0 ? 0 : 1);
