import assert from "node:assert/strict";
import { test } from "node:test";
import { Audience, createPageSession, UiError } from "../dist/src/index.js";

/** A session whose frames are kept, not written, and whose host answers are given by hand. */
function session() {
  const page = createPageSession();
  const sent = [];
  page.send = (event) => sent.push(event);
  const answer = (fields) => page.dispatch({event: "host_result", ...fields});
  return {page, sent, answer};
}

test("every host method goes through the one request", async () => {
  const {page, sent, answer} = session();
  const opened = page.openExternal("https://example.com/");
  assert.deepEqual(sent.at(-1), {
    event: "host_request", request_id: 1, method: {open_external: {url: "https://example.com/"}},
  });
  answer({request_id: 1, result: {open_external: {}}});
  assert.equal(await opened, undefined);

  const focused = page.requestFocus({"demo:item": "a"}, "inventory");
  assert.deepEqual(sent.at(-1).method, {focus: {values: {"demo:item": "a"}, panel: "inventory"}});
  answer({request_id: 2, result: {focus: {accepted: true}}});
  assert.equal(await focused, true);

  const refused = page.requestHost("open_external", {url: "https://example.com/"});
  answer({request_id: 3, error: {
    code: "ui_request_unsupported", message: "no host answers it", retryable: false, class: "unsupported",
  }});
  await assert.rejects(refused, (error) => error instanceof UiError && error.code === "ui_request_unsupported");
  assert.equal(sent.filter((event) => event.event === "host_cancel").length, 0);
});

test("aborting withdraws the request, tells the host, and frees its turn", async () => {
  const {page, sent, answer} = session();
  const controller = new AbortController();
  const calls = Array.from({length: 32}, (_, index) =>
    page.requestFocus({"demo:item": index}, undefined, index === 0 ? {signal: controller.signal} : {}));
  const waiting = page.requestFocus({"demo:item": 32});
  assert.equal(sent.length, 32, "the 33rd request waits its turn");
  controller.abort(new Error("withdrawn"));
  await assert.rejects(calls[0], /withdrawn/);
  assert.deepEqual(sent[32], {event: "host_cancel", request_id: 1});
  assert.equal(sent[33].request_id, 33, "the freed turn goes to the waiting request");
  // An answer that crossed the withdrawal changes nothing.
  answer({request_id: 1, result: {focus: {accepted: true}}});
  for (let id = 2; id <= 33; id++) answer({request_id: id, result: {focus: {accepted: true}}});
  assert.ok((await Promise.all([...calls.slice(1), waiting])).every(Boolean));
  page.close();
});

test("an audience reaches the wire as one key, for a value and a message to the watchers of a key", () => {
  const {page, sent} = session();
  page.publishValue("ticket", {open: true}, Audience.watching("ticket"));
  page.sendMessage({to: "ticket"}, Audience.watching("ticket"));
  page.sendMessage({to: "console"}, Audience.participant("console"));
  page.sendMessage({to: "everyone"}, Audience.all());
  page.publishValue("state", 1);
  assert.deepEqual(sent, [
    {event: "value", key: "ticket", payload: {open: true}, audience: {watching: {key: "ticket"}}},
    {event: "message", payload: {to: "ticket"}, audience: {watching: {key: "ticket"}}},
    {event: "message", payload: {to: "console"}, audience: {participant: {participant_id: "console"}}},
    {event: "message", payload: {to: "everyone"}, audience: {all: {}}},
    {event: "value", key: "state", payload: 1},
  ]);
});

test("publishing null and clearing a key send separate events", () => {
  const {page, sent} = session();
  const audience = Audience.watching("selection");
  page.publishValue("selection", null, audience);
  page.clearValue("selection", audience);
  assert.deepEqual(sent, [
    {event: "value", key: "selection", payload: null, audience},
    {event: "value_clear", key: "selection", audience},
  ]);
});

test("a participant request hears its progress and resolves with the participant's answer", async () => {
  const {page, sent} = session();
  const progress = [];
  const asked = page.requestParticipant("console", {question: "answer"}, {
    timeoutMs: 10000, onProgress: (payload) => progress.push(payload),
  });
  assert.deepEqual(sent.at(-1), {
    event: "participant_request", request_id: 1, participant_id: "console", payload: {question: "answer"}, timeout_ms: 10000,
  });
  page.dispatch({event: "participant_progress", request_id: 1, payload: {thinking: true}});
  page.dispatch({event: "participant_result", request_id: 1, payload: {answer: "console"}});
  assert.deepEqual(await asked, {answer: "console"});
  assert.deepEqual(progress, [{thinking: true}]);

  const left = page.requestParticipant("console", null, {timeoutMs: 1});
  page.dispatch({event: "participant_result", request_id: 2, error: {
    code: "ui_participant_left", message: "The viewer left", retryable: false, class: "unavailable",
  }});
  await assert.rejects(left, (error) => error instanceof UiError && error.code === "ui_participant_left");
  await assert.rejects(page.requestParticipant("console", null, {timeoutMs: 0}), TypeError);
});

