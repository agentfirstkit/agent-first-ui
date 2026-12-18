import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
// The viewer's language is the machine's by default, and what a formatter writes for it is that machine's: the tests
// say which viewer they are for.
Object.defineProperty(globalThis, 'navigator', {value: {languages: ['en-US']}, configurable: true});
const { DataModel, bindingPointer, evaluateFunction, evaluate, evaluateSafely, applyMessages, afterWrite, afterChange, parts, createClock, linkTarget } = new Function('const defineComponent = () => {};\n' + ['model', 'quantity', 'functions', 'clock', 'messages', 'edits', 'components/link'].map(name => readFileSync(`src/view/${name}.js`, 'utf8')).join('\n') + '\nreturn { DataModel, bindingPointer, evaluateFunction, evaluate, evaluateSafely, applyMessages, afterWrite, afterChange, parts, createClock, linkTarget };')();
test('JSON pointer reads, writes, deletes, creates and escapes', () => { const m = new DataModel(); m.set('/a/x~1y/~0', 7); assert.equal(m.get('/a/x~1y/~0'),7); assert.equal(m.get('/missing'),undefined); m.remove('/a/x~1y/~0'); assert.equal(m.get('/a/x~1y/~0'),undefined); });
// What the viewer's language writes for an amount is that language's own data, so the expectation is computed from it.
const currency = (value, code) => new Intl.NumberFormat('en-US', {style: 'currency', currency: code, minimumFractionDigits: 2, maximumFractionDigits: 2}).format(value);
test('function normal and edge values', () => {
  for (const [name,a,want,b,edge] of [
    ['required',{value:'ok'},true,{value:''},false], ['regex',{value:'abc',pattern:'^a'},true,{value:'a',pattern:'(a+)+'},'error'], ['length',{value:'abc',min:2},true,{value:'',min:1},false], ['numeric',{value:3,min:2},true,{value:'x',min:2},false], ['email',{value:'x@y.io'},true,{value:'x'},false], ['and',{values:[true,true]},true,{values:[true]},'error'], ['or',{values:[false,true]},true,{values:[false]},'error'], ['not',{value:false},true,{value:true},false], ['format_number',{value:1234,maximum_fraction_digits:0},'1,234',{value:0,maximum_fraction_digits:0},'0'], ['format_currency',{value:1,currency:'USD'},currency(1,'USD'),{value:0,currency:'USD'},currency(0,'USD')], ['format_date',{value:'2026-01-02',format:'yyyy-MM-dd'},'2026-01-02',{value:'invalid',format:'ISO'},''], ['pluralize',{value:1,one:'one',other:'many'},'one',{value:3,one:'one',other:'many'},'many'] ]) { assert.deepEqual(evaluateFunction(name,a),want); if (edge === 'error') assert.throws(() => evaluateFunction(name,b),{name:'ExpressionError'}); else assert.deepEqual(evaluateFunction(name,b),edge); }
});
const formatStringExpression = (value, operands) => ({'@call': 'format_string', args: {value, with: operands}});

test('named interpolation follows the shared expression cases', () => {
  const {model: data, cases} = JSON.parse(readFileSync('spec/afui-view-v1/conformance/logic/expression-cases.json', 'utf8'));
  const model = new DataModel(data);
  for (const {name, args, base, value, error} of cases) {
    const result = evaluateSafely({'@call': 'format_string', args}, {model, base});
    if (error) assert.equal(result.error?.name, 'ExpressionError', name);
    else assert.equal(result.value, value, name);
  }
});

test('item bindings address the innermost scope and preserve pointer segments', () => {
  const fixture = JSON.parse(readFileSync('spec/afui-view-v1/conformance/logic/item-bindings.json', 'utf8'));
  const model = new DataModel(fixture.model);
  for (const {binding, pointer, value, error, ...scope} of fixture.cases) {
    assert.equal(bindingPointer(binding, scope.base), pointer);
    if (error) {
      assert.equal(error, 'view_expression_error');
      assert.equal(evaluateSafely(binding, {model, ...scope}).error?.name, 'ExpressionError');
    } else {
      assert.deepEqual(evaluate(binding, {model, ...scope}), value);
    }
  }
});

