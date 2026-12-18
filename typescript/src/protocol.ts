import { validateProtocolEvent, type Event, type JsonValue } from "agent-first-data";

export type { JsonValue };
export type JsonObject = Record<string, JsonValue>;
export type RequestId = number;
export type FocusValues = JsonObject;
/**
 * Whom a value or a message is for, as the protocol carries it: an object
 * with one key. Every participant, the participants watching a key (for a value, the
 * value's own key), or one participant. Leaving it out means every participant.
 */
export type Audience =
  { all: Record<string, never> } |
  { watching: { key: string } } |
  { participant: { participant_id: string } };

/** The audiences, built. */
export const Audience = {
  /** Every participant. */
  all: (): Audience => ({ all: {} }),
  /** The participants watching `key`. */
  watching: (key: string): Audience => ({ watching: { key } }),
  /** One participant. */
  participant: (participantId: string): Audience => ({ participant: { participant_id: participantId } }),
};

/** What the script may offer as bytes: the largest offer and the media types admitted. */
export type BytesPolicy = { max_bytes: number; media_types: string[] };

/** Where offered bytes come from, as the protocol carries it. */
export type BytesSourceFrame =
  { memory: { data_base64: string } } |
  { file: { path: string } } |
  { growing: { sequential?: boolean } };

/** A reference to offered bytes, to put in a value, a message or an answer. */
export type BytesReference = {
  ref_id: string;
  media_type: string;
  size_bytes?: number | null;
  url?: string | null;
};

/**
 * A contract: its version, `major.minor`, and the extensions used with it,
 * each identified by an opaque key and versioned the same way.
 */
export interface Contract {
  version: string;
  extensions?: Record<string, string>;
}

export interface Launch {
  /** The script protocol contract the script is written for, version `1.N`. */
  event_protocol: Contract;
  provider_slug: string;
  ui_kind_slug: string;
  context: string;
  program_path: string;
  arguments?: string[];
  environment_secret?: Record<string, string>;
  waits_for_decision?: boolean;
  bytes_policy?: BytesPolicy;
  declaration: SurfaceDeclaration;
}

export interface SurfaceDeclaration {
  /** The render contract's name, which selects a renderer. */
  contract: string;
  /** The version and extensions a renderer must implement. */
  requires: Contract;
  cardinality?: "singleton" | "multiple";
  default_panel: string;
  panels: PanelDeclaration[];
  schemas?: Record<string, string>;
}

export interface PanelDeclaration {
  id: string;
  title: string;
  reads_focus?: string[];
  requests_focus?: string[];
}

/** A page launch; `gated` holds a fresh participant's ordered messages until `start_participant`. */
export type PageLaunch = Launch & { renderer?: "page"; page_directory_path: string; gated?: boolean };
export type ViewLaunch = Launch & {
  renderer: "view";
  page_directory_path?: null;
  gated?: never;
  declaration: SurfaceDeclaration & { contract: "afui.view" };
};

export type RequestFields = { request_id: RequestId; participant_id: string; payload: JsonValue };
export type ActionFields = RequestFields & { panel: string; data_model: JsonObject };
/** AFUI's request error classes. */
export type ErrorClass =
  "invalid" | "denied" | "not_found" | "conflict" | "too_large" |
  "internal" | "unprocessable" | "unsupported" | "unavailable";

/** Why a request failed, as the protocol carries it: the session protocol's `Error`. */
export type Failure = {
  code: string;
  message: string;
  hint?: string;
  retryable: boolean;
  class?: ErrorClass;
  details?: JsonValue;
  retry_after_ms?: number;
};

export interface HostOffer {
  focus?: { dispositions: Record<string, Array<"new" | "background">> };
  open_external?: Record<string, never>;
}

export type ParticipantRole =
  { viewer: { panel?: string; locale?: string; implements?: Contract }; host?: never } |
  { host: HostOffer; viewer?: never };

export interface Participant {
  participant_id: string;
  role: ParticipantRole;
  remote: boolean;
  connected: boolean;
  visibility: "unknown" | "visible" | "hidden";
  caller: "person" | "program";
  content: JsonValue;
}

export interface CommonEvents {
  focus: { values: FocusValues };
  participants: { participants: Participant[] };
  participant_refused: { participant_id: string; error: Failure };
  /** A reader released an offer made with `revokeOnRelease`; it is withdrawn. */
  bytes_revoked: { offer_id: number };
}

export interface PageEvents extends CommonEvents {
  message: { participant_id: string; payload: JsonValue };
  participant_values: { values: Record<string, Array<{
    participant_id: string; version: number | bigint; payload: JsonValue;
  }>> };
  participant_restarted: { participant_id: string };
  participant_fell_behind: { participant_id: string };
  /** The union of keys the participants watch: once after the first `focus`, then on every change. */
  watched: { keys: string[] };
}

export interface ViewEvents extends CommonEvents {
  edit: { participant_id: string; panel: string; path: string; value: JsonValue };
  view_rejected: { message: string };
  fault: { participant_id: string; panel: string; fatal: boolean; code: string; path: string; message: string };
}

