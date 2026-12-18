import { closeSync, openSync, writeSync } from "node:fs";
import { jsonError, jsonLog, jsonProgress, jsonResult, redactedValue, type Event } from "agent-first-data";
import {
  decodeFrame, encodeFrame, MAX_FRAME_BYTES,
  type ActionFields, type Audience, type BytesReference, type BytesSourceFrame, type FocusValues,
  type HostMethod, type HostMethods, type ErrorClass, type JsonObject, type JsonValue, type PageEvents,
  type Failure, type ProviderEvent, type RequestId, type ViewEvents,
} from "./protocol.js";

export { Audience } from "./protocol.js";
export type {
  ActionFields, BytesPolicy, BytesReference, BytesSourceFrame, CommonEvents, Contract, ErrorClass, FocusValues,
  HostAnswer, HostEvent, HostMethod, HostMethods, JsonObject, JsonValue, Launch, PageEvents, PageLaunch,
  PanelDeclaration, Failure, ProviderEvent, RequestFields, RequestId, SurfaceDeclaration,
  HostOffer, Participant, ParticipantRole, ViewEvents, ViewLaunch,
} from "./protocol.js";

type Callback<T> = (event: T) => void | Promise<void>;
type Handler = (request: RequestContext) => JsonValue | void | Promise<JsonValue | void>;
type Startup = () => void | Promise<void>;
export interface SessionOptions { unknownEvent?: Callback<JsonObject>; }

const errorClasses: ReadonlySet<string> = new Set([
  "invalid", "denied", "not_found", "conflict", "too_large",
  "internal", "unprocessable", "unsupported", "unavailable",
]);

/**
 * Why a request failed: AFUI's one error shape. Throw it from a request
 * handler, or pass it to `RequestContext.error`, to answer the request with
 * every field; `requestHost` and the helpers built on it reject with it when
 * the host request failed.
 */
export class UiError extends Error {
  readonly code: string;
  readonly hint?: string;
  readonly retryable: boolean;
  readonly class: ErrorClass;
  readonly details?: JsonValue;
  readonly retry_after_ms?: number;

  constructor(code: string, message: string, options: {
    hint?: string; retryable?: boolean; class?: ErrorClass; details?: JsonValue; retry_after_ms?: number;
  } = {}) {
    if (!code || !message) throw new TypeError("An AFUI error requires a code and message");
    const errorClass = options.class ?? "internal";
    if (!errorClasses.has(errorClass)) throw new TypeError(`${errorClass} is not an AFUI error class`);
    const retry_after_ms = options.retry_after_ms;
    if (retry_after_ms !== undefined && (!Number.isSafeInteger(retry_after_ms) || retry_after_ms < 0)) {
      throw new TypeError("retry_after_ms must be a non-negative integer");
    }
    super(message);
    this.name = "UiError";
    this.code = code;
    this.hint = options.hint;
    this.retryable = options.retryable ?? false;
    this.class = errorClass;
    this.details = options.details;
    this.retry_after_ms = retry_after_ms;
  }

  /** The error as the protocol carries it. */
  toJSON(): Failure {
    const body: Failure = {
      code: this.code, message: this.message, retryable: this.retryable, class: this.class,
    };
    if (this.hint !== undefined) body.hint = this.hint;
    if (this.details !== undefined) body.details = this.details;
    if (this.retry_after_ms !== undefined) body.retry_after_ms = this.retry_after_ms;
    return body;
  }

  /** An error the protocol carried. */
  static fromJSON(body: Failure): UiError {
    return new UiError(body.code, body.message, {
      hint: body.hint, retryable: body.retryable, class: body.class,
      details: body.details, retry_after_ms: body.retry_after_ms,
    });
  }
}

export interface RequestContext {
  readonly request_id: RequestId;
  readonly participant_id: string;
  readonly panel?: string;
  readonly payload: JsonValue;
  readonly data_model?: JsonObject;
  readonly signal: AbortSignal;
  progress(payload: JsonValue): boolean;
  result(payload: JsonValue): boolean;
  error(error: UiError): boolean;
}

