/* The page kernel's behaviour, run in a sandbox with the browser it needs
 * standing in for the browser it does not have.
 *
 * The Rust tests beside this one check what the kernel *is* — one lexical
 * binding, no markup, the reserved routes this crate answers. What only
 * running it can check is what it *does*, and every case below is a mistake a
 * hand-written copy of one of these primitives actually made.
 */
import assert from 'node:assert/strict';
import {getEventListeners} from 'node:events';
import fs from 'node:fs';
import {randomUUID} from 'node:crypto';
import vm from 'node:vm';

/* Values that crossed out of the sandbox carry that realm's prototypes, so a
 * strict deep-equal on them compares realms rather than content. Comparing the
 * serialisation is what this file actually means every time it says "deep". */
const same = (actual, expected, ...message) =>
  assert.equal(JSON.stringify(actual), JSON.stringify(expected), ...message);

const source = ['widgets', 'kernel'].map(file => fs.readFileSync(new URL('../src/page_runtime/' + file + '.js', import.meta.url), 'utf8')).join('');

/* Enough browser for the primitive under test, and no more. A fuller fake
 * would be a second implementation of the thing being tested. */
function sandbox(overrides = {}) {
  const listeners = new Map();
  const addListener = (name, handler) => {
    if (!listeners.has(name)) listeners.set(name, new Set());
    const entry = listeners.get(name);
    if (entry instanceof Set) entry.add(handler);
    else listeners.set(name, new Set([entry, handler]));
  };
  const removeListener = (name, handler) => {
    const entry = listeners.get(name);
    if (entry instanceof Set) entry.delete(handler);
    else if (entry === handler) listeners.delete(name);
  };
  /* A history with a cursor and a `popstate` on every move, rather than three
   * counters. What the place primitive is for is exactly what a browser does
   * with the entries it pushes, and a stub that never fires the event would
   * let a primitive that pushes and never comes back pass. */
  const entries = ['/abc123/'];
  let cursor = 0;
  const applyUrl = url => {
    const cut = String(url).indexOf('#');
    context.location.hash = cut === -1 ? '' : String(url).slice(cut);
  };
  const context = {
    URLSearchParams,
    location: {
      pathname: '/abc123/',
      protocol: 'http:',
      host: 'localhost:8080',
      hash: '',
      get href() {
        return this.pathname + this.hash;
      },
    },
    history: {
      pushed: 0,
      /** Set when a back gesture had no entry of this page's left to spend. */
      leftPage: false,
      replaceState(_state, _title, url) {
        context.__replaced = url;
        entries[cursor] = url;
        applyUrl(url);
      },
      pushState(_state, _title, url) {
        entries.splice(cursor + 1);
        entries.push(url);
        cursor += 1;
        context.history.pushed += 1;
        applyUrl(url);
      },
      back() {
        if (cursor === 0) {
          context.history.leftPage = true;
          return;
        }
        cursor -= 1;
        applyUrl(entries[cursor]);
        const pop = listeners.get('popstate');
        if (pop instanceof Set) pop.forEach(f => f());
        else pop?.();
      },
      forward() {
        if (cursor + 1 >= entries.length) return;
        cursor += 1;
        applyUrl(entries[cursor]);
        const pop = listeners.get('popstate');
        if (pop instanceof Set) pop.forEach(f => f());
        else pop?.();
      },
    },
    document: {
      visibilityState: 'visible',
      activeElement: null,
      addEventListener(name, handler) {
        addListener(name, handler);
      },
      removeEventListener(name, handler) {
        removeListener(name, handler);
      },
    },
    /* A frame around the page, so a primitive that talks to one has somewhere
     * to talk to and the test can read what was said. */
    window: {
      addEventListener(name, handler) {
        addListener(name, handler);
      },
      removeEventListener(name, handler) {
        removeListener(name, handler);
      },
      parent: {
        postMessage(message) {
          context.__posted.push(message);
        },
      },
    },
    HTMLElement: class {
      constructor() {
        this.isConnected = true;
        this.focusCount = 0;
      }

      focus() {
        this.focusCount += 1;
      }
    },
    __posted: [],
    setTimeout,
    clearTimeout,
    setInterval,
    clearInterval,
    crypto: {randomUUID},
    TextEncoder,
    TextDecoder,
    AbortController,
    console,
    __fire: (name, event) => {
      const entry = listeners.get(name);
      if (entry instanceof Set) {
        for (const handler of Array.from(entry)) handler(event);
      } else if (typeof entry === 'function') {
        entry(event);
      }
    },
    ...overrides,
  };
  vm.createContext(context);
  /* The page kernel does not export its codec; the test takes it out of the
   * closure the same way the codec's own test does. */
  const marker = '  return {\n    setTheme,';
  assert.ok(source.includes(marker), 'kernel return marker moved');
  vm.runInContext(
    source.replace(marker, 'globalThis.__wire = wire;\n' + marker) + '\nglobalThis.__afui = afui;',
    context,
    {filename: 'kernel.js'},
  );
  return {afui: context.__afui, context, wire: context.__wire};
}

// ── the session root ─────────────────────────────────────────────────────
{
  const requests = [];
  let status = 204;
  const {afui} = sandbox({fetch: async (url, options) => {
    requests.push({url, options});
    return {ok: status >= 200 && status < 300, status};
  }});
  await afui.end();
  assert.equal(requests[0].url, '/abc123/__afui/end');
  assert.equal(requests[0].options.method, 'POST');
  for (status of [403, 404, 500]) {
    await assert.rejects(afui.end(), failure =>
      failure.code === 'ui_session_end_failed' && failure.status === status);
  }
}

{
  const {afui} = sandbox();
  assert.equal(afui.sessionRoot, '/abc123/');
  assert.equal(afui.url('browse'), '/abc123/browse');
  assert.equal(
    afui.url('/browse'),
    '/abc123/browse',
    'a leading slash must not escape the session root — that is the whole reason the root is derived rather than assumed',
  );
  for (const obsolete of ['request', 'json', 'socketUrl', 'channel', 'stream']) {
    assert.equal(
      afui[obsolete],
      undefined,
      `${obsolete} would let a Provider build a second UI transport beside afui.connect`,
    );
  }
}

/* A path a browser gave without a trailing slash still has to resolve inside
 * the session; a URL built on the wrong root reaches the listener root, where
 * the credential is not. */
{
  const {afui} = sandbox({
    location: {pathname: '/abc123', protocol: 'https:', host: 'lan:9', hash: '', search: '?panel=inspector'},
  });
  assert.equal(afui.sessionRoot, '/abc123/');
  assert.equal(afui.panel(), 'inspector');
}


// ── the runtime: AFUI owns values, requests, identity, and reconnect ──────
const sleep = milliseconds => new Promise(resolve => setTimeout(resolve, milliseconds));
const utf8 = new TextEncoder();
const json = value => ({encoding: 'json', data: utf8.encode(JSON.stringify(value))});
const parse = payload => JSON.parse(Buffer.from(payload.data).toString('utf8'));
const exact = buffer => buffer.buffer.slice(buffer.byteOffset, buffer.byteOffset + buffer.byteLength);

/* A socket that speaks batches: what the page sends is decoded into frames, and
 * what the test says is encoded into one binary message. */
function connectionFixture(handlers = {}, overrides = {}) {
  const sockets = [];
  class FakeSocket {
    static OPEN = 1;
    constructor(url) {
      this.url = url;
      this.readyState = 0;
      this.handlers = {};
      this.sent = [];
      this.batches = [];
      this.bufferedAmount = 0;
      sockets.push(this);
    }
    addEventListener(name, handler) {
      this.handlers[name] = handler;
    }
    send(data) {
      assert.ok(data instanceof Uint8Array || Object.prototype.toString.call(data) === '[object Uint8Array]', 'the page sends binary messages only');
      const frames = wire.decodeBatch(data);
      this.batches.push(frames);
      this.sent.push(...frames);
    }
    close() {
      this.readyState = 3;
    }
    open() {
      this.readyState = 1;
      this.handlers.open();
    }
    receive(...frames) {
      this.handlers.message({data: exact(wire.encodeBatch(frames))});
    }
    drop() {
      this.readyState = 3;
      this.handlers.close();
    }
    frames(kind) {
      return this.sent.filter(frame => frame.kind === kind);
    }
  }
  const {afui, context, wire} = sandbox({WebSocket: FakeSocket, Blob, ...overrides});
  const runtime = afui.connect(handlers);
  closers.push(() => runtime.close());
  const welcome = (body = {}) => ({kind: 'welcome', welcome: {restarted: false, remote: false, ...body}});
  const synced = () => ({kind: 'synced', synced: {}});
  const hostsFrame = (hosts = {}) => ({kind: 'hosts', hosts});
  const bringUp = (socket, body = {}, hosts = {}) => {
    socket.open();
    socket.receive(welcome(body), hostsFrame(hosts), synced());
  };
  return {runtime, sockets, bringUp, welcome, synced, hostsFrame, context, wire};
}

const closers = [];
const valueFrame = (key, version, value) => ({kind: 'value', value: {key, version, payload: json(value)}});
const clearedFrame = (key, version) => ({kind: 'value', value: {key, version, cleared: true}});
const watchedFrame = (key, version, value) => ({kind: 'value', value: {key, version, payload: json(value), watched: true}});
const watchedClearedFrame = (key, version) => ({kind: 'value', value: {key, version, cleared: true, watched: true}});
const downFrame = (sequence, body) => ({sequence, ...body});
// The request frames: one primitive whatever the method.
const providerAsk = (id, payload) => ({kind: 'request', request: {request_id: id, kind: 'provider', provider: {payload}}});
const providerAnswer = (id, payload) => ({kind: 'request_result', request_result: {request_id: id, kind: 'provider', provider: {payload}}});
const hostAnswer = (id, name, body) => ({kind: 'request_result', request_result: {request_id: id, kind: 'host', host: {kind: name, [name]: body}}});
const failedAnswer = (id, error) => ({kind: 'request_result', request_result: {request_id: id, kind: 'error', error}});
const answers = (socket, kind) => socket.frames('request_result').filter(frame => frame.request_result.kind === kind);

// case: independent-visibility
// Visibility has its own frame even when application content is a string.
{
  const {runtime, sockets, bringUp, context} = connectionFixture({content: 'inspector', caller: 'program'});
  const socket = sockets[0];
  bringUp(socket, {limits: {max_participant_value_keys: 1}});
  const {participant} = socket.frames('hello')[0].hello.viewer;
  assert.equal(parse(participant.content), 'inspector');
  assert.equal(participant.caller, 'program');
  assert.equal(socket.frames('visibility').at(-1).visibility.state, 'visible');
  assert.ok(socket.sent.findIndex(frame => frame.kind === 'visibility') <
    socket.sent.findIndex(frame => frame.kind === 'synced'));
  runtime.setValue('business', 1);
  context.document.visibilityState = 'hidden';
  context.__fire('visibilitychange');
  await sleep(60);
  assert.equal(socket.frames('visibility').at(-1).visibility.state, 'hidden');
  same(socket.frames('value').map(frame => frame.value.key), ['business']);
  assert.equal(socket.frames('participant_active').length, 0);
}

// case: the-hello-names-the-panel
// A page whose address names a panel mounts it: the panel is the viewer role's own field of the
// hello, not part of what the page says of itself.
{
  const {sockets} = connectionFixture({implements: {version: '1.0'}}, {
    location: {pathname: '/abc123/', protocol: 'http:', host: 'localhost:8080', hash: '', search: '?panel=detail'},
  });
  sockets[0].open();
  const hello = sockets[0].frames('hello')[0].hello;
  assert.equal(hello.kind, 'viewer');
  assert.equal(hello.viewer.panel, 'detail');
  same(hello.viewer.implements, {version: '1.0'});
  assert.equal(hello.viewer.participant.content, undefined);
}

