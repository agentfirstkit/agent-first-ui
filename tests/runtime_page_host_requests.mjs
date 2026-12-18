// The page kernel over a real session WebSocket, asking a native host across
// the two ways a host connection can end. The Rust side (tests/runtime_client.rs)
// plays the host: it reconnects as the same instance before it answers the
// focus request, and starts over as a new instance after it acted on the
// request to open a link. The address arrives on stdin.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import vm from 'node:vm';
import {webcrypto} from 'node:crypto';

let input = '';
for await (const chunk of process.stdin) input += chunk;
const address = new URL(JSON.parse(input));
const source = ['widgets', 'kernel'].map(file => fs.readFileSync(new URL('../src/page_runtime/' + file + '.js', import.meta.url), 'utf8')).join('');
const context = vm.createContext({
  URLSearchParams,
  location: {pathname: address.pathname, protocol: address.protocol, host: address.host, hash: '', search: address.search},
  sessionStorage: {getItem: () => null, setItem() {}},
  WebSocket, crypto: webcrypto, AbortController, TextEncoder, TextDecoder,
  setTimeout, clearTimeout, setInterval, clearInterval,
  fetch: (path, options) => fetch(new URL(path, address), options),
  document: {visibilityState: 'visible', addEventListener() {}},
});
context.window = {};
context.window.parent = context.window;
vm.runInContext(source + '\nglobalThis.kernel = afui;', context);
const runtime = context.kernel.connect({});

async function until(check) {
  const end = Date.now() + 10000;
  while (!check()) {
    if (Date.now() >= end) throw new Error('page runtime update timed out');
    await new Promise(resolve => setTimeout(resolve, 2));
  }
}

try {
  await until(() => runtime.state === 'live'
    && runtime.hostMethods().includes('focus') && runtime.hostMethods().includes('open_external'));
  // Only the host reconnects, as the same instance: the request it held is
  // still open at both ends, and its answer reaches this page.
  const decision = await runtime.requestFocus({'inspector:item': 'resumed'});
  assert.equal(decision.accepted, true);
  // The host acts on the request and starts over before it answers: the
  // request ends here as interrupted, and the new host is never asked again,
  // so the link is not opened twice.
  await assert.rejects(runtime.openExternal('https://example.test/once'),
    error => error.code === 'ui_request_interrupted');
  process.stdout.write('done\n');
} finally {
  runtime.close();
}