/** Options for a host request: an `AbortSignal` that withdraws it. */
export interface HostRequestOptions { signal?: AbortSignal; }

/**
 * Options for a request to a participant: how long the participant has to answer, an
 * `AbortSignal` that withdraws it, and a callback for the participant's progress.
 */
export interface ParticipantRequestOptions {
  timeoutMs: number;
  signal?: AbortSignal;
  onProgress?: (payload: JsonValue) => void;
}

/**
 * Where offered bytes come from: an object with one key. `memory` carries
 * them whole, `file` is read by position from an absolute path, and
 * `growing` takes `append` until `finish`; a sequential one releases what a
 * reader has moved past.
 */
export type BytesSource =
  { memory: { data: Uint8Array } } |
  { file: { path: string } } |
  { growing: { sequential?: boolean } };

/** Options for an offer: whether the first reader's release withdraws it. */
export interface OfferOptions { revokeOnRelease?: boolean; }

/** Options for reading a participant's bytes: an `AbortSignal` that withdraws the read. */
export interface ReadOptions { signal?: AbortSignal; }

/** One answered read: the bytes, and whether the source ended with them. */
export interface BytesChunk { data: Uint8Array; end: boolean; }

/** What an offer needs from its session. */
type OfferLink = { send(event: ProviderEvent): void; forget(offerId: number): void };

/**
 * Bytes the script offers the participants, known by `reference` (put it in a
 * value, a message or an answer). The offer stands until `withdraw`, or
 * until a reader releases it when it was made with `revokeOnRelease`
 * (`bytes_revoked` says so).
 */
export class BytesOffer {
  #live = true;

  /** @internal Made by `offerBytes`. */
  constructor(
    readonly offerId: number,
    readonly reference: BytesReference,
    readonly revokeOnRelease: boolean,
    protected readonly link: OfferLink,
  ) {}

  /** Whether the offer still stands. */
  get live(): boolean { return this.#live; }

  /** Withdraw the offer: its reference no longer resolves. Does nothing once it ended. */
  withdraw(): void {
    if (!this.ended()) this.link.send({ event: "bytes_withdraw", offer_id: this.offerId });
  }

  /** @internal Mark the offer ended; true when it already was. */
  ended(): boolean {
    const was = !this.#live;
    this.#live = false;
    this.link.forget(this.offerId);
    return was;
  }
}

/** An offer of a growing source: bytes are added at its end until `finish`. */
export class GrowingBytesOffer extends BytesOffer {
  /** Add bytes at the end of the offer. */
  append(data: Uint8Array): void {
    if (!this.live) throw new Error("The bytes offer has ended");
    this.link.send({ event: "bytes_append", offer_id: this.offerId, data_base64: Buffer.from(data).toString("base64") });
  }

  /** End the source; readers at its end are answered. The offer still stands until withdrawn. */
  finish(): void {
    if (!this.live) throw new Error("The bytes offer has ended");
    this.link.send({ event: "bytes_finish", offer_id: this.offerId });
  }
}

/** One numbered call the script makes and the host answers. */
type Call = {
  open: (id: number) => ProviderEvent;
  cancel?: (id: number) => ProviderEvent;
  /** The answer's value, or throws why it failed. */
  answer: (fields: JsonObject) => unknown;
  progress?: (payload: JsonValue) => void;
  resolve: (value: unknown) => void;
  reject: (error: unknown) => void;
  id?: number;
};

/**
 * The calls of one kind the script numbers itself: each kind counts on its
 * own, holds at most `limit` open, and queues the rest in order.
 */
class Calls {
  private next = 0;
  private readonly open = new Map<number, Call>();
  private readonly queue: Call[] = [];

  constructor(private readonly send: (event: ProviderEvent) => void, private readonly limit: number) {}