// case: shared-values-before-and-after-the-sync
// The handshake, and what a value is before and after the sync completes.
{
  const states = [];
  const values = [];
  const restarts = [];
  const ready = [];
  const {runtime, sockets, welcome, synced} = connectionFixture({
    onConnectionState: ({state}) => states.push(state),
    onValue: (key, value, info) => values.push([key, value, info.version]),
    onRestart: () => restarts.push(true),
    onReady: metadata => ready.push(metadata),
  });
  runtime.watch('item-1', () => {});
  assert.equal(sockets[0].url, 'ws://localhost:8080/abc123/__afui/runtime');
  assert.equal(sockets[0].binaryType, 'arraybuffer');
  sockets[0].open();
  assert.equal(sockets[0].sent.length, 1, 'nothing but the hello goes before the welcome');
  const hello = sockets[0].sent[0];
  assert.equal(hello.kind, 'hello');
  same(hello.hello.protocol, {version: '2.0'});
  assert.ok(hello.hello.participant_id, 'the hello carries a viewer identity');
  assert.ok(hello.hello.instance_id.length >= 8);
  same(hello.hello.viewer.participant.watch, ['item-1'], 'the hello carries the watch set');
  assert.equal(hello.hello.viewer.participant.last_received, undefined, 'nothing was received yet');

  assert.equal(hello.hello.kind, 'viewer', 'a page connects in the viewer role');
  assert.equal(hello.hello.viewer.panel, undefined, 'an address that names no panel mounts the default');
  sockets[0].receive(welcome({restarted: true, metadata: {
    provider_slug: 'inspector', ui_kind_slug: 'inventory', session_id: 's1', context: 'project-one',
    declaration: {contract: 'afui.view', requires: {version: '1.0'}, default_panel: 'main', panels: [{id: 'main', title: 'Main', reads_focus: ['inspector:item']}]},
    view: {labels: {confirm_accept: 'Approve'}, assets: {logo: {ref_id: 'b1', media_type: 'image/png', size_bytes: 68, url: '__afui/bytes/b1'}}},
  }}));
  same(restarts, [true]);
  const answered = sockets[0].sent.slice(1).map(frame => frame.kind);
  same(answered, ['visibility', 'synced'], 'the viewer says it is in sync once it has said what it holds');
  assert.equal(runtime.state, 'connecting', 'not live before the sync completes');
  sockets[0].receive(valueFrame('item-1', 3, {a: 1}), valueFrame('item-2', 1, 'two'));
  same(values, [['item-1', {a: 1}, 3], ['item-2', 'two', 1]]);
  same(states, []);
  assert.equal(ready.length, 0, 'onReady waits for the end of the sync');
  sockets[0].receive(synced());
  same(states, ['live']);
  // The metadata reaches the page whole, each default the wire left out filled in.
  same(ready, [{
    provider_slug: 'inspector', ui_kind_slug: 'inventory', session_id: 's1',
    declaration: {
      contract: 'afui.view', requires: {version: '1.0', extensions: {}}, cardinality: 'multiple', default_panel: 'main',
      panels: [{id: 'main', title: 'Main', reads_focus: ['inspector:item'], requests_focus: []}], schemas: {},
    },
    view: {
      labels: {confirm_accept: 'Approve'},
      assets: {logo: {ref_id: 'b1', media_type: 'image/png', size_bytes: 68, url: '__afui/bytes/b1'}},
    },
    context: 'project-one',
  }]);

  // Only a greater version is taken, and a clear is a value of `undefined`.
  sockets[0].receive(valueFrame('item-1', 3, {a: 'old'}), valueFrame('item-1', 2, {a: 'older'}));
  assert.equal(values.length, 2);
  sockets[0].receive(valueFrame('item-1', 4, {a: 2}), clearedFrame('item-2', 2));
  same(values.slice(2), [['item-1', {a: 2}, 4], ['item-2', undefined, 2]]);

  // A reconnect to the same instance: what the sync does not repeat is cleared.
  sockets[0].drop();
  await sleep(150);
  assert.equal(sockets.length, 2);
  sockets[1].open();
  same(sockets[1].sent[0].hello.viewer.participant.watch, ['item-1']);
  assert.equal(sockets[1].sent[0].hello.participant_id, hello.hello.participant_id, 'the viewer outlives a connection');
  assert.equal(sockets[1].sent[0].hello.instance_id, hello.hello.instance_id, 'the instance outlives a connection');
  sockets[1].receive(welcome());
  sockets[1].receive(valueFrame('item-9', 1, 'new'));
  assert.equal(values.at(-1)[0], 'item-9');
  sockets[1].receive(synced());
  same(values.at(-1), ['item-1', undefined, 4], 'a held key the sync did not mention is cleared');
}

// case: a-reload-is-a-new-instance
// A reload is a new `connect`, and a new instance.
{
  const first = connectionFixture();
  const second = connectionFixture();
  first.sockets[0].open();
  second.sockets[0].open();
  assert.notEqual(first.sockets[0].sent[0].hello.instance_id, second.sockets[0].sent[0].hello.instance_id);
  assert.equal(first.sockets[0].url.includes(first.sockets[0].sent[0].hello.instance_id), false, 'the instance is never in the address');
}

// case: the-hello-carries-the-viewer
// The hello carries what the page told the Provider about itself and the window key.
{
  const {sockets} = connectionFixture({content: {kind: 'inspector'}}, {navigator: {language: 'en-GB'}});
  sockets[0].open();
  same(parse(sockets[0].sent[0].hello.viewer.participant.content), {kind: 'inspector'});
  // The viewer role says the locale the page shows the person in, which its renderer formats in too.
  assert.equal(sockets[0].sent[0].hello.viewer.locale, 'en-GB');
}

// case: the-ordered-path
// The ordered path: numbering, acknowledgement, replay, duplicates.
{
  const messages = [];
  const restarts = [];
  const {runtime, sockets, bringUp, welcome, synced} = connectionFixture({
    onMessage: message => messages.push(message),
    onRestart: () => restarts.push(true),
  });
  bringUp(sockets[0]);
  runtime.sendMessage({n: 1});
  runtime.sendMessage({n: 2});
  runtime.sendMessage({n: 3});
  same(sockets[0].frames('message').map(frame => frame.sequence), [1, 2, 3]);
  same(parse(sockets[0].frames('message')[1].message.payload), {n: 2});
  sockets[0].receive({kind: 'ack', ack: {sequence: 2}});

  sockets[0].receive(downFrame(1, {kind: 'message', message: {payload: json('a')}}));
  sockets[0].receive(downFrame(1, {kind: 'message', message: {payload: json('a again')}}));
  sockets[0].receive(downFrame(2, {kind: 'message', message: {payload: json('b')}}));
  same(messages, ['a', 'b'], 'a frame at or below the last received sequence is dropped');
  await sleep(80);
  const acks = sockets[0].frames('ack');
  assert.equal(acks.at(-1).ack.sequence, 2, 'one cumulative acknowledgement, within fifty milliseconds');
  assert.equal(acks.length, 1);

  // The acknowledgement rides along with whatever is sent next.
  sockets[0].receive(downFrame(3, {kind: 'message', message: {payload: json('c')}}));
  runtime.sendMessage({n: 4});
  const last = sockets[0].batches.at(-1);
  same(last.map(frame => frame.kind), ['ack', 'message']);
  assert.equal(last[0].ack.sequence, 3);

  sockets[0].receive(downFrame(4, {kind: 'restart', restart: {}}));
  same(restarts, [true]);

  // After a reconnect the runtime says how far it got; the rest is replayed.
  sockets[0].drop();
  await sleep(150);
  sockets[1].open();
  assert.equal(sockets[1].sent[0].hello.viewer.participant.last_received, 4);
  sockets[1].receive(welcome({last_received: 3}), synced());
  same(sockets[1].frames('message').map(frame => frame.sequence), [4], 'only what the runtime lacks is sent again');
  same(parse(sockets[1].frames('message')[0].message.payload), {n: 4});
}

// A full backlog refuses messages and new requests; answers still go.
{
  const {runtime, sockets, bringUp} = connectionFixture({
    onRequest: payload => payload,
  });
  bringUp(sockets[0], {limits: {max_ordered_backlog: 2}});
  runtime.sendMessage(1);
  runtime.sendMessage(2);
  assert.throws(() => runtime.sendMessage(3), error => error.code === 'ui_backlog_full' && error.retryable === true);
  await assert.rejects(runtime.request({ask: 1}), error => error.code === 'ui_backlog_full' && error.retryable === true);
  sockets[0].receive(downFrame(1, providerAsk('p1', json({echo: 1}))));
  await sleep(10);
  assert.equal(answers(sockets[0], 'provider').length, 1, 'an answer is never refused for a full backlog');
  sockets[0].receive({kind: 'ack', ack: {sequence: 2}});
  runtime.sendMessage(4);
  assert.equal(sockets[0].frames('message').length, 3);
}

// A frame rejection is diagnostic. The ordered error result settles the
// request once, even when delivered by a resumed connection.
{
  const rejected = [];
  const states = [];
  const {runtime, sockets, bringUp} = connectionFixture({
    onRejected: body => rejected.push(body),
    onConnectionState: ({state}) => states.push(state),
  });
  bringUp(sockets[0]);
  runtime.sendMessage('x');
  let settlements = 0;
  const failed = runtime.request({ask: 1}).catch(error => {
    settlements++;
    return error;
  });
  const open = sockets[0].frames('request')[0];
  sockets[0].receive({kind: 'rejected', rejected: {error: {code: 'ui_backlog_full', message: 'full', retryable: true}, sequence: 1}});
  same(rejected.map(error => [error.code, error.message, error.retryable, error.class]), [['ui_backlog_full', 'full', true, 'internal']]);
  sockets[0].receive({kind: 'rejected', rejected: {
    error: {code: 'ui_protocol_invalid', message: 'duplicate'}, sequence: open.sequence,
  }});
  await sleep(0);
  assert.equal(settlements, 0, 'frame rejections leave the request pending');
  assert.equal(runtime.state, 'live');
  same(states, ['live']);
  sockets[0].receive({kind: 'ack', ack: {sequence: open.sequence}});
  sockets[0].drop();
  await sleep(150);
  bringUp(sockets[1], {last_received: open.sequence});
  assert.equal(sockets[1].frames('message').length, 0, 'a refused frame is not replayed');
  assert.equal(sockets[1].frames('request').length, 0);
  const result = downFrame(1, {
    kind: 'request_result', request_result: {
      request_id: open.request.request_id, kind: 'error',
      error: {code: 'ui_requests_full', message: 'too many', retryable: true, class: 'unavailable'},
    },
  });
  sockets[1].receive(result, result);
  const error = await failed;
  same([error.code, error.retryable, error.class], ['ui_requests_full', true, 'unavailable']);
  assert.equal(settlements, 1);
}

// Watching before asking: the watch is on the wire ahead of the request.
{
  const {runtime, sockets, bringUp} = connectionFixture();
  bringUp(sockets[0]);
  runtime.watch('item-1', () => {});
  const answer = runtime.request({ask: 'x'});
  const kinds = sockets[0].sent.slice(3).map(frame => frame.kind);
  same(kinds, ['watch', 'request']);
  const requestId = sockets[0].frames('request')[0].request.request_id;
  sockets[0].receive(downFrame(1, providerAnswer(requestId, json({ok: true}))));
  same(await answer, {ok: true});
}

// case: requests-from-the-page
// Requests from the page: progress, failure, cancellation, and the wire form.
{
  const progress = [];
  const {runtime, sockets, bringUp} = connectionFixture();
  bringUp(sockets[0]);
  const controller = new AbortController();
  const result = runtime.request({type: 'inspect', value: 3}, {onProgress: value => progress.push(value), signal: controller.signal});
  const open = sockets[0].frames('request')[0].request;
  assert.equal(open.request_id, 'r1');
  assert.equal(open.kind, 'provider');
  same(parse(open.provider.payload), {type: 'inspect', value: 3});
  assert.equal(open.provider.payload.encoding, 'json');
  sockets[0].receive(downFrame(1, {kind: 'request_progress', request_progress: {request_id: 'r1', payload: json({phase: 'working'})}}));
  same(progress, [{phase: 'working'}]);
  controller.abort();
  await assert.rejects(result, error => error.code === 'ui_request_cancelled');
  assert.equal(sockets[0].frames('request_cancel')[0].request_cancel.request_id, 'r1');

  const shared = new AbortController().signal;
  const refused = runtime.request({type: 'nope'}, {signal: shared});
  sockets[0].receive(downFrame(2, failedAnswer('r2', {
    code: 'ui_custom', message: 'no', hint: 'try later', retryable: true,
    class: 'conflict', details: json({holder: 'console'}), retry_after_ms: 1500,
  })));
  // Every field of the one error shape reaches the page.
  await assert.rejects(refused, error => error.code === 'ui_custom' && error.message === 'no'
    && error.hint === 'try later' && error.retryable === true && error.class === 'conflict'
    && error.details.holder === 'console' && error.retry_after_ms === 1500);

  // Binary goes as binary and comes back as bytes.
  assert.equal(getEventListeners(shared, 'abort').length, 0);
  const bytes = runtime.request(new Uint8Array([1, 2, 3]), {signal: shared});
  const binary = sockets[0].frames('request').at(-1).request;
  assert.equal(binary.provider.payload.encoding, 'binary');
  sockets[0].receive(downFrame(3, providerAnswer(binary.request_id, {encoding: 'binary', data: new Uint8Array([9, 8])})));
  same(Array.from(await bytes), [9, 8]);
  assert.equal(getEventListeners(shared, 'abort').length, 0);

  const cyclic = {};
  cyclic.self = cyclic;
  await assert.rejects(runtime.request(cyclic), error => error.code === 'ui_action_encode_failed');
  const before = sockets[0].sent.length;
  // Over `max_frame_bytes` is refused; over `max_message_bytes` alone goes in pieces (below).
  for (const text of ['x'.repeat(16 * 1024 * 1024), '字'.repeat(6 * 1024 * 1024)]) {
    await assert.rejects(runtime.request({text}), error => error.code === 'ui_frame_too_large' && error.class === 'too_large');
  }
  assert.equal(sockets[0].sent.length, before, 'an oversized payload never reaches the socket');
  const already = new AbortController();
  already.abort();
  await assert.rejects(runtime.request({x: 1}, {signal: already.signal}), error => error.code === 'ui_request_cancelled');
  assert.equal(sockets[0].sent.length, before);
  const pending = runtime.request({x: 1}, {signal: shared});
  runtime.close();
  await assert.rejects(pending, error => error.code === 'ui_runtime_closed');
  assert.equal(getEventListeners(shared, 'abort').length, 0);
  await assert.rejects(runtime.request({x: 1}), error => error.code === 'ui_runtime_closed');
}

// case: a-pending-request-is-replayed
// A request still pending when the wire drops is replayed and answered after:
// the same instance came back, so the runtime kept it open too. A request to a
// host is the same request.
{
  const {runtime, sockets, bringUp, welcome, synced} = connectionFixture();
  bringUp(sockets[0], {}, {offers: [{focus: {}}]});
  const signal = new AbortController().signal;
  const result = runtime.request({slow: true}, {signal});
  const focused = runtime.requestFocus({'inspector:item': 'a'});
  sockets[0].drop();
  assert.equal(getEventListeners(signal, 'abort').length, 1);
  await sleep(150);
  sockets[1].open();
  sockets[1].receive(welcome({last_received: 0}), {kind: 'hosts', hosts: {offers: [{focus: {}}]}}, synced());
  same(sockets[1].frames('request').map(frame => [frame.request.request_id, frame.request.kind]), [['r1', 'provider'], ['r2', 'host']]);
  sockets[1].receive(downFrame(1, providerAnswer('r1', json('late'))));
  sockets[1].receive(downFrame(2, hostAnswer('r2', 'focus', {accepted: true})));
  assert.equal(await result, 'late');
  same(await focused, {accepted: true});
  assert.equal(getEventListeners(signal, 'abort').length, 0);
}

