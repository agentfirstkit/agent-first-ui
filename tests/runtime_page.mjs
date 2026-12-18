// Exercise the actual page kernel over real session WebSockets. This is a
// transport fixture, not a browser layout or visual test. Credentials use stdin.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import vm from 'node:vm';
import {webcrypto} from 'node:crypto';

let input = '';
for await (const chunk of process.stdin) input += chunk;
const addresses = JSON.parse(input);
const source = ['widgets', 'kernel'].map(file => fs.readFileSync(new URL('../src/page_runtime/' + file + '.js', import.meta.url), 'utf8')).join('');
const contexts = [];
function page(address) {
  const base = new URL(address);
  const sockets = [];
  const storage = new Map();
  class PageSocket extends WebSocket {
    constructor(url) { super(url); sockets.push(this); }
  }
  const context = vm.createContext({
    URLSearchParams,
    location: {pathname: base.pathname, protocol: base.protocol, host: base.host, hash: '', search: base.search},
    sessionStorage: {getItem: key => storage.get(key) ?? null, setItem: (key, value) => storage.set(key, value)},
    WebSocket: PageSocket, crypto: webcrypto, AbortController, TextEncoder, TextDecoder,
    setTimeout, clearTimeout, setInterval, clearInterval,
    fetch: (path, options) => fetch(new URL(path, base), options),
    document: {visibilityState: 'visible', addEventListener() {}},
  });
  context.window = {};
  context.window.parent = context.window;
  vm.runInContext(source + '\nglobalThis.kernel = afui;', context);
  const state = {payload: null, updates: 0, focus: null, metadata: null};
  const runtime = context.kernel.connect({
    onValue(key, payload) { if (key === 'state') { state.payload = payload; state.updates += 1; } },
    onFocus(values) { state.focus = values; },
    onReady(metadata) { state.metadata = metadata; },
  });
  const result = {runtime, state, sockets};
  contexts.push(result);
  return result;
}
async function until(check) {
  const end = Date.now() + 10000;
  while (!check()) {
    if (Date.now() >= end) throw new Error('page runtime update timed out');
    await new Promise(resolve => setTimeout(resolve, 2));
  }
}
try {
  const pages = addresses.map(page);
  await until(() => pages.every(({runtime, state}) => runtime.state === 'live' && state.payload));
  assert.equal(pages.length, 3);
  for (const {sockets} of pages) {
    assert.ok(sockets[0].extensions.includes('permessage-deflate'), 'the page negotiated compression');
  }
  assert.equal(pages[0].state.payload.value, 2000);
  for (const {state} of pages) assert.equal(state.metadata.context, 'native-client-fixture');

  const call = pages[0].runtime.request({operation: 'page-one'});
  pages[0].sockets.at(-1).close();
  assert.equal(JSON.stringify(await call), JSON.stringify({done: true}));
  assert.ok(pages[0].sockets.length >= 2, 'the page reconnected the in-flight request');

  const before = pages[0].state.updates;
  await pages[0].runtime.request({operation: 'page-high-frequency'});
  await until(() => pages[0].state.payload.value === 12000);
  assert.ok(pages[0].state.updates - before < 2000, 'a burst replaces the value instead of queuing every step');

  const controller = new AbortController();
  await assert.rejects(pages[0].runtime.request({operation: 'page-cancel'}, {
    signal: controller.signal, onProgress() { controller.abort(); },
  }), error => error.code === 'ui_request_cancelled');

  const decision = await pages[0].runtime.requestFocus({'inspector:item': 'page-item'});
  assert.equal(decision.accepted, true);
  // The host of the first session declared how it opens this key, so only that
  // session's page is offered more than the ordinary opening.
  assert.equal(JSON.stringify(pages[0].runtime.focusDispositions(['inspector:item'])), JSON.stringify(['default', 'new', 'background']));
  assert.equal(JSON.stringify(pages[0].runtime.focusDispositions(['inspector:other'])), JSON.stringify(['default']));
  assert.equal(JSON.stringify(pages[1].runtime.focusDispositions(['inspector:item'])), JSON.stringify(['default']));
  assert.equal((await pages[0].runtime.requestFocus({'inspector:item': 'page-item'}, {disposition: 'new'})).accepted, true);
  assert.equal((await pages[0].runtime.requestFocus({'inspector:item': 'page-item'}, {disposition: 'background'})).accepted, true);
  assert.equal((await pages[0].runtime.requestFocus({'inspector:item': 'page-item'}, {disposition: 'teleport'})).accepted, true);
  await until(() => pages[1].state.focus?.['inspector:item'] === 'page-item');
  assert.equal(pages[2].state.focus?.['inspector:item'], undefined);

  const reference = await pages[0].runtime.request({operation: 'page-bytes'});
  const bytes = await pages[0].runtime.read(reference);
  assert.deepEqual([...bytes], [9, 8, 7]);
  pages[0].runtime.release(reference);
  await assert.rejects(async () => {
    // Released on the Provider's side a moment after the page says so.
    for (let attempt = 0; attempt < 100; attempt += 1) {
      await pages[0].runtime.read(reference);
      await new Promise(resolve => setTimeout(resolve, 20));
    }
  }, error => error.code === 'ui_bytes_not_found');
} finally {
  for (const {runtime} of contexts) runtime.close();
}