  start(call: Call): void {
    this.queue.push(call);
    this.pump();
  }

  progress(id: number, payload: JsonValue): void { this.open.get(id)?.progress?.(payload); }

  settle(id: number, fields: JsonObject): void {
    const call = this.open.get(id);
    if (!call) return;
    this.open.delete(id);
    try { call.resolve(call.answer(fields)); } catch (error) { call.reject(error); }
    this.pump();
  }

  /** End a call that has no answer yet, telling the host if it was sent. */
  withdraw(call: Call, reason: unknown): void {
    const queued = this.queue.indexOf(call);
    if (queued >= 0) {
      this.queue.splice(queued, 1);
    } else if (call.id !== undefined && this.open.get(call.id) === call) {
      this.open.delete(call.id);
      if (call.cancel) this.send(call.cancel(call.id));
      this.pump();
    } else {
      return;
    }
    call.reject(reason);
  }

  close(error: Error): void {
    for (const call of this.queue.splice(0)) call.reject(error);
    for (const call of this.open.values()) call.reject(error);
    this.open.clear();
  }

  private pump(): void {
    while (this.queue.length && this.open.size < this.limit) {
      const call = this.queue.shift()!;
      const id = ++this.next;
      try {
        this.send(call.open(id));
        call.id = id;
        this.open.set(id, call);
      } catch (error) {
        call.reject(error instanceof Error ? error : new Error("The call could not be sent"));
      }
    }
  }
}

function failed(fields: JsonObject): void {
  if (fields.error) throw UiError.fromJSON(fields.error as unknown as Failure);
}

function positiveInteger(value: number, name: string): void {
  if (!Number.isSafeInteger(value) || value < 1) throw new TypeError(`${name} must be a positive integer`);
}

const common = ["focus", "participants", "participant_refused", "bytes_revoked"];
const pageEvents = new Set([...common, "message", "participant_values", "participant_restarted", "participant_fell_behind", "watched"]);
const viewEvents = new Set([...common, "edit", "view_rejected", "fault"]);
/** How many calls of one kind may be open at once; more wait their turn. */
const openLimit = 32;
let pipesOwned = false;

class Session<Events extends object> {
  private readonly callbacks = new Map<string, Callback<never>>();
  private readonly requests = new Map<RequestId, AbortController>();
  private readonly jobs = new Set<Promise<void>>();
  private readonly hostCalls = new Calls((event) => this.send(event), openLimit);
  private readonly participantCalls = new Calls((event) => this.send(event), openLimit);
  private readonly offerCalls = new Calls((event) => this.send(event), Infinity);
  private readonly readCalls = new Calls((event) => this.send(event), openLimit);
  private readonly offers = new Map<number, BytesOffer>();
  private requestHandler?: Handler;
  private output?: number;
  private stopped = false;
  private terminal = false;
  private wake?: () => void;
  private remaining = Buffer.alloc(0);
  private failure?: unknown;

  constructor(
    private readonly requestEvent: "request" | "action",
    private readonly events: Set<string>,
    private readonly options: SessionOptions,
  ) {}

  on<K extends keyof Events & string>(event: K, callback: Callback<Events[K] & { event: K }>): void {
    if (!this.events.has(event)) throw new TypeError("Event is unavailable for this renderer");
    this.callbacks.set(event, callback);
  }

  protected handle(handler: Handler): void { this.requestHandler = handler; }

  protected send(event: ProviderEvent): void { this.write(jsonProgress(event).build()); }

  setWaiting(waiting: boolean): void {
    this.send({ event: "session_waiting", waits_for_decision: waiting });
  }

  log(level: string, message: string, fields?: JsonObject): void {
    this.write(jsonLog(redactedValue({ ...fields, level, message })).build());
  }

  finish(payload: JsonValue): void {
    this.write(jsonResult(redactedValue(payload)).build(), true);
    this.close();
  }