// case: a-restarted-runtime-interrupts-every-request
// The runtime lost this instance (it restarted): every request open here ends
// with ui_request_interrupted, none is sent again, and a request the Provider
// opened before is forgotten, so nothing is asked or done twice.
{
  let released = null;
  const {runtime, sockets, bringUp, welcome, synced} = connectionFixture({
    onRequest: (_payload, {signal}) => new Promise(resolve => {
      released = resolve;
      signal.addEventListener('abort', () => resolve('aborted'));
    }),
  });
  bringUp(sockets[0], {}, {offers: [{open_external: {}}]});
  sockets[0].receive(downFrame(1, providerAsk('p1', json({hold: true}))));
  await sleep(5);
  const asked = runtime.request({ask: 1});
  const opened = runtime.openExternal('https://example.test/once');
  assert.equal(sockets[0].frames('request')[1].request.host.open_external.url, 'https://example.test/once');
  sockets[0].receive({kind: 'ack', ack: {sequence: 1}});
  sockets[0].drop();
  await sleep(150);
  sockets[1].open();
  assert.equal(sockets[1].sent[0].hello.viewer.participant.last_received, 1);
  sockets[1].receive(welcome({restarted: true}), {kind: 'hosts', hosts: {offers: [{open_external: {}}]}}, synced());
  await assert.rejects(asked, error => error.code === 'ui_request_interrupted');
  await assert.rejects(opened, error => error.code === 'ui_request_interrupted');
  assert.equal(sockets[1].frames('request').length, 0, 'nothing is asked again');
  assert.equal(sockets[1].frames('request_result').length, 0, 'the forgotten request is not answered');
  released('late');
  await sleep(5);
  assert.equal(sockets[1].frames('request_result').length, 0);
  // The runtime numbers its frames from the start again.
  sockets[1].receive(downFrame(1, providerAsk('p1', json({again: true}))));
  await sleep(5);
  released('fresh');
  await sleep(5);
  same(answers(sockets[1], 'provider').map(frame => frame.request_result.request_id), ['p1']);
}

// case: payloads-in-pieces
// A payload over one WebSocket message travels in pieces both ways, on consecutive sequences, each
// piece its own message; it arrives whole, a resumption replays from the first piece the runtime did not
// acknowledge, and the backlog counts the frame once.
{
  const messages = [];
  const {runtime, sockets, bringUp, welcome, synced, wire} = connectionFixture({onMessage: message => messages.push(message)});
  bringUp(sockets[0]);
  const big = 'y'.repeat(2.5 * 1024 * 1024);
  runtime.sendMessage({big});
  const pieces = sockets[0].sent.filter(frame => frame.sequence > 0);
  same(pieces.map(frame => frame.kind), ['piece', 'piece', 'piece']);
  same(pieces.map(frame => frame.sequence), [1, 2, 3]);
  assert.ok(pieces[0].piece.total_bytes > big.length);
  assert.equal(pieces[2].piece.total_bytes, undefined, 'only the first piece announces a total');
  for (const batch of sockets[0].batches) assert.ok(wire.encodeBatch(batch).length <= 1024 * 1024, 'each piece fits one message');
  const joined = Buffer.concat(pieces.map(frame => frame.piece.data));
  assert.equal(pieces[0].piece.total_bytes, joined.length);
  const [whole] = wire.decodeBatch(joined);
  same(parse(whole.message.payload), {big});
  // The runtime received the first piece only; the same instance comes back and the rest is replayed.
  sockets[0].drop();
  await sleep(150);
  sockets[1].open();
  sockets[1].receive(welcome({last_received: 1}), synced());
  same(sockets[1].frames('piece').map(frame => frame.sequence), [2, 3]);
  same(sockets[1].frames('message'), []);

  // Downlink: pieces put back together, a resumption keeping what had arrived.
  const data = wire.encodeBatch([{kind: 'message', message: {payload: json({rows: 'z'.repeat(3000)})}}]);
  const piece = (sequence, start, end) => downFrame(sequence, {
    kind: 'piece',
    piece: {total_bytes: start === 0 ? data.length : 0, data: data.subarray(start, end)},
  });
  sockets[1].receive(piece(1, 0, 1000), piece(2, 1000, 2000));
  same(messages, [], 'nothing is delivered before the frame is whole');
  sockets[1].drop();
  await sleep(250);
  sockets[2].open();
  assert.equal(sockets[2].sent[0].hello.viewer.participant.last_received, 2);
  sockets[2].receive(welcome({last_received: 3}), synced());
  sockets[2].receive(piece(3, 2000), piece(3, 2000));
  same(messages, [{rows: 'z'.repeat(3000)}]);
  // A new ordered frame drops the incomplete batch and its tail is ignored.
  sockets[2].receive(piece(4, 0, 10));
  sockets[2].receive(downFrame(5, {kind: 'restart', restart: {}}));
  sockets[2].receive(piece(6, 10));
  assert.equal(messages.length, 1);
}

// Results with an error's structured details cross the same piece path as success.
{
  const details = {text: 'q'.repeat(1024 * 1024 + 32)};
  const {runtime, sockets, bringUp, wire} = connectionFixture({
    onRequest: () => { throw {code: 'inspector_refused', message: 'declined', details}; },
  });
  bringUp(sockets[0]);
  sockets[0].receive(downFrame(1, providerAsk('p1', json(null))));
  await sleep(10);
  const pieces = sockets[0].frames('piece');
  assert.ok(pieces.length > 1);
  for (const batch of sockets[0].batches) assert.ok(wire.encodeBatch(batch).length <= 1024 * 1024);
  const [result] = wire.decodeBatch(Buffer.concat(pieces.map(frame => frame.piece.data)));
  same(parse(result.request_result.error.details), details);

  const pending = runtime.request('failure');
  const id = sockets[0].frames('request').at(-1).request.request_id;
  const data = wire.encodeBatch([{
    kind: 'request_result',
    request_result: {request_id: id, kind: 'error', error: {
      code: 'inspector_refused', message: 'declined', details: json(details),
    }},
  }]);
  sockets[0].receive(
    downFrame(2, {kind: 'piece', piece: {total_bytes: data.length, data: data.subarray(0, 512 * 1024)}}),
    downFrame(3, {kind: 'piece', piece: {data: data.subarray(512 * 1024)}}),
  );
  await assert.rejects(pending, error => error.code === 'inspector_refused' && JSON.stringify(error.details) === JSON.stringify(details));
}

// case: messages-from-the-page
// Messages from the page.
{
  const {runtime, sockets, bringUp} = connectionFixture();
  runtime.sendMessage('queued');
  bringUp(sockets[0]);
  same(sockets[0].frames('message').map(frame => parse(frame.message.payload)), ['queued'], 'a message made before the connection goes out in order after it');
  assert.throws(() => runtime.sendMessage(() => {}), error => error.code === 'ui_action_encode_failed');
  runtime.close();
  assert.throws(() => runtime.sendMessage('late'), error => error.code === 'ui_runtime_closed');
}

// case: requests-from-the-provider
// Requests from the Provider: answered once, never run twice, cancellable.
{
  const calls = [];
  let release;
  const {sockets, bringUp} = connectionFixture({
    onRequest(payload, {request_id: requestId, signal, progress}) {
      calls.push({payload, requestId});
      if (payload.fail) {
        const failure = new Error('refused');
        failure.code = 'ui_custom_refusal';
        return Promise.reject(failure);
      }
      if (payload.hold) {
        return new Promise(resolve => {
          signal.addEventListener('abort', () => resolve('too late'));
          release = resolve;
        });
      }
      if (payload.steps) progress({step: 1});
      return Promise.resolve({echo: payload.ask});
    },
  });
  bringUp(sockets[0]);
  const request = (sequence, id, payload) =>
    sockets[0].receive(downFrame(sequence, providerAsk(id, json(payload))));

  request(1, 'p1', {ask: 'name'});
  await sleep(5);
  const done = answers(sockets[0], 'provider');
  same(done.map(frame => [frame.request_result.request_id, parse(frame.request_result.provider.payload)]), [['p1', {echo: 'name'}]]);
  assert.ok(done[0].sequence > 0, 'an answer is on the ordered path');

  request(2, 'p2', {fail: true});
  await sleep(5);
  const refusal = answers(sockets[0], 'error')[0].request_result;
  assert.equal(refusal.request_id, 'p2');
  assert.equal(refusal.error.code, 'ui_custom_refusal');

  request(3, 'p1', {ask: 'name'});
  await sleep(5);
  assert.equal(calls.length, 2, 'a request already answered does not run the handler again');
  assert.equal(answers(sockets[0], 'provider').length, 2, 'but the earlier answer goes again');

  request(4, 'p3', {steps: true});
  await sleep(5);
  assert.equal(sockets[0].frames('request_progress').length, 1);
  same(parse(sockets[0].frames('request_progress')[0].request_progress.payload), {step: 1});

  request(5, 'p4', {hold: true});
  sockets[0].receive(downFrame(6, {kind: 'request_cancel', request_cancel: {request_id: 'p4'}}));
  await sleep(5);
  assert.equal(sockets[0].frames('request_result').some(frame => frame.request_result.request_id === 'p4'), false, 'a cancelled request is not answered');
}
{
  const {sockets, bringUp} = connectionFixture();
  bringUp(sockets[0]);
  sockets[0].receive(downFrame(1, providerAsk('p9', json({}))));
  await sleep(5);
  assert.equal(answers(sockets[0], 'error')[0].request_result.error.code, 'ui_request_unhandled', 'a page with no handler says so');
}

// Keepalive: a ping when idle, a new connection when the runtime goes quiet.
{
  const {sockets, bringUp} = connectionFixture();
  bringUp(sockets[0], {limits: {keepalive_interval_ms: 20, keepalive_timeout_ms: 120}});
  await sleep(60);
  assert.ok(sockets[0].frames('ping').length >= 1, 'an idle page pings');
  sockets[0].receive({kind: 'pong', pong: {}});
  sockets[0].receive({kind: 'ping', ping: {}});
  assert.equal(sockets[0].frames('pong').length, 1, 'a ping is answered');
  await sleep(300);
  assert.equal(sockets.length >= 2, true, 'a runtime that went quiet is reconnected');
}

// case: focus
// Focus.
{
  const callbacks = [];
  const {runtime, sockets, welcome, synced, hostsFrame} = connectionFixture({
    onReady: () => callbacks.push(['ready']),
    onFocus: values => callbacks.push(['focus', values]),
  });
  sockets[0].open();
  sockets[0].receive(welcome(), {kind: 'focus', focus: {values: {'inspector:item': json('1')}}});
  same(callbacks, [], 'focus waits for synchronization');
  sockets[0].receive(hostsFrame(), synced());
  same(callbacks, [['ready'], ['focus', {'inspector:item': '1'}]]);
  sockets[0].receive({kind: 'focus', focus: {}});
  same(callbacks.at(-1), ['focus', {}]);
  const signal = new AbortController().signal;
  const accepted = runtime.requestFocus({'inspector:item': 'next'}, {panel: 'console', signal});
  const ask = sockets[0].frames('request')[0];
  assert.ok(ask.sequence > 0, 'a focus request is on the ordered path');
  assert.equal(ask.request.kind, 'host');
  assert.equal(ask.request.host.kind, 'focus');
  const focusBody = ask.request.host.focus;
  assert.equal(focusBody.panel, 'console');
  same(Object.fromEntries(Object.entries(focusBody.values).map(([key, value]) => [key, parse(value)])), {'inspector:item': 'next'});
  sockets[0].receive(downFrame(1, hostAnswer(ask.request.request_id, 'focus', {accepted: true})));
  same(await accepted, {accepted: true});
  assert.equal(getEventListeners(signal, 'abort').length, 0);
  // No host answers focus: the runtime says so, in the one error shape.
  const unsupported = runtime.requestFocus({}, {signal});
  const second = sockets[0].frames('request').at(-1).request.request_id;
  sockets[0].receive(downFrame(2, failedAnswer(second, {code: 'ui_request_unsupported', message: 'no host answers focus', class: 'unsupported'})));
  await assert.rejects(unsupported, error => error.code === 'ui_request_unsupported' && error.class === 'unsupported');
  assert.equal(getEventListeners(signal, 'abort').length, 0);
  const controller = new AbortController();
  const cancelled = runtime.requestFocus({}, {signal: controller.signal});
  const third = sockets[0].frames('request').at(-1).request.request_id;
  controller.abort();
  await assert.rejects(cancelled, error => error.code === 'ui_request_cancelled');
  same(sockets[0].frames('request_cancel').map(frame => frame.request_cancel.request_id), [third]);
}

