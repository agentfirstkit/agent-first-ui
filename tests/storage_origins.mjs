/* The host gives each session its own ephemeral store. Ports isolate origins;
 * a shared cookie store deliberately demonstrates an unsupported use. */
import assert from 'node:assert/strict';
import {createServer} from 'node:http';
import {readFileSync} from 'node:fs';
import {dirname, resolve} from 'node:path';

const engines = await import(process.env.AFUI_TEST_PLAYWRIGHT_MODULE || 'playwright');
const engine = process.env.AFUI_TEST_STORAGE_ENGINE || 'webkit';
function configuredBrowser() {
  const path = process.env.AFUI_LAUNCH_FILE;
  if (!path) return undefined;
  const launch = JSON.parse(readFileSync(path, 'utf8'));
  if (!launch.config_directory_path) return undefined;
  const configPath = resolve(dirname(path), launch.config_directory_path, 'config.json');
  return JSON.parse(readFileSync(configPath, 'utf8')).browser_binary_path;
}
const servers = [];
let browser;
async function bounded(phase, operation) {
  let timer;
  try {
    return await Promise.race([operation, new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error(`${engine}: ${phase} exceeded 15s`)), 15000);
    })]);
  } finally { clearTimeout(timer); }
}
async function pageIn(context, url) {
  const page = await bounded('create page', context.newPage());
  await page.goto(url, {timeout: 15000});
  return page;
}
try {
  let urls = JSON.parse(process.env.AFUI_TEST_MOUNT_URLS || 'null');
  if (!urls) {
    urls = [];
    for (const name of ['shell', 'reviewer', 'inspector']) {
      const server = createServer((_request, response) => {
        response.setHeader('Content-Type', 'text/html');
        response.setHeader('Cache-Control', 'no-store');
        response.end(`<!doctype html><title>${name}</title><body>${name}</body>`);
      });
      await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
      servers.push(server);
      urls.push(`http://127.0.0.1:${server.address().port}/`);
    }
  }
  browser = await engines[engine].launch({
    headless: true,
    ...(engine === 'webkit' && process.platform === 'darwin' && process.env.AFUI_TEST_WEBKIT_PREWARM_DYLIB
      ? {env: {...process.env, DYLD_INSERT_LIBRARIES: process.env.AFUI_TEST_WEBKIT_PREWARM_DYLIB,
          __XPC_DYLD_INSERT_LIBRARIES: process.env.AFUI_TEST_WEBKIT_PREWARM_DYLIB}} : {}),
    ...(engine === 'chromium' ? {executablePath: configuredBrowser()} : {}),
  });
  const contexts = [];
  const pages = [];
  for (const [index, url] of urls.entries()) {
    const context = await browser.newContext({viewport: null});
    contexts.push(context);
    const page = await pageIn(context, url);
    assert.equal(await page.evaluate(index => {
      localStorage.setItem('boundary', `private-${index}`);
      document.cookie = `boundary_${index}=private-${index}; Path=/; SameSite=Strict`;
      return localStorage.getItem('boundary');
    }, index), `private-${index}`);
    pages.push(page);
  }
  let blockedReads = 0;
  let isolatedCookieReads = 0;
  for (const index of [1, 2]) {
    const page = pages[index];
    assert.equal(await page.evaluate(() => localStorage.getItem('boundary')), `private-${index}`);
    for (const target of [0, index === 1 ? 2 : 1]) {
      assert.ok(!(await page.evaluate(() => document.cookie)).includes(`boundary_${target}=`));
      isolatedCookieReads += 1;
      for (const path of ['', 'sessions', 'private/probe']) {
        const result = await bounded('cross-port fetch', page.evaluate(async url => {
          try { return {text: await (await fetch(url)).text()}; }
          catch (error) { return {error: error.name}; }
        }, new URL(path, urls[target]).href));
        assert.equal(result.error, 'TypeError', JSON.stringify(result));
        blockedReads += 1;
      }
      // Native mounts refuse framing; a denied iframe can retain the opener's
      // initial about:blank document. Test actual top-level WindowProxy reads.
      const opened = page.waitForEvent('popup', {timeout: 10000});
      await page.evaluate(url => { window.boundaryPeer = window.open(url); }, urls[target]);
      const peer = await opened;
      await peer.waitForLoadState('load', {timeout: 10000});
      const result = await page.evaluate(() => {
        const result = [];
        for (const read of [
          () => window.boundaryPeer.document.body.textContent,
          () => window.boundaryPeer.localStorage.getItem('boundary'),
          () => window.boundaryPeer.document.cookie,
        ]) {
          try { read(); result.push('readable'); }
          catch (error) { result.push(error.name); }
        }
        return result;
      });
      assert.deepEqual(result, ['SecurityError', 'SecurityError', 'SecurityError']);
      await peer.close();
      blockedReads += 3;
    }
  }
  await Promise.all(contexts.map(context => context.close()));

  const shared = await browser.newContext({viewport: null});
  const sharedPages = [];
  for (const [index, url] of urls.entries()) {
    const page = await pageIn(shared, url);
    await page.evaluate(index => {
      document.cookie = `shared_${index}=private-${index}; Path=/; SameSite=Strict`;
    }, index);
    sharedPages.push(page);
  }
  let sharedCookieReads = 0;
  for (const index of [1, 2]) {
    const cookies = await sharedPages[index].evaluate(() => document.cookie);
    for (const target of [0, index === 1 ? 2 : 1]) {
      assert.ok(cookies.includes(`shared_${target}=private-${target}`));
      sharedCookieReads += 1;
    }
  }
  await shared.close();

  // Path-without-sandbox is only a negative HTTP fixture, never production.
  const negativeServer = createServer((_request, response) => {
    response.setHeader('Content-Type', 'text/html');
    response.end('<!doctype html><body>shared shell</body>');
  });
  await new Promise(resolve => negativeServer.listen(0, '127.0.0.1', resolve));
  servers.push(negativeServer);
  const base = `http://127.0.0.1:${negativeServer.address().port}`;
  const negative = await browser.newContext({viewport: null});
  const first = await pageIn(negative, `${base}/s/reviewer/`);
  await first.evaluate(() => localStorage.setItem('path-private', 'reviewer'));
  const second = await pageIn(negative, `${base}/s/inspector/`);
  assert.equal(await second.evaluate(() => localStorage.getItem('path-private')), 'reviewer');
  assert.match(await second.evaluate(async url => (await fetch(url)).text(), `${base}/private/probe`), /shared shell/);
  await negative.close();
  console.log(JSON.stringify({engine, version: browser.version(), realMounts: !!process.env.AFUI_TEST_MOUNT_URLS,
    storageWrites: 3, independentSessionReads: 2, blockedReads, isolatedCookieReads,
    sharedCookieReads, unsandboxedPathStorageReads: 1, unsandboxedPathShellReads: 1}));
} finally {
  try {
    await bounded('close browser', browser?.close());
  } finally {
    await Promise.all(servers.map(server => new Promise(resolve => {
      server.closeAllConnections();
      server.close(resolve);
    })));
  }
}
