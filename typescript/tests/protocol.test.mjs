import assert from "node:assert/strict";
import { test } from "node:test";
import { jsonProgress } from "agent-first-data";
import { createPageSession, createViewSession, UiError } from "../dist/src/index.js";
import { encodeFrame, decodeFrame } from "../dist/src/protocol.js";

test("preserves unknown fields and large integer identifiers", () => {
  const progress = {event: "future_event", request_id: 9007199254740993n, extra: "你好"};
  const frame = encodeFrame(jsonProgress(progress).build());
  assert.deepEqual(decodeFrame(frame.subarray(0, -1)), progress);
});

test("rejects oversized outbound UTF-8 without truncation", () => {
  const progress = {event: "value", key: "test", payload: "界".repeat(400000)};
  assert.throws(() => encodeFrame(jsonProgress(progress).build()), RangeError);
});

test("separates Page and View callbacks", () => {
  assert.throws(() => createPageSession().on("edit", () => {}), TypeError);
  assert.throws(() => createViewSession().on("message", () => {}), TypeError);
});

test("an error carries every field of the one error shape", () => {
  const error = new UiError("demo_item_busy", "The item is being edited", {
    hint: "Try again", retryable: true, class: "conflict", details: {holder: "console"}, retry_after_ms: 1500,
  });
  const body = {
    code: "demo_item_busy", message: "The item is being edited", retryable: true, class: "conflict",
    hint: "Try again", details: {holder: "console"}, retry_after_ms: 1500,
  };
  assert.deepEqual(error.toJSON(), body);
  assert.deepEqual(UiError.fromJSON(body).toJSON(), body);
  assert.equal(new UiError("code", "message").class, "internal");
  assert.throws(() => new UiError("code", "message", {class: "busy"}), TypeError);
});