// case: focus-dispositions
// How a focus request asks to be opened, and what the hosts declared.
{
  const {runtime, sockets, bringUp} = connectionFixture();
  bringUp(sockets[0], {}, {offers: [{focus: {dispositions: {
    'inspector:item': {dispositions: ['new', 'background']},
    'inspector:other': {dispositions: ['new']},
    'inspector:odd': {},
  }}}]});
  same(runtime.hostMethods(), ['focus']);
  same(runtime.focusDispositions(['inspector:item']), ['default', 'new', 'background']);
  same(runtime.focusDispositions(['inspector:item', 'inspector:other']), ['default', 'new'], 'several keys offer the intersection');
  same(runtime.focusDispositions(['inspector:item', 'inspector:none']), ['default'], 'an undeclared key has only default');
  same(runtime.focusDispositions(['inspector:odd']), ['default'], 'a key declared with nothing beyond default offers default');
  same(runtime.focusDispositions([]), ['default']);
  sockets[0].receive({kind: 'hosts', hosts: {offers: [{focus: {dispositions: {'inspector:other': {dispositions: ['background']}}}}, {open_external: {}}]}});
  same(runtime.hostMethods(), ['focus', 'open_external']);
  same(runtime.focusDispositions(['inspector:item']), ['default'], 'a later announcement replaces the declaration');
  same(runtime.focusDispositions(['inspector:other']), ['default', 'background']);
  const background = {dispositions: ['background']};
  const offerA = {focus: {dispositions: {'inspector:item': background}}};
  const offerB = {focus: {dispositions: {'inspector:other': background}}};
  sockets[0].receive({kind: 'hosts', hosts: {offers: [offerA, offerB]}});
  same(runtime.focusDispositions(['inspector:other']), ['default', 'background']);
  same(runtime.focusDispositions(['inspector:item', 'inspector:other']), ['default']);
  const offerC = {focus: {dispositions: {'inspector:item': background, 'inspector:other': background}}};
  sockets[0].receive({kind: 'hosts', hosts: {offers: [offerA, offerB, offerC]}});
  same(runtime.focusDispositions(['inspector:item', 'inspector:other']), ['default', 'background']);
  const sent = [];
  let sequence = 0;
  for (const disposition of [undefined, 'default', 'new', 'background', 'teleport']) {
    const asked = runtime.requestFocus({}, {disposition});
    const ask = sockets[0].frames('request').at(-1).request;
    sent.push(ask.host.focus.disposition || '');
    sequence += 1;
    sockets[0].receive(downFrame(sequence, hostAnswer(ask.request_id, 'focus', {accepted: true})));
    await asked;
  }
  same(sent, ['', '', 'new', 'background', ''], 'only a known non-default disposition goes on the wire');
}

// Reconnecting replaces the retained list even when no hosts remain.
{
  const {runtime, sockets, bringUp, welcome, hostsFrame, synced} = connectionFixture();
  bringUp(sockets[0], {}, {offers: [{focus: {}}, {open_external: {}}]});
  same(runtime.hostMethods(), ['focus', 'open_external']);
  sockets[0].drop();
  await sleep(150);
  sockets[1].open();
  sockets[1].receive(welcome(), hostsFrame(), synced());
  same(runtime.hostMethods(), []);
}

// case: open-external
// Opening a link outside the page: in the page's own browser when no host
// answers open_external, else through the host, with the same lifecycle as
// every request (cancel included).
{
  const {runtime, context, sockets, bringUp} = connectionFixture();
  bringUp(sockets[0], {remote: true});
  const browserRequests = [];
  context.window.open = (...args) => { browserRequests.push(args); return null; };
  same(await runtime.openExternal('https://example.test/'), {opened: true, via: 'browser'});
  same(browserRequests, [['https://example.test/', '_blank', 'noopener,noreferrer']]);
  context.window.open = () => { throw new Error('private-browser-detail'); };
  await assert.rejects(runtime.openExternal('https://example.test/'), failure =>
    failure.code === 'ui_open_external_failed' && !failure.message.includes('private-browser-detail'));
  await assert.rejects(runtime.openExternal('ftp://example.test/'), error => error.code === 'ui_open_external_url_invalid');
  assert.equal(sockets[0].frames('request').length, 0);
}
{
  const {runtime, sockets, bringUp} = connectionFixture();
  bringUp(sockets[0], {}, {offers: [{open_external: {}}]});
  const opened = runtime.openExternal('https://example.test/a');
  const frame = sockets[0].frames('request')[0].request;
  assert.equal(frame.host.open_external.url, 'https://example.test/a');
  sockets[0].receive(downFrame(1, hostAnswer(frame.request_id, 'open_external', {})));
  same(await opened, {opened: true, via: 'host'});
  const refused = runtime.openExternal('https://example.test/b');
  const second = sockets[0].frames('request')[1].request;
  sockets[0].receive(downFrame(2, failedAnswer(second.request_id, {code: 'ui_open_external_failed', message: 'no browser'})));
  await assert.rejects(refused, error => error.code === 'ui_open_external_failed' && error.message === 'no browser');
  const controller = new AbortController();
  const withdrawn = runtime.openExternal('https://example.test/c', {signal: controller.signal});
  const third = sockets[0].frames('request')[2].request;
  controller.abort();
  await assert.rejects(withdrawn, error => error.code === 'ui_request_cancelled');
  same(sockets[0].frames('request_cancel').map(cancel => cancel.request_cancel.request_id), [third.request_id]);
  const generic = runtime.requestHost('open_external', {url: 'https://example.test/d'});
  const fourth = sockets[0].frames('request')[3].request;
  sockets[0].receive(downFrame(3, hostAnswer(fourth.request_id, 'open_external', {})));
  same(await generic, {});
}

// case: human-input
// Human input is reported at most once in ten seconds, only when trusted and live.
{
  const {context, sockets, bringUp} = connectionFixture();
  bringUp(sockets[0]);
  context.__fire('keydown', {isTrusted: false});
  assert.equal(sockets[0].frames('participant_active').length, 0);
  context.__fire('keydown', {isTrusted: true});
  assert.equal(sockets[0].frames('participant_active').length, 1);
  context.__fire('pointerdown', {isTrusted: true});
  assert.equal(sockets[0].frames('participant_active').length, 1, 'a second input within ten seconds is throttled');
}

// Cancellation responds while the bytes socket is still connecting.
{
  const {runtime, sockets, bringUp} = connectionFixture();
  bringUp(sockets[0]);
  const controller = new AbortController();
  const read = runtime.read({ref_id: 'b0123'}, {signal: controller.signal});
  assert.equal(sockets.length, 2);
  controller.abort();
  const result = await Promise.race([
    read.then(() => 'resolved', error => error.code),
    sleep(50).then(() => 'pending'),
  ]);
  assert.equal(result, 'ui_request_cancelled');
  sockets[1].open();
  await sleep(0);
  assert.equal(sockets[1].frames('bytes_read').length, 0);
  assert.equal(sockets[1].frames('bytes_read_cancel').length, 0);

  const active = new AbortController();
  const sent = runtime.read({ref_id: 'b0123'}, {signal: active.signal});
  await sleep(0);
  const {read_id} = sockets[1].frames('bytes_read')[0].bytes_read;
  active.abort();
  await assert.rejects(sent, error => error.code === 'ui_request_cancelled');
  assert.equal(sockets[1].frames('bytes_read_cancel')[0].bytes_read_cancel.read_id, read_id);
}

// Closing the runtime also closes a bytes socket that has yet to open.
{
  const {runtime, sockets, bringUp} = connectionFixture();
  bringUp(sockets[0]);
  const read = runtime.read({ref_id: 'b0123'});
  const rejected = assert.rejects(read, error => error.code === 'ui_runtime_closed');
  runtime.close();
  assert.equal(sockets[1].readyState, 3);
  sockets[1].drop();
  await rejected;
}

// case: bytes
// Bytes: addresses, reads, offers, and the connection they ride.
{
  const {runtime, sockets, bringUp} = connectionFixture();
  bringUp(sockets[0]);
  const reference = {ref_id: 'b0123', media_type: 'image/png', size_bytes: 4, url: '__afui/bytes/b0123'};
  assert.equal(runtime.bytesUrl(reference), '/abc123/__afui/bytes/b0123');
  assert.throws(() => runtime.bytesUrl({url: '../outside'}), error => error.code === 'ui_bytes_reference_invalid');
  assert.throws(() => runtime.bytesUrl({ref_id: 'b0123'}), error => error.code === 'ui_bytes_reference_invalid');

  const whole = runtime.read(reference);
  await sleep(5);
  assert.equal(sockets.length, 2, 'a read opens the bytes connection');
  assert.equal(sockets[1].url, 'ws://localhost:8080/abc123/__afui/runtime/bytes');
  sockets[1].open();
  await sleep(5);
  const bytesHello = sockets[1].sent[0].hello;
  assert.equal(bytesHello.instance_id, sockets[0].sent[0].hello.instance_id, 'the bytes connection names the same instance');
  assert.equal(bytesHello.participant_id, sockets[0].sent[0].hello.participant_id);
  assert.equal(bytesHello.kind, 'bytes', 'a bytes connection says so in its hello');
  const first = sockets[1].frames('bytes_read')[0].bytes_read;
  assert.equal(first.ref_id, 'b0123');
  assert.equal(first.offset, undefined);
  sockets[1].receive({kind: 'bytes_chunk', bytes_chunk: {read_id: first.read_id, data: new Uint8Array([1, 2]), end: false}});
  await sleep(5);
  const next = sockets[1].frames('bytes_read')[1].bytes_read;
  assert.equal(next.offset, 2, 'the next read starts where the last ended');
  sockets[1].receive({kind: 'bytes_chunk', bytes_chunk: {read_id: next.read_id, data: new Uint8Array([3, 4]), end: true}});
  same(Array.from(await whole), [1, 2, 3, 4]);

  for (const end of [true, false]) {
    const read = runtime.read(reference);
    await sleep(5);
    if (!end) {
      const {read_id} = sockets[1].frames('bytes_read').at(-1).bytes_read;
      sockets[1].receive({kind: 'bytes_chunk', bytes_chunk: {read_id, data: new Uint8Array([1]), end: false}});
      await sleep(5);
    }
    const {read_id} = sockets[1].frames('bytes_read').at(-1).bytes_read;
    sockets[1].receive({kind: 'bytes_chunk', bytes_chunk: {read_id, end}});
    if (end) same(Array.from(await read), []);
    else await assert.rejects(read, error => error.code === 'ui_bytes_source_gone');
  }

  const rangeController = new AbortController();
  const range = runtime.readRange(reference, 1, 2, {signal: rangeController.signal});
  await sleep(5);
  const ranged = sockets[1].frames('bytes_read').at(-1).bytes_read;
  assert.equal(ranged.offset, 1);
  assert.equal(ranged.max_len, 2);
  sockets[1].receive({kind: 'bytes_chunk', bytes_chunk: {read_id: ranged.read_id, data: new Uint8Array([2, 3]), end: false}});
  same(Array.from(await range), [2, 3]);
  assert.equal(getEventListeners(rangeController.signal, 'abort').length, 0);

  const missingController = new AbortController();
  const missing = runtime.read(reference, {signal: missingController.signal});
  await sleep(5);
  const failed = sockets[1].frames('bytes_read').at(-1).bytes_read;
  sockets[1].receive({kind: 'bytes_failed', bytes_failed: {read_id: failed.read_id, error: {code: 'ui_bytes_not_found', message: 'gone'}}});
  await assert.rejects(missing, error => error.code === 'ui_bytes_not_found');
  assert.equal(getEventListeners(missingController.signal, 'abort').length, 0);

  runtime.release(reference);
  await sleep(5);
  assert.equal(sockets[1].frames('bytes_release')[0].bytes_release.ref_id, 'b0123');

  // The runtime reads what the page offered.
  const offer = runtime.offerBytes(new Blob([new Uint8Array([10, 11, 12, 13, 14])], {type: 'application/x-test'}));
  assert.equal(offer.ref.media_type, 'application/x-test');
  assert.equal(offer.ref.size_bytes, 5);
  sockets[1].receive({kind: 'bytes_read', bytes_read: {read_id: 'q1', ref_id: offer.ref.ref_id, offset: 1, max_len: 3}});
  await sleep(10);
  const chunk = sockets[1].frames('bytes_chunk')[0].bytes_chunk;
  same(Array.from(chunk.data), [11, 12, 13]);
  assert.equal(chunk.end, undefined);
  sockets[1].receive({kind: 'bytes_read', bytes_read: {read_id: 'q2', ref_id: offer.ref.ref_id, offset: 4, max_len: 100}});
  await sleep(10);
  assert.equal(sockets[1].frames('bytes_chunk')[1].bytes_chunk.end, true);
  offer.revoke();
  sockets[1].receive({kind: 'bytes_read', bytes_read: {read_id: 'q3', ref_id: offer.ref.ref_id, offset: 0, max_len: 1}});
  await sleep(10);
  assert.equal(sockets[1].frames('bytes_failed')[0].bytes_failed.error.code, 'ui_bytes_not_found', 'a revoked offer is gone');
  const fromBytes = runtime.offerBytes(new Uint8Array([1]), {mediaType: 'text/plain'});
  assert.equal(fromBytes.ref.media_type, 'text/plain');
  assert.throws(() => runtime.offerBytes('text'), {name: 'TypeError'});
}
{
  // The runtime asks for a bytes connection when it wants to read an offer.
  const {runtime, sockets, bringUp} = connectionFixture();
  bringUp(sockets[0]);
  runtime.offerBytes(new Uint8Array([1]));
  sockets[0].receive({kind: 'bytes_wanted', bytes_wanted: {}});
  await sleep(5);
  assert.equal(sockets.length, 2);
  assert.equal(sockets[1].url.endsWith('/__afui/runtime/bytes'), true);
}

/* The page answers the runtime's reads the way the Rust side does: a bounded
 * number at once, a cancelled read answers nothing, and a release revokes an
 * offer only when the offer asked for that. */