test('model reads, writes and observation follow the same path rules', () => {
  const cases = JSON.parse(readFileSync('spec/afui-view-v1/conformance/logic/model-cases.json', 'utf8'));
  const prototype = Object.getOwnPropertyDescriptors(Object.prototype);
  for (const {name, initial, observe, steps} of cases) {
    const model = new DataModel(initial);
    const notified = [];
    for (const path of observe ?? []) model.observe(path, () => notified.push(path));
    for (const step of steps) {
      const at = `${name}: ${JSON.stringify(step)}`;
      if ('read' in step) {
        const value = model.get(step.read);
        if (step.absent) assert.equal(value, undefined, at);
        else if (Array.isArray(value)) assert.deepEqual(Array.from(value, item => item ?? null), step.equals, at);
        else assert.deepEqual(value, step.equals, at);
      } else {
        notified.length = 0;
        const change = () => 'write' in step ? model.set(step.write, step.value)
          : 'edit' in step ? model.set(bindingPointer({'@path':step.edit}), step.value) : model.remove(step.remove);
        if (step.error) assert.throws(change, {name: step.error}, at);
        else {
          const made = change();
          if (step.change) assert.deepEqual(made, step.change, at);
        }
        if (step.notified) assert.deepEqual(notified, step.notified, at);
      }
    }
  }
  assert.deepEqual(Object.getOwnPropertyDescriptors(Object.prototype), prototype);
  assert.equal(({}).constructor, Object);
});

test('model writes defensively copy caller-owned values', () => {
  const input = {rows: [{key: 'item'}]};
  const model = new DataModel();
  model.set('', input);
  input.rows[0].key = 'changed';
  assert.equal(model.get('/rows/0/key'), 'item');
});

test('escaped pointers retain their segments in scoped bindings and observers', () => { const m=new DataModel({'a/b':{'x~y':1},a:{b:9}}); const path=bindingPointer({'@item':'/x~0y'},'/a~1b'); assert.equal(path,'/a~1b/x~0y'); let observed; m.observe(path,value=>{ observed=value; }); m.set('/a~1b/x~0y',2); assert.equal(observed,2); assert.equal(m.get('/a~1b/x~0y'),2); assert.equal(m.get('/a/b'),9); });

test('regex refuses unsafe and out-of-dialect patterns and keeps safe ones', () => {
  for (const [pattern, message] of [['(a+)+', 'The pattern repeats a group that repeats without bound'], ['((a+))+', 'The pattern repeats a group that repeats without bound'], ['(a|ab)*', 'The pattern repeats alternatives that can start with the same character'], ['\\d+\\d+', 'The pattern has unbounded repeats in a row that can match the same characters'], ['(a)\\1', 'The pattern uses syntax the dialect does not have'], ['(?<=a)b', 'The pattern uses syntax the dialect does not have'], ['(', 'The pattern is not a regular expression of the dialect'], ['a'.repeat(257), 'The pattern is longer than 256 characters']]) assert.throws(() => evaluateFunction('regex', {pattern, value: 'aa'}), error => error.name === 'ExpressionError' && error.message === message, pattern);
  for (const [pattern, value] of [['(a\\+)+', 'a+'], ['([+])+', '+'], ['(ab)+', 'abab'], ['(x?){2}', 'x'], ['(a(b{1,2}))+', 'ab']]) assert.deepEqual(evaluateFunction('regex', {pattern, value}), true, pattern);
  assert.deepEqual(evaluateFunction('regex', {pattern: '^a+$', value: 'a'.repeat(4097)}), false, 'a value past 4096 code points does not match');
});

