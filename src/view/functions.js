class ExpressionError extends Error { constructor(message) { super(message); this.name = 'ExpressionError'; } }

// A boolean position reads a boolean. Null and absent values read as false.
function bool(value) {
  if (value == null) return false;
  if (typeof value === 'boolean') return value;
  throw new ExpressionError('Expected a boolean');
}
// A comparison holds only between two finite numbers; any other pair is not ordered.
const ordered = (left, right, holds) => typeof left === 'number' && typeof right === 'number' && Number.isFinite(left) && Number.isFinite(right) && holds(left, right);
const comparisons = {lt: (x, y) => x < y, lte: (x, y) => x <= y, gt: (x, y) => x > y, gte: (x, y) => x >= y};
const bounds = (n, a) => n >= (a.min ?? -Infinity) && n <= (a.max ?? Infinity);
// The View regex dialect: a portable subset of ECMAScript patterns in unicode
// mode. A pattern is parsed here, refused when it leaves the dialect or fails
// the static safety check, and only then handed to the engine, whose `u`-mode
// semantics are the dialect's (ASCII \d \w \b, `.` without line terminators,
// `$` only at the very end).
const MAX_CODE_POINT = 0x10FFFF;
const rangesOf = (...pairs) => pairs;
const DIGIT = rangesOf([0x30, 0x39]);
const WORD = rangesOf([0x30, 0x39], [0x41, 0x5A], [0x5F, 0x5F], [0x61, 0x7A]);
const SPACE = rangesOf([9, 13], [0x20, 0x20], [0xA0, 0xA0], [0x1680, 0x1680], [0x2000, 0x200A], [0x2028, 0x2029], [0x202F, 0x202F], [0x205F, 0x205F], [0x3000, 0x3000], [0xFEFF, 0xFEFF]);
const NOT_LINE = rangesOf([0, 9], [11, 12], [14, 0x2027], [0x202A, MAX_CODE_POINT]);
function normalize(ranges) {
  const sorted = [...ranges].sort((x, y) => x[0] - y[0]), out = [];
  for (const [lo, hi] of sorted) { const last = out.at(-1); if (last && lo <= last[1] + 1) last[1] = Math.max(last[1], hi); else out.push([lo, hi]); }
  return out;
}
function complement(ranges) {
  const out = []; let next = 0;
  for (const [lo, hi] of normalize(ranges)) { if (lo > next) out.push([next, lo - 1]); next = hi + 1; }
  if (next <= MAX_CODE_POINT) out.push([next, MAX_CODE_POINT]);
  return out;
}
const overlaps = (x, y) => x.some(([a, b]) => y.some(([c, d]) => a <= d && c <= b));
const patternError = message => new ExpressionError(message);
function parseDialect(pattern) {
  const chars = [...pattern]; let i = 0;
  const peek = () => chars[i], more = () => i < chars.length;
  const fail = () => { throw patternError('The pattern is not a regular expression of the dialect'); };
  const unsupported = () => { throw patternError('The pattern uses syntax the dialect does not have'); };
  const hex = count => { const text = chars.slice(i, i + count).join(''); if (text.length !== count || !/^[0-9a-fA-F]+$/.test(text)) fail(); i += count; return parseInt(text, 16); };
  // One escape after the backslash; a class escape returns a set, anything else a code point.
  function escape(inClass) {
    if (!more()) fail();
    const c = chars[i++];
    if (c === 'd') return {set: DIGIT}; if (c === 'D') return {set: complement(DIGIT)};
    if (c === 'w') return {set: WORD}; if (c === 'W') return {set: complement(WORD)};
    if (c === 's') return {set: SPACE}; if (c === 'S') return {set: complement(SPACE)};
    if (c === 'b') return inClass ? {code: 8} : {assert: true};
    if (c === 'B' && !inClass) return {assert: true};
    if ('tnvfr'.includes(c)) return {code: {t: 9, n: 10, v: 11, f: 12, r: 13}[c]};
    if (c === '0' && !/[0-9]/.test(peek() ?? '')) return {code: 0};
    if (/[0-9]/.test(c) || c === 'k' || c === 'p' || c === 'P' || c === 'c') unsupported();
    if (c === 'x') return {code: hex(2)};
    if (c === 'u') { if (peek() === '{') { i++; let text = ''; while (more() && peek() !== '}') text += chars[i++]; if (!more() || !/^[0-9a-fA-F]+$/.test(text)) fail(); i++; const code = parseInt(text, 16); if (code > MAX_CODE_POINT) fail(); return {code}; } return {code: hex(4)}; }
    if ('^$\\.*+?()[]{}|/'.includes(c) || (inClass && c === '-')) return {code: c.codePointAt(0)};
    return fail();
  }
  function parseClass() {
    let negate = false; if (peek() === '^') { negate = true; i++; }
    const ranges = [];
    const atom = () => { if (!more()) fail(); const c = chars[i++]; if (c === '\\') return escape(true); if (c === ']') fail(); return {code: c.codePointAt(0)}; };
    while (more() && peek() !== ']') {
      const first = atom();
      if (peek() === '-' && chars[i + 1] !== ']' && chars[i + 1] !== undefined) {
        i++; const second = atom();
        if (first.set || second.set || first.code > second.code) fail();
        ranges.push([first.code, second.code]);
      } else if (first.set) ranges.push(...first.set); else ranges.push([first.code, first.code]);
    }
    if (!more()) fail(); i++;
    return {kind: 'atom', set: negate ? complement(ranges) : normalize(ranges)};
  }
  function quantifier() {
    const c = peek(); let min, max;
    if (c === '*') { min = 0; max = Infinity; i++; } else if (c === '+') { min = 1; max = Infinity; i++; } else if (c === '?') { min = 0; max = 1; i++; }
    else if (c === '{') {
      const m = chars.slice(i).join('').match(/^\{(\d+)(?:(,)(\d*))?\}/); if (!m) fail();
      i += m[0].length; min = Number(m[1]); max = m[2] ? (m[3] === '' ? Infinity : Number(m[3])) : min; if (max < min) fail();
    } else return {min: 1, max: 1, lazy: false};
    const lazy = peek() === '?'; if (lazy) i++;
    return {min, max, lazy};
  }
  function alternation() {
    const branches = [sequence()];
    while (peek() === '|') { i++; branches.push(sequence()); }
    return branches;
  }
  function sequence() {
    const items = [];
    while (more() && peek() !== '|' && peek() !== ')') {
      const c = chars[i++]; let item;
      if (c === '^' || c === '$') item = {kind: 'assert'};
      else if (c === '.') item = {kind: 'atom', set: NOT_LINE};
      else if (c === '[') item = parseClass();
      else if (c === '\\') { const e = escape(false); item = e.assert ? {kind: 'assert'} : e.set ? {kind: 'atom', set: e.set} : {kind: 'atom', set: [[e.code, e.code]]}; }
      else if (c === '(') {
        let look = false;
        if (peek() === '?') {
          i++; const d = chars[i++];
          if (d === ':') { /* non-capturing */ } else if (d === '=' || d === '!') look = true; else unsupported();
        }
        const branches = alternation(); if (peek() !== ')') fail(); i++;
        item = {kind: look ? 'look' : 'group', branches};
      } else if ('*+?{})]'.includes(c)) fail();
      else item = {kind: 'atom', set: [[c.codePointAt(0), c.codePointAt(0)]]};
      Object.assign(item, quantifier());
      if (item.kind === 'assert' && (item.min !== 1 || item.max !== 1)) fail();
      items.push(item);
    }
    return items;
  }
  const tree = alternation(); if (more()) fail();
  return tree;
}
const nullable = item => item.min === 0 || item.kind === 'assert' || item.kind === 'look' || (item.kind === 'group' && item.branches.some(branch => branch.every(nullable)));
function charsOf(item) {
  if (item.kind === 'atom') return item.set;
  if (item.kind === 'assert') return [];
  return item.branches.flatMap(branch => branch.flatMap(charsOf));
}
function firstOf(branch) {
  const out = [];
  for (const item of branch) {
    if (item.kind === 'atom') out.push(...item.set); else if (item.kind === 'group') for (const inner of item.branches) out.push(...firstOf(inner));
    if (!nullable(item)) break;
  }
  return out;
}
const hasUnbounded = item => item.max === Infinity || (item.kind !== 'atom' && item.kind !== 'assert' && item.branches.some(branch => branch.some(hasUnbounded)));
function checkSafety(branches) {
  for (const branch of branches) {
    branch.forEach((item, index) => {
      if (item.kind === 'group' || item.kind === 'look') {
        if (item.max > 1 && item.branches.some(inner => inner.some(hasUnbounded))) throw patternError('The pattern repeats a group that repeats without bound');
        if (item.max === Infinity && item.branches.length > 1) {
          const firsts = item.branches.map(inner => normalize(firstOf(inner)));
          for (let x = 0; x < firsts.length; x++) for (let y = x + 1; y < firsts.length; y++) if (overlaps(firsts[x], firsts[y])) throw patternError('The pattern repeats alternatives that can start with the same character');
        }
        checkSafety(item.branches);
      }
      if (item.max === Infinity) {
        const mine = normalize(charsOf(item));
        for (const next of branch.slice(index + 1)) {
          if (next.max === Infinity && overlaps(mine, normalize(charsOf(next)))) throw patternError('The pattern has unbounded repeats in a row that can match the same characters');
          if (!nullable(next)) break;
        }
      }
    });
  }
}
const dialectCache = new Map();
function compileDialect(pattern) {
  if (typeof pattern !== 'string') throw patternError('The pattern is not a regular expression of the dialect');
  if ([...pattern].length > 256) throw patternError('The pattern is longer than 256 characters');
  let compiled = dialectCache.get(pattern);
  if (!compiled) {
    checkSafety(parseDialect(pattern));
    try { compiled = new RegExp(pattern, 'u'); } catch { throw patternError('The pattern is not a regular expression of the dialect'); }
    dialectCache.set(pattern, compiled);
  }
  return compiled;
}
function formatDate(value, format) {
  let text = String(value ?? '');
  const m = text.match(/^(\d{4})-(\d\d)-(\d\d)/);
  if (m) { const y = +m[1], month = +m[2], day = +m[3]; if (month < 1 || month > 12 || day < 1 || day > new Date(Date.UTC(y, month, 0)).getUTCDate()) return ''; }
  // A written offset is kept: the wall-clock fields as written are what the pattern reads.
  const written = format === 'ISO' ? null : text.match(/^(\d{4}-\d\d-\d\dT\d\d:\d\d(?::\d\d(?:\.\d+)?)?)[+-]\d\d:\d\d$/);
  if (written) text = written[1];
  if (/^\d{4}-\d\d-\d\dT\d\d:\d\d(?::\d\d(?:\.\d+)?)?$/.test(text)) text += 'Z';
  const date = typeof value === 'number' ? new Date(value) : new Date(text); if (Number.isNaN(date.getTime())) return '';
  if (format === 'ISO') return date.toISOString();
  const pad = n => String(n).padStart(2, '0'); const hour = date.getUTCHours();
  const opts = {timeZone:'UTC'};
  const tokens = {yyyy:String(date.getUTCFullYear()), yy:String(date.getUTCFullYear()).slice(-2), M:String(date.getUTCMonth()+1), MM:pad(date.getUTCMonth()+1), MMM:new Intl.DateTimeFormat('en-US',{...opts,month:'short'}).format(date), MMMM:new Intl.DateTimeFormat('en-US',{...opts,month:'long'}).format(date), d:String(date.getUTCDate()), dd:pad(date.getUTCDate()), E:new Intl.DateTimeFormat('en-US',{...opts,weekday:'short'}).format(date), EEEE:new Intl.DateTimeFormat('en-US',{...opts,weekday:'long'}).format(date), H:String(hour), HH:pad(hour), h:String(hour%12||12), hh:pad(hour%12||12), mm:pad(date.getUTCMinutes()), ss:pad(date.getUTCSeconds()), a:hour < 12 ? 'AM':'PM'};
  const pattern=String(format); let output='', quoted=false;
  for(let i=0;i<pattern.length;) {
    if(pattern[i] === "'") { if(pattern[i+1] === "'") { output+="'"; i+=2; } else { quoted=!quoted; i++; } continue; }
    if(!quoted) { const match=pattern.slice(i).match(/^(yyyy|MMMM|EEEE|MMM|yy|MM|dd|HH|hh|mm|ss|M|d|E|H|h|a)/); if(match) { output+=tokens[match[0]]; i+=match[0].length; continue; } }
    output+=pattern[i++];
  }
  return output;
}
const presentationFunctions = new Set(['format_number', 'format_currency', 'format_date', 'format_quantity', 'format_elapsed']);
// The time a call reads from its scope: the one explicit input that varies, so that the same expression over the same
// data and the same `now` always gives the same text. A scope that offers none cannot evaluate a call that needs it.
function nowOf(scope) {
  const now = scope?.now;
  if (typeof now !== 'number' || !Number.isFinite(now)) throw new ExpressionError('This call needs the current time, which the scope does not give');
  return now;
}
// A timestamp as milliseconds: a number is UTC milliseconds, a date alone is that day at midnight.
function timestampOf(value) {
  if (typeof value === 'number') return value;
  const raw = typeof value === 'string' && /^\d{4}-\d{2}-\d{2}$/.test(value) ? value + 'T00:00:00' : value;
  return new Date(raw).getTime();
}