async function servingBytes(limits) {
  const fixture = connectionFixture();
  fixture.bringUp(fixture.sockets[0], {limits});
  fixture.sockets[0].receive({kind: 'bytes_wanted', bytes_wanted: {}});
  await sleep(5);
  fixture.sockets[1].open();
  await sleep(5);
  const bytes = fixture.sockets[1];
  const read = (readId, offer) => ({kind: 'bytes_read', bytes_read: {read_id: readId, ref_id: offer.ref.ref_id, offset: 0, max_len: 8}});
  const answers = readId => bytes.sent
    .filter(frame => (frame.kind === 'bytes_chunk' || frame.kind === 'bytes_failed') && frame[frame.kind].read_id === readId);
  return {...fixture, bytes, read, answers};
}
{
  // Over the limit, and a read id already in progress, both fail the read.
  const {runtime, bytes, read, answers} = await servingBytes({max_concurrent_reads: 2});
  const offer = runtime.offerBytes(new Uint8Array([1, 2, 3]));
  bytes.receive(read('q1', offer), read('q2', offer), read('q3', offer), read('q1', offer));
  await sleep(10);
  same(answers('q3').map(frame => frame.kind), ['bytes_failed']);
  const over = answers('q3')[0].bytes_failed;
  assert.equal(over.error.code, 'ui_reads_full');
  assert.equal(over.error.class, 'unavailable');
  assert.equal(over.error.retryable, true);
  assert.equal(over.error.message, 'too many reads are in progress');
  same(answers('q1').map(frame => frame.kind), ['bytes_failed', 'bytes_chunk'], 'a duplicate read id is refused, the first read still answers');
  assert.equal(answers('q1')[0].bytes_failed.error.code, 'ui_reads_full');
  same(answers('q2').map(frame => frame.kind), ['bytes_chunk']);
  // Finished reads give their slots back.
  bytes.receive(read('q4', offer), read('q5', offer));
  await sleep(10);
  same([...answers('q4'), ...answers('q5')].map(frame => frame.kind), ['bytes_chunk', 'bytes_chunk']);
}
{
  // A cancelled read frees its slot at once and answers nothing, even when
  // the blob finishes reading afterwards.
  const {runtime, bytes, read, answers} = await servingBytes({max_concurrent_reads: 1});
  const offer = runtime.offerBytes(new Uint8Array([1, 2, 3]));
  bytes.receive(read('q1', offer), {kind: 'bytes_read_cancel', bytes_read_cancel: {read_id: 'q1'}}, read('q2', offer));
  await sleep(10);
  same(answers('q1'), [], 'a cancelled read sends no chunk and no failure');
  same(answers('q2').map(frame => frame.kind), ['bytes_chunk'], 'the cancel freed the slot');
}
{
  // A release revokes only an offer made with `revokeOnRelease`.
  const {runtime, bytes, read, answers} = await servingBytes({});
  const kept = runtime.offerBytes(new Uint8Array([1]));
  const revoked = runtime.offerBytes(new Uint8Array([2]), {mediaType: 'text/plain', revokeOnRelease: true});
  bytes.receive(
    {kind: 'bytes_release', bytes_release: {ref_id: kept.ref.ref_id}},
    {kind: 'bytes_release', bytes_release: {ref_id: revoked.ref.ref_id}},
  );
  bytes.receive(read('k1', kept), read('r1', revoked));
  await sleep(10);
  same(answers('k1').map(frame => frame.kind), ['bytes_chunk'], 'an offer without the option outlives a release');
  same(answers('r1').map(frame => frame.kind), ['bytes_failed']);
  assert.equal(answers('r1')[0].bytes_failed.error.code, 'ui_bytes_not_found', 'a released revoke-on-release offer is gone');
}

/* Why a connection closed, for good: the state carries the reason, and every
 * request still in flight fails with that reason as its code and the close's
 * own message. The native client's tests assert the same values for the same
 * scenarios. */
function closingFixture() {
  const seen = [];
  const dispatched = [];
  const window = {
    addEventListener() {},
    removeEventListener() {},
    dispatchEvent: event => dispatched.push({type: event.type, detail: event.detail}),
  };
  const fixture = connectionFixture(
    {onConnectionState: update => seen.push(update)},
    {window, CustomEvent},
  );
  return {...fixture, seen, dispatched};
}
const closingScenarios = [
  {
    name: 'replaced',
    close: ({sockets}) => sockets[0].receive({kind: 'closed', closed: {error: {
      code: 'ui_participant_replaced', message: 'this participant was opened somewhere else',
    }}}),
    reason: 'ui_participant_replaced',
    message: 'this participant was opened somewhere else',
  },
  {
    name: 'session ended',
    close: ({sockets}) => sockets[0].receive({kind: 'closed', closed: {error: {
      code: 'ui_session_ended', message: 'the UI session ended',
    }}}),
    reason: 'ui_session_ended',
    message: 'the UI session ended',
  },
  {
    name: 'closed locally',
    close: ({runtime}) => runtime.close(),
    reason: 'ui_runtime_closed',
    message: 'the UI runtime was closed locally',
  },
  {
    name: 'refused',
    // A refusal is never welcomed, and is one frame: the close.
    welcome: false,
    close: ({sockets}) => sockets[0].receive({kind: 'closed', closed: {error: {
      code: 'ui_limit_exceeded', message: 'too many viewers',
    }}}),
    reason: 'ui_limit_exceeded',
    message: 'too many viewers',
  },
  {
    name: 'protocol unsupported',
    // The refusal names both versions, and is never welcomed.
    welcome: false,
    close: ({sockets}) => sockets[0].receive({kind: 'closed', closed: {error: {
      code: 'ui_protocol_unsupported', message: 'this runtime requires session protocol 9.0; the hello offered 2.0',
      details: json({requires: {version: '9.0'}, offered: {version: '2.0'}, missing: [{kind: 'version', requires: '9.0', offered: '2.0'}]}),
    }}}),
    reason: 'ui_protocol_unsupported',
    message: 'this runtime requires session protocol 9.0; the hello offered 2.0',
    details: {requires: {version: '9.0'}, offered: {version: '2.0'}, missing: [{kind: 'version', requires: '9.0', offered: '2.0'}]},
  },
  {
    name: 'another session protocol',
    // A runtime of another session protocol answers the hello with a frame
    // this protocol does not open with. Never welcomed, and final.
    welcome: false,
    close: ({sockets}) => sockets[0].receive({kind: 'restart', restart: {}}),
    reason: 'ui_protocol_unrecognized',
    message: 'the runtime did not answer with a welcome of session protocol 2.0; it speaks a different session protocol',
  },
  {
    name: 'no batch of frames',
    // Bytes that do not decode as a batch, before any welcome: the same.
    welcome: false,
    close: ({sockets}) => sockets[0].handlers.message({data: new Uint8Array([0xff, 0xff, 0xff, 0xff]).buffer}),
    reason: 'ui_protocol_unrecognized',
    message: 'the runtime did not answer with a welcome of session protocol 2.0; it speaks a different session protocol',
  },
  {
    name: 'view refused',
    // The session declined the connection after reading its hello: its own code, and structured
    // detail that says what it required and what is missing. Never welcomed.
    welcome: false,
    close: ({sockets}) => sockets[0].receive({kind: 'closed', closed: {error: {
      code: 'ui_contract_unsupported',
      message: 'this session needs view 1.2; the renderer implements view 1.0',
      details: json({
        requires: {version: '1.2'}, offered: {version: '1.0'},
        missing: [{kind: 'version', requires: '1.2', offered: '1.0'}],
      }),
    }}}),
    reason: 'ui_contract_unsupported',
    message: 'this session needs view 1.2; the renderer implements view 1.0',
    details: {
      requires: {version: '1.2'}, offered: {version: '1.0'},
      missing: [{kind: 'version', requires: '1.2', offered: '1.0'}],
    },
  },
];
for (const scenario of closingScenarios) {
  const fixture = closingFixture();
  if (scenario.welcome === false) fixture.sockets[0].open();
  else fixture.bringUp(fixture.sockets[0]);
  const inFlight = fixture.runtime.request({ask: scenario.name});
  scenario.close(fixture);
  await assert.rejects(inFlight, error => {
    same([error.code, error.message], [scenario.reason, scenario.message], scenario.name);
    same(error.details, scenario.details ?? null, scenario.name);
    return true;
  });
  // The closed state carries the same error the requests in flight failed with.
  const closed = fixture.seen.at(-1);
  same([closed.state, closed.error.code, closed.error.message, closed.error.details],
    ['closed', scenario.reason, scenario.message, scenario.details ?? null], scenario.name);
  const announced = fixture.dispatched.at(-1);
  assert.equal(announced.type, 'afui:connection-state', scenario.name);
  assert.equal(announced.detail.error.code, scenario.reason, scenario.name);
  assert.equal(fixture.runtime.state, 'closed', scenario.name);
  // Sending fails; releasing does nothing.
  assert.throws(() => fixture.runtime.sendMessage('x'), {code: 'ui_runtime_closed'}, scenario.name);
  assert.throws(() => fixture.runtime.setValue('pending', 1), {code: 'ui_runtime_closed'}, scenario.name);
  assert.equal(fixture.runtime.release({ref_id: 'released-after-close'}), undefined, scenario.name);
  assert.equal(fixture.sockets.length, 1, 'a release after the close opens nothing: ' + scenario.name);
  // A refusal is final: the page does not connect again, however long it waits.
  await sleep(150);
  assert.equal(fixture.sockets.length, 1, 'a closed connection is not retried: ' + scenario.name);
}
{
  // Only a closed state has an error.
  const {sockets, bringUp, seen, dispatched} = closingFixture();
  bringUp(sockets[0]);
  same(seen, [{state: 'live'}]);
  same(dispatched, [{type: 'afui:connection-state', detail: {state: 'live'}}]);
}
{
  // A missed keepalive is the one close that is not final: the page connects
  // again, and what is in flight waits for it.
  const {runtime, sockets, bringUp, seen} = closingFixture();
  bringUp(sockets[0]);
  const inFlight = runtime.request({ask: 'across a keepalive'});
  let settled = false;
  inFlight.then(() => { settled = true; }, () => { settled = true; });
  sockets[0].receive({kind: 'closed', closed: {error: {
    code: 'ui_keepalive_timeout', message: 'nothing was heard on the connection in time',
  }}});
  await sleep(150);
  same(seen.map(update => update.state), ['live', 'reconnecting']);
  assert.equal(settled, false, 'a request in flight outlives a keepalive close');
  bringUp(sockets[1]);
  assert.equal(runtime.state, 'live');
  runtime.close();
  await assert.rejects(inFlight, {code: 'ui_runtime_closed'});
}

// The debug option prints every batch in a readable form.
{
  const lines = [];
  const {runtime, sockets, bringUp} = connectionFixture({debug: true}, {console: {debug: line => lines.push(line), log() {}, error() {}}});
  bringUp(sockets[0]);
  runtime.sendMessage({n: 1});
  assert.equal(lines.some(line => line.startsWith('afui > hello')), true);
  assert.equal(lines.some(line => line.includes('message') && line.includes('{"n":1}')), true);
  assert.equal(lines.some(line => line.startsWith('afui < welcome')), true);
}


// ── autosave: revisions, base hash, conflict ─────────────────────────────
{
  const {afui} = sandbox();
  const saves = [];
  let resolveFirst;
  const saver = afui.autosave({
    baseHash: 'h0',
    delayMs: 1,
    save: (value, baseHash) => {
      saves.push({value, baseHash});
      return saves.length === 1
        ? new Promise(resolve => {
            resolveFirst = resolve;
          })
        : Promise.resolve('h2');
    },
  });

  /* One save on the wire at a time. A second sent while the first is in
   * flight would name the hash from before the first, and the server — which
   * has just moved past it — would answer a conflict that never happened. A
   * newer value waits and goes out against the hash the reply returned, and
   * only the newest of several waiting values is sent at all. */
  const first = saver.flush('first');
  const second = saver.flush('second');
  const third = saver.flush('third');
  same(saves, [{value: 'first', baseHash: 'h0'}], 'nothing else goes out while one is in flight');
  assert.equal(saver.pending(), true, 'a save on the wire, or queued behind one, is not saved yet');
  resolveFirst('h1');
  await Promise.all([first, second, third]);
  assert.equal(saver.pending(), false);
  same(saves, [
    {value: 'first', baseHash: 'h0'},
    {value: 'third', baseHash: 'h1'},
  ]);
  assert.equal(saver.baseHash, 'h2');
}

{
  const {afui} = sandbox();
  const conflicts = [];
  const errors = [];
  const saver = afui.autosave({
    baseHash: 'h0',
    save: async () => {
      const failure = new Error('stale');
      failure.status = 409;
      throw failure;
    },
    onConflict: failure => conflicts.push(failure.message),
    onError: failure => errors.push(failure.message),
  });
  await saver.flush('x');
  same(conflicts, ['stale'], 'a 409 is a conflict, not an error');
  same(errors, []);
  assert.equal(saver.baseHash, 'h0', 'a failed save leaves the base where it was');
}

/* A `save` that throws before it returns a promise is a failed save like any
 * other. It used to leave the saver believing one was still on the wire, so
 * every later value queued behind it forever and `pending()` never cleared. */
{
  const {afui} = sandbox();
  const errors = [];
  const saves = [];
  const saver = afui.autosave({
    save: value => {
      saves.push(value);
      if (value === 'broken') throw new Error('built a bad request');
      return Promise.resolve('h1');
    },
    onError: failure => errors.push(failure.message),
  });
  await saver.flush('broken');
  same(errors, ['built a bad request']);
  assert.equal(saver.pending(), false, 'a save that threw is no longer pending');
  await saver.flush('next');
  same(saves, ['broken', 'next'], 'the next value still goes out');
  assert.equal(saver.baseHash, 'h1');
}