test('observers removed during notification are not called', () => {
  const model = new DataModel({value: 0});
  const calls = [];
  let stopSecond;
  model.observe('/value', () => { calls.push('first'); stopSecond(); });
  stopSecond = model.observe('/value', () => calls.push('second'));
  model.set('/value', 1);
  assert.deepEqual(calls, ['first']);
});

test('disposing observers during notification stops the rest', () => {
  const model = new DataModel({value: 0});
  const calls = [];
  model.observe('/value', () => { calls.push('first'); model.dispose(); });
  model.observe('/value', () => calls.push('second'));
  model.set('/value', 1);
  assert.deepEqual(calls, ['first']);
});


test('format_date preserves quoted TR35 literals and escaped apostrophes', () => {
  const value = '2026-09-04T23:30:00Z';
  assert.equal(evaluateFunction('format_date',{value,format:"yyyy-MM-dd 'at' HH:mm"}), '2026-09-04 at 23:30');
  assert.equal(evaluateFunction('format_date',{value,format:"yyyy 'o''clock'"}), "2026 o'clock");
});


test('format_date interprets numeric timestamps as UTC milliseconds', () => {
  assert.equal(evaluateFunction('format_date',{value:0,format:'yyyy-MM-dd HH:mm:ss'}), '1970-01-01 00:00:00');
  assert.equal(evaluateFunction('format_date',{value:86400000,format:'ISO'}), '1970-01-02T00:00:00.000Z');
  assert.equal(evaluateFunction('format_date',{value:Number.NaN,format:'ISO'}), '');
});


test('regex pattern length counts Unicode characters', () => {
  const pattern = '😀'.repeat(256);
  assert.deepEqual(evaluateFunction('regex',{pattern,value:pattern}), true);
  assert.throws(() => evaluateFunction('regex',{pattern:pattern+'😀',value:''}), {name:'ExpressionError'});
});


test('placeholders read own keys without changing the prototype', () => {
  const operands = JSON.parse('{"__proto__":1,"constructor":2}');
  assert.equal(evaluate(formatStringExpression('{__proto__} {constructor} {toString}', operands)), '1 2 {toString}');
  assert.equal(Object.getPrototypeOf(operands), Object.prototype);
});

test('plain objects are literal data, a single @ key is reserved and @@ writes a literal @', () => {
  const model = new DataModel({x: 1});
  assert.deepEqual(evaluate({path: '/x', call: 'f'}, {model}), {path: '/x', call: 'f'});
  assert.deepEqual(evaluate({'@path': '/x'}, {model}), 1);
  assert.deepEqual(evaluate({'@@path': '/x', nested: {'@@': 1}}, {model}), {'@path': '/x', nested: {'@': 1}});
  for (const key of ['@type', '@', '@metadata']) assert.throws(() => evaluate({[key]: 1}, {model}), error => error.message === 'An object in an expression has a key the catalog reserves', key);
});

test('index reads the innermost template index and only inside a template', () => {
  assert.throws(() => evaluate({'@call': 'index'}, {}), {name: 'ExpressionError'});
  assert.equal(evaluate({'@call': 'index'}, {indices: [4, 2]}), 2);
  assert.equal(evaluate(formatStringExpression('#{index}', {index: {'@call': 'index'}}), {indices: [0]}), '#0');
});

test('format_string shows containers as JSON', () => {
  const model = new DataModel({list: [1, 2], gone: null});
  assert.equal(evaluate(formatStringExpression('{list}|{gone}|{missing}', {list: {'@path': '/list'}, gone: {'@path': '/gone'}, missing: {'@path': '/missing'}}), {model}), '[1,2]||');
});

const stream = messages => applyMessages(messages.map(message => ({...message})), () => ({remove() {}}));
const fails = (messages, code) => assert.throws(() => stream(messages), error => error.code === code, code);