  fail(code: string, message: string, retryable = false): void {
    this.write(jsonError(code, message).retryableIf(retryable).build(), true);
    this.close();
  }

  /**
   * Ask a host, by method name and that method's body, and resolve with its
   * result. Rejects with a `UiError` when the request failed,
   * `ui_request_unsupported` when no host offers the method. When `signal`
   * aborts first the request is withdrawn, the host is told, and the promise
   * rejects with the signal's reason. At most 32 host requests are open at
   * once; more wait their turn, in order.
   */
  requestHost<M extends HostMethod>(
    method: M, body: HostMethods[M]["body"], options: HostRequestOptions = {},
  ): Promise<HostMethods[M]["result"]> {
    return this.call(this.hostCalls, {
      open: (id) => ({ event: "host_request", request_id: id, method: { [method]: body } }),
      cancel: (id) => ({ event: "host_cancel", request_id: id }),
      answer: (fields) => {
        failed(fields);
        return (fields.result as JsonObject | undefined)?.[method] ?? {};
      },
    }, options.signal);
  }

  /**
   * Offer bytes the participants can read, under the launch configuration's
   * `bytes_policy`, and resolve with the offer once the host has a reference
   * for it. Memory bytes are given raw. Rejects with a `UiError` when the
   * offer is refused (`runtime_blob` without a `bytes_policy`).
   */
  offerBytes(source: { growing: { sequential?: boolean } }, mediaType: string, options?: OfferOptions):
    Promise<GrowingBytesOffer>;
  offerBytes(source: BytesSource, mediaType: string, options?: OfferOptions): Promise<BytesOffer>;
  offerBytes(source: BytesSource, mediaType: string, options: OfferOptions = {}): Promise<BytesOffer> {
    let frame: BytesSourceFrame;
    if ("memory" in source) frame = { memory: { data_base64: Buffer.from(source.memory.data).toString("base64") } };
    else if ("file" in source) frame = { file: { path: source.file.path } };
    else frame = { growing: source.growing.sequential ? { sequential: true } : {} };
    const revokeOnRelease = options.revokeOnRelease ?? false;
    const link: OfferLink = { send: (event) => this.send(event), forget: (id) => this.offers.delete(id) };
    return this.call(this.offerCalls, {
      open: (id) => ({
        event: "bytes_offer", offer_id: id, media_type: mediaType, source: frame,
        ...(revokeOnRelease ? { revoke_on_release: true } : {}),
      }),
      answer: (fields) => {
        failed(fields);
        const id = fields.offer_id as number;
        const reference = fields.reference as unknown as BytesReference;
        const offer = "growing" in frame
          ? new GrowingBytesOffer(id, reference, revokeOnRelease, link)
          : new BytesOffer(id, reference, revokeOnRelease, link);
        this.offers.set(id, offer);
        return offer;
      },
    });
  }

  /**
   * Read up to `maxLen` bytes at `offset` of a reference a participant offered,
   * such as the `ref` of a file a `FileInput` holds. Rejects with a `UiError`
   * when the read failed (`ui_bytes_connection_lost` is retryable). When
   * `signal` aborts first the read is withdrawn and the promise rejects with
   * the signal's reason. At most 32 reads are open at once; more wait their turn.
   */
  readBytes(participantId: string, refId: string, offset: number, maxLen: number, options: ReadOptions = {}):
    Promise<BytesChunk> {
    if (!Number.isSafeInteger(offset) || offset < 0) {
      return Promise.reject(new TypeError("offset must be a non-negative integer"));
    }
    try { positiveInteger(maxLen, "maxLen"); } catch (error) { return Promise.reject(error); }
    return this.call(this.readCalls, {
      open: (id) => ({
        event: "bytes_read", read_id: id, participant_id: participantId, ref_id: refId, offset, max_len: maxLen,
      }),
      cancel: (id) => ({ event: "bytes_read_cancel", read_id: id }),
      answer: (fields): BytesChunk => {
        failed(fields);
        return { data: Buffer.from(fields.data_base64 as string, "base64"), end: fields.end === true };
      },
    }, options.signal);
  }