export type HostEvent = {
  [Key in keyof (PageEvents & ViewEvents)]: { event: Key } & (PageEvents & ViewEvents)[Key]
}[keyof (PageEvents & ViewEvents)] |
  ({ event: "request" } & RequestFields) |
  ({ event: "action" } & ActionFields) |
  { event: "cancel"; request_id: RequestId } |
  ({ event: "host_result"; request_id: RequestId } & HostAnswer) |
  { event: "participant_progress"; request_id: RequestId; payload: JsonValue } |
  { event: "participant_result"; request_id: RequestId; payload: JsonValue; error?: never } |
  { event: "participant_result"; request_id: RequestId; payload?: never; error: Failure } |
  { event: "bytes_offered"; offer_id: number; reference: BytesReference; error?: never } |
  { event: "bytes_offered"; offer_id: number; reference?: never; error: Failure } |
  { event: "bytes_chunk"; read_id: number; data_base64: string; end: boolean; error?: never } |
  { event: "bytes_chunk"; read_id: number; data_base64?: never; end?: never; error: Failure };

/**
 * The host methods: each one's body, as the session protocol defines it, and
 * the result a host answers it with.
 */
export interface HostMethods {
  /** Take focus; `panel` is the declared panel that asks, the default panel when absent. */
  focus: { body: { values: FocusValues; panel?: string }; result: { accepted: boolean } };
  /** Open a plain `http` or `https` URL in the person's own browser. */
  open_external: { body: { url: string }; result: Record<string, never> };
}
export type HostMethod = keyof HostMethods;

/** The end of a host request: an object with one key, the method's name, or why it failed. */
export type HostAnswer = { result: { [M in HostMethod]?: HostMethods[M]["result"] }; error?: never } |
  { result?: never; error: Failure };

export type ProviderEvent =
  { event: "value"; key: string; payload: JsonValue; audience?: Audience } |
  { event: "value_clear"; key: string; audience?: Audience } |
  { event: "message"; payload: JsonValue; audience?: Audience } |
  { event: "start_participant"; participant_id: string; payload: JsonValue } |
  { event: "participant_request"; request_id: RequestId; participant_id: string; payload: JsonValue; timeout_ms: number } |
  { event: "participant_cancel"; request_id: RequestId } |
  {
    event: "bytes_offer"; offer_id: number; media_type: string; source: BytesSourceFrame;
    revoke_on_release?: boolean;
  } |
  { event: "bytes_append"; offer_id: number; data_base64: string } |
  { event: "bytes_finish" | "bytes_withdraw"; offer_id: number } |
  { event: "bytes_read"; read_id: number; participant_id: string; ref_id: string; offset: number; max_len: number } |
  { event: "bytes_read_cancel"; read_id: number } |
  { event: "bytes_release"; participant_id: string; ref_id: string } |
  { event: "view"; messages: JsonObject[]; panel?: string } |
  { event: "request_progress" | "request_result"; request_id: RequestId; payload: JsonValue } |
  { event: "request_error"; request_id: RequestId; error: Failure } |
  { event: "session_waiting"; waits_for_decision: boolean } |
  { event: "host_request"; request_id: RequestId; method: { [M in HostMethod]?: HostMethods[M]["body"] } } |
  { event: "host_cancel"; request_id: RequestId };

export const MAX_FRAME_BYTES = 1_048_576;
const utf8 = new TextDecoder("utf-8", { fatal: true });

// Preserve integer identifiers and payload integers outside JS's exact range.
const rawJSON = (JSON as typeof JSON & { rawJSON(text: string): unknown }).rawJSON;

export function encodeFrame(event: Event): Buffer {
  const line = JSON.stringify(event, (_key, value: unknown) => {
    if (typeof value === "bigint") return rawJSON(value.toString());
    if (typeof value === "number" && !Number.isFinite(value)) {
      throw new TypeError("AFUI numbers must be finite");
    }
    return value;
  });
  const bytes = Buffer.from(line, "utf8");
  if (bytes.length > MAX_FRAME_BYTES) throw new RangeError("AFUI frame exceeds 1048576 UTF-8 bytes");
  return Buffer.concat([bytes, Buffer.from("\n")]);
}

export function decodeFrame(line: Buffer): JsonObject | undefined {
  if (line.length > MAX_FRAME_BYTES) throw new RangeError("AFUI frame exceeds 1048576 UTF-8 bytes");
  const value: unknown = JSON.parse(utf8.decode(line), (_key, item: unknown, context?: { source?: string }) => {
    if (typeof item === "number" && !Number.isSafeInteger(item) &&
        context?.source && /^-?\d+$/.test(context.source)) return BigInt(context.source);
    return item;
  });
  validateProtocolEvent(value);
  const envelope = value as JsonObject;
  if (envelope.kind === "progress" && object(envelope.progress)) return envelope.progress;
}

function object(value: JsonValue): value is JsonObject {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}