test('a view starts empty, and its data is in place before its components', () => {
  const view = stream([{update_data_model: {value: {name: 'Ada'}}}, {update_components: {components: [{id: 'root', component: 'Text', text: {'@path': '/name'}}]}}]);
  assert.deepEqual(view.model.get(''), {name: 'Ada'});
  assert.ok(view.components.has('root'));
  const empty = stream([]);
  assert.equal(empty.components.size, 0);
  assert.deepEqual(empty.model.get(''), {});
});

test('update_data_model writes what it gives, a null as a null, and removes only what it names', () => {
  const view = stream([
    {update_data_model: {value: {a: 1, b: {c: 2}, rows: ['A', 'B', 'C']}}},
    {update_data_model: {path: '/b/c', value: null}},
    {update_data_model: {path: '/a', value: 5}},
  ]);
  assert.deepEqual(view.model.get(''), {a: 5, b: {c: null}, rows: ['A', 'B', 'C']});
  // Every pointer names the model as it was before the message, and the removals come before the write.
  const removed = stream([
    {update_data_model: {value: {rows: ['A', 'B', 'C', 'D'], b: {c: 1}}}},
    {update_data_model: {remove: ['/rows/0', '/rows/2', '/b/c', '/missing'], path: '/rows/1', value: 'written'}},
  ]);
  assert.deepEqual(removed.model.get(''), {rows: ['B', 'written'], b: {}});
  assert.deepEqual(stream([{update_data_model: {value: {a: 1}}}, {update_data_model: {value: {z: 1}}}]).model.get(''), {z: 1});
  assert.deepEqual(stream([{update_data_model: {value: {a: 1}}}, {update_data_model: {value: {y: 2}}}]).model.get(''), {y: 2});
  fails([{update_data_model: {path: '/a'}}], 'view_validation_failed');
  fails([{update_data_model: {path: '/a', remove: ['/b']}}], 'view_validation_failed');
  fails([{update_data_model: {value: null}}], 'view_validation_failed');
  fails([{update_data_model: {remove: ['']}}], 'view_validation_failed');
});

test('update_components and update_view change what they give and remove what they name', () => {
  const text = (id, value) => ({id, component: 'Text', text: value});
  const view = stream([
    {update_components: {components: [text('root', 'r'), text('a', 'a'), text('b', 'b')]}},
    {update_view: {content: ['a']}},
    {update_components: {remove: ['b', 'never'], components: [text('a', 'again')]}},
  ]);
  assert.deepEqual([...view.components.keys()], ['root', 'a']);
  assert.equal(view.components.get('a').text, 'again');
  const slots = stream([
    {update_components: {components: [text('root', 'r'), {id: 'go', component: 'Button', label: 'Go', action: {event: {name: 'go'}}}]}},
    {update_view: {primary_action: 'go', content: ['root']}},
    {update_view: {actions: []}},
  ]);
  assert.deepEqual(slots.slots, {content: ['root'], primary_action: 'go', actions: []});
  assert.deepEqual(stream([{update_view: {content: ['root']}}, {update_view: {remove: ['content']}}]).slots, {content: null, primary_action: null, actions: []});
  fails([{update_view: {}}], 'view_validation_failed');
  fails([{update_view: {remove: ['title']}}], 'view_validation_failed');
  fails([{update_components: {}}], 'view_validation_failed');
});

test('a message that names no kind, or a kind a view does not have, is refused', () => {
  assert.throws(() => applyMessages([{version: '1.0'}], () => ({})), error => error.code === 'view_validation_failed');
  assert.throws(() => applyMessages([{update_components: {components: []}, update_data_model: {value: 1}}], () => ({})), error => error.code === 'view_validation_failed');
  assert.throws(() => applyMessages([{makeView: {}}], () => ({})), error => error.code === 'view_validation_failed');
});