  /** Read all of a reference a participant offered, `chunkBytes` at a time, from its start to its end. */
  async readAllBytes(participantId: string, refId: string, options: ReadOptions & { chunkBytes?: number } = {}):
    Promise<Uint8Array> {
    const chunks: Uint8Array[] = [];
    let offset = 0;
    for (;;) {
      const chunk = await this.readBytes(participantId, refId, offset, options.chunkBytes ?? 65536, options);
      chunks.push(chunk.data);
      offset += chunk.data.length;
      if (chunk.end) return Buffer.concat(chunks);
    }
  }

  /** Tell a participant the script no longer needs a reference it offered. */
  releaseBytes(participantId: string, refId: string): void {
    this.send({ event: "bytes_release", participant_id: participantId, ref_id: refId });
  }

  /** A request to one participant; the page session offers it as `requestParticipant`. */
  protected participantRequest(participantId: string, payload: JsonValue, options: ParticipantRequestOptions): Promise<JsonValue> {
    try { positiveInteger(options.timeoutMs, "timeoutMs"); } catch (error) { return Promise.reject(error); }
    return this.call(this.participantCalls, {
      open: (id) => ({
        event: "participant_request", request_id: id, participant_id: participantId, payload, timeout_ms: options.timeoutMs,
      }),
      cancel: (id) => ({ event: "participant_cancel", request_id: id }),
      progress: options.onProgress,
      answer: (fields) => {
        failed(fields);
        return fields.payload ?? null;
      },
    }, options.signal);
  }

  /** Start a numbered call and settle with its answer, or withdraw it when `signal` aborts first. */
  private call<T>(calls: Calls, call: Omit<Call, "resolve" | "reject" | "id">, signal?: AbortSignal): Promise<T> {
    if (this.stopped) return Promise.reject(new Error("The AFUI session is closed"));
    if (signal?.aborted) return Promise.reject(signal.reason);
    return new Promise<T>((resolve, reject) => {
      const withdraw = () => calls.withdraw(entry, signal!.reason);
      const entry: Call = {
        ...call,
        resolve: (value) => {
          signal?.removeEventListener("abort", withdraw);
          resolve(value as T);
        },
        reject: (error) => {
          signal?.removeEventListener("abort", withdraw);
          reject(error);
        },
      };
      signal?.addEventListener("abort", withdraw, { once: true });
      calls.start(entry);
    });
  }

  /** Ask a host to take focus from `panel`, the default panel when absent: `requestHost` with `focus`. */
  async requestFocus(values: FocusValues, panel?: string, options: HostRequestOptions = {}): Promise<boolean> {
    const body = panel === undefined ? { values } : { values, panel };
    return (await this.requestHost("focus", body, options)).accepted;
  }

  /** Ask a host to open a plain `http` or `https` URL: `requestHost` with `open_external`. */
  async openExternal(url: string, options: HostRequestOptions = {}): Promise<void> {
    await this.requestHost("open_external", { url }, options);
  }

  close(): void {
    if (this.stopped) return;
    this.stopped = true;
    const error = new Error("The AFUI session is closed");
    for (const controller of this.requests.values()) controller.abort();
    for (const calls of [this.hostCalls, this.participantCalls, this.offerCalls, this.readCalls]) calls.close(error);
    this.wake?.();
  }