// ── polling only while somebody is looking ───────────────────────────────
{
  let runs = 0;
  const {afui, context} = sandbox();
  const polling = afui.whileVisible(() => {
    runs += 1;
  }, 10_000);
  assert.equal(runs, 1, 'a visible page is current immediately, not one interval late');

  context.document.visibilityState = 'hidden';
  context.__fire('visibilitychange');
  context.document.visibilityState = 'visible';
  context.__fire('visibilitychange');
  assert.equal(runs, 2, 'coming back refreshes at once rather than showing stale state');
  polling.stop();

  /* Stopping is the caller's decision and outranks the tab's. A page that
   * stopped polling because it left the view that wanted it must not be
   * started again — immediately, at that — by somebody switching tabs. */
  context.document.visibilityState = 'hidden';
  context.__fire('visibilitychange');
  context.document.visibilityState = 'visible';
  context.__fire('visibilitychange');
  assert.equal(runs, 2, 'a stopped poller must stay stopped across a tab switch');
}

/* A page that starts in a background tab must not poll at all. */
{
  let runs = 0;
  const {afui} = sandbox({
    document: {visibilityState: 'hidden', addEventListener() {}},
  });
  afui.whileVisible(() => {
    runs += 1;
  }, 10_000).stop();
  assert.equal(runs, 0);
}

// ── the unload guard asks at the moment of leaving ───────────────────────
{
  let dirty = true;
  const {afui, context} = sandbox();
  afui.guardUnload(() => dirty);

  const warned = {prevented: false};
  context.__fire('beforeunload', {
    preventDefault() {
      warned.prevented = true;
    },
  });
  assert.equal(warned.prevented, true);

  /* Saved in between: warning about nothing is how a guard trains people to
   * click through it. */
  dirty = false;
  const quiet = {prevented: false};
  context.__fire('beforeunload', {
    preventDefault() {
      quiet.prevented = true;
    },
  });
  assert.equal(quiet.prevented, false);
}

// ── status and in-flight write text and disable, and nothing else ────────
{
  const {afui} = sandbox();
  const element = {textContent: 'x', dataset: {}};
  const line = afui.status(element);
  line.set('Saving…', 'pending');
  assert.equal(element.textContent, 'Saving…');
  assert.equal(element.dataset.state, 'pending');
  line.clear();
  assert.equal(element.textContent, '');
  assert.equal(element.dataset.state, undefined);

  const attributes = {};
  const link = {
    getAttribute: name => attributes[name] ?? null,
    setAttribute: (name, value) => {
      attributes[name] = value;
    },
    removeAttribute: name => {
      delete attributes[name];
    },
  };
  const button = {...link, disabled: false};
  const flight = afui.inFlight([link, button]);
  flight.begin();
  assert.equal(attributes['aria-disabled'], 'true');
  assert.equal(button.disabled, true);
  flight.end();
  assert.equal(attributes['aria-disabled'], undefined);
  assert.equal(button.disabled, false);
}

// An in-flight operation must not enable controls disabled for another reason.
{
  const {afui} = sandbox();
  const attributes = {'aria-disabled': 'false'};
  const button = {
    disabled: true,
    getAttribute: name => attributes[name] ?? null,
    setAttribute: (name, value) => { attributes[name] = value; },
    removeAttribute: name => { delete attributes[name]; },
  };
  const flight = afui.inFlight([button]);
  flight.end();
  assert.equal(button.disabled, true, 'ending an idle operation changes nothing');
  flight.begin();
  flight.begin();
  assert.equal(attributes['aria-disabled'], 'true');
  flight.end();
  assert.equal(button.disabled, true, 'the original disabled state survives');
  assert.equal(attributes['aria-disabled'], 'false', 'an explicit ARIA value survives');
  flight.begin();
  flight.end();
  assert.equal(button.disabled, true, 'a second operation captures its own original state');
}

/* ── the connection word is AFUI's, the wording is the page's ─────────────
 *
 * A page left to map these words to a look and a sentence on its own is free
 * to write a branch for the one word that is never delivered. */
{
  const {afui} = sandbox();
  const line = {textContent: 'x', dataset: {}};
  const show = afui.connection(line, {
    connecting: 'Connecting',
    live: 'Live',
    reconnecting: 'Reconnecting',
    closed: 'Disconnected',
  });
  assert.equal(
    line.dataset.afuiConnection,
    'connecting',
    'a page starts disconnected, and the one moment it has nothing else to show is exactly that one',
  );
  assert.equal(line.textContent, 'Connecting');
  show({state: 'live'});
  assert.equal(line.dataset.afuiConnection, 'live');
  assert.equal(line.textContent, 'Live');
  show({state: 'reconnecting'});
  assert.equal(line.dataset.afuiConnection, 'reconnecting');
  assert.equal(line.textContent, 'Reconnecting');

  show({state: 'closed', error: {code: 'ui_session_ended'}});
  assert.equal(line.dataset.afuiConnection, 'closed');
  assert.equal(line.textContent, 'Disconnected');

  /* A line that also carries page messages says so by supplying no wording:
   * it still gets the attribute, and its own text is left alone. */
  const shared = {textContent: '12 at the root', dataset: {}};
  afui.connection(shared)({state: 'closed', error: {code: 'ui_session_ended'}});
  assert.equal(shared.dataset.afuiConnection, 'closed');
  assert.equal(shared.textContent, '12 at the root');
}

/* The function `afui.connection` returns takes exactly what
 * `onConnectionState` is given, so a page that only shows the state passes it
 * as the callback itself. */
{
  const {afui} = sandbox();
  const line = {textContent: '', dataset: {}};
  const show = afui.connection(line, {live: 'Live', reconnecting: 'Reconnecting', closed: 'Disconnected'});
  const {runtime, sockets, bringUp} = connectionFixture({onConnectionState: show});
  assert.equal(line.dataset.afuiConnection, 'connecting');
  bringUp(sockets[0]);
  assert.equal(line.dataset.afuiConnection, 'live');
  assert.equal(line.textContent, 'Live');
  sockets[0].drop();
  assert.equal(line.dataset.afuiConnection, 'reconnecting');
  assert.equal(line.textContent, 'Reconnecting');
  await sleep(150);
  bringUp(sockets[1]);
  assert.equal(line.dataset.afuiConnection, 'live');
  sockets[1].receive({kind: 'closed', closed: {error: {code: 'ui_session_ended', message: 'the UI session ended'}}});
  assert.equal(line.dataset.afuiConnection, 'closed');
  assert.equal(line.textContent, 'Disconnected');
  assert.equal(runtime.state, 'closed');
}

// ── a place inside one page ──────────────────────────────────────────────
/* Every way out of a place has to be the same way out. The cases below are the
 * ones a hand-written version gets wrong: an entry pushed per record instead of
 * per place, a close that tears the place down and leaves the spent entry above
 * the person, a forward gesture that arrives and pushes again, and a frame
 * whose navigation control drives some other page's history. */
{
  const {afui, context} = sandbox();
  const opener = new context.HTMLElement();
  context.document.activeElement = opener;
  const seen = [];
  const place = afui.place({
    at: () => (context.location.hash.includes('record=7') ? '7' : null),
    show: id => seen.push(`show:${id}`),
    hide: () => seen.push('hide'),
    onFrame: frame => seen.push(`frame:${frame.navigation}`),
  });

  same(
    context.__posted,
    [{afui: 1, type: 'head'}],
    'a page says hello, so a frame around it can answer with what it draws',
  );
  assert.equal(place.entered, false);

  place.enter();
  // The page writes the place into the address itself, after entering.
  context.history.replaceState(null, '', '/abc123/#record=7');
  assert.equal(context.history.pushed, 1, 'entering a place is one entry to come back from');
  assert.equal(place.entered, true);
  same(context.__posted.at(-1), {afui: 1, type: 'head', back: true});

  place.enter();
  assert.equal(
    context.history.pushed,
    1,
    'one record after another beside the same list is the same place showing something else',
  );

  place.leave();
  assert.deepEqual(seen, ['hide']);
  assert.equal(place.entered, false);
  assert.equal(context.history.pushed, 1, 'leaving spends the entry rather than pushing another');
  assert.equal(context.history.leftPage, false, 'the first back is the place, not the page');
  assert.equal(opener.focusCount, 1, 'the keyboard goes back to whatever opened the place');
  same(context.__posted.at(-1), {afui: 1, type: 'head', back: false});

  // Forward, into the place again: the entry is already the person's.
  context.history.forward();
  assert.deepEqual(seen, ['hide', 'show:7']);
  assert.equal(place.entered, true);
  assert.equal(context.history.pushed, 1, 'arriving by history pushes nothing of its own');

  // Escape is one of the four ways out, and takes the same one.
  context.__fire('keydown', {key: 'Escape', preventDefault() {}});
  assert.equal(place.entered, false);
  assert.deepEqual(seen, ['hide', 'show:7', 'hide']);

  // With no place open, back belongs to the browser.
  place.leave();
  assert.equal(context.history.leftPage, false, 'leaving nothing must not spend a gesture');
  context.history.back();
  assert.equal(context.history.leftPage, true);
}

{
  const {afui, context} = sandbox();
  const seen = [];
  const place = afui.place({
    at: () => null,
    hide: () => seen.push('hide'),
    onFrame: frame => seen.push(`frame:${frame.navigation}`),
  });
  place.enter();

  const fromFrame = data => context.__fire('message', {source: context.window.parent, data});
  fromFrame({afui: 1, type: 'frame', navigation: true});
  assert.deepEqual(seen, ['frame:true'], 'a frame says what it draws; the page decides what to do about it');

  fromFrame({type: 'back'});
  fromFrame('back');
  fromFrame(null);
  context.__fire('message', {source: {}, data: {afui: 1, type: 'back'}});
  assert.equal(place.entered, true, "only this page's own frame, and only AFUI's own message, may move it");

  fromFrame({afui: 1, type: 'back'});
  assert.equal(place.entered, false, "the frame's navigation control is one more way out of the same place");
  assert.deepEqual(seen, ['frame:true', 'hide']);
}

/* The head a framed page does not draw twice.
 *
 * A live page tends to draw the same one: the program's name, what the
 * session is on, and a word about how it is going — all three of which a frame
 * around it is already showing or can be told. What is checked here is that a
 * page only drops its own on being told there is another, that identity is
 * never what gets sent, and that a page with no frame is left drawing its own. */
{
  const {afui, context} = sandbox();
  const seen = [];
  const head = afui.frame({onHead: drawn => seen.push(drawn)});

  same(context.__posted, [{afui: 1, type: 'head'}], 'a hello carries nothing at all');
  assert.deepEqual(seen, [], 'a page hides nothing until a frame has answered');
  assert.equal(head.head, false);

  context.__fire('message', {
    source: context.window.parent,
    data: {afui: 1, type: 'frame', head: true, navigation: true},
  });
  assert.deepEqual(seen, [true]);
  assert.equal(head.head, true);

  head.title('Record 7');
  same(context.__posted.at(-1), {afui: 1, type: 'head', title: 'Record 7'});
  head.title(null);
  same(
    context.__posted.at(-1),
    {afui: 1, type: 'head', title: null},
    'saying nothing leaves the frame showing what the session itself is on',
  );

  head.status('Live', 'live');
  same(context.__posted.at(-1), {afui: 1, type: 'head', status: 'Live', state: 'live'});
  head.status('16 at the root');
  same(
    context.__posted.at(-1),
    {afui: 1, type: 'head', status: '16 at the root', state: ''},
    "a page's own word about what it is showing is not a connection state",
  );

  assert.doesNotMatch(
    JSON.stringify(context.__posted),
    /provider|kind|afui-sessions/,
    'identity is the listener\'s word, never something a page puts in a head it does not own',
  );
}

/* A page with no frame around it draws its own head and keeps it. A window is
 * its own parent when nothing is holding it, which is the check itself — not
 * the send failing. */
{
  const alone = {addEventListener() {}};
  alone.parent = alone;
  const {afui, context} = sandbox({window: alone});
  const seen = [];
  const head = afui.frame({onHead: drawn => seen.push(drawn)});
  head.title('Record 7');
  head.status('Live', 'live');
  assert.deepEqual(seen, [], 'nothing answered, so nothing is dropped');
  assert.equal(head.head, false);
  assert.deepEqual(context.__posted, [], 'and nothing was said to a frame that is not there');
}