test('conditions compare JSON values and only evaluate the chosen branch', () => {
  assert.equal(evaluateFunction('eq', {left: 1, right: '1'}), false);
  assert.equal(evaluateFunction('eq', {left: [1, 2], right: [2, 1]}), false);
  assert.equal(evaluateFunction('eq', {left: {a: [1], b: null}, right: {b: null, a: [1]}}), true);
  assert.equal(evaluateFunction('contains', {items: [{n: 1}], item: {n: 1}}), true);
  assert.equal(evaluateFunction('contains', {items: [1], item: 2}), false);
  assert.equal(evaluateFunction('contains', {items: 'other', item: 'other'}), false);

  const conditional = (condition, yes, no) => ({'@call': 'if', args: {condition, then: yes, else: no}});
  const unknown = {'@call': 'nowhere'};
  assert.equal(evaluate(conditional(true, 'then', unknown)), 'then');
  assert.equal(evaluate(conditional(false, unknown, 'else')), 'else');
  assert.throws(() => evaluate(conditional(true, unknown, 'else')), {name: 'ExpressionError'});
});

test('comparisons, boolean positions and fraction digits conform to shared examples', () => {
  const {comparisons, boolean_positions, null_reads, fraction_digits} = JSON.parse(readFileSync('spec/afui-view-v1/conformance/logic/comparisons-and-fraction-digits.json', 'utf8'));
  for (const {call, args, result} of comparisons) assert.equal(evaluateFunction(call, args), result, JSON.stringify({call, args}));
  for (const {model: initial, expression, result, error} of boolean_positions) {
    const scope = {model: new DataModel(initial)};
    if (error) assert.throws(() => evaluate(expression, scope), {name: 'ExpressionError'});
    else assert.equal(evaluate(expression, scope), result, JSON.stringify(expression));
  }
  assert.ok(null_reads.length > 0);
  for (const {model, expression, result} of null_reads) assert.deepEqual(evaluate(expression, {model: new DataModel(model)}), result, JSON.stringify(expression));
  const viewer = globalThis.navigator;
  try {
    for (const {locale, call, args, text, error} of fraction_digits) {
      Object.defineProperty(globalThis, 'navigator', {value: {languages: [locale]}, configurable: true});
      const at = JSON.stringify({call, args});
      if (error) assert.throws(() => evaluateFunction(call, args), {name: 'ExpressionError'}, at);
      else assert.equal(evaluateFunction(call, args), text, at);
    }
  } finally {
    Object.defineProperty(globalThis, 'navigator', {value: viewer, configurable: true});
  }
});

test('quantity presentation and stable table order conform to shared examples', () => {
  const {quantities, sorts} = JSON.parse(readFileSync('spec/afui-view-v1/conformance/logic/values-and-sorting.json', 'utf8'));
  const {quantityPresentation, tableOrder} = new Function('defineComponent',
    ['quantity', 'components/table'].map(name => readFileSync(`src/view/${name}.js`, 'utf8')).join('\n')
    + '\nreturn {quantityPresentation, tableOrder};')(() => {});
  for (const {locale, value, unit, text_contains, detail_contains} of quantities) {
    const result = quantityPresentation({value, unit}, [locale]);
    if (text_contains == null) assert.equal(result.value, null);
    else assert.ok(result.value.includes(text_contains), result.value);
    if (detail_contains == null) assert.equal(result.detail, undefined);
    else assert.ok(result.detail?.includes(detail_contains), result.detail);
  }
  for (const test of sorts) {
    for (const direction of ['ascending', 'descending']) {
      assert.deepEqual(tableOrder(test.rows, {key: 'value', direction}).map(row => row.index), test[direction]);
    }
  }
});

test('all formatters keep missing values null, including in interpolations', () => {
  for (const name of ['format_number', 'format_currency', 'format_date', 'format_quantity']) {
    assert.equal(evaluateFunction(name, {value: null}), null);
    assert.equal(evaluateFunction(name), null);
  }
  assert.equal(evaluate(formatStringExpression('Start {number} End', {number: {'@call': 'format_number', args: {value: {'@path': '/missing'}}}})), 'Start  End');
});