  async run(startup?: Startup): Promise<void> {
    if (pipesOwned || this.stopped) throw new Error("The AFUI protocol pipes are unavailable");
    this.output = openSync("/dev/fd/1", "w");
    pipesOwned = true;
    const input = process.stdin;
    const restoreStdout = this.redirect(process.stdout, "info");
    const restoreStderr = this.redirect(process.stderr, "error");
    const ended = new Promise<void>((resolve) => { this.wake = resolve; });
    const onEnd = () => {
      if (this.remaining.length) this.receive(Buffer.from("\n"));
      this.close();
    };
    const onError = (error: unknown) => {
      this.failure = error;
      this.close();
    };
    const onData = (chunk: Buffer) => this.receive(chunk);
    try {
      input.on("data", onData).once("end", onEnd).once("error", onError);
      await startup?.();
      await ended;
      if (this.failure) throw this.failure;
    } catch {
      if (!this.terminal) this.fail("provider_session_failed", "The Provider session failed");
    } finally {
      this.close();
      input.off("data", onData).off("end", onEnd).off("error", onError);
      input.pause();
      await Promise.allSettled(this.jobs);
      restoreStderr();
      restoreStdout();
      closeSync(this.output);
      this.output = undefined;
      pipesOwned = false;
    }
  }

  private write(event: Event, terminal = false): void {
    if (this.terminal || (this.stopped && !terminal)) return;
    if (this.output === undefined) throw new Error("The AFUI session must be running");
    const line = encodeFrame(event);
    for (let offset = 0; offset < line.length;) {
      const written = writeSync(this.output, line, offset, line.length - offset);
      if (written === 0) throw new Error("The AFUI stdout pipe could not be written");
      offset += written;
    }
    this.terminal = terminal;
  }

  private redirect(stream: NodeJS.WriteStream, level: string): () => void {
    const previous = stream.write;
    stream.write = ((chunk: string | Uint8Array, ...args: unknown[]) => {
      const message = (typeof chunk === "string" ? chunk : Buffer.from(chunk).toString("utf8")).trimEnd();
      if (message) this.log(level, message);
      const callback = args.find((arg): arg is () => void => typeof arg === "function");
      if (callback) queueMicrotask(callback);
      return true;
    }) as NodeJS.WriteStream["write"];
    return () => { stream.write = previous; };
  }

  private receive(chunk: Buffer): void {
    try {
      const data = Buffer.concat([this.remaining, chunk]);
      let start = 0;
      for (let end = data.indexOf(10); end >= 0; end = data.indexOf(10, start)) {
        const line = data.subarray(start, end - Number(data[end - 1] === 13));
        const event = decodeFrame(line);
        if (event && !this.stopped) this.dispatch(event);
        start = end + 1;
      }
      this.remaining = data.subarray(start);
      if (this.remaining.length > MAX_FRAME_BYTES + 1) throw new RangeError("AFUI frame too large");
    } catch (error) {
      this.failure = error;
      this.close();
    }
  }

  private job(task: () => Promise<void>): void {
    const job = Promise.resolve().then(task);
    this.jobs.add(job);
    void job.then(
      () => { this.jobs.delete(job); },
      (error: unknown) => { this.jobs.delete(job); this.failure = error; this.close(); },
    );
  }

  private dispatch(fields: JsonObject): void {
    const event = fields.event;
    if (typeof event !== "string") return;
    if (event === "cancel") {
      this.requests.get(fields.request_id as RequestId)?.abort();
    } else if (event === "host_result") {
      this.hostCalls.settle(fields.request_id as number, fields);
    } else if (event === "participant_progress") {
      this.participantCalls.progress(fields.request_id as number, fields.payload);
    } else if (event === "participant_result") {
      this.participantCalls.settle(fields.request_id as number, fields);
    } else if (event === "bytes_offered") {
      this.offerCalls.settle(fields.offer_id as number, fields);
    } else if (event === "bytes_chunk") {
      this.readCalls.settle(fields.read_id as number, fields);
    } else if (event === this.requestEvent) {
      this.dispatchRequest(fields as unknown as ActionFields);
    } else {
      if (event === "bytes_revoked") this.offers.get(fields.offer_id as number)?.ended();
      const callback = this.events.has(event)
        ? this.callbacks.get(event) as Callback<JsonObject> | undefined : this.options.unknownEvent;
      if (callback) this.job(async () => {
        try { await callback(fields); }
        catch { this.log("error", "The Provider event handler failed"); }
      });
    }
  }

