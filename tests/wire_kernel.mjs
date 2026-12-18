/* The page kernel's wire codec against the fixture pairs the Rust decoder is
 * held to: `spec/afui-session-v2/samples/<name>.bin` must decode to `<name>.json`, and
 * what the kernel encodes must decode back to the same content. The kernel
 * does not export its codec; the test takes it out of the closure by splicing
 * one assignment into the source. */
import assert from 'node:assert/strict';
import fs from 'node:fs';
import vm from 'node:vm';

const source = ['widgets', 'kernel'].map(file => fs.readFileSync(new URL('../src/page_runtime/' + file + '.js', import.meta.url), 'utf8')).join('');
const marker = '  return {\n    setTheme,';
assert.ok(source.includes(marker), 'kernel return marker moved');
const context = {
  location: {pathname: '/abc123/', protocol: 'http:', host: 'localhost:8080', hash: ''},
  history: {replaceState() {}},
  sessionStorage: {getItem: () => null, setItem() {}},
  document: {addEventListener() {}, removeEventListener() {}, visibilityState: 'visible'},
  addEventListener() {},
  removeEventListener() {},
  TextEncoder,
  TextDecoder,
  Uint8Array,
  console,
};
context.window = context;
context.parent = context;
vm.createContext(context);
vm.runInContext(source.replace(marker, 'globalThis.__wire = wire;\n' + marker), context, {filename: 'kernel.js'});
const wire = context.__wire;

const hex = bytes => Buffer.from(bytes).toString('hex');
const unhex = text => Uint8Array.from(Buffer.from(text, 'hex'));

/* Bytes as hex strings and keys sorted, so the comparison is about content. */
function canonical(value) {
  if (value instanceof Uint8Array || (value && value.constructor && value.constructor.name === 'Uint8Array')) {
    return hex(value);
  }
  if (Array.isArray(value)) return value.map(canonical);
  if (value && typeof value === 'object') {
    return Object.fromEntries(Object.keys(value).sort().map(key => [key, canonical(value[key])]));
  }
  return value;
}

/* The expected files hold bytes as hex; the encoder takes Uint8Array. */
function revive(value, key) {
  if (Array.isArray(value)) return value.map(item => revive(item, key));
  if (value && typeof value === 'object') {
    return Object.fromEntries(Object.entries(value).map(([name, inner]) => [name, revive(inner, name)]));
  }
  return key === 'data' && typeof value === 'string' ? unhex(value) : value;
}

const dir = new URL('../spec/afui-session-v2/samples/', import.meta.url);
let count = 0;
for (const file of fs.readdirSync(dir).filter(name => name.endsWith('.bin'))) {
  const name = file.slice(0, -4);
  const expected = JSON.parse(fs.readFileSync(new URL(name + '.json', dir), 'utf8'));
  const decoded = wire.decodeBatch(new Uint8Array(fs.readFileSync(new URL(file, dir))));
  assert.equal(JSON.stringify(canonical(decoded)), JSON.stringify(canonical(expected)), name + ': decode');
  const again = wire.decodeBatch(wire.encodeBatch(revive(expected)));
  assert.equal(JSON.stringify(canonical(again)), JSON.stringify(canonical(expected)), name + ': encode round trip');
  count += 1;
}
assert.ok(count >= 37, 'expected the full fixture set, found ' + count);

/* Integers past 2^53 cannot be represented, and the codec must say so. */
const big = Uint8Array.from([0x0a, 0x0a, 0x08, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f]);
assert.throws(() => wire.decodeBatch(big), /2\^53|too long/);
/* A truncated batch is an error, not a short result. */
assert.throws(() => wire.decodeBatch(Uint8Array.from([0x0a, 0x05, 0x08])));
console.log('wire kernel ok: ' + count + ' fixtures');

/* An enum number this table does not know is left out, so a newer peer's
 * disposition reads as nothing rather than as a wrong word: field 1 of a
 * `DispositionSet`, packed, holding `new` (1) and an unknown 99. */
const set = wire.decodeBatch(Uint8Array.from([
  // Batch.frames: Frame.hosts.offers[0].focus.dispositions["k"] = [1, 99]
  0x0a, 0x12, 0x9a, 0x01, 0x0f, 0x0a, 0x0d, 0x0a, 0x0b, 0x0a, 0x09, 0x0a, 0x01, 0x6b, 0x12, 0x04, 0x0a, 0x02, 0x01, 0x63,
]));
assert.equal(JSON.stringify(canonical(set)), JSON.stringify(canonical([{kind: 'hosts', hosts: {offers: [{focus: {dispositions: {k: {dispositions: ['new']}}}}]}}])));
console.log('wire kernel ok: unknown enum numbers');