// What a write of the provider leaves of an edit: the same cases as `after_write` in edits.rs, so that the page and the session
// keep one rule.
const afterOf = (path, value, written) => afterWrite({path, value, basis: 0}, parts(written)).map(({path, value}) => [path, value]);
test('a write at the path of an edit, or above it, takes the edit', () => {
  for (const written of ['/a/b', '/a', '']) assert.deepEqual(afterOf('/a/b', 1, written), []);
});
test('a write elsewhere leaves the edit alone, a path that merely starts alike included', () => {
  assert.deepEqual(afterOf('/a/b', 1, '/a/c'), [['/a/b', 1]]);
  assert.deepEqual(afterOf('/a/b', 1, '/ab'), [['/a/b', 1]]);
});
test('a write below the path of an edit leaves the rest of its value as one edit for each piece', () => {
  assert.deepEqual(afterOf('/form', {a: 1, b: {x: 2, y: 3}}, '/form/b/x'), [['/form/a', 1], ['/form/b/y', 3]]);
  assert.deepEqual(afterOf('/form', {a: 1}, '/form/a'), []);
});
test('an array is not taken apart and a scalar has no part to take', () => {
  assert.deepEqual(afterOf('/tags', ['a', 'b'], '/tags/0'), []);
  assert.deepEqual(afterOf('/form', {list: [1, 2], n: 1}, '/form/list/1'), [['/form/n', 1]]);
  assert.deepEqual(afterOf('/form', 'text', '/form/a'), [['/form', 'text']]);
});
test('paths are compared by their decoded segments', () => {
  assert.deepEqual(afterOf('/a~1b', 1, '/a/b'), [['/a~1b', 1]]);
});
test('what an edit carries besides its path and value goes with each piece', () => {
  const [piece] = afterWrite({path: '/form', value: {a: 1, b: 2}, basis: 4, number: 9, sent: true}, parts('/form/a'));
  assert.deepEqual(piece, {path: '/form/b', value: 2, basis: 4, number: 9, sent: true});
});

// ---- the clock, and what depends on it

// A clock the test holds: time that moves only when told, and timers it fires itself.
function manualHost(start = Date.parse('2026-01-01T00:00:00Z')) {
  const host = {time: start, timers: new Map(), next: 1, started: 0, cleared: 0};
  host.Date = {now: () => host.time};
  host.setInterval = (fn, ms) => { host.started++; host.timers.set(host.next, {fn, ms}); return host.next++; };
  host.clearInterval = id => { host.cleared++; host.timers.delete(id); };
  host.advance = ms => { host.time += ms; for (const {fn} of [...host.timers.values()]) fn(); };
  return host;
}

test('format_date relative is a function of the time it is given', () => {
  const now = Date.parse('2026-01-01T12:00:00Z');
  const ago = (value, time = now) => evaluateFunction('format_date', {value, style: 'relative'}, {now: time});
  const relative = (amount, unit) => new Intl.RelativeTimeFormat('en-US', {numeric: 'auto'}).format(amount, unit);
  assert.equal(ago('2026-01-01T11:57:00Z'), relative(-3, 'minute'));
  assert.equal(ago('2026-01-01T09:00:00Z'), relative(-3, 'hour'));
  assert.equal(ago('2026-01-02T12:00:00Z'), relative(1, 'day'));
  // The same timestamp read at another time says something else, and nothing else changes it.
  assert.equal(ago('2026-01-01T11:57:00Z', now + 60 * 60 * 1000), relative(-1, 'hour'));
  assert.equal(ago('2026-01-01T11:57:00Z', now + 3 * 60 * 60 * 1000), relative(-3, 'hour'));
  assert.equal(ago('2026-01-01T11:57:00Z'), ago('2026-01-01T11:57:00Z'));
});