/* The window key: what lets AFUI's own window, and only it, ask the host to
 * open a link. It arrives in the fragment, leaves the address before anything
 * can copy it, survives a reload through this tab's storage, and rides in the
 * hello. A page with no key says nothing, and the runtime treats it as remote. */
{
  const key = 'ab'.repeat(32);
  const helloOf = overrides => {
    const sockets = [];
    let wire;
    class FakeSocket {
      static OPEN = 1;
      constructor() {
        this.readyState = 1;
        this.handlers = {};
        this.sent = [];
        sockets.push(this);
      }
      addEventListener(name, handler) {
        this.handlers[name] = handler;
      }
      send(data) {
        this.sent.push(...wire.decodeBatch(data));
      }
    }
    const made = sandbox({WebSocket: FakeSocket, ...overrides});
    wire = made.wire;
    const {afui, context} = made;
    afui.connect({});
    sockets[0].handlers.open();
    return {hello: sockets[0].sent[0].hello, context};
  };
  const storage = () => {
    const items = new Map();
    return {
      getItem: name => (items.has(name) ? items.get(name) : null),
      setItem: (name, value) => items.set(name, String(value)),
    };
  };
  const at = hash => ({pathname: '/abc123/', search: '', protocol: 'http:', host: 'localhost:8080', hash});

  const sessionStorage = storage();
  const opened = helloOf({location: at(`#afui-window=${key}&record=7`), sessionStorage});
  assert.equal(opened.hello.viewer.participant.window_key, key);
  assert.match(opened.context.__replaced, /^\/abc123\/#record=7$/, 'the key leaves the address and the page\'s own fragment stays');
  assert.equal(sessionStorage.getItem('afui-window-key:/abc123/'), key);

  const reloaded = helloOf({location: at(''), sessionStorage});
  assert.equal(reloaded.hello.viewer.participant.window_key, key, 'a reload of the same window is still the window');

  const linked = helloOf({location: at('#record=7'), sessionStorage: storage()});
  assert.equal('window_key' in linked.hello, false, 'a page reached any other way claims nothing');
  assert.equal('__replaced' in linked.context, false, 'and its address is not rewritten');

  const malformed = helloOf({location: at('#afui-window=not-a-key'), sessionStorage: storage()});
  assert.equal('window_key' in malformed.hello, false);

  // The viewer identity: kept in tab storage, so a reload is the same viewer
  // and a page rewriting its own fragment cannot lose it.
  const known = 'p' + 'c'.repeat(12);
  const held = storage();
  held.setItem('afui-viewer:/abc123/', known);
  const named = helloOf({location: at('#record=7'), sessionStorage: held});
  assert.equal(named.hello.participant_id, known, 'an identity in tab storage is the one said hello with');
  assert.equal('__replaced' in named.context, false, 'the address is not rewritten for it');

  const cases = JSON.parse(fs.readFileSync(new URL('../spec/afui-session-v2/fixtures/keys.json', import.meta.url)));
  for (const [value, valid] of cases) {
    const saved = storage();
    saved.setItem('afui-viewer:/abc123/', value);
    const {hello} = helloOf({location: at(''), sessionStorage: saved});
    assert.equal(hello.participant_id === value, valid, JSON.stringify(value));
    assert.equal(saved.getItem('afui-viewer:/abc123/'), hello.participant_id);
  }

  const ignored = helloOf({location: at(`#afui-viewer=${known}`), sessionStorage: storage()});
  assert.notEqual(ignored.hello.participant_id, known, 'the fragment is never read for identity');

  const kept = storage();
  const first = helloOf({location: at(''), sessionStorage: kept});
  assert.match(first.hello.participant_id, /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/);
  assert.equal(kept.getItem('afui-viewer:/abc123/'), first.hello.participant_id);
  assert.equal(helloOf({location: at(''), sessionStorage: kept}).hello.participant_id, first.hello.participant_id, 'a reload is the same viewer');

  const unwritable = helloOf({
    location: at(''),
    sessionStorage: storage(),
    history: {state: null, replaceState() { throw new Error('no history'); }},
  });
  const described = (() => {
    const sockets = [];
    let wire;
    class FakeSocket {
      static OPEN = 1;
      constructor() { this.handlers = {}; this.sent = []; this.readyState = 1; sockets.push(this); }
      addEventListener(name, handler) { this.handlers[name] = handler; }
      send(data) { this.sent.push(...wire.decodeBatch(data)); }
    }
    const made = sandbox({WebSocket: FakeSocket});
    wire = made.wire;
    made.afui.connect({content: {role: 'reviewer'}});
    sockets[0].handlers.open();
    return sockets[0].sent[0].hello;
  })();
  same(parse(described.viewer.participant.content), {role: 'reviewer'}, 'Provider content is forwarded without runtime fields');
  assert.match(unwritable.hello.participant_id, /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/, 'a page whose address cannot change still connects');
}

console.log('page kernel: ok');

// Host token updates must stay in the surface origin, validate atomically, and replace the whole host theme.
{
  const values = new Map();
  const {afui} = sandbox({document: {
    documentElement: {style: {
      setProperty: (name, value) => values.set(name, value),
      removeProperty: name => values.delete(name),
    }},
  }});
  assert.equal(afui.themeVersion, 4);
  assert.equal(afui.themeColorRolesVersion, undefined);
  const baseline = fs.readFileSync(new URL('../src/page_style.css', import.meta.url), 'utf8');
  // Every role and parameter; `--afui-hit-target` is a contract constant, not a theme value.
  const declarations = [...baseline.matchAll(/^  (--afui-[\w-]+): ([^;]+);$/gm)].filter(([, name]) => name !== '--afui-hit-target');
  assert.ok(declarations.length > 100, 'the baseline declares every role and parameter');
  // A full theme sets every known name.
  afui.setTheme(Object.fromEntries(declarations.map(([, name, value]) => [name, value])));
  for (const [, name, value] of declarations) {
    assert.equal(values.get(name), value, name);
  }
  // Switching to an empty theme leaves nothing of the full one on the root element.
  afui.setTheme({});
  assert.equal(values.size, 0, 'no variable is left over: ' + [...values.keys()].join(', '));
  // A partial theme is the whole host theme: what it does not carry is removed.
  afui.setTheme({'--afui-ink': '#123456', '--afui-font-ui': 'system-ui', '--afui-control-regular-height': '2rem'});
  afui.setTheme({'--afui-ink': '#654321'});
  assert.deepEqual([...values.entries()], [['--afui-ink', '#654321']]);
  // A name of the right form from a newer theme is ignored, not refused.
  afui.setTheme({'--afui-ink': '#111111', '--afui-control-jumbo-height': '9rem'});
  assert.equal(values.get('--afui-ink'), '#111111');
  assert.equal(values.has('--afui-control-jumbo-height'), false);
  // Anything else is refused, and refused before anything changes.
  for (const invalid of [
    {'--afui-ink': '#222222', color: 'blue'},
    {'--afui-ink': '#222222', '--afui-panel': null},
    {'--afui-ink': '#222222', '--afui-panel': 3},
    {'--afui-ink': '#222222', '--AFUI-panel': '#fff'},
  ]) {
    assert.throws(() => afui.setTheme(invalid), {name: 'TypeError'});
    assert.deepEqual([...values.entries()], [['--afui-ink', '#111111']]);
  }
  for (const invalid of [null, undefined, 'tokens', ['--afui-ink', '#000']]) {
    assert.throws(() => afui.setTheme(invalid), {name: 'TypeError'});
  }
  assert.deepEqual([...values.entries()], [['--afui-ink', '#111111']]);
}


// ── watch and setValue: what this page shows, and values only the latest of matters ──
function liveConnection(handlers = {}) {
  const {runtime, sockets, bringUp} = connectionFixture(handlers);
  bringUp(sockets[0]);
  return {runtime, sockets, bringUp};
}

{
  const {runtime, sockets} = liveConnection();
  runtime.watch('item-1', () => {});
  runtime.watch('item-2', () => {});
  runtime.watch('item-3', () => {});
  assert.equal(sockets[0].frames('watch').length, 0, 'registration is merged, not sent one by one');
  await sleep(20);
  const frames = sockets[0].frames('watch');
  assert.equal(frames.length, 1);
  same(frames[0].watch.keys, ['item-1', 'item-2', 'item-3']);
}

{
  const {runtime, sockets} = liveConnection();
  const first = runtime.watch('item-1', () => {});
  const second = runtime.watch('item-1', () => {});
  await sleep(20);
  assert.equal(sockets[0].frames('watch').length, 1);
  first();
  await sleep(20);
  assert.equal(sockets[0].frames('watch').length, 1, 'one registration remains, so the set is unchanged');
  second();
  await sleep(20);
  const frames = sockets[0].frames('watch');
  assert.equal(frames.length, 2);
  assert.equal(frames[1].watch.keys, undefined, 'an empty set replaces the whole set');
  first();
  second();
  await sleep(20);
  assert.equal(sockets[0].frames('watch').length, 2, 'withdrawing twice changes nothing');
}

// case: the-hello-carries-the-watch-set
// The hello carries the set, so a reconnect needs no separate watch frame.
{
  const {runtime, sockets, bringUp} = liveConnection();
  runtime.watch('item-1', () => {});
  await sleep(20);
  sockets[0].drop();
  await sleep(200);
  assert.equal(sockets.length, 2);
  sockets[1].open();
  same(sockets[1].sent[0].hello.viewer.participant.watch, ['item-1']);
  sockets[1].receive({kind: 'welcome', welcome: {}}, {kind: 'synced', synced: {}});
  assert.equal(sockets[1].frames('watch').length, 0);
}

// A change made between the hello and the welcome is sent once welcomed.
{
  const {runtime, sockets, bringUp} = liveConnection();
  sockets[0].drop();
  await sleep(200);
  sockets[1].open();
  runtime.watch('late', () => {});
  await sleep(20);
  assert.equal(sockets[1].frames('watch').length, 0, 'nothing but the hello before the welcome');
  sockets[1].receive({kind: 'welcome', welcome: {}});
  await sleep(20);
  same(sockets[1].frames('watch')[0].watch.keys, ['late']);
}

{
  const {runtime, sockets} = liveConnection();
  const seen = [];
  runtime.watch('item-1', (payload, info) => seen.push(['one', payload, info.version]));
  runtime.watch('item-2', payload => seen.push(['two', payload]));
  sockets[0].receive(watchedFrame('item-1', 7, {a: 1}), watchedFrame('item-9', 8, {a: 2}));
  same(seen, [['one', {a: 1}, 7]]);
  runtime.watch('item-1', (payload, info) => seen.push(['late', payload, info.version]));
  await sleep(20);
  same(seen[1], ['late', {a: 1}, 7]);
  sockets[0].receive(watchedClearedFrame('item-1', 9));
  same(seen.slice(2), [['one', undefined, 9], ['late', undefined, 9]], 'a clear reaches a watcher as undefined');
}

// case: unwatching-forgets-the-watched-value
// Unwatching the last watcher of a key forgets its held value, so a later
// watch waits for the server instead of replaying a stale one.
{
  const {runtime, sockets} = liveConnection();
  const seen = [];
  const stop = runtime.watch('item-1', payload => seen.push(payload));
  sockets[0].receive(watchedFrame('item-1', 7, {a: 1}));
  same(seen, [{a: 1}]);
  stop();
  runtime.watch('item-1', payload => seen.push(payload));
  await sleep(20);
  same(seen, [{a: 1}], 'a re-watch does not replay the stale value');
  sockets[0].receive(watchedFrame('item-1', 8, {a: 2}));
  same(seen.at(-1), {a: 2});
}

// case: shared-and-watched-values-are-separate-namespaces
// Shared and watched values are separate namespaces: a watched "state" and
// the shared "state" coexist, each reaching only its own reader, with their
// own versions.
{
  const shared = [];
  const watched = [];
  const {runtime, sockets} = liveConnection({
    onValue: (key, value, info) => shared.push([key, value, info.version]),
  });
  runtime.watch('state', (payload, info) => watched.push([payload, info.version]));
  sockets[0].receive(valueFrame('state', 5, {whole: true}), watchedFrame('state', 2, {item: true}));
  same(shared, [['state', {whole: true}, 5]], 'a watched value never reaches onValue');
  same(watched, [[{item: true}, 2]], 'a shared value never reaches a watcher');
  // A lower version in the other namespace is not stale.
  sockets[0].receive(watchedFrame('state', 3, {item: 2}));
  same(watched.at(-1), [{item: 2}, 3]);
  sockets[0].receive(valueFrame('state', 6, {whole: 2}));
  same(shared.at(-1), ['state', {whole: 2}, 6]);
  assert.equal(watched.length, 2, 'a shared value leaves the watched one alone');
  // A sync that repeats only the watched value clears only the shared one.
  sockets[0].drop();
  await sleep(150);
  sockets[1].open();
  sockets[1].receive({kind: 'welcome', welcome: {}}, watchedFrame('state', 3, {item: 2}), {kind: 'synced', synced: {}});
  same(shared.at(-1), ['state', undefined, 6], 'the shared key the sync left out is cleared');
  same(watched.at(-1), [{item: 2}, 3], 'the watched key the sync repeated is kept');
  assert.equal(watched.length, 2, 'an unchanged watched value is not delivered twice');
}

// case: revoking-a-watch-leaves-the-shared-value
// Withdrawing the last watch of a key ends only the watched namespace: the
// shared value of the same key is untouched, and a watched value that arrives
// late reaches nobody.
{
  const shared = [];
  const watched = [];
  const {runtime, sockets} = liveConnection({
    onValue: (key, value) => shared.push([key, value]),
  });
  const stop = runtime.watch('state', payload => watched.push(payload));
  sockets[0].receive(valueFrame('state', 5, {whole: true}), watchedFrame('state', 2, {item: true}));
  stop();
  await sleep(20);
  assert.equal(sockets[0].frames('watch').at(-1).watch.keys, undefined, 'the watch set is empty');
  sockets[0].receive(watchedFrame('state', 3, {item: 2}));
  same(watched, [{item: true}], 'a withdrawn watch hears nothing more');
  same(shared, [['state', {whole: true}]], 'the shared value is neither cleared nor repeated');
  sockets[0].receive(valueFrame('state', 6, {whole: 2}));
  same(shared.at(-1), ['state', {whole: 2}]);
}

{
  const {runtime, sockets} = liveConnection();
  const stop = runtime.watch('item-1', () => {});
  stop();
  stop();
  runtime.watch('item-1', () => {});
  await sleep(20);
  same(sockets[0].frames('watch').at(-1).watch.keys, ['item-1']);
  assert.throws(() => runtime.watch(1, () => {}), {name: 'TypeError'});
  assert.throws(() => runtime.watch('item-1', null), {name: 'TypeError'});
}

{
  const {runtime, sockets} = liveConnection();
  for (let index = 0; index < 100; index += 1) runtime.setValue('viewport', {rows: index});
  await sleep(60);
  const frames = sockets[0].frames('value');
  assert.equal(frames.length, 1);
  assert.equal(frames[0].value.key, 'viewport');
  same(parse(frames[0].value.payload), {rows: 99});
  assert.throws(() => runtime.setValue('', 1), {code: 'ui_value_key_invalid'});
  assert.throws(() => runtime.setValue('viewport', 'x'.repeat(5000)), {code: 'ui_limit_exceeded'});
  for (let index = 0; index < 15; index += 1) runtime.setValue('key-' + index, index);
  assert.throws(() => runtime.setValue('one-too-many', 1), {code: 'ui_limit_exceeded'}, 'a page holds at most sixteen values');
  runtime.setValue('viewport', 1);
}

{
  const {runtime, sockets} = liveConnection();
  sockets[0].bufferedAmount = 300000;
  runtime.setValue('pointer', {x: 1});
  await sleep(60);
  assert.equal(sockets[0].frames('value').length, 0, 'a backed-up socket is not fed more');
  runtime.setValue('pointer', {x: 2});
  sockets[0].bufferedAmount = 0;
  await sleep(60);
  const frames = sockets[0].frames('value');
  assert.equal(frames.length, 1);
  same(parse(frames[0].value.payload), {x: 2});
}

// case: participant-values-and-reconnect
// Versions grow, a clear is a version of its own, and a reconnect says it all again.
{
  const {runtime, sockets, bringUp} = liveConnection();
  runtime.setValue('viewport', {rows: 1});
  runtime.setValue('pointer', {x: 1});
  await sleep(60);
  runtime.setValue('pointer', null);
  await sleep(60);
  const publishedNull = sockets[0].frames('value').at(-1).value;
  assert.notEqual(publishedNull.cleared, true);
  assert.equal(parse(publishedNull.payload), null);
  runtime.setValue('kept-null', undefined);
  runtime.clearValue('pointer');
  await sleep(60);
  const sent = sockets[0].frames('value');
  assert.equal(sent.at(-1).value.key, 'pointer');
  assert.equal(sent.at(-1).value.cleared, true);
  assert.equal(sent.at(-1).value.version > sent[1].value.version, true);
  runtime.clearValue('never-set');
  await sleep(60);
  assert.equal(sockets[0].frames('value').length, sent.length, 'clearing what was never set says nothing');
  sockets[0].drop();
  await sleep(200);
  sockets[1].open();
  sockets[1].receive({kind: 'welcome', welcome: {}});
  const batch = sockets[1].batches.at(-1);
  same(batch.map(frame => frame.kind), ['value', 'value', 'value', 'visibility', 'synced'], 'every value this instance holds, then the end of the sync');
  assert.equal(parse(batch.find(frame => frame.value.key === 'kept-null').value.payload), null);
  assert.equal(batch.find(frame => frame.value.key === 'pointer').value.cleared, true, 'a clear is said again too');
}


// ── rows: a window onto a long remote sequence ───────────────────────────
function rowsFixture(fetchImpl, rowsOptions = {}) {
  const connection = liveConnection();
  const calls = [];
  const store = connection.runtime.rows({
    fetch(key, first, count, knownHashes, {signal}) {
      const call = {key, first, count, knownHashes: [...knownHashes], signal};
      calls.push(call);
      return fetchImpl(call);
    },
    ...rowsOptions,
  });
  return {...connection, store, calls};
}

const answer = (call, revision = 1, total = 500, withValue = () => true) => ({
  revision,
  count: total,
  rows: Array.from({length: call.count}, (_unused, offset) => {
    const index = call.first + offset;
    return withValue(index)
      ? {index, hash: index + 1, value: 'row-' + index}
      : {index, hash: index + 1};
  }),
});

{
  const {store, sockets, calls} = rowsFixture(call => Promise.resolve(answer(call)));
  store.open('item-1', {});
  await sleep(20);
  same(sockets[0].frames('watch').at(-1).watch.keys, ['item-1']);
  assert.equal(calls.length, 0, 'opening registers; only need() asks for rows');
}

{
  const releases = [];
  const {store, calls} = rowsFixture(call => new Promise(resolve => releases.push(() => resolve(answer(call)))));
  const seq = store.open('item-1', {watch: false});
  seq.need([[0, 500]]);
  assert.equal(calls.length, 1);
  releases.shift()();
  await sleep(5);
  assert.equal(calls.length, 2);
  releases.shift()();
  await sleep(5);
  assert.equal(calls.length, 3);
  releases.shift()();
  await sleep(5);
  same(calls.map(call => [call.first, call.count]), [[0, 200], [200, 200], [400, 100]]);
  assert.equal(seq.get(450), 'row-450');
  assert.equal(seq.count, 500);
  assert.equal(seq.revision, 1);
}

{
  let answered = 0;
  const {store, calls} = rowsFixture(call => {
    answered += 1;
    if (answered > 1) return Promise.resolve(answer(call));
    return Promise.resolve({revision: 1, count: 500, rows: answer({first: 0, count: 50}).rows, next: 50});
  });
  const seq = store.open('item-1', {watch: false});
  seq.need([[0, 100]]);
  await sleep(20);
  assert.equal(calls[1].first, 50);
  assert.equal(seq.get(99), 'row-99');
}

{
  const changes = [];
  const {store, sockets, calls} = rowsFixture(call => Promise.resolve(answer(call, 1, 300, index => call.knownHashes[index - call.first] === 0)));
  const seq = store.open('item-1', {onChange: info => changes.push(info.reset)});
  seq.need([[0, 3]]);
  await sleep(20);
  const settled = calls.length;
  sockets[0].receive(watchedFrame('item-1', 5, {}));
  await sleep(20);
  assert.equal(calls.length, settled + 1, 'a new topic revision refetches the shown range');
  same(calls.at(-1).knownHashes, [1, 2, 3]);
  assert.equal(seq.get(1), 'row-1', 'a row answered without a value keeps what was held');
  sockets[0].receive(watchedFrame('item-1', 5, {}));
  await sleep(20);
  assert.equal(calls.length, settled + 1, 'the same revision fetches nothing');
  assert.equal(changes.includes(true), false);
}

{
  let revision = 1;
  const resets = [];
  const {store, sockets} = rowsFixture(call => Promise.resolve(answer(call, revision, 10)));
  const seq = store.open('item-1', {onChange: info => resets.push(info.reset)});
  seq.need([[0, 5]]);
  await sleep(20);
  revision = 2;
  sockets[0].receive(watchedFrame('item-1', 9, {}));
  await sleep(20);
  assert.equal(resets.includes(true), true);
  assert.equal(seq.revision, 2);
}

{
  let total = 0;
  let revision = 1;
  const {store, sockets, calls} = rowsFixture(call => Promise.resolve({
    revision,
    count: total,
    rows: answer(call, revision, total).rows.filter(row => row.index < total),
  }));
  const seq = store.open('', {});
  seq.need([[0, 1]]);
  await sleep(20);
  assert.equal(seq.count, 0);
  const settled = calls.length;
  total = 3;
  revision = 2;
  sockets[0].receive(watchedFrame('', 5, {}));
  await sleep(20);
  assert.equal(seq.count, 3, 'a watched value for the empty key refreshes an empty sequence');
  assert.equal(calls.length > settled, true);
}

{
  const {store, calls} = rowsFixture(() => new Promise(() => {}));
  const seq = store.open('item-1', {watch: false});
  seq.need([[0, 100]]);
  assert.equal(calls[0].signal.aborted, false);
  seq.need([[0, 50]]);
  assert.equal(calls[0].signal.aborted, false, 'a range that still overlaps keeps its request');
  seq.need([[5000, 100]]);
  assert.equal(calls[0].signal.aborted, true);
  assert.equal(calls[1].first, 5000);
}

{
  const {store} = rowsFixture(call => Promise.resolve(answer(call, 1, 10000)), {keep: 250, chunk: 100});
  const seq = store.open('item-1', {watch: false});
  seq.need([[0, 100]]);
  await sleep(20);
  seq.need([[1000, 100]]);
  await sleep(20);
  seq.need([[2000, 100]]);
  await sleep(20);
  let held = 0;
  for (let index = 0; index < 10000; index += 1) if (seq.get(index) !== undefined) held += 1;
  assert.equal(held <= 250, true);
  assert.notEqual(seq.get(2050), undefined);
  assert.equal(seq.get(10), undefined, 'the row farthest from what is shown goes first');
  assert.notEqual(seq.get(1050), undefined);
}

{
  const {store, sockets} = rowsFixture(call => Promise.resolve(answer(call)));
  store.open('item-1', {watch: false}).need([[0, 1]]);
  await sleep(20);
  assert.equal(sockets[0].frames('watch').length, 0);
}

{
  let release;
  let changes = 0;
  const {store, calls} = rowsFixture(call => new Promise(resolve => { release = () => resolve(answer(call)); }));
  const seq = store.open('item-1', {watch: false, onChange: () => { changes += 1; }});
  seq.need([[0, 10]]);
  seq.close();
  seq.close();
  release();
  await sleep(20);
  assert.equal(changes, 0);
  assert.equal(seq.get(0), undefined);
  assert.equal(calls.length, 1);
}

{
  let attempts = 0;
  const {store, calls} = rowsFixture(call => {
    attempts += 1;
    if (attempts === 1) return Promise.reject(new Error('down'));
    return Promise.resolve(answer(call));
  });
  const seq = store.open('item-1', {watch: false});
  seq.need([[0, 5]]);
  await sleep(1100);
  assert.equal(calls.length, 2, 'a failed fetch is tried again');
  assert.equal(seq.get(0), 'row-0');

  const failing = rowsFixture(() => Promise.reject(new Error('down')));
  const other = failing.store.open('item-1', {watch: false});
  other.need([[0, 5]]);
  await sleep(10);
  other.close();
  await sleep(1100);
  assert.equal(failing.calls.length, 1, 'a closed sequence is not retried');
}

// ── list: the parts of the virtual list that need no layout ──────────────
{
  const element = () => ({style: {}, addEventListener() {}, removeEventListener() {}});
  const ok = {viewport: element(), content: element(), rowHeight: 20, create: () => element(), render() {}};
  for (const missing of ['viewport', 'content', 'rowHeight', 'create', 'render']) {
    const incomplete = {...ok};
    delete incomplete[missing];
    const {afui} = sandbox();
    assert.throws(() => afui.list(incomplete), {name: 'TypeError'}, missing);
  }
  const {afui} = sandbox();
  assert.throws(() => afui.list({...ok, rowHeight: 0}), {name: 'TypeError'});
  const list = afui.list(ok);
  list.setCount(100000);
  assert.equal(list.clamped, false);
  list.setCount(10000000);
  assert.equal(list.clamped, true, 'ten million rows of 20px is past the element height a browser allows');
  assert.equal(ok.content.style.height, '15000000px');
  list.destroy();
}


/* ── decide: the Provider's declarations, bound to the request channel ────
 *
 * Exact match, an unrecognised declaration bound to nothing, one answer,
 * every control disabled on a press, the Provider's pending words, and a
 * refusal that gives the controls back. */
{
  const control = declared => {
    const attributes = {'data-reviewer-decision': declared};
    const listeners = {};
    return {
      attributes,
      disabled: false,
      getAttribute: name => attributes[name] ?? null,
      setAttribute: (name, value) => { attributes[name] = value; },
      removeAttribute: name => { delete attributes[name]; },
      addEventListener: (name, handler) => { listeners[name] = handler; },
      press() { listeners.click?.({preventDefault() {}}); },
      bound: () => typeof listeners.click === 'function',
    };
  };
  const approve = control('approve');
  const refuse = control('refuse');
  const near = control('approve-all');
  const line = {textContent: ''};
  const body = {dataset: {}};
  const {afui} = sandbox({document: {
    body,
    querySelectorAll: selector => {
      assert.equal(selector, '[data-reviewer-decision]');
      return [approve, refuse, near];
    },
    querySelector: selector => {
      assert.equal(selector, '[data-reviewer-decision-status]');
      return line;
    },
  }});
  const sent = [];
  let answer;
  const client = {request: payload => {
    sent.push(payload);
    return new Promise((resolve, reject) => { answer = {resolve, reject}; });
  }};
  const binding = {
    attribute: 'data-reviewer-decision',
    status_attribute: 'data-reviewer-decision-status',
    decisions: {
      approve: {payload: {answer: 'approve'}, pending_text: 'Approving'},
      refuse: {payload: {answer: 'refuse'}},
    },
  };
  assert.throws(() => afui.decide(client, {...binding, attribute: 'x"]'}), {code: 'ui_decisions_invalid'});
  const decided = afui.decide(client, binding);
  assert.equal(near.bound(), false, 'an undeclared declaration is bound to nothing');

  approve.press();
  same(sent, [{answer: 'approve'}]);
  assert.equal(body.dataset.afuiDecisionPending, 'approve');
  assert.equal(line.textContent, 'Approving');
  for (const each of [approve, refuse, near]) {
    assert.equal(each.disabled, true);
    assert.equal(each.attributes['aria-disabled'], 'true');
  }
  refuse.press();
  assert.equal(sent.length, 1, 'one answer in flight at a time');

  // A refusal is not an answer: the controls come back with the Provider's words.
  answer.reject({code: 'ui_request_rejected', message: 'Not now'});
  await new Promise(resolve => setTimeout(resolve, 0));
  assert.equal(body.dataset.afuiDecisionPending, undefined);
  assert.equal(line.textContent, 'Not now');
  assert.equal(approve.disabled, false);

  refuse.press();
  same(sent, [{answer: 'approve'}, {answer: 'refuse'}]);
  assert.equal(line.textContent, 'Not now', 'no words the Provider did not give');
  answer.resolve({accepted: true});
  same(await decided, {declared: 'refuse', result: {accepted: true}});
  approve.press();
  assert.equal(sent.length, 2, 'nothing is sent after an answer is accepted');
  assert.equal(approve.disabled, true);
}

for (const close of closers) close();
