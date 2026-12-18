import { once } from "node:events";
import { Audience, createPageSession, createViewSession, UiError } from "../dist/src/index.js";

async function page() {
  const session = createPageSession();
  const echoed = Promise.withResolvers();
  const publish = (selection) => session.publishValue("state", {
    items: [{id: "item-1", count: 8}], selection,
    credential_received: process.env.EXPLICIT_CREDENTIAL_SECRET === "fixture-explicit-credential",
    ambient_present: "AFUI_PARENT_CANARY_SECRET" in process.env,
    process_id: process.pid,
  });
  session.on("focus", (event) => publish(event.values));
  // What the Provider has heard from participants, reported by the `heard` operation.
  const heard = {participants: [], participant_values: [], message: null};
  session.on("participants", (event) => { heard.participants = event.participants; });
  session.on("participant_values", (event) => { heard.participant_values = Object.keys(event.values).sort(); });
  session.on("message", (event) => { heard.message = event.payload; });
  for (const kind of ["participant_restarted", "participant_fell_behind"]) {
    session.on(kind, (event) => session.startParticipant(event.participant_id, {started: event.participant_id}));
  }
  let watched = new Set();
  session.on("watched", (event) => {
    if (event.keys.includes("ticket") && !watched.has("ticket")) {
      session.publishValue("ticket", {watched: "ticket"}, Audience.watching("ticket"));
    }
    watched = new Set(event.keys);
  });
  session.on("bytes_revoked", () => session.publishValue("revoked", true));
  session.onRequest(async (request) => {
    const { operation, payload } = request.payload;
    switch (operation) {
      case "defer":
        request.progress({waiting: true});
        await Promise.race([echoed.promise, once(request.signal, "abort")]);
        break;
      case "echo":
        request.result(payload);
        echoed.resolve();
        break;
      case "refuse":
        throw new UiError("fixture_refused", "The fixture declined the request", {
          hint: "Try again", retryable: true, class: "conflict", details: { holder: "console" }, retry_after_ms: 1500,
        });
      case "wait_cancel":
        request.progress({waiting: true});
        await once(request.signal, "abort");
        if (request.progress({late: true}) || request.result({late: true})) {
          throw new Error("Cancelled request replied");
        }
        session.sendMessage({cancelled: request.request_id});
        break;
      case "shelf":
        session.publishValue("shelf", {shared: true});
        session.publishValue("shelf", {watched: true}, Audience.watching("shelf"));
        return {published: true};
      case "notify":
        session.sendMessage({to: "ticket"}, Audience.watching("ticket"));
        return {notified: true};
      case "ask": {
        const progress = [];
        const answer = await session.requestParticipant(request.participant_id, {question: "answer"}, {
          timeoutMs: 10000, onProgress: (payload) => progress.push(payload),
        });
        return {...answer, progress};
      }
      case "ask_withdraw": {
        const controller = new AbortController();
        const asked = session.requestParticipant(request.participant_id, {question: "withdraw"}, {
          timeoutMs: 10000, signal: controller.signal,
        });
        controller.abort(new Error("withdrawn"));
        try {
          await asked;
        } catch (error) {
          return {withdrawn: error?.message === "withdrawn"};
        }
        return {withdrawn: false};
      }
      case "offer": {
        const offer = await session.offerBytes({memory: {data: Buffer.from("hello bytes")}}, "text/plain", {
          revokeOnRelease: true,
        });
        return {reference: offer.reference};
      }
      case "read": {
        const bytes = await session.readAllBytes(request.participant_id, request.payload.ref_id);
        session.releaseBytes(request.participant_id, request.payload.ref_id);
        return {text: Buffer.from(bytes).toString("utf8")};
      }
      case "heard":
        return {...heard};
      case "link":
        try {
          await session.openExternal("https://example.com/");
        } catch (error) {
          if (error instanceof UiError) return {code: error.code, class: error.class};
          throw error;
        }
        return {code: null};
      case "withdraw":
        try {
          await session.requestFocus({"inspector:item": "item-0"}, undefined, {signal: AbortSignal.timeout(3000)});
        } catch (error) {
          return {withdrawn: error?.name === "TimeoutError"};
        }
        return {withdrawn: false};
      case "navigate": {
        request.result({requested: true});
        const answers = await Promise.all(Array.from({length: 40}, (_, index) =>
          session.requestFocus({"inspector:item": `item-${index + 1}`})
        ));
        if (!answers.every(Boolean)) throw new Error("The fixture focus request was declined");
        session.close();
        break;
      }
    }
    return payload;
  });
  await session.run(() => publish({}));
}

async function view() {
  const session = createViewSession();
  const note = (text) => session.sendView([{update_data_model: {path: "/note", value: text}}]);
  session.on("edit", (event) => note(`edited ${event.path} to ${event.value}`));
  session.on("view_rejected", () => note("rejected"));
  session.on("focus", (event) => {
    if (event.values["demo:item"]) {
      session.setWaiting(false);
      note(`host focused ${event.values["demo:item"]}`);
    }
  });
  session.on("fault", (event) => {
    const severity = event.fatal ? "fatal" : "not fatal";
    note(`fault ${event.code} ${severity} at '${event.path}' of ${event.panel}`);
  });
  session.onAction(async (request) => {
    note(`heard ${request.payload.context.field}`);
    session.setWaiting(true);
    request.result({code: "heard", detail: {field: request.data_model.field}});
    session.sendView([{update_data_model: {path: "/x", value: 1}}], "missing");
    if (await session.requestFocus({"demo:item": "item-1"}, "inventory")) note("focus True");
  });
  await session.run(() => session.sendView([
    {update_data_model: {value: {note: "ready", field: ""}}},
    {update_components: {components: [
      {id: "root", component: "Section", title: "Edit", children: ["field"]},
      {id: "field", component: "TextInput", label: "Field", value: {"@path": "/field"}},
    ]}},
    {update_view: {content: ["root"]}},
  ], "inventory"));
}

async function probe() {
  const session = createPageSession();
  session.on("focus", (event) => {
    if (event.future_field?.probe !== true) {
      session.fail("fixture_missing_field", "The host probe was absent");
      return;
    }
    try {
      session.publishValue("oversized", "界".repeat(400_000));
    } catch (error) {
      if (!(error instanceof RangeError)) throw error;
      console.log("oversized frame rejected locally");
      console.warn("structured logger");
      session.log("info", "safe fields", {credential_secret: "fixture-logging-canary"});
      session.finish({probe: "ok"});
      return;
    }
    session.fail("fixture_frame_limit", "The oversized frame was accepted");
  });
  await session.run();
}

async function fail() {
  const session = createPageSession();
  session.on("focus", () => session.fail("fixture_failed", "Fixture requested failure"));
  await session.run();
}

await {page, view, probe, fail}[process.argv[2]]();