test('a call that needs the time and is not given one fails with an expression error', () => {
  assert.throws(() => evaluateFunction('format_date', {value: '2026-01-01T00:00:00Z', style: 'relative'}, {}), {name: 'ExpressionError'});
  assert.throws(() => evaluateFunction('format_elapsed', {since: '2026-01-01T00:00:00Z'}, {}), {name: 'ExpressionError'});
  // With an end there is no need of the time, and without a style nor is there.
  assert.doesNotThrow(() => evaluateFunction('format_elapsed', {since: '2026-01-01T00:00:00Z', until: '2026-01-01T00:01:00Z'}, {}));
  assert.doesNotThrow(() => evaluateFunction('format_date', {value: '2026-01-01T00:00:00Z', format: 'yyyy'}, {}));
});

test('format_elapsed counts whole seconds up to the end or to the current time, in the two largest units', () => {
  const since = '2026-01-01T00:00:00Z';
  const elapsed = (seconds, args = {}) => evaluateFunction('format_elapsed', {since, ...args}, {now: Date.parse(since) + seconds * 1000});
  const unit = (n, name) => new Intl.NumberFormat('en-US', {style: 'unit', unit: name, unitDisplay: 'short'}).format(n);
  assert.equal(elapsed(0), unit(0, 'second'));
  assert.equal(elapsed(0.9), unit(0, 'second'), 'a part of a second is not counted');
  assert.equal(elapsed(45), unit(45, 'second'));
  assert.ok(elapsed(125).includes('2') && elapsed(125).includes('5'), elapsed(125));
  assert.notEqual(elapsed(125), elapsed(126));
  // A fixed end is read as it stands, whatever the time is.
  assert.equal(elapsed(0, {until: '2026-01-01T00:00:45Z'}), unit(45, 'second'));
  assert.equal(elapsed(9999, {until: '2026-01-01T00:00:45Z'}), unit(45, 'second'));
  // A start after the end has not yet elapsed anything.
  assert.equal(elapsed(0, {until: '2025-12-31T00:00:00Z'}), unit(0, 'second'));
  assert.equal(evaluateFunction('format_elapsed', {since: null}, {now: 0}), null);
  assert.equal(evaluateFunction('format_elapsed', {since: 'not a time'}, {now: 0}), '');
});

test('time-dependent text composes through format_string and reports that it read the clock', () => {
  const clock = manualHost();
  const scope = {model: new DataModel({start: '2026-01-01T00:00:00Z'}), base: '', clockRead: false};
  Object.defineProperty(scope, 'now', {get() { scope.clockRead = true; return clock.time; }});
  const shown = evaluateSafely(formatStringExpression('Up {elapsed}', {elapsed: {'@call': 'format_elapsed', args: {since: {'@path': '/start'}}}}), scope);
  assert.equal(scope.clockRead, true);
  assert.ok(shown.value.startsWith('Up '), shown.value);
  // Text that only reads data does not read the clock, nor does an elapsed time with a fixed end.
  scope.clockRead = false;
  evaluateSafely(formatStringExpression('{start}', {start: {'@path': '/start'}}), scope);
  evaluateSafely({'@call': 'format_elapsed', args: {since: '2026-01-01T00:00:00Z', until: '2026-01-01T01:00:00Z'}}, scope);
  assert.equal(scope.clockRead, false);
});