  private dispatchRequest(fields: ActionFields): void {
    const id = fields.request_id;
    if (this.requests.has(id)) return;
    const controller = new AbortController();
    this.requests.set(id, controller);
    let settled = false;
    const reply = (event: ProviderEvent, terminal: boolean): boolean => {
      if (settled || controller.signal.aborted || this.stopped) return false;
      this.send(event);
      settled = terminal;
      return true;
    };
    const context: RequestContext = {
      request_id: id, participant_id: fields.participant_id, panel: fields.panel,
      payload: fields.payload, data_model: fields.data_model, signal: controller.signal,
      progress: (payload) => reply({ event: "request_progress", request_id: id, payload }, false),
      result: (payload) => reply({ event: "request_result", request_id: id, payload }, true),
      error: (error) => {
        if (!(error instanceof UiError)) throw new TypeError("An AFUI request is answered with a UiError");
        return reply({ event: "request_error", request_id: id, error: error.toJSON() }, true);
      },
    };
    this.job(async () => {
      try {
        if (controller.signal.aborted) return;
        if (this.requestHandler) context.result((await this.requestHandler(context)) ?? null);
        else context.error(new UiError("provider_request_unhandled", "The Provider has no handler", {
          class: "unsupported",
        }));
      } catch (error) {
        context.error(error instanceof UiError ? error
          : new UiError("provider_handler_failed", "The Provider handler failed"));
      } finally {
        this.requests.delete(id);
      }
    });
  }
}

export class PageSession extends Session<PageEvents> {
  constructor(options: SessionOptions = {}) { super("request", pageEvents, options); }
  onRequest(handler: Handler): void { this.handle(handler); }

  /** Publish the value of `key`, to every participant unless an `audience` says whom. */
  publishValue(key: string, payload: JsonValue, audience?: Audience): void {
    this.send(audience ? { event: "value", key, payload, audience } : { event: "value", key, payload });
  }

  /** Remove a published key for the given audience. */
  clearValue(key: string, audience?: Audience): void {
    this.send(audience ? { event: "value_clear", key, audience } : { event: "value_clear", key });
  }

  /** Send an ordered message, to every participant unless an `audience` says whom. */
  sendMessage(payload: JsonValue, audience?: Audience): void {
    this.send(audience ? { event: "message", payload, audience } : { event: "message", payload });
  }

  /**
   * Hand a participant that started from nothing (`participant_restarted`) its full
   * state as one ordered message, and open the gate for it when the launch
   * is `gated`; otherwise an ordinary message to that participant.
   */
  startParticipant(participantId: string, payload: JsonValue): void {
    this.send({ event: "start_participant", participant_id: participantId, payload });
  }

  /**
   * Ask one participant and resolve with its answer; `onProgress` hears the
   * participant's progress. Rejects with a `UiError` when there is no answer
   * (`ui_request_timeout` after `timeoutMs`, `ui_request_unhandled`,
   * `ui_participant_left`). When `signal` aborts first the request is withdrawn,
   * the participant is told, and the promise rejects with the signal's reason. At
   * most 32 participant requests are open at once; more wait their turn.
   */
  requestParticipant(participantId: string, payload: JsonValue, options: ParticipantRequestOptions): Promise<JsonValue> {
    return this.participantRequest(participantId, payload, options);
  }
}

export class ViewSession extends Session<ViewEvents> {
  constructor(options: SessionOptions = {}) { super("action", viewEvents, options); }
  onAction(handler: Handler): void { this.handle(handler); }
  sendView(messages: JsonObject[], panel?: string): void {
    this.send({ event: "view", messages, panel });
  }
}

export function createPageSession(options?: SessionOptions): PageSession {
  return new PageSession(options);
}

export function createViewSession(options?: SessionOptions): ViewSession {
  return new ViewSession(options);
}