// How long it has been from `since` to `until`, or to the current time when there is no `until`: whole seconds, never
// negative, in the two largest units. Only a call without `until` reads the clock.
function elapsedPresentation(a, scope) {
  if (a.since == null) return {value: null};
  const start = timestampOf(a.since);
  const end = a.until == null ? nowOf(scope) : timestampOf(a.until);
  if (!Number.isFinite(start) || !Number.isFinite(end)) return {value: ''};
  const seconds = Math.max(0, Math.floor((end - start) / 1000));
  const locales = viewerLocales();
  const text = style => seconds === 0 ? unitFormatter('second', style, wholeUnits, locales).format(0) : formatDuration(seconds, style, wholeUnits, locales);
  const value = text('short'), detail = text('long');
  return {value, detail: detail === value ? undefined : detail};
}

function formatPresentation(name, a, scope) {
  if (name === 'format_elapsed') return elapsedPresentation(a, scope);
  if (a.value == null) return {value: null};
  if (name === 'format_quantity') return quantityPresentation(a);
  const locales = viewerLocales();
  let value, detail;
  if (name === 'format_date') {
    if (a.format != null) return {value: formatDate(a.value, a.format)};
    const date = new Date(timestampOf(a.value));
    if (!Number.isFinite(date.getTime())) return {value: ''};
    if (a.style === 'relative') {
      const seconds = (date.getTime() - nowOf(scope)) / 1000;
      const unit = ['day', 'hour', 'minute'].find(unit => Math.abs(seconds) >= durationInSeconds[unit]) ?? 'second';
      value = new Intl.RelativeTimeFormat(locales, {numeric: 'auto'}).format(Math.round(seconds / durationInSeconds[unit]), unit);
    } else {
      value = new Intl.DateTimeFormat(locales, {
        dateStyle: a.date_style ?? (a.time_style == null ? 'medium' : undefined),
        timeStyle: a.time_style,
      }).format(date);
    }
    detail = new Intl.DateTimeFormat(locales, {dateStyle: 'full', timeStyle: 'full'}).format(date);
  } else {
    const options = {useGrouping: Object.hasOwn(a, 'grouping') ? bool(a.grouping) : true};
    if (name === 'format_currency') {
      options.style = 'currency';
      options.currency = a.currency;
    }
    // A number shows 0 to 3 fraction digits by default, an amount the digits of its currency's minor unit.
    const defaults = name === 'format_currency' ? new Intl.NumberFormat(locales, options).resolvedOptions() : {minimumFractionDigits: 0, maximumFractionDigits: 3};
    const digits = fractionDigits(a, defaults);
    value = new Intl.NumberFormat(locales, {...options, notation: a.notation ?? 'standard', ...digits}).format(a.value);
    detail = new Intl.NumberFormat(locales, {...options, minimumFractionDigits: digits.minimumFractionDigits, maximumFractionDigits: 20}).format(a.value);

  }
  return {value, detail: detail === value ? undefined : detail};
}