test('the clock keeps a timer only while something listens, and each listener stops once', () => {
  const host = manualHost();
  const clock = createClock(host);
  assert.equal(clock.now(), host.time);
  assert.equal(host.timers.size, 0);
  let first = 0, second = 0;
  const stopFirst = clock.subscribe(() => first++);
  const stopSecond = clock.subscribe(() => second++);
  assert.equal(host.timers.size, 1, 'listeners share one timer');
  assert.equal(host.started, 1);
  host.advance(1000);
  host.advance(1000);
  assert.deepEqual([first, second], [2, 2]);
  stopFirst();
  stopFirst();
  assert.equal(host.timers.size, 1, 'one listener left, so the timer stays');
  host.advance(1000);
  assert.deepEqual([first, second], [2, 3]);
  stopSecond();
  assert.equal(host.timers.size, 0, 'the last listener takes the timer with it');
  assert.equal(host.cleared, 1);
  stopSecond();
  assert.equal(host.cleared, 1, 'stopping again does nothing');
  host.advance(5000);
  assert.deepEqual([first, second], [2, 3]);
  // A listener that comes after the timer was dropped starts another.
  const stopThird = clock.subscribe(() => {});
  assert.equal(host.timers.size, 1);
  assert.equal(host.started, 2);
  stopThird();
  assert.equal(clock.subscribers, 0);
});

test('a listener that stops another during a tick keeps it from being called', () => {
  const host = manualHost();
  const clock = createClock(host);
  const calls = [];
  let stopSecond;
  clock.subscribe(() => { calls.push('first'); stopSecond(); });
  stopSecond = clock.subscribe(() => calls.push('second'));
  host.advance(1000);
  assert.deepEqual(calls, ['first']);
});

test('a link is followed only to an http, https or mailto address', () => {
  for (const [value, target] of [
    ['https://example.com/a?b=1#c', 'https://example.com/a?b=1#c'],
    ['http://example.com', 'http://example.com/'],
    ['HTTPS://Example.com', 'https://example.com/'],
    ['mailto:ada@example.com', 'mailto:ada@example.com'],
  ]) assert.equal(linkTarget(value), target, value);
  for (const value of ['javascript:alert(1)', 'JavaScript:alert(1)', ' javascript:alert(1)', 'data:text/html,x', 'file:///etc/passwd', 'ftp://example.com', 'blob:https://example.com/x', 'tel:123', '//example.com', '/relative', 'example.com', '', null, undefined, 42, {}, ['https://example.com']]) assert.equal(linkTarget(value), null, String(value));
});

test('the function that opened an address is gone, and so is the activation it needed', () => {
  assert.throws(() => evaluateFunction('openUrl', {url: 'https://example.com'}, {}), error => error.name === 'ExpressionError' && error.message === 'Unknown function openUrl');
  assert.throws(() => evaluate({'@call': 'openUrl', args: {url: 'https://example.com'}}, {}), {name: 'ExpressionError'});
});

// The same cases as `removing_an_array_element_takes_its_edits_and_moves_the_later_ones_down` in edits.rs.
test('removing an array element takes its edits and moves the later ones down', () => {
  const removed = (path, value, array, index) => afterChange({path, value}, {removed: {array: parts(array), index}}).map(edit => [edit.path, edit.value]);
  assert.deepEqual(removed('/rows/1/note', 'x', '/rows', 1), []);
  assert.deepEqual(removed('/rows/1', {id: 'B'}, '/rows', 1), []);
  assert.deepEqual(removed('/rows/1/note', 'x', '/rows', 0), [['/rows/0/note', 'x']]);
  assert.deepEqual(removed('/rows/12', 1, '/rows', 3), [['/rows/11', 1]]);
  assert.deepEqual(removed('/rows/0/note', 'x', '/rows', 1), [['/rows/0/note', 'x']]);
  assert.deepEqual(removed('/other/1', 'x', '/rows', 0), [['/other/1', 'x']]);
  assert.deepEqual(removed('/rows', [1, 2], '/rows', 0), []);
  assert.deepEqual(removed('', {rows: [1], n: 1}, '/rows', 0), [['/n', 1]]);
  assert.deepEqual(removed('/grid/2/3', 1, '/grid/2', 1), [['/grid/2/2', 1]]);
  assert.deepEqual(removed('/grid/2/3', 1, '/grid', 0), [['/grid/1/3', 1]]);
});
