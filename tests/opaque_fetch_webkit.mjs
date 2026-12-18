/* Browser-engine regression for an opaque session's same-mount byte reads.
 * No live registry, credentials, Provider binaries or user files are used.
 * The Rust proxy tests assert the policy emitted by the listener; this checks
 * WebKit's interpretation of those connection sources under both sandboxes.
 */
import assert from 'node:assert/strict';
import {createServer} from 'node:http';

const {webkit} = await import(process.env.AFUI_TEST_PLAYWRIGHT_MODULE || 'playwright');
// Keep process initialization failures distinct from page/storage assertions.
async function bounded(phase, operation) {
  let timer;
  try {
    return await Promise.race([operation, new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error(`webkit: ${phase} exceeded 15s`)), 15000);
    })]);
  } finally { clearTimeout(timer); }
}
const mount = '/s/reviewer/';
const listenIp = process.env.AFUI_TEST_LISTEN_IP || '127.0.0.1';
const sandbox = 'allow-scripts allow-forms allow-popups allow-popups-to-escape-sandbox';
let siblingRequests = 0;
const server = createServer((request, response) => {
  response.setHeader('Cache-Control', 'no-store');
  response.setHeader('Vary', 'Origin');
  if (request.headers.origin === 'null') response.setHeader('Access-Control-Allow-Origin', 'null');
  if (request.url === '/') {
    response.setHeader('Content-Type', 'text/html');
    response.end(`<iframe sandbox="${sandbox}" src="${mount}"></iframe>`);
  } else if (request.url === mount) {
    response.setHeader('Content-Type', 'text/html');
    response.setHeader('Content-Security-Policy', [
      `default-src 'none'; script-src 'self'; connect-src http://${request.headers.host}${mount} ws://${request.headers.host}${mount}; frame-ancestors 'self'`,
      `sandbox ${sandbox}`,
    ]);
    response.end(`<script src="${mount}app.js"></script><pre id="result">pending</pre>`);
  } else if (request.url === `${mount}app.js`) {
    response.setHeader('Content-Type', 'application/javascript');
    response.end(`(async () => {
      const result = {};
      try {
        const response = await fetch('${mount}body', {cache: 'no-store'});
        result.text = await response.text();
      } catch (error) { result.error = error.message; }
      try { await fetch('/s/inspector/body'); result.siblingBlocked = false; }
      catch (_error) { result.siblingBlocked = true; }
      try { void parent.document.body; result.parentBlocked = false; }
      catch (_error) { result.parentBlocked = true; }
      document.querySelector('#result').textContent = JSON.stringify(result);
    })();`);
  } else if (request.url === `${mount}body`) {
    response.setHeader('Content-Type', 'text/plain; charset=utf-8');
    response.end('readable fixture');
  } else if (request.url === '/s/inspector/body') {
    siblingRequests += 1;
    response.end('unrelated fixture');
  } else {
    response.writeHead(404);
    response.end();
  }
});
await new Promise(resolve => server.listen(0, listenIp, resolve));
let browser;
try {
  browser = await webkit.launch({
    headless: true,
    ...(process.platform === 'darwin' && process.env.AFUI_TEST_WEBKIT_PREWARM_DYLIB
      ? {env: {...process.env, DYLD_INSERT_LIBRARIES: process.env.AFUI_TEST_WEBKIT_PREWARM_DYLIB,
          __XPC_DYLD_INSERT_LIBRARIES: process.env.AFUI_TEST_WEBKIT_PREWARM_DYLIB}} : {}),
  });
  const page = await bounded('create opaque page', browser.newPage({viewport: {width: 390, height: 844}}));
  await page.goto(`http://${listenIp}:${server.address().port}/`, {timeout: 15000});
  const result = page.frameLocator('iframe').locator('#result');
  await result.filter({hasText: 'parentBlocked'}).waitFor({timeout: 15000});
  assert.deepEqual(JSON.parse(await result.textContent()), {
    text: 'readable fixture', siblingBlocked: true, parentBlocked: true,
  });
  assert.equal(siblingRequests, 0, 'CSP blocks sibling requests before the network');
  console.log('WebKit opaque-origin file reads and mount isolation passed');
} finally {
  try {
    await bounded('close opaque browser', browser?.close());
  } finally {
    server.closeAllConnections();
    await new Promise(resolve => server.close(resolve));
  }
}