function deepEqual(x, y) {
  if (x === y) return true;
  if (Array.isArray(x) && Array.isArray(y)) return x.length === y.length && x.every((v, i) => deepEqual(v, y[i]));
  if (x && y && typeof x === 'object' && typeof y === 'object' && !Array.isArray(x) && !Array.isArray(y)) {
    const kx = Object.keys(x), ky = Object.keys(y);
    return kx.length === ky.length && kx.every(k => Object.hasOwn(y, k) && deepEqual(x[k], y[k]));
  }
  return false;
}

function evaluateFunction(name, a = {}, scope = {}) {
  try {
    switch (name) {
      case 'eq': return deepEqual(a.left, a.right);
      case 'lt': case 'lte': case 'gt': case 'gte': return ordered(a.left, a.right, comparisons[name]);
      case 'contains': return Array.isArray(a.items) && a.items.some(v => deepEqual(v, a.item));
      case 'required': return a.value != null && (typeof a.value !== 'string' || a.value.trim().length > 0) && (!Array.isArray(a.value) || a.value.length > 0);
      case 'regex': { const engine = compileDialect(a.pattern); const text = String(a.value ?? ''); return [...text].length <= 4096 && engine.test(text); }
      case 'length': return bounds(a.value == null ? 0 : a.value.length ?? 0, a);
      case 'numeric': return a.value !== null && a.value !== '' && Number.isFinite(Number(a.value)) && bounds(Number(a.value), a);
      case 'email': return /^[^\s@]+@[^\s@.]+(?:\.[^\s@.]+)*\.[^\s@.]{2,}$/.test(String(a.value ?? ''));
      case 'and': case 'or': {
        if (!Array.isArray(a.values) || a.values.length < 2) throw new ExpressionError('Expected two values');
        const values = a.values.map(bool);
        return name === 'and' ? !values.includes(false) : values.includes(true);
      }
      case 'not': return !bool(a.value);
      case 'index': { const chain = scope.indices ?? []; if (!chain.length) throw new ExpressionError('index is only available inside a template'); return chain.at(-1); }
      case 'format_number': case 'format_currency': case 'format_date': case 'format_quantity': case 'format_elapsed':
        return formatPresentation(name, a, scope).value;
      case 'pluralize': { const category = a.value === 0 && a.zero != null ? 'zero' : a.value === 2 && a.two != null ? 'two' : new Intl.PluralRules(viewerLocales()).select(a.value); return a[category] ?? a.other; }
      default: throw new ExpressionError(`Unknown function ${name}`);
    }
  } catch (error) { if (error instanceof ExpressionError) throw error; throw new ExpressionError(error.message); }
}
// How a value reads when it is placed into text: a null shows nothing, a container its JSON, anything else its string.
// This is a rule of display alone; the value itself stays a null wherever it is not placed into text.
const display = value => value == null ? '' : typeof value === 'object' ? JSON.stringify(value) : String(value);
// A key starting with a single `@` is reserved; `@@` writes a literal `@`.
const reservedKey = key => /^@([^@]|$)/.test(key);
function evaluate(value, scope = {}, presentation) {
  if (Array.isArray(value)) return value.map(item => evaluate(item, scope));
  if (!value || typeof value !== 'object') return value;
  if ('@path' in value || '@item' in value) {
    // A binding that holds nothing reads as null.
    const pointer = bindingPointer(value, scope.base);
    if (pointer !== null) return scope.model?.get(pointer) ?? null;
    if (Object.hasOwn(scope, 'item')) return readPointer(scope.item, value['@item']) ?? null;
    throw new ExpressionError('@item requires a repeated item');
  }
  if ('@call' in value) {
    const name = value['@call'];
    if (name === 'if') {
      const a = value.args ?? {};
      return evaluate(bool(evaluate(a.condition, scope)) ? a.then : a.else, scope, presentation);
    }
    if (name === 'format_string') return formatString(value.args, scope, presentation);
    const args = Object.fromEntries(Object.entries(value.args ?? {}).map(([key, item]) => [key, evaluate(item, scope)]));
    return evaluateCall(name, args, scope, presentation);
  }
  const out = {};
  for (const [key, item] of Object.entries(value)) {
    if (reservedKey(key)) throw new ExpressionError('An object in an expression has a key the catalog reserves');
    Object.defineProperty(out, key.startsWith('@@') ? key.slice(1) : key, {value: evaluate(item, scope), enumerable: true, configurable: true, writable: true});
  }
  return out;
}
function formatString(args, scope, presentation) {
  const text = String(evaluate(args.value, scope) ?? '');
  const values = args.with ?? {};
  const placeholders = /(?<!\$)\{([^{}]*)\}/gu;
  const replacements = new Map();
  const value = text.replace(placeholders, (match, name) => {
    if (!Object.hasOwn(values, name)) return match;
    if (!replacements.has(name)) {
      const detail = presentation ? {} : undefined;
      const shown = display(evaluate(values[name], scope, detail));
      replacements.set(name, {shown, detail: detail?.detail ?? shown});
    }
    return replacements.get(name).shown;
  });
  if (presentation) {
    const detail = text.replace(placeholders, (match, name) => replacements.get(name)?.detail ?? match);
    if (detail && detail !== value) presentation.detail = detail;
  }
  return value;
}
function evaluateCall(name, args, scope, presentation) {
  if (presentation && presentationFunctions.has(name)) {
    try {
      const result = formatPresentation(name, args, scope);
      presentation.detail = result.detail;
      return result.value;
    } catch (error) {
      if (error instanceof ExpressionError) throw error;
      throw new ExpressionError(error.message);
    }
  }
  return evaluateFunction(name, args, scope);
}
function evaluateSafely(value, scope, read = value => value) {
  try {
    const result = {};
    result.value = read(evaluate(value, scope, result));
    return result;
  } catch (error) { return {error}; }
}
function presentationTitle(element, detail) {
  if (detail) element.title = detail;
  else element.removeAttribute('title');
}