test("aborting a participant request withdraws it and nothing it answers afterwards counts", async () => {
  const {page, sent} = session();
  const controller = new AbortController();
  const asked = page.requestParticipant("console", {question: "withdraw"}, {
    timeoutMs: 10000, signal: controller.signal, onProgress: () => assert.fail("no progress after withdrawal"),
  });
  controller.abort(new Error("withdrawn"));
  await assert.rejects(asked, /withdrawn/);
  assert.deepEqual(sent.at(-1), {event: "participant_cancel", request_id: 1});
  page.dispatch({event: "participant_progress", request_id: 1, payload: {late: true}});
  page.dispatch({event: "participant_result", request_id: 1, payload: {late: true}});
  const next = page.requestParticipant("console", null, {timeoutMs: 10});
  assert.equal(sent.at(-1).request_id, 2, "viewer requests count on their own");
  page.close();
  await assert.rejects(next, /closed/);
});

test("an offer sends its bytes as base64 and resolves with the reference the host answers", async () => {
  const {page, sent} = session();
  const offered = page.offerBytes({memory: {data: Buffer.from("hello bytes")}}, "text/plain", {
    revokeOnRelease: true,
  });
  assert.deepEqual(sent.at(-1), {
    event: "bytes_offer", offer_id: 1, media_type: "text/plain", revoke_on_release: true,
    source: {memory: {data_base64: Buffer.from("hello bytes").toString("base64")}},
  });
  const reference = {ref_id: "b-1", media_type: "text/plain", size_bytes: 11, url: null};
  page.dispatch({event: "bytes_offered", offer_id: 1, reference});
  const offer = await offered;
  assert.deepEqual(offer.reference, reference);
  assert.equal(offer.offerId, 1);
  assert.ok(offer.live);
  page.dispatch({event: "bytes_revoked", offer_id: 1});
  assert.equal(offer.live, false);
  offer.withdraw();
  assert.equal(sent.at(-1).event, "bytes_offer", "a revoked offer is not withdrawn again");

  const growing = page.offerBytes({growing: {sequential: true}}, "text/plain");
  page.dispatch({event: "bytes_offered", offer_id: 2, reference: {ref_id: "b-2", media_type: "text/plain"}});
  const stream = await growing;
  stream.append(Buffer.from("more"));
  stream.finish();
  stream.withdraw();
  assert.deepEqual(sent.slice(-4), [
    {event: "bytes_offer", offer_id: 2, media_type: "text/plain", source: {growing: {sequential: true}}},
    {event: "bytes_append", offer_id: 2, data_base64: Buffer.from("more").toString("base64")},
    {event: "bytes_finish", offer_id: 2},
    {event: "bytes_withdraw", offer_id: 2},
  ]);
  assert.throws(() => stream.append(Buffer.from("late")), /ended/);

  const refused = page.offerBytes({file: {path: "/tmp/item.txt"}}, "text/plain");
  page.dispatch({event: "bytes_offered", offer_id: 3, error: {
    code: "runtime_blob", message: "No bytes policy", retryable: false, class: "unsupported",
  }});
  await assert.rejects(refused, (error) => error instanceof UiError && error.code === "runtime_blob");
});

test("a read resolves with the decoded bytes, and reading all follows the chunks to the end", async () => {
  const {page, sent} = session();
  const read = page.readBytes("console", "r-1", 0, 4);
  assert.deepEqual(sent.at(-1), {
    event: "bytes_read", read_id: 1, participant_id: "console", ref_id: "r-1", offset: 0, max_len: 4,
  });
  page.dispatch({event: "bytes_chunk", read_id: 1, data_base64: Buffer.from("hell").toString("base64"), end: false});
  const chunk = await read;
  assert.equal(Buffer.from(chunk.data).toString(), "hell");
  assert.equal(chunk.end, false);

  const all = page.readAllBytes("console", "r-1", {chunkBytes: 4});
  page.dispatch({event: "bytes_chunk", read_id: 2, data_base64: Buffer.from("hell").toString("base64"), end: false});
  await new Promise(setImmediate);
  assert.equal(sent.at(-1).offset, 4);
  page.dispatch({event: "bytes_chunk", read_id: 3, data_base64: Buffer.from("o").toString("base64"), end: true});
  assert.equal(Buffer.from(await all).toString(), "hello");
  page.releaseBytes("console", "r-1");
  assert.deepEqual(sent.at(-1), {event: "bytes_release", participant_id: "console", ref_id: "r-1"});

  const controller = new AbortController();
  const withdrawn = page.readBytes("console", "r-1", 0, 4, {signal: controller.signal});
  controller.abort(new Error("withdrawn"));
  await assert.rejects(withdrawn, /withdrawn/);
  assert.deepEqual(sent.at(-1), {event: "bytes_read_cancel", read_id: 4});
});
