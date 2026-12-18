# Building a Provider UI on AFUI

The README covers what AFUI hands you. This covers the decisions you make while
building on it, roughly in the order you meet them:

- whether the thing you have is a session at all, and what its shape decides;
- the live runtime between your process and its page, and the operations you
  expose over it and over HTTP;
- view sessions, delivery, the session registry, and ending a session;
- what a frontend override may do, the errors AFUI reports, and the page you
  write: what it stands on, may load, is written in, and must survive;
- how a host embeds your surface, and how to test it.

## Is it a session?

A UI that fails any one of these tests is not a session, and forcing it
into one produces something that looks alive and answers nobody.

1. **There is a web UI.** Either you serve it, or you point at one that already
   exists somewhere else.
2. **The ending has a name.** A session that waits for a decision ends when the
   person submits something; a session someone just watches ends when they close
   it. There is no third kind that stays open forever.
3. **A process's lifetime bounds it.** Whoever created the session owns it: when
   that process exits, the session ends and its credential is revoked. Nothing
   outlives its owner.

A notification with no UI fails the first. A page that keeps serving after the
command that made it has exited fails the third — that is not a session, it is a
server you forgot about.

## What a session's shape decides

A session that **waits for a decision** returns a typed value: `Outcome<T>` where
`Completed(T)` is the person's answer. A session someone **watches** has `T = ()`
and never completes — it ends `Closed`.

That difference is not cosmetic. It decides the terminal outcome, but it does
not give a Provider a second remote-lifetime policy:

- **A window bounds itself.** The person can see it; leaving it open all
  afternoon is still using it. Window delivery never expires, and
  `Outcome::Expired` cannot occur.
- **An AFUI-owned remote page has no physical bound.** Direct `link` delivery
  and `afui host serve` therefore share AFUI's attention heartbeat, warning,
  grace period, and global configuration. A Provider supplies no timeout.
- **A hosted session is not a remote page.** Its owner process bounds it;
  each later AFUI view applies the remote policy without expiring the session
  underneath.

Getting this backwards is the common failure: putting a timeout on the session
itself kills work a person may still be using through another view, while
putting separate clocks on direct and shared pages gives the same AFUI URL two
different promises.

### Say so when a `T = ()` session still waits on a person

`afui host list` reports `waits_for_decision` for every entry, so a person
or an agent looking at the list can tell a stopped agent from an open monitor
before assuming nothing is blocked. It is `true` automatically for any session
whose `T` is not `()` — handing a value back is, by definition, waiting on
whoever supplies it. It has no way to see the other shape on its own: a
session with `T = ()` that a person is nonetheless expected to act on — several
unrelated items settled one at a time, say, with nothing ever handed back.
Call `UiSession::awaiting_person` on that session to say so.

The rule this implies: **a session that does not wait for anyone should use
`T = ()`.** Reaching for a unit struct instead of `()` just to look distinct
gets automatically counted as waiting — harmlessly, since that direction is
always safe, but not what you meant.

## The live runtime is orthogonal to the terminal outcome

Some interfaces are not one request followed by one answer. A surface may show
live measurements while accepting inspection commands, or receive progress
while a person refines work in progress. That still has one bounded session
lifetime and one terminal `Outcome<T>`; intermediate traffic uses
`UiSessionRuntime`.

Attach it with `UiSession::with_runtime` (or `with_runtime_options` for limits,
the gate, compression and a bytes policy). The returned runtime is the Provider
side; the trusted page calls `afui.connect()`. AFUI owns the only transport
protocol between them, [`afui-session-v2`](../spec/afui-session-v2/session.md): one binary WebSocket carrying
Protobuf frames, the ordered path, request identity, reconnect and replay,
bounds, keepalive and shutdown. Provider payloads are JSON by default and
contain none of those fields. Every method that sends or receives a payload
has a `_raw` twin working on `UiPayload::Json` or `UiPayload::Binary`; the page
sends a `Uint8Array` as binary and receives binary as a `Uint8Array`.

### Values, messages and requests

Each kind of traffic is for one shape of data:

| Kind | What it is | Provider side | Page side |
| --- | --- | --- | --- |
| value | the current value of a key; only the newest matters | `publish_value(audience, key, &v)`, `clear_value(audience, key)` | `onValue(key, value, {version})` for shared values, `runtime.watch(key, handler)` for watched values; `value` is `undefined` once cleared |
| message | something that happened once; every one must arrive, in order | `send_message(audience, &m)` | `onMessage(m)`, `runtime.sendMessage(m)` |
| request | a question with one answer, progress and cancellation, to the Provider, a named participant, or a host method | `recv()` yields `UiIncoming::Request`; `request(participant_id, &p, timeout)` asks a participant; `request_host(method)` asks a host | `runtime.request(p, {onProgress, signal})`, `runtime.requestHost(name, body, {signal})`, `onRequest(p, {request_id, signal, progress})` |

A page also sends values of its own, `runtime.setValue(key, v)`: a viewport
size, a pointer position, a scroll offset. They are coalesced locally, only the
newest per key is kept, and the Provider reads them with
`subscribe_participant_values()` (`UiParticipantValue`, `UiParticipantValues`). `setValue`
publishes JSON `null` for `null` or `undefined`. Use `clearValue(key)` to remove
a key. These methods throw errors with a `code`:
`ui_value_key_invalid` for an empty key, `ui_limit_exceeded` for a value over
`max_participant_value_bytes` or a new key beyond `max_participant_value_keys`, and
`ui_runtime_closed` once the runtime is closed.

`UiAudience` says who receives a value or message: `All`, `Watching(key)`
(every participant whose watch set holds the key) or `Participant(id)`.

Values live in two separate namespaces, and the audience picks which one:

| Namespace | Audience | Provider side | Page side | Native client |
| --- | --- | --- | --- | --- |
| shared values | `All` or `Participant(id)` | `publish_value(UiAudience::All, key, &v)` | `onValue(key, value, {version})` | `UiRuntimeClient::subscribe_values()` |
| watched values | `Watching(key)` | `publish_value(UiAudience::Watching(key.into()), key, &v)` | `runtime.watch(key, handler)` and `runtime.rows` | `UiRuntimeClient::subscribe_watched_values()`, `watch_key`, `RowsStore` |

The same key string may hold a shared value and a watched value at once; they
never touch. A watched `"state"` (a directory or a terminal session literally
named `state`, say) does not collide with the shared `"state"`, so a Provider
can use its own data as watch keys without reserving or escaping any name.
Versions are kept per namespace and key. Within the shared namespace a key
keeps one audience for the session's life: publishing a key to `Participant` after
`All`, or the other way round, is refused with `ui_key_audience`. A watched
value is published under the key it is watched by; `Watching(a)` with key `b`
is refused with the same code.

### Which kind carries what

| What | Carried as |
| --- | --- |
| a click, a keypress, a submission, anything that *happened once* and needs an answer | request |
| something that happened once and needs none | message |
| viewport size, pointer position, scroll position, hovered item | participant value (`setValue`) |
| *which things I am showing* | watch |
| the current value of a shown thing, or *it changed* | value with audience `Watching` |
| a session-wide fact unrelated to what is shown | value with audience `All` |

There is no ordering between a request and a participant value. A flow that needs
*press, move, release* strictly in order is not supported by values; send those
as messages.

### Current value: replace, never queue

Use `publish_value(UiAudience::All, "state", &state)` for the complete value a
newly connected page should see: a shared value, which the page reads with
`onValue`. AFUI retains exactly the newest value per key, assigns its version
and sends it before the connection becomes live. Publishing
never waits for a participant, so a timer continues running when the page is
unopened or temporarily disconnected. A reconnect needs no Provider-owned
`resumed` flag and no overflow fallback.

These properties decide how a page has to be written:

- **Republishing an equal value still reaches the page.** Nothing compares one
  value to the last; the version advances and the frame is sent. A Provider
  whose page only needs to know *that* something changed may publish one
  unit-like value as an invalidation and let the page pull what it needs.
- **Only the newest publication is guaranteed to arrive.** A value carrying a
  delta — "three rows were appended" — is therefore wrong, and wrong only
  under load. Publish what is true, not what changed.
- **An opening value is optional.** A key nobody published sends nothing and
  the page still becomes live. If your first screen is rendered by the server,
  `live` is your only opening signal.
- **A watched key nobody watches retains nothing**; a participant that starts
  watching a key with a retained watched value receives it at once.

### Choosing value keys

A key is the unit of replacement: any change to it sends the whole value to
everyone it reaches. The cost of a Provider is therefore decided by where its
keys are drawn, not by the protocol.

- **One rate, one set of consumers per key.** Data that changes at the same
  rate and is read by the same participants shares a key. A small fast-changing
  fact and a large slow-changing document go in separate keys, so the fast one
  does not resend the large one, and a consumer that needs only one subscribes
  to only one.
- **Facts, not clock readings.** A raw timestamp or counter that advances on its
  own makes the value differ on every publish. Put the fact derived from it in
  the state, such as `"working"` or `"idle"`, and publish when that fact
  changes. Where the page needs the elapsed time itself, publish the start
  time once and let the page count.
- **A publish follows its own inputs.** Publish a key when the inputs that
  determine that value change, not as a side effect of an unrelated event that
  happens to touch the same object. The runtime does not compare values, so a
  Provider that recomputes a value should publish only when the result changed.
  Recomputing and sending a large value on every terminal line or every tick is
  the usual way a quiet Provider ends up using a core.
- **Read the counters.** `UiSessionRuntime::value_stats()` returns, per key
  name, a `UiValueStats` with `published` (publishes made) and `bytes` (their
  total payload size). A key with many publishes or many bytes is the one to
  split or slow down. A test can hold the runtime, drive the Provider, and
  assert
  `runtime.value_stats().get("state").map_or(0, |stats| stats.published)`
  equals the number of changes it expects, so a key drawn too coarsely fails
  before it ships.

### Watching: what each participant is showing

When a screen shows only part of your data — the expanded folders of a tree,
the selected one of several panels — send each participant the values it shows and
no others. A page declares its keys with `runtime.watch(key, handler)`, which
returns a function withdrawing that registration; the kernel merges every
registration into one set and sends it, replacing the connection's whole
previous set.

Publish what each participant shows with
`publish_value(UiAudience::Watching(key.into()), key, &v)`: a watched value,
which reaches only the `runtime.watch` handlers for that key (natively,
`subscribe_watched_values()`), never `onValue`.

- A key is an opaque string your contract defines. The empty string is allowed.
- At most 1024 keys per participant, each at most 4096 bytes. Beyond that the frame
  is refused with `ui_limit_exceeded`; the connection and the previous set stay.
- You see the union of every participant's set, never who is watching:
  `subscribe_watched()` yields it. **Publish a key's value once when it enters
  the union**, and again every time its content changes.
- The page remembers the last version handled per key; after a reconnect an
  unchanged key arrives with the same version, so nothing is fetched twice.

### Participants and instances

`subscribe_participants()` yields every current participant by identity, with the role its
hello took (`UiParticipantRole::Viewer` with its panel, locale and implemented contract, or
`UiParticipantRole::Host`), the declared caller kind, whether it reached the session remotely,
and Provider-owned `content`. Supply `content` to the page’s `afui.connect` or in the native
`ClientHello` in the options passed to `UiRuntimeClient::connect_with_options`. AFUI reads no content fields. A page reports the browser's language as its locale, and
page code reads it as `afui.locale()`. A page keeps its identity in its tab's storage, so a reload is the same participant; each `connect` call additionally
generates an *instance* id, so a reloaded page is told apart from a reconnect
of the same page. One participant holds one connection: a newer connection replaces
the older, which is told `closed` with reason `ui_participant_replaced` and does not
reconnect. All participants of a session are one trust domain: a Provider that must
keep two people's data apart needs two sessions.

A participant without a connection stays listed for a grace period
(`DEFAULT_UI_PARTICIPANT_GRACE`, 30 seconds, changed with `set_participant_grace`); the
Provider sees it leave only when that runs out. A reconnect within it is
invisible. When a participant comes back as a new instance, the Provider receives
`UiIncoming::ParticipantRestarted` and the page `onRestart()`: it starts from
nothing. If the downlink backlog dropped messages, the Provider receives
`UiIncoming::ParticipantFellBehind` and hands the participant a fresh snapshot. Its values
and open requests survive. A script Provider receives the corresponding protocol events
`participant_restarted` and `participant_fell_behind` (see the script event schema), each carrying `participant_id`.
A native client whose route to the session changes, such as a new
local proxy in front of it, calls `UiRuntimeClient::retarget(url)`: it reconnects
there as the same instance and keeps its place, so the endpoint resends only what
the client has not seen.

### Starting a participant: the gate

A participant that joins must receive the full state and then every change after it,
with nothing lost between the two. Create the runtime with
`UiRuntimeOptions { gated: true, .. }`. While the gate is on, messages and
values addressed to a participant are held until the Provider calls
`start_participant(id, &full)`. The rule: **between preparing the full state and
handing it to `start_participant`, no other send for that participant may be interleaved.**
Prepare and hand over under one lock or inside one task, and the gate opens
for exactly the changes that follow what you handed over.

### Nothing is ordered across kinds

Values and messages are separate channels on one socket, and AFUI orders none
of them against the others: a request's result may arrive before or after a
value that the same work changed. Messages and request frames share one
ordered path, so among *those* order holds. Data that depends on each other
belongs together: in one value, or in the reply, never half in each.

The working shapes for *the page did something, and now what it shows is
different*:

- **The value carries the data.** The reply says only that the work finished,
  or why it did not — enough to stop the spinner.
- **The value says only that something changed.** The data arrives in the
  reply, or in a request the page makes when it sees the value.

Pick one channel for the data, let the other only say *when*, and make the
refresh idempotent so that a later one simply wins.

### Requests: one typed handle

`recv` yields `UiIncoming`: `Request(UiRequest)`, `Message(UiParticipantMessage)`
and lifecycle events including `ParticipantRestarted` and `ParticipantFellBehind`. Read a request with `request.payload::<Action>()`
(a decoding failure is an error you may `fail` with, for example
`ui_action_invalid`) and answer only through the handle:

- `progress(&p)` sends a non-terminal update;
- `finish(&r)` completes successfully;
- `fail(UiFailure)` completes with a caller-safe code, message, optional
  hint and retryability;
- `cancelled()` lets long work stop when the page cancels it or the session ends;
- `participant_id()` names who asked.

The page's `runtime.request(payload, {onProgress, signal})` returns one
promise. AFUI assigns the request id, resends an unacknowledged request after a
wire drop and does not hand an answered one to the Provider twice. Never add
`request_id`, reconnect tokens or acknowledgements to your payloads.

Every request has this one lifecycle, whoever asks and whoever answers: a
page's or a native client's to the Provider, the Provider's to a participant, and
anyone's to a host (below). It is delivered at most once on each hop. When a
connection drops and the same instance comes back, both ends keep what is open
and the answer arrives as usual. When either end starts over instead — the
session restarted, or the page or host came back as a new instance — what was
open toward it ends with `ui_request_interrupted` and is not sent again: whether
it was acted on is unknown, and asking again is the asker's decision. A link a
host opened just before it restarted is therefore never opened twice.

A Provider asks a participant with `request(participant_id, &payload, timeout)`, which
returns a `UiParticipantRequest`: `recv_progress()` yields progress, `result().await`
is the single answer, `cancel()` withdraws it. The page answers by returning
from `handlers.onRequest(payload, {request_id, signal, progress})`, or by
throwing, whose `code` property becomes the error code; a native client reads
`ClientEvent::Request` from `subscribe_events()` and answers with
`progress_request` and `finish_request`.

Failures: `ui_request_unhandled` (no `onRequest`), `ui_request_timeout`,
`ui_request_cancelled`, `ui_request_interrupted` (the other end started over),
`ui_participant_unknown`, `ui_participant_left` (the grace period ran out),
`ui_requests_full` (retryable: too many open) and `ui_runtime_closed`.

#### Requests to a host

A host request names a *host method*: a field of the session protocol's
`HostMethod`, whose message is its body, answered with the field of the same
name in `HostResult`. The methods are `focus` (take focus; see
[Surface declarations and focus delivery](#surface-declarations-and-focus-delivery)) and `open_external` (open a URL in the
person's own browser; see
[A link inside a window opens outside it](#a-link-inside-a-window-opens-outside-it)).
A host declares its capabilities in its hello. Every connection receives the
list of offers before synchronization completes and again whenever it changes. The runtime
hands a request to one host that can handle it under an id for that hop.
A request no host or local runtime can handle ends with `ui_request_unsupported`. A host that dropped stays listed, its offer standing, for the grace period,
so a request can wait for it to come back.

The Provider asks with `request_host(wire::HostMethod)`, which resolves to the
`wire::HostResult`; `request_focus` and `request_panel_focus` are that with the
`focus` method. Dropping the future withdraws the request and the host is told.
A page asks with `runtime.requestHost(name, body, {signal})`, a native client
with `request_host(method)`; `requestFocus`/`request_focus` and
`openExternal` are the same request with their method's body. Host requests
and requests to the Provider are counted apart (`max_host_requests`,
`max_provider_requests`), so neither can use up the other's allowance. Adding
a host method takes one message in the protocol and one handler in the hosts
that answer it.

### Bytes

Bytes that do not belong in JSON — an image, a file, a long log — are offered,
not embedded. Declare a `UiBytesPolicy` (maximum size, admitted media types; by
default nothing is admitted) in `UiRuntimeOptions::bytes_policy`.
`offer_bytes` and `offer_file` return a `UiBytesOffer`; dropping it, or calling
`revoke_on_release()` and letting the page release it, withdraws the
reference. A Provider that keeps offers in a table learns when one is no
longer readable from `offer.is_revoked()` or `offer.revoked().await`, and
drops it then; there is no need to cap the table. Put `offer.reference()` (a
`UiBytesRef`) in a reply. The page reads
it with `runtime.read(ref, {signal})` or `runtime.readRange(ref, offset, length, {signal})`,
uses `runtime.bytesUrl(ref)` for an `<img>` (the page policy needs
`allow_images()` or `allow_media()`), and calls `runtime.release(ref)` when done.
The options are optional. An abort rejects with `ui_request_cancelled` even
while the byte connection is opening. Aborting an outstanding read also
cancels it on that connection. Closing the runtime terminates an in-progress
byte handshake and rejects waiting reads with `ui_runtime_closed`.
A zero-byte chunk marks EOF only when its end flag is set. A read that
encounters a zero-byte chunk before EOF fails with `ui_bytes_source_gone`.
A page offers bytes to the Provider the same way with
`runtime.offerBytes(source, {mediaType, revokeOnRelease})`: `mediaType`
defaults to the blob's own type, `revoke()` withdraws the offer, and
`revokeOnRelease` is the page's `revoke_on_release()` — the
offer goes when the Provider releases it, and without it a release leaves the
offer readable. The Provider reads them with `read_bytes` and `release_bytes`.
Either side serves at most `max_concurrent_reads` of the other's reads at once;
one more, or a read id already in progress, fails with `ui_reads_full` (retryable),
and a cancelled read frees its slot at once and is not answered.

A release is never answered and returns nothing; once the page's runtime or
the native client is closed it does nothing. How surely it arrives depends on
the side that sends it. A participant (the page's `runtime.release`, a native client's
`release`) delivers it reliably: the call returns at once and the release
goes out in the background, over a bytes connection opened for it when none
is open, so an offer made with `revoke_on_release()` does not outlive its
reader. The Provider's `release_bytes` is delivered only when that participant
already has a bytes connection open, and is dropped otherwise, because a
Provider is the serving end and cannot open one; a page offer is still
withdrawn by the page's `revoke()` or when the session ends.

A read of a
reference that was never offered or has been revoked fails with
`ui_bytes_not_found`; one whose offering participant instance is gone fails with
`ui_bytes_source_gone`. Bytes travel on a separate connection (up to four per
participant) so a large transfer never delays a request, and a reader resumes
after a drop.

### Limits

The baseline every session guarantees, which a session may raise and never
lower (`UiRuntimeOptions::limits`, validated at creation):

| Limit | Baseline |
| --- | --- |
| one WebSocket message; one encoded ordered frame, which travels in pieces when over a message | 1 MiB; 16 MiB |
| watched keys per participant; bytes per key | 1024; 4096 |
| participant values per participant; bytes per value | 16; 4096 |
| open requests to the Provider, per asker; the Provider's to one participant | 32 |
| open requests to the hosts, per asker | 32 |
| ordered-path backlog per direction (a frame in pieces counts once) | 128 frames |
| bytes connections per participant | 4 |
| concurrent reads; bytes per read | 16; 256 KiB |
| keepalive interval; deadline | 15 s; 45 s |
| local coalescing | 16 ms |
| grace period | 30 s |

A full backlog or request table produces a caller-safe, retryable
`ui_backlog_full` or `ui_requests_full` instead of blocking the transport.
Build the page policy with `allow_runtime()`; why a page without it is
refused at mount is under [What your page may load](#what-your-page-may-load).

### Compression

The runtime socket negotiates permessage-deflate with context takeover, which
costs a few tens of KiB of memory per connection and lets an attacker who can
inject chosen text next to a secret in the same stream learn the secret by
observing compressed sizes (the CRIME/BREACH family). Do not put a secret and
attacker-influenced text in one session's traffic, or switch compression off
with `UiRuntimeOptions { compress: false, .. }`. The control connection never
compresses.

## Operations: one table, dispatched by name

A participant calls a Provider operation with an ordinary runtime request such as
`{"operation":"echo_text","input":{"text":"hello"}}`. The `input` is a JSON
object. A successful reply is the handler's JSON return value. Failures use
`UiFailure`. AFUI supplies these operation error codes.

- `operation_unknown` gives the same answer for unregistered operations and
  operations the session did not expose.
- `operation_input_invalid` means the request has the wrong shape or the
  input failed to decode. Unknown input fields are ignored.
- `operation_output_invalid` means a handler ran and its return value could
  not be encoded as JSON. The error message includes the operation name and
  encoding error, the hint is empty, and the error is non-retryable because
  the handler may already have had side effects.

Use `register(name, about, handler)` to add typed handlers to a table. Give
each operation a nonempty English sentence for `about`. The OpenAPI document
uses it as the operation summary. Derive `JsonSchema` for custom input and
output types. Inputs also implement `DeserializeOwned`, and outputs implement
`Serialize`. Dispatch uses the existing input decoder.

Use `expose` to select the operations available in a session. Call `handle`
as requests arrive in the
Provider's receive loop. It invokes handlers synchronously in arrival order.
Put work that needs to wait in `Pending` and drive those futures separately
so the receive loop can keep handling requests. The Provider calls `send`
when it is ready to answer.

Use `register_session` for an interaction that needs a session. It supplies a
progress handle for reporting progress and observing cancellation. Only a
session that exposes the operation can dispatch it. HTTP neither routes nor
advertises it. Keep continuous streams and attachment management on their
own routes when they have different lifetimes or authorization rules.

A participant that declares the typed `program` caller kind in its hello is treated as a program.
All other participants are treated as people. This field is self-reported and
provides no authentication.

```rust,no_run
use agent_first_ui::operations::{UiOperationReply, UiOperationStep, UiOperations};
use agent_first_ui::{Result, UiIncoming, UiSessionRuntime};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Deserialize, JsonSchema)]
struct EchoInput {
    text: String,
}

async fn run_inspector(runtime: &UiSessionRuntime) -> Result<()> {
    let mut operations = UiOperations::new();
    operations.register("echo_text", "Echo the supplied text.", |_: &(), _, input: EchoInput| {
        UiOperationReply::Ready(Ok(input.text))
    })?;
    let exposed = operations.expose(&["echo_text"])?;
    let participants = runtime.subscribe_participants();
    let mut pending = tokio::task::JoinSet::new();

    loop {
        tokio::select! {
            incoming = runtime.recv() => {
                match incoming? {
                    Some(UiIncoming::Request(request)) => {
                        let roster = participants.borrow().clone();
                        match exposed.handle(&(), runtime, &roster, request) {
                            UiOperationStep::Done(answer) => answer.send()?,
                            UiOperationStep::Pending(answer) => {
                                pending.spawn(answer);
                            }
                        }
                    }
                    Some(_) => {}
                    None => return Ok(()),
                }
            }
            completed = pending.join_next(), if !pending.is_empty() => {
                if let Some(Ok(answer)) = completed {
                    answer.send()?;
                }
            }
        }
    }
}
```

### Session content contracts

Register payload types on the operation table with
`register_session_content::<T>(channel, name)`. Use `ProviderValue` for
retained values, `ProviderMessage` for messages sent to participants, `ParticipantValue`
for values set by participants, and `ParticipantRequest` for requests sent to participants.
Use the runtime key or message name. For a dynamic key, describe the variable
part with a placeholder such as `row/{id}`.

Serve `session_document()` from the exposed operation table on a
session-relative route and put that route in the declaration's `schemas` map.
The catalog contains the exposed operations and the registered content, with
local references to shared type definitions. HTTP discovery includes the HTTP
operations and has no routes for the registered session content. Registration
describes the contract. The Provider still publishes values, decodes incoming
payloads, and applies its own domain validation.

### Idempotency keys

Use `register_idempotent` for a mutation that requires a domain idempotency
key. HTTP clients send `Idempotency-Key`. A page sends `idempotency_key`
alongside `operation` and `input` in its runtime request. Rust clients can use
`call_operation_with_key`. Both carriers deliver the key to the handler as
`UiCaller.idempotency_key`.

Reuse the same key when retrying the same mutation across carriers. AFUI's
session request deduplication covers transport replay within one session.

### Operations that return a file

Use `register_file` to hand an open file and its media type to AFUI. The
Provider must make all path, exclusion, and symlink decisions before opening
the file. A session request returns a byte reference. The runtime keeps it
available until the page calls `release` or the session ends. The session's
byte policy controls the allowed media types and sizes.

HTTP returns the file as a streamed attachment. A single `Range` selects a
byte interval and returns 206. The HTTP carrier serves files independently of
the session's byte policy.

```rust
use std::fs::File;
use std::path::PathBuf;
use agent_first_ui::{Result, UiFileResult, UiFailure};
use agent_first_ui::operations::{UiOperationReply, UiOperations};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Deserialize, JsonSchema)]
struct DownloadInput {}

fn operations() -> Result<UiOperations<PathBuf>> {
    let mut table = UiOperations::new();
    // State contains the trusted path of the only file this operation serves.
    table.register_file("download_report", "Download the report.", |path: &PathBuf, _, _: DownloadInput| {
        UiOperationReply::Ready(
            File::open(path)
                .map(|file| UiFileResult { file, media_type: "application/pdf".into() })
                .map_err(|_| UiFailure::new("report_unavailable", "the report could not be opened"))
        )
    })?;
    Ok(table)
}
```

### Operations over HTTP

Enable the `web` feature to serve operations on an Axum router. Registration
alone does not expose any HTTP endpoints. The Provider selects an exposed
table and constructs the carrier with
`UiApi::new(openapi, operations, state, access_token_secret)`. Use
`expose_all()` to offer the full table or `expose()` to offer a subset.
API command adapters also require `cli`.

Set `UiApiInfo` to the contract title, version, and description. Use the
session declaration's contract version when the same operations are available
over a session. `operations.openapi(&info)` generates a deterministic OpenAPI
3.2 document for the exposed subset. It describes the two public discovery
routes and the registered operation routes. The router serves the supplied
document as raw JSON on `GET /openapi.json`.

| Route | Authentication | Response |
| --- | --- | --- |
| `GET /health` | Public | 200, with `{"status":"ok"}` as the result |
| `GET /openapi.json` | Public | 200, with the OpenAPI document as the JSON body |
| `POST /operations/{name}` | Bearer | The operation result or error |
| Routes passed to `protected_routes` | Bearer | The Provider's response |
| Unmatched path | Public | 404, `api_route_not_found` |
| Unsupported method on a matched path | Same as the path | 405, `api_method_not_allowed` |

Use the concrete operation path from OpenAPI. Operation keys are encoded as a
single path segment. A leading tilde escapes `.`, `..`, and keys that already
start with a tilde so that URL normalization preserves the key.

Send the operation input directly as a JSON object. An empty body supplies
`{}`. The default body limit is 1 MiB, configurable with `max_body_bytes`.
Invalid JSON or input returns `operation_input_invalid`. A body over the limit
returns 413 with `api_request_too_large`.

Send the credential as `Authorization: Bearer <credential>`. An absent or
invalid credential returns 401 with `authentication_required` and
`WWW-Authenticate: Bearer`. Query parameters cannot authenticate a request,
and an authenticated request that also carries a credential-like query key
(`token`, `authorization`, `api_key`, or a name ending in `_token` or
`_secret`) is refused with 400 `credential_location_invalid`.
An empty configured credential denies all protected requests. Authorization
precedes operation lookup. The caller passed to every HTTP handler has kind
`Program` and id `http`.

AFUI returns an AFDATA `result` envelope on success and an `error` envelope on
failure. Both carry `trace.duration_ms`. An error includes `code`, `message`,
`retryable`, and optional `hint`, `details` and `retry_after_ms`
(`UiFailure::with_details`, `with_retry_after_ms`). AFUI redacts its envelopes before
serializing them. Providers own serialization and redaction on their custom
routes. The router adds `Cache-Control: no-store` and
`X-Content-Type-Options: nosniff` to responses and sends no CORS headers.

| `UiFailureClass` | HTTP status |
| --- | --- |
| `Invalid` | 400 |
| `Denied` | 403 |
| `NotFound` | 404 |
| `Conflict` | 409 |
| `TooLarge` | 413 |
| `Unprocessable` | 422 |
| `Internal` | 500 |
| `Unsupported` | 501 |
| `Unavailable` | 503 |

Use `UiFailure::class` to classify a handler error. Errors with no explicit
class return 500. AFUI classifies `operation_unknown` as `NotFound`,
`operation_input_invalid` as `Invalid`, and `operation_output_invalid` as
`Internal`. The error class stays in process and does not travel over sessions.

```rust,no_run
use std::sync::Arc;

use agent_first_ui::{
    UiApiInfo,
    api::UiApi,
    operations::{UiOperationReply, UiOperations},
};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Deserialize, JsonSchema)]
struct EchoInput {
    text: String,
}

async fn serve_inspector(access_token_secret: String) -> Result<(), Box<dyn std::error::Error>> {
    let mut operations = UiOperations::new();
    operations.register("echo_text", "Echo the supplied text.", |_: &(), _, input: EchoInput| {
        UiOperationReply::Ready(Ok(input.text))
    })?;
    let info = UiApiInfo {
        title: "Inspector".into(),
        version: "1".into(),
        description: "Inspect recorded values.".into(),
    };
    let exposed = operations.expose_all();
    let openapi = exposed.openapi(&info);
    let router = UiApi::new(openapi, exposed, Arc::new(()), access_token_secret).router();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8080").await?;
    axum::serve(listener, router).await?;
    Ok(())
}
```

### The api command group

Import `api_commands(default_port)` from `agent_first_ui::api` and add each
returned command to your `CliSpec`. Run them from the program's own
`CliMain` entry: `run_api_serve` and `run_api_export` take the emitter the entry
hands to its executor and return `Result<u8, CliStop>`. `run_api_serve` builds
the Provider router with the supplied URL and bearer credential;
`run_api_export` takes the finalized OpenAPI document. If the Provider adds
protected routes, add their descriptions to `paths` and any schemas they
reference to `components.schemas` before handing the document to the carrier
and exporter. Supply the same document value to `UiApi::new` and
`run_api_export`.

| Command | Argument | Behavior |
| --- | --- | --- |
| `api serve` | `--port <PORT>` | Uses the Provider's default port. Pass `0` to let the operating system choose. |
| `api serve` | `--listen <IP>` | Defaults to `127.0.0.1`. |
| `api serve` | `--advertise <HOST[:PORT]>` | Publishes this host with the bound port or an explicit override. The default is the listen address. With `0.0.0.0` it is the machine's LAN IPv4 address. |
| `api serve` | `--access-token-secret <VALUE>`, `--access-token-secret-env <VAR>` or `--access-token-secret-file <PATH>` | Required; give exactly one. A file is read whole, and `-` is standard input. Prefer the environment or a file: a literal is visible on argv. |
| `api export` | `--directory <PATH>` | Defaults to `openapi`. |
| `api export` | `--force` | Allows replacement of a file at the destination. |

The resolved bearer credential must be 32 to 512 ASCII characters from
`A–Z`, `a–z`, `0–9`, or `-._~+/=`. An absent, unreadable, or invalid
credential produces `api_access_token_invalid`. Error and readiness events
keep the credential private.

After binding and successfully building the router, `api serve` emits an
AFDATA `progress` event. Its payload contains `phase` set to `api_ready`,
`message`, `api_url`, `openapi_url`, `listen`, and the actual bound
`port`. The envelope includes `trace.duration_ms`. The command handles
SIGINT and SIGTERM, drains active requests, and returns to the Provider for
cleanup. Both commands use the resolved AFDATA output format and destination.

`api export` creates the destination directory and writes indented JSON with
a trailing newline to `<directory>/openapi.json`. It installs the completed
file from a temporary file in the same directory. An existing destination
requires `--force`. A symbolic link at the destination always causes
`openapi_export_failed`. The result includes `openapi_path`. Commit the
exported `openapi.json` to your repository and have the Provider's fixed test
script regenerate and compare it against the committed file.

The runnable [inspector example](../examples/inspector.rs) wires both actions
to one operation table.

```rust,no_run
use std::{process::ExitCode, sync::Arc};

use agent_first_data::{
    CliHandler, CliMain, CliSpec, CliStop, CommandSpec, ProcessEmitter, ResolvedInvocation,
    build_afdata_cli, cli_invocation_invalid_event, json_error,
};
use agent_first_ui::{
    UiApiInfo,
    api::{
        API_EXPORT_ACTION, API_SERVE_ACTION, UiApi, api_commands, run_api_export, run_api_serve,
    },
    operations::{UiExposedOperations, UiOperationReply, UiOperations},
};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Deserialize, JsonSchema)]
struct EchoInput {
    text: String,
}

fn operations() -> agent_first_ui::Result<UiExposedOperations<()>> {
    let mut operations = UiOperations::new();
    operations.register(
        "echo_text",
        "Echo the supplied text.",
        |_: &(), _, input: EchoInput| UiOperationReply::Ready(Ok(input.text)),
    )?;
    Ok(operations.expose_all())
}

fn api_info() -> UiApiInfo {
    UiApiInfo {
        title: "Inspector".into(),
        version: "1".into(),
        description: "Inspect recorded values.".into(),
    }
}

type Run = fn(&ResolvedInvocation, &mut ProcessEmitter) -> Result<u8, CliStop>;

fn serve(invocation: &ResolvedInvocation, emitter: &mut ProcessEmitter) -> Result<u8, CliStop> {
    run_api_serve(invocation, emitter, |serving| {
        let operations = operations().map_err(|error| error.to_string())?;
        Ok(UiApi::new(
            operations.openapi(&api_info()),
            operations,
            Arc::new(()),
            serving.access_token_secret.clone(),
        )
        .router())
    })
}

fn export(invocation: &ResolvedInvocation, emitter: &mut ProcessEmitter) -> Result<u8, CliStop> {
    let operations = operations().map_err(|error| {
        let event = json_error("operation_registration_failed", &error.to_string())
            .build()
            .unwrap_or_else(|error| cli_invocation_invalid_event(&error.to_string()));
        CliStop::new(event, 1)
    })?;
    run_api_export(invocation, emitter, &operations.openapi(&api_info()))
}

fn main() -> ExitCode {
    let mut spec = CliSpec::new("inspector", env!("CARGO_PKG_VERSION"))
        .about("Inspect recorded values.")
        .command(CommandSpec::root());
    for command in api_commands(8080) {
        spec = spec.command(command);
    }
    CliMain::new(build_afdata_cli(spec), |_| {
        [
            (API_SERVE_ACTION, (|_| Ok(serve as Run)) as CliHandler<Run>),
            (API_EXPORT_ACTION, |_| Ok(export as Run)),
        ]
    })
    .run(std::env::args_os(), |run, invocation, emitter| {
        run(invocation, emitter)
    })
}
```

### Provider responsibilities

The provider owns canonical state and migrations, authorization, domain
validation, concurrency, transactions, audit, and recovery. Operation handlers
and CLI commands call the same typed service and persistence code. Take the
appropriate shared or exclusive lock at the operation boundary and check for
unfinished transactions inside the write lock. Keep long-running listeners
outside workspace locks.

Persist idempotency records for non-idempotent local writes across carriers and
process restarts. Bind the key to the operation and its normalized input.
Replay the original result for the same request and return a conflict if the
key is reused with different input. Validate object-specific base hashes before
applying edits. Define the meaning of missing, null, and empty values in the
input contract, and give each batch item a stable reference.

Use separate operations for saving proposals, queuing effects, recording
review feedback, and executing effects. For remote effects, plan locally and
return the resolved inputs with a workspace-bound plan ID. Confirm performs
the first remote call after validating the exact plan and its current inputs.
Changes to the workspace, content, attachments, configuration, queue, or
identity invalidate plans that depend on them.

Open human review as a scoped session with the minimum operation set. Its
typed terminal outcome records the decision. Domain authorization and the
explicit confirmation step still govern execution. Keep lifecycle completion
in the session model.

## View sessions: messages and actions

A Provider that serves view itself, instead of rendering a template, draws its
`UiSession` with a `view::ViewRenderer` where a page Provider gives a router.
What draws a session is the one thing that differs: its context, declaration
(panels, titles, focus keys), subject, delivery, expiry, whether it is waiting on
a person, and runtime limits are the `UiSession`'s and mean what they mean for a
page. The renderer owns the view parts: it checks every message against the catalog,
keeps the view of each panel for replay, parses what the participants send back, and
serves the page. The Provider sends messages to a panel and answers what the
participants do.

A session drawn with view declares the render contract `VIEW_CONTRACT` and nothing
else is fixed: panels and their focus keys are the Provider's, as for a page, and
`ViewRenderer::declaration` writes that contract for them. Its runtime is attached
with `ViewRenderer::runtime_options()`, which is gated so a viewer that starts over
is handed its panel's view whole; raise limits on that value. The renderer serves its
own page, so a session drawn with it is refused under a security policy chosen for
a page, and under a declaration of another render contract. Focus is the runtime's:
`runtime.subscribe_focus()` reads what the host routes to the session, and
`runtime.request_panel_focus(panel, values)` asks the host to set it.

```rust,no_run
use std::sync::Arc;

use agent_first_ui::view::{ViewEvent, ViewOptions, ViewRenderer, ViewSession};
use agent_first_ui::{UiDeliveryPlan, UiPanelDeclaration, UiSession};
use serde_json::{Value, json};

# async fn example() -> agent_first_ui::Result<()> {
let session = UiSession::<Value>::new("inspector", "review")?
    .with_subject("Review")
    .with_declaration(ViewRenderer::declaration(
        "review",
        vec![UiPanelDeclaration {
            id: "review".into(),
            title: "Review".into(),
            reads_focus: Vec::new(),
            requests_focus: Vec::new(),
        }],
    ))?;
let (session, runtime) = session.with_runtime_options(ViewRenderer::runtime_options())?;
let runtime = Arc::new(runtime);
let renderer = ViewRenderer::new(&session, Arc::clone(&runtime), ViewOptions::default())?;
let delivery = UiDeliveryPlan::resolve(None)?
    .start(session, renderer.clone())
    .await?;
let session = ViewSession::new(renderer, delivery);
session.send("review", &[
    json!({"update_components":{"components":[
        {"id":"done","component":"Button","label":"Done","action":{"event":{"name":"done"}}}]}}),
    json!({"update_view":{"content":["done"]}}),
])?;
while let Some(event) = session.recv().await? {
    if let ViewEvent::Action(action) = event {
        session.decide(action, json!({"done": true})).await?;
        let outcome = session.wait().await?;
        # let _ = outcome;
        break;
    }
}
# Ok(())
# }
```

**Panels.** Each panel of the declaration has a view of its own: its component tree
and its data model, apart from every other panel's. A viewer mounts one panel. It
names it as the `panel` of the viewer role its hello takes (the page kernel takes it from
the `?panel=` of the page's address, as page code reads it with `afui.panel()`), or gets
the declaration's `default_panel` when it names none. A connection that names a
panel the declaration does not list is declined before it is listed, under
`ui_panel_undeclared` (see [Versions and what a renderer implements](#versions-and-what-a-renderer-implements)).
The runtime does not know panels. The session reads the panel of the hello the runtime
hands over, and sends each panel's messages to the participants that mounted it, each addressed
by its identity. A message names no
view: it goes to the panel `send` is given.

### Versions and what a renderer implements

A session is built with one version of the
catalog, `major.minor`, and the extensions it uses (none today): a `UiContract`, the
one version model every AFUI contract uses. That contract is what a
renderer has to implement to draw it. The session's `declaration.requires` carries it in the registry and welcome,
so a host can read it before connecting. The Provider's label overrides travel in
`view.labels`. A renderer that draws sets the viewer role’s `implements` contract in its hello:
`{"version": "1.0", "extensions": {"x:chart": "1.0"}}` (`extensions` maps each opaque extension key to its version and is left out when there are none). Use `namespace:name` to avoid collisions. The built-in page
sends exactly that, and the version it sends is the one of the catalog file it was built
with. Every View viewer declares `implements`, including one mounting the default
panel. The host role has no renderer contract. The runtime checks the requested panel
first, then verifies any offered contract, then checks for a missing View implementation.

| Code | Details |
| --- | --- |
| `ui_panel_undeclared` | `panel` and the list of `declared` panels |
| `ui_contract_unsupported` | `requires`, `offered`, and every missing version or extension in `missing` |
| `ui_implements_required` | The render contract in `requires` |

A page reads them as `error.details` of
the closed state, a native client as `UiFailure::details` of
`ConnectionState::Closed`, and says which side has to update from the code and the
details, never from the error's `message`. The Provider hears it as `ViewEvent::ParticipantRefused`, once for each
refused connection; a script Provider hears `{"event":"participant_refused","participant_id","error"}`, with the full failure in `error`. A native host that cannot draw a session reads `requires` before it
mounts and opens the session's web page instead, which always draws it.

**Sending.** Each message of `send(panel, &messages)` is one ordered runtime message
to the participants of `panel`, and a renderer applies it on its own to what it shows.
A view starts empty, and every update follows one rule: what it gives overwrites,
what it does not give is left as it is, and taking something away is said in its
`remove`, which comes before what the message gives. `update_components` adds or
replaces components by id and takes away the ids in `remove`; `update_data_model`
writes a value at a JSON Pointer (an empty or omitted path replaces the whole object; a
null is stored like any value) and takes away the places in `remove`, each named as
the model was before the message, so `{"update_data_model": {"remove": ["/rows/3"]}}`
drops one row of a list without a replacement. `update_view` sets the view's own
slots: `content`, the components the panel shows, and the actions
`{"primary_action": "<Button id>", "actions": ["<id>", ...]}`, which the panel
shows in its toolbar beside the content; a slot it does not name stays as it was,
and `{"update_view": {"remove": ["primary_action"]}}` empties one. No component id
is special: a component that no slot mounts, directly or through other
components, is kept and not shown.
Removing an array element is the one change that moves paths: each viewer's edits
of the later elements move down with their elements, and the edits of the element
removed go with it. AFUI checks every
message against the catalog, and checks the tree each message leaves before sending,
so a view is built with the components a slot names in the same message as the
slot, or before it. Every reference lands, nothing circles, and a component is
mounted once: from one place in the content or from one action slot, never two.
What a reference may name is checked too, each refusal under its own code and at the
property that breaks it: `primary_action` and `row_primary_action` name a Button
(`primary_action_not_button`); `actions`, `row_actions` and a Menu's children are
Buttons or Menus (`action_member_invalid`); `Item.media` is an Image or Icon
and `Item.trailing` a Badge or Text (`item_media_invalid`, `item_trailing_invalid`);
`ChoiceInput.custom` names a TextInput (`choice_custom_not_text_input`), mounted there
and nowhere else;
a List holds Items or Sections, and a Section in a List only Items
(`list_member_invalid`); a Tabs holds Tabs (`tabs_member_invalid`), and a Tab stands
nowhere else (`tab_outside_tabs`); an Item with a `primary_action` and a Table with a
`row_primary_action` hold no other such target anywhere inside (`activatable_nested`);
a Form is not inside a Form (`form_nested`); a component mounted twice is
`component_mounted_twice`. A `focus` action may only name keys the panel declares in
`requests_focus` (`focus_key_undeclared`). A panel the declaration
does not list is refused as `ui_panel_undeclared`. Every message, and the replacement
of the view it leaves, must be within the runtime's encoded frame limit, which defaults to
16 MiB; one over a WebSocket message (1 MiB) travels in pieces. Raise that limit or
the ordered backlog in the `limits` of the options the session's runtime is
attached with.
`ViewOptions::messages` supplies, by panel, the opening state before delivery starts.
Local files reach a view through `ViewOptions::assets`: each, by an opaque key
name, is offered as bytes under the runtime's `UiBytesPolicy` — the same offer,
and the same limits, as any bytes a session hands a viewer — and listed in the
session's View metadata as `assets`. A URL property (`Image.url`, `Video.url`,
`Video.poster`, `AudioPlayer.url`, the catalog's `DynamicUrl`) of
`asset:<name>` loads it, whether the value is written literally or bound from
the data model: a renderer resolves the reference where it resolves the value.
A file's media type is the one its extension names, and the policy decides
whether that type and size may be offered; `ViewRenderer::runtime_options`
offers under `UiBytesPolicy::media()` (common image, video and audio types, up
to 8 MiB each), which a Provider may replace on the returned options.

**Replacing the whole view.** A replacement is a message of the protocol:
`{"replace": {"messages": [...]}}`, where `messages` are the
operations that build the view from an empty one; one with no messages empties it,
which is how a panel's view is cleared. A renderer swaps the old view for the new one
in one step. The other panels' views are not touched.

**Catching a viewer up.** AFUI can replay unacknowledged messages to a reconnecting
viewer. When a viewer needs a fresh start, AFUI hands it the current view of its
panel as one replacement. A message or replacement larger than one WebSocket message
reaches the viewer whole: the session protocol carries it in pieces. A `send` that
would leave a view whose replacement is over the session's `max_frame_bytes` is
refused with kind `RuntimeFrameTooLarge` before any viewer hears it, and the view stays
as it was; raise `max_frame_bytes` for larger views. The
renderer swaps to the replacement in one step and keeps local UI state. The replacement is the panel's view with that viewer's own edits laid
over it ([What a person types](#what-a-person-types)). How it reads a replacement, and
what every renderer must keep, is the
[renderer contract](../spec/afui-view-v1/renderer-contract.md). The built-in page and native
renderers are checked against it with shared fixtures.

**Participant visibility.** `runtime.subscribe_participants()` includes each participant's reported
`visibility`. `is_actively_visible()` requires a connected participant that reports
`Visible`. Disconnected participants and clients that have yet to report visibility
appear as `Unknown`. Browser pages report document visibility automatically.
Native clients can call `UiRuntimeClient::set_visibility`. Visibility changes
leave the session's attention deadline alone.

**Receiving.** `recv()` gives the next thing a viewer did, or `None` once the
session has ended. Each event names its viewer and is answered through its handle:

- `ViewEvent::Action` — a component's action. `payload()` is the action as the
  renderer reported it, which is the whole body of its request (name, source component, time, optional user
  message, resolved context), and `panel()` is the panel the viewer had mounted.
  What an action is about, such as the row it was triggered on, is named in its
  `context`. What the person has entered is not: `data_model()` is the panel's data
  model as that viewer has it, with every edit the viewer made before the action laid
  over what the Provider wrote ([What a person types](#what-a-person-types)). Use `progress(&ViewActionProgress)` and
  `accept_with(&ViewActionReply)` to send progress and a reply to the triggering
  viewer. `reject(UiFailure)` sends a directed failure. An action
  exposes `is_cancelled()`, `subscribe_cancellation()`, and `cancelled()`.
  For a session-ending action, use `session.decide(action, outcome)` or
  `decide_with(action, outcome, &reply)`. The winner claims the outcome before
  sending its reply and gives the viewer a bounded chance to acknowledge it
  before the session closes. A competing request can receive
  `ui_session_already_settled`.
- `ViewEvent::Edit` — a person changed a value in a panel's view. It carries the
  `participant_id`, the `panel`, the `path` and the `value`, and nothing is asked of the
  Provider. Edits of one viewer arrive in the order it made them, and always ahead of
  the action that follows them. One that the Provider has not yet heard when the next
  one at the same path arrives is not told twice.
- `ViewEvent::ParticipantRefused(UiParticipantRefusal)` — a connection was declined before it was
  listed, because its renderer cannot draw the session or the panel it asked for is not
  declared. It carries the `participant_id` the connection offered and the full `error` it received. Nothing is asked of the Provider. See
  [Versions and what a renderer implements](#versions-and-what-a-renderer-implements).
- `ViewEvent::Fault(ViewFault)` — a renderer reported a condition of its own.
  `participant_id`, `panel`, `fatal`, `code`, `path` and `message` say who, what the
  viewer had mounted, whether the viewer can still see the view, what kind, where in
  the message or replacement it was reading, and what went wrong. Nothing is asked of
  the Provider. See [Faults](#faults).

A request a renderer sends that does not follow the view protocol never reaches the
Provider; the page is told `view_renderer_message_invalid`.

### Actions

An action is a request of the session runtime and has that request's whole life, with
no other message in either direction: it opens when the person triggers a component,
`progress()` may update it any number of times, and it ends with `accept_with` (or
`accept`), with `reject`, or with a cancellation, which the Provider sees as
`is_cancelled()` and the person as a failed action. A `reject` whose
`UiFailure` is `retryable` says the same action may be tried again; either way
the control is ready for the person's next trigger, and the page never sends an
action again by itself. An action the page cannot send because the road to the
Provider has no room for the edits before it ends as a retryable failure
(`ui_backlog_full`) without being sent.

### Faults

A renderer reports a fault as one ordered message,
`{"fault": {"fatal", "code", "path", "message"}}` (the catalog's `#/renderer/fault`), on the road edits take: the Provider
hears it after every edit the person made before it and before every action the person
takes after it. It is no request and nothing answers it.

A **fatal** fault is one after which the viewer cannot see the view: the renderer
shows only a notice that the interface could not be displayed, ignores everything the
session sends, and reports nothing more. The codes are `view_validation_failed` for content
that is not valid or not recognised, which includes a control, property, value or
function the renderer does not have, and `view_renderer_failure` for a failure of the
renderer's own. A fault that is **not fatal** leaves the view as it is and only tells
the Provider. Its codes are the rest of the catalog's closed list `#/$defs/FaultCode`:
`view_expression_error` for an expression that failed
and `view_link_url_refused` for a `Link` or a link in a `Markdown` whose address it does not follow,
`view_focus_value_missing` for a `focus` action with a value that is missing or null,
`view_markdown_heading_clamped` for a heading deeper than the outline goes, `view_file_value_invalid` for a `FileInput` value that is not a list
of entries with names and `view_asset_undeclared` for an `asset:` reference to a name the session's assets do not have, each once for each
component and expression; the value of a failed expression is missing in its place and the
view is drawn without it. `path` is a JSON Pointer into the message or replacement
the renderer was reading, counted from its first message, which for the faults that are not fatal is the
component's place, and is empty when the fault concerns no place; no value of the content is in a report. A report that does not
follow the protocol is heard as `view_fault_invalid` with the path of what was wrong,
and `fatal` only when it said so legibly. A viewer that is not mounted reports
nothing the Provider hears.

A Provider that does not listen holds every fatal fault and the latest 256 that were not fatal.
What a Provider does about a fatal fault, such as the host opening the session's own
page, is the Provider's or the host's to decide; the event only says that it happened and
how bad it was.

### What a person types

What a person enters in a control that is bound to the data model reaches the Provider
by one road, and the protocol guarantees it: when an action arrives, the data model the
Provider is handed (`ViewAction::data_model()`) already holds every edit that person
made before the action. It is not an option, and nothing a renderer does can leave an
edit out of it: an action that could not honour it is turned away instead.

A renderer reports each edit as an ordered message on the road its actions travel, so
nothing the person does later can overtake it. The session keeps, for each panel, the
view the Provider wrote and, for each viewer, an overlay of that viewer's edits that the
Provider has not yet written back. The view is shared. The overlay is not: what one
person types is never shown to another, and a viewer that starts over (a reload, a
reconnect that had to restart) is handed the view with its own overlay laid over it.
Whether anything one viewer typed becomes everyone's is the Provider's decision, made
by writing it into the view. The viewer's overlay is dropped when the viewer leaves the
session, and `replace` empties the panel's overlays.

The Provider hears each edit as `ViewEvent::Edit { participant_id, panel, path, value }`; a
script Provider hears `{"event":"edit","participant_id","panel","path","value"}`, and its
`action` event carries the `data_model` as well.

**What a write of the Provider's does to edits.** The Provider's writes are numbered, a
replacement counting as one, and the number goes with each `update_data_model` and
`replace` as `revision` (the catalog's `session` table gives each message as the session
sends it); every edit says which revision it was made after. A write
meets an edit by one rule, which the session and every renderer apply alike:

- a write at the edit's path, or above it, takes the edit whole;
- a write below the edit's path takes that part of the edit's value and leaves the
  rest, as one edit for each piece the write did not reach (an array is not taken
  apart: a write inside it takes the whole array);
- a write anywhere else leaves the edit alone;
- a removal is a write at the place it removes, and removing element `i` of an array
  also moves the edits of every later element down one index, so an edit stays with
  the element it was made on; an edit that arrives after the removal, made before it,
  is moved the same way.

So a Provider that writes back what a person typed loses nothing, a Provider that
overrides a field is not undone by an edit that was already on its way, and a
write below an object a person replaced does not discard the rest of what they put in
it. The session keeps the last 1024 writes to judge edits made before them; an edit
made before all of those is refused as `view_edit_stale`.

**Edits that cannot be kept.** The overlay of one viewer holds at most 1024 edits and
1 MiB. An edit that does not fit it, that cannot be put in the data model, or that is
not made as the protocol says, is refused, and the viewer is told which: a downstream
message `{"edits_refused": {"refused": [{"path", "code", "message"}]}}` (the catalog's
`#/session/edits_refused`) lists every
edit of that viewer that is refused, and the page shows that a change was not kept.
The codes are `view_overlay_full`, `view_edit_invalid` and `view_edit_stale`. While
any edit of a viewer is refused, the session answers its actions with
`view_edits_unsynced` without handing them to the Provider, because the Provider would
be handed a data model without what the person entered. The refusal ends when the
Provider writes the path (or above it) or the person makes the edit again and it fits.

**The renderer's part.** A page sends each edit by path, a quiet 300 ms after the last
change and at most 1000 ms after the first it has not sent, at once when focus leaves a
control and before an action, and holds nothing but the tail the session may not have
taken. An input method's intermediate text is not an edit. The action waits for its
edits: when the runtime has no room for them it fails with a retryable error and is
not sent. The viewer's identity is kept in the tab's session storage, so a reload is
the same viewer; where that storage is unavailable a reload is a new viewer and the old
overlay is dropped with the old viewer. The full rules are in the
[renderer contract](../spec/afui-view-v1/renderer-contract.md#human-edits).

**Functions.** The catalog's functions are pure and run in the page, over the
data model and the current time. There is no function the Provider answers and none it
calls on a page: what a person enters and what a person triggers reach the Provider as
edits and actions, and what the Provider knows reaches the page as writes to the data
model. A call to a function the catalog does not have is invalid content. `format_date`
with `style: "relative"` and `format_elapsed` without `until` follow the page's clock,
which ticks while something is following it.

**Participants.** `UiSessionRuntime::subscribe_participants()` watches the session roster. It includes the role,
visibility, caller kind, and Provider-owned content of each participant.
The script protocol's `participants` event carries those same fields per
`participant_id`, along with `remote` and `connected`. The role is a
`{"viewer": {…}}` object with optional panel, locale, and renderer contract,
or `{"host": {…}}` with the host's capabilities.

**Ending.** `ViewSession` pairs the renderer with the delivery that put it in front
of a person. `finish(result)` completes the session with `result` for whoever waits
on it and returns the outcome; `decide(action, result)` does so when the action
wins the race to settle; `wait()` waits for a person to close it or for it to
expire. Dropping the handle ends the session. The outcome type is the
`UiSession`'s. `afui show` is this API with a template deciding which action is the
answer.

### Built-in renderer frontend

A `ViewRenderer` resolves a frontend using the session's `provider_slug`,
`ViewOptions::frontend_kind` (or the session's `ui_kind_slug` when unset), and
`ui_api_version`. The API version defaults to `view::DEFAULT_UI_API_VERSION`, `1.0`;
build `UiFrontend::builtin` with the same version to stand for that page. A frontend's `frontend.json`
declares the version it is written for, `major.minor`, and is served when the
renderer's version satisfies it: the same major version and a minor version no
lower, the one version rule of every AFUI contract. It reads workspace overrides
from `workspace_root` or the current directory, and the global configuration from
the launch file or the machine default; a host that serves sessions of several
owners names each one's in `config_directory`. Both honor `safe_mode` and
`AFUI_SAFE_MODE=1`. The renderer pins the resolved frontend snapshot for its
lifetime. `frontend_kind` only changes frontend lookup, so the session's
`ui_kind_slug` stays available for host routing.

`afui show` looks up `afui / show` with API version `1.0` for every
template contract. Initialize a replacement with
`afui frontend init afui show --frontend-id custom --ui-api-version 1.0`.
Enable the workspace fingerprint after editing. Pass `--safe-mode` to
`afui show` to use its built-in frontend.

Overlay `templates/page.html.j2`, `style.css`, or `assets/app-icon.svg`
independently. An icon file overrides `ViewOptions::app_icon_svg` and also
works on its own. The shell must include an element with `id="app"` and
exactly one `<!-- afui:trusted-runtime -->` marker. Its
`afui.document` contains `title`, `provider_slug`, `ui_kind_slug`,
`labels`, `has_app_icon`, and `has_style_override`. Use
`{{ afui.base_style_path }}` for the baseline stylesheet and
`{{ afui.app_icon_path }}` for the favicon when `has_app_icon` is true.
The built-in shell layers `style.css` over the built-in renderer stylesheet
when CSS is overridden. A custom shell can link `renderer.css` for the same
renderer styles or link its own stylesheet. Adjust
`--view-surface-max-width`, `--view-surface-padding`,
`--view-surface-radius`, and `--view-surface-shadow` on `:root` to change
the surface geometry.

### Catalogs

A session has one catalog: the AFUI catalog, a single file this crate maintains. No message
names a catalog or a version, and a component or a function call that tries to is
refused as a property the catalog does not have.

### Conditional visibility and input descriptions

The AFUI property `visible` controls whether a component and its descendants
are shown. It changes presentation only; what an unusual value or a failed
expression does is in the [renderer contract](../spec/afui-view-v1/renderer-contract.md). Each
action still uses its own checks.

`eq` compares JSON values deeply. `lt`, `lte`, `gt` and `gte` order two finite
numbers and are false when either side is anything else, so "shown while there
is at least one" is `{"@call":"gt","args":{"left":{"@path":"/count"},"right":0}}`.
`contains` looks for a deeply equal element in an array and returns false for
other inputs. `if` evaluates its condition and then evaluates only the selected
branch.

Conditions read booleans. Null and missing values read as false. Any other
value causes an expression failure. The validation functions (`required`,
`regex`, `length`, `numeric`, `email`) return booleans and can be used in
any condition or combined with `and`, `or`, and `not`. Each check on a
component must pass. A check's optional `message` can be bound to the model.

`description` adds visible helper text to a text field, `BooleanInput`, choice
picker, `NumberInput`, or date and time input. The renderer links it to the control
with `aria-describedby`. Use `@accessibility.description` for an accessibility
description.

Place `@checks` on the field its rules describe. Each failed rule displays a separate message below that field and adds to its accessible description. As a rule passes, its message clears. Checks on a button describe that button and disable its action while a rule fails.

### Structured components

- `Table` renders semantic headers and cells from literal rows or a data binding.
  Columns specify a key, label, alignment, and optional monospace styling.
  Cells expose `data-cell-state` for null values, empty strings, missing keys,
  and ordinary values. Use `caption` and `empty_text` to describe the table and
  customize its empty state.
- `CodeBlock` displays literal `code` text, with optional `language`, `label`,
  and `wrap`.
- `Disclosure` wraps its ordered `children` in a native details element with a
  `title` and optional `description`. It starts collapsed, and expansion is local
  presentation state: it is not bound to the data model and sends no edits.
- `Badge` shows required dynamic `text` with a glyph and a coloured capsule. Its dynamic `level` accepts `neutral` (default), `info`, `success`, `warning`, or `danger`.
- `Callout` announces required dynamic `text` and an optional dynamic `title`. Its `level` uses the same values and glyphs as `Badge`. Warning and danger announce an alert. Other levels announce a status.
- `Progress` is a read-only native progress bar. `value` runs from 0 to `max`
  (default 1), and both can be bound, so a step count or a `_percent` field with
  `max: 100` work as they are. Without a number it shows work whose extent is
  unknown; an optional `label` names what progresses. Pair it with `visible`
  to show it only while something runs.

How a renderer orders table rows, keeps expansion and shows an unknown extent
is part of the [renderer contract](../spec/afui-view-v1/renderer-contract.md).

### Panels, containers and entries

The view's `content` says what kind of panel this is, and the renderer
draws it as that kind. A panel has one vertical scroll, whatever the tree is.

| `content` | The panel is | Draws |
| --- | --- | --- |
| one `List` or `Table` | a collection | runs to the edges of the panel, its header stays in view |
| one `Form` or `Section` | grouped fields | room around the fields, labels beside the controls when wide and above them when narrow |
| one `Tabs` | tabs | each `Tab` shows its ordered `children` |
| several components, or a template | segments | content shares the panel scroll |

Use `update_view.content` for what the panel shows and `update_view.actions`
for toolbar actions. An inline group such as
`{"actions": ["import", "export"]}` keeps related actions together in their
declared order. A group with all its members hidden disappears. Give a titled
area a `Section`.

Each container has one job, and nesting them to get a look is what to avoid:

| Component | It is | Put in it |
| --- | --- | --- |
| `List` | a collection of the same kind of entry, in order | `Item`, or `Section` of `Item` |
| `Item` | one entry: draws no border or background of its own | its content in named slots |
| `Section` | a titled group: a group of fields in a `Form`, a header of entries in a `List`, a titled area elsewhere | anything the place allows |
| `Form` | one submission: the fields and `Section`s that go together | fields, `Section`, and no other `Form` |
| `Disclosure` | content the person may fold away | ordered `children` |

A `Button` is the one carrier of an action. The thing that owns the action
names it: a view, `Section`, `Item`, table row, `Form` each has a
`primary_action` (the one a person does with it) and `actions` (the others), and
a `Button` is mounted in one place only. How an action's label, icon and `variant`
are drawn depends on where it is mounted; the [renderer contract](../spec/afui-view-v1/renderer-contract.md)
says how.

**Selection or focus.** These look alike and are different:

| You want | Use | Because |
| --- | --- | --- |
| the person to pick a row for a later action, and you read the pick | `Table.selection`, bound to a path | it is data of this panel; clicking only picks |
| to go to something that another panel shows, such as the detail of an entry | a `focus` action (`{"focus": {"values": {"inspector:item": {"@item": "/id"}}}}`) | it is navigation the host performs, the host decides how it opens (here, elsewhere, in the background), and you hear nothing |
| to do something in the Provider | an `event` action | it is a request you answer |

Use `focus` when the answer to "what happens next" is "something else is shown", and
`event` when it is "the Provider does work". Use `selection` only to hold a choice; it
sends nothing. A panel that reads a focus key (`reads_focus`) marks the entry whose
primary action is the `focus` request for the current focus, with no property to write.

**An `Item`** has four slots and room for the rest:

```json
{"id": "entry", "component": "Item",
 "media": "entry_thumb",
 "title": {"@item": "/name"},
 "description": {"@item": "/summary"},
 "trailing": "entry_state",
 "children": ["entry_progress"],
 "primary_action": "entry_open",
 "actions": ["entry_rename", "entry_sep", "entry_delete"]}
```

`media` is an `Image` or `Icon`, `trailing` a `Badge` or `Text`, and `children` are for
what is none of those (progress, an error line). Entries in different states still
line up: a row with no image keeps the place of one. The `primary_action` makes the
whole entry one target, and `actions` are its menu; a control in `children` does its
own work. Do not nest one activatable entry in another.

**A `Form`** is one submission:

```json
{"id": "settings", "component": "Form", "primary_action": "save", "actions": ["reset"],
 "children": ["source", "output"]}
```

Its `children` are fields and `Section`s; its buttons go in a footer, not between
the fields, and `Form` does not nest. The primary action runs when the person
presses the button, and when they press Enter in a single-line field of any
section: the edit reaches you first, then the action, once. It carries the
`@checks` of every field of the form that is shown, so write each rule once, on
its field: when one fails the message is at the field and nothing is sent. A search
field outside the form does not run the form's action.

### Text, files and dialogs

- `Markdown` shows its `text` as a subset of CommonMark: paragraphs, emphasis,
  inline code, links, lists, quotes, code blocks and headings. Nothing else is
  interpreted. Raw HTML, images, tables, strikethrough and bare addresses stay in
  the text as written, and no text makes an element beyond the subset, so what
  arrives from a person or a model is safe to bind. `Text` is for a line that must
  be shown exactly as given.
  Headings in a `Markdown` start under the heading that holds it: the `Text`
  heading before it, or the title of the `Section` it is in, or the panel's own
  title. A `#` in the text is one level below that, and none goes deeper than level
  6. A link is followed only to an `http`, `https` or `mailto` address.
- `FileInput` chooses files. Its `value` is always a list (empty when nothing is
  chosen, even with `multiple` false) of `{name, ref}`. `ref` is a
  `UiBytesRef` holding `ref_id`, `media_type`, and `size_bytes`. Read the bytes with `read_bytes` and
  release them when done, as for any bytes a page offers (see [Bytes](#bytes)).
  `accept` lists media types (`image/*`) and extensions (`.pdf`); a file that
  does not match is not taken. Put `@checks` with `required` on it as on any field.
- `TextInput.content_type` (`search`, `email`, `url`, `tel`, `address`) tells the person's device
  what the text is, for the keyboard, autofill and, for `search`, the look of a
  search field with a button that empties it. It checks nothing: say what is valid
  with `@checks`. It combines with `multiline` and with `obscured`, though a
  secret is one line, so those two do not combine with each other.
- `Button.confirm` asks before the action runs: `{message, title, confirm_label}`
  with `message` required and each a dynamic string. The dialog shows `title`
  when given, and `confirm_label` on the accept button or else the
  `confirm_accept` label; `confirm_title` names the dialog for assistive
  technology and `confirm_cancel` is the way out. It is independent of the
  button's `variant`.
- `Disclosure` and `Tabs` preserve local presentation
  state, with tab selection following the first component ID of a tab's
  `children` or its template component ID. Changes to this state send no edits.
- A single `ChoiceInput` binds a string or `null`. Multiple selection binds an
  array of strings. Clearing writes `null` or an empty array, respectively.
- A `NumberInput` binds a number and may declare `min`, `max`, and `step`.

### Values, units, and sorting

Send numbers, booleans, ISO 8601 timestamps, and `null` in the data model.
Use AFDATA suffixes for quantities with units, such as `total_bytes` or
`elapsed_ms`. Send counts as JSON numbers. AFUI checks the initial model and
each update before sending. A value that contradicts its field suffix fails
validation. A scalar update uses the last segment of its data-model path as
the field name. Provider tests can apply the same contracts with
`test_support::assert_clean_view_data_models(&messages)`. Use `afdata lint`
on serialized data to see optional naming and representation suggestions.
Use a column's `text` expression for presentation. Item bindings such as `{"@item": "/name"}` read the current row, including
when `rows` is literal. A binding with `@path` reads from the surface model root.

```json
{"component":"Table","id":"inventory","rows":{"@path":"/inventory"},"row_key":"id",
 "sort":{"@path":"/sort"},"columns":[
  {"key":"total_bytes","label":"Size","align":"end",
   "text":{"@call":"format_quantity","args":{"value":{"@item":"/total_bytes"},"unit":"byte"}}},
  {"key":"summary","label":"Summary","sortable":false,
   "text":{"@call":"format_string","args":{"value":"{name} · {category}","with":{"name":{"@item":"/name"},"category":{"@item":"/category"}}}}}
 ]}
```

Headers cycle through ascending, descending, and original order. Sorting uses
the column key's raw value. Numbers compare numerically, timestamps compare
as instants including fractional seconds, strings use the viewer's locale with
numeric collation, and booleans put false first in ascending order. For mixed
types, ascending order groups numbers, timestamps, strings, then booleans.
Null and missing values come last in either direction. Equal values keep their
provider order. Selection follows `row_key`, or the original index when
`row_key` is absent. A `sort` binding holds `null` or an object with a sortable
column `key` and `direction` of `ascending` or `descending`. A viewer's change of
either is an edit like any other ([What a person types](#what-a-person-types)).

`format_quantity` uses the AFUI catalog's unit enum and accepts `style`
(`short`, `long`, or `narrow`). The renderer
chooses unit scaling and the viewer's preferred units. `percent` is in
percentage units, so `38` means 38%. `format_number` supports compact notation.
`format_number`, `format_currency` and `format_quantity` take the same
`minimum_fraction_digits` and `maximum_fraction_digits` (integers 0 to 20). Without
them a number shows 0 to 3 fraction digits, an amount the digits of its
currency's minor unit, and a quantity 0 to 2. A minimum alone raises the default
maximum to it, a maximum alone lowers the default minimum to it, and a minimum
larger than a given maximum is an expression error.
`format_date` accepts `date_style`, `time_style`, or `style: "relative"`, which says
how far the timestamp is from the current time and keeps up with it; use
the legacy `format` pattern on its own. `format_elapsed(since, until)` gives the
whole seconds from `since` to `until`, or to the current time when there is no
`until`, in the two largest units. Each way of showing time answers its own
question: `format_elapsed` says how long since a start (it runs with the clock),
`format_date` with `style: "relative"` says how far a moment is from now, past or
future (it runs with the clock too), and `format_quantity` with `unit: "second"`
shows a length of time that is a value of its own and does not change with the
clock. Missing and null formatter inputs
return null. String interpolation renders null as empty and a table cell with
a null display uses `table_null`. A renderer supplies the exact value on hover
when abbreviated or rounded display hides it.

Use `unit` on a `NumberInput` to display and edit in the
viewer's preferred units. The model and validation retain the declared unit.
Input for data sizes, transfer rates, and durations stays in the declared unit.
A DateTimeInput with both date and time displays in the local time zone and
writes an ISO timestamp with the local offset.

### Renderer labels and slots

The keys are the closed set the View catalog lists under `labels`; a key it does
not list is refused (`label_unknown`). `ViewOptions::labels` gives the Provider's
words for any of them. They travel in the session's View metadata to every
renderer of the session, the page and a native one alike, and each shows its own
default, in its own locale, for a key not given. In the web page a frontend can
also set `data-afui-label-<key>` on `#app` or the document element using hyphens
in place of underscores. The page reads `#app`, then the document element, then
the Provider's words, then its built-in English defaults. Empty strings are
valid overrides. Format functions, `pluralize` and table sorting follow the
viewer's locale, the `locale` its hello reports (the browser's language for the
page), which the Provider also reads in the participant roster. Add `[data-afui-slot="status"]` to the
shell to place directed progress and success messages. The action element
exposes `data-action-state` and, when supplied, `data-progress-code` or
`data-error-code`.

| Keys | Used for |
| --- | --- |
| `renderer_failure` | Fatal renderer copy |
| `view_refused` | In place of the view when the session refused this renderer for a reason no other `view_*` label names |
| `view_renderer_outdated`, `view_session_outdated` | The session is written for a later or an earlier View version than the renderer draws (`{requires}`, `{offered}`) |
| `view_extension_missing`, `view_panel_missing` | The session uses an extension the renderer lacks, or the panel it mounts is not offered (`{name}`) |
| `action_error`, `action_rejected`, `action_cancelled`, `action_already_settled` | Action failures and arbitration |
| `edit_refused` | A change the person made could not be kept |
| `confirm_title`, `confirm_accept`, `confirm_cancel` | The dialog of a `Button.confirm`: its title, the accept button when `confirm_label` is absent, and declining |
| `level_neutral`, `level_info`, `level_success`, `level_warning`, `level_danger` | Spoken status levels |
| `table_null`, `table_missing`, `table_empty` | Table placeholders |
| `table_sort`, `table_sort_original`, `table_sort_ascending`, `table_sort_descending` | Narrow-table sort menu labels |
| `focus_refused` | Shown when the host answers a `focus` action with a refusal |
| `focus_open_new`, `focus_open_background` | Menu items that open a `focus` target another way |
| `menu_more`, `menu_copy`, `toolbar` | The "more" button, the standard copy item and the name of the toolbar |
| `link_copy`, `media_copy`, `media_save` | The standard entries of a link, an image and a video |
| `search_clear` | The button that empties a search field |
| `file_choose`, `file_choose_many`, `file_replace`, `file_drop`, `file_remove`, `file_not_accepted` | The file input: its button, its hint, the remove button of a file (`{name}` is its name) and the refusal of a file that is not accepted |
| `filter_aria_label`, `filter_placeholder` | Choice picker search |
| `date_aria_label`, `time_aria_label` | Date and time inputs |
| `video_unsupported`, `audio_unsupported` | Media fallback |

An outer shell can place optional regions with `data-afui-slot="notice"`,
`data-afui-slot="error"`, and `data-afui-slot="fatal"`. Give notice
and error regions accessible live roles such as `status` and `alert`.
On action failure, the renderer sets `data-error-code` on the error region
and the originating button component. The next attempt clears its error.
Fatal errors set `data-afui-state="failed"` on `#app` and
`data-error-code` on the fatal region or `#app` when there is no fatal slot.

The view of the one panel a page mounts is drawn inside `#app`. Component hooks include
`data-view-component` with the catalog component name and `data-view-id` with its
id, `data-part` on a component's inner parts, `data-variant` on buttons (`primary`,
`borderless`, `danger`, `default`), menu entries (`danger`), captions of `Text` and
images, `data-heading` on `Text` headings, `data-level` on `Badge` and `Callout`,
`data-display-style` (`chips`, `popup`, `checkbox`) on choice pickers,
`data-content-type`, `data-multiline` and `data-obscured` on text fields,
`data-icon-only` on buttons, `data-cell-state` on table cells and
`data-selectable` on tables. Standard icon SVGs
expose `data-view-icon` with the catalog name. A `Button` with `icon_only: true`
requires `icon` and uses its `label` for the accessible name and hover tooltip.
`icon_only` defaults to false, which displays the label.

### JSON templates and view projections

With the `template` feature, use `UiPage::json_builder` to render structured
data without opening a session. It shares the frontend's per-file overlay,
supports named partials, and renders the document under `afui.document`.
The `afui` global also contains `provider_slug`, `ui_kind_slug` and
`frontend_id`. Each interpolation emits a complete JSON literal. Write
`{"title": {{ afui.document.title }}}` with no quotes around the expression.

```rust,ignore
let projection: serde_json::Value = UiPage::json_builder(&frontend)
    .entry("templates/surface.json.j2")
    .fallback(r#"{"title": {{ afui.document.title }}}"#)
    .override_templates_under("templates", ".json.j2")?
    .render(&document)?;
```

`render_as::<T>` deserializes into a Provider type. A missing template,
undefined value, or invalid JSON produces `Error::PageRender`. If a
frontend override is active, the error includes safe-mode guidance.
`extend_environment` accepts the same restricted filters and globals as an
HTML page.

For the first render, put one or more `ViewProjection` values in
`ViewOptions::initial_projections`. Each contains the panel whose view it opens, its entry path, fallback
source and serialized document. The session resolves the frontend once and
renders both the opening messages and the shell from it before starting
delivery. A view whose current state cannot be split into messages that fit the
runtime limit is rejected before the opening delivery or update.

Pass a JSON template that projects to an array of view messages to
`session.send_rendered("review", "templates/surface.json.j2", FALLBACK, &document)`.
It uses the session's frontend snapshot, discovers JSON template partials
under `templates/` and runs the same catalog and message checks as
`session.send`. Providers can use `session.frontend()` with the JSON builder
directly when the projection needs a different set of partials.

## Delivery: `window`, `link`, or `hosted`

A session reaches a person as `window`, `link`, or `hosted`.
`UiDeliveryPlan` resolves each of them through one plan. What draws the session is
the argument after it: a `Router` for a page of your own, or a `ViewRenderer`. The
modes, expiry and everything else here are the session's, and the same for both:

| Mode | Delivered as | Expires |
| --- | --- | --- |
| `window` | an isolated window this machine opens | never — the window is the bound |
| `link` | an AFUI page that proxies exactly this loopback session | the global AFUI attention policy, with expiry disabled by default |
| `hosted` | registered only, reached later through `afui host open` or `afui host serve` | the session never expires; each remote mount uses the same AFUI attention policy |

```rust,ignore
// `resolve` for a Provider that stays local; `resolve_allowing_link` for one
// that offers the LAN page as well.
let outcome = UiDeliveryPlan::resolve_allowing_link(explicit_mode)?
    .deliver(session, router)
    .await?;
```

When the caller must announce the AFUI-owned Link URL before it blocks, split
the same plan at its handoff point:

```rust,ignore
let active = UiDeliveryPlan::resolve_allowing_link(explicit_mode)?
    .start(session, router)
    .await?;

if let Some(url) = active.link_url_secret() {
    publish_secret_link(url)?;
}

let outcome = active.wait().await?;
```

`link_url_secret()` is available only for `link`. It is named as a secret on
purpose: the credential is part of the URL, so publish it only through the
intended private handoff. `deliver` remains the shorter `start` + `wait` form
for callers that do not need the URL in between.

Delivery resolution tries explicit `--mode`, then hosted delivery when
`AFUI_LAUNCH_FILE` supplies a registry, then window delivery. Leave the
flag's parser default unset so the launch configuration can take effect.

`link` is opt-in per Provider: build the plan with `resolve` and an explicit
`link` is refused **there** (a launch file only ever selects `hosted`), naming the modes that are
on offer, and your own `--mode` flag should not list `link` as a legal value
either. The refusal lands at `resolve` rather than at `deliver` on purpose: a
Provider normally announces its resolved delivery before it blocks, and a
refusal that arrives after that announcement produces a readiness report that
was false when it was written.

The opt-in is only permission to bind a LAN listener. Lifetime is not part of
it: `attention_policy()` is report-only, and the intervals come from AFUI's
global `config.json` under `attention.idle_timeout_s` and
`attention.grace_period_s`.

### Reporting a ready delivery

Everything a readiness report needs is one call, on either kind of active
delivery:

```rust,ignore
let facts = active.facts();
```

| Field | Meaning |
| --- | --- |
| `mode` | the resolved delivery, spelled the way a person types it |
| `session_id` | stable identity, shared with this delivery's registry entry |
| `link_url_secret` | the bearer URL; present for `link` and nothing else |
| `idle_timeout_s` | how long this delivery may sit unattended; absent when nothing lapses |
| `grace_period_s` | how long the warning runs; present exactly when there is an attention clock |

`UiDeliveryFacts` is facts and nothing else — no sentence to print, no notion
of which field matters more, no opinion on whether a field belongs in your
output at all. Those are yours. The names follow the conventions a structured
output layer reads (`_s` for seconds, `_secret` for a bearer capability), so
splicing the whole structure into an event gets correct handling by default;
a Provider that deliberately publishes the URL renames that one field itself.
`Debug` prints `***` for `link_url_secret`, and `UiSessionEntry`'s `Debug`
does the same for both of its URLs, so `{:?}` in a log line never carries a
credential.

`UiDeliveryPlan::mode()` reads the same resolved word before anything is
served, for a Provider that has to name the delivery earlier still. Do not
resolve delivery a second time to learn it: two reads of one decision
are two chances to disagree. `UiDeliveryMode::description()` is one factual
sentence per delivery, for a Provider that wants one and does not want to
write its own three-armed match over the same three facts.

`Outcome::ending()` is the counterpart at the other end: `completed`,
`closed`, or `expired`. The completed case usually deserves a richer word of
your own — what the person actually decided — but the other two carry no
domain meaning, and every Provider spelling them for itself is how one tool's
`closed` becomes another's `cancelled`.

### Window exit evidence

For `UiDeliveryPlan` window delivery and `afui show`, each launch adds a fresh
query ID to the window URL. The host records a successful request for that
page carrying the launch ID; loading it without JavaScript is sufficient.
Nonzero exits and signals are `WindowWaitFailed`; successful exits without
page arrival are `WindowUnavailable`; successful exits after arrival are
`Closed`, which supplies no decision. `afui show` preserves these kinds as
`show_window_wait_failed` and `show_window_unavailable`.

`afui host open` and upstream windows have no host request evidence for
that launch. They check exit status only; a successful exit remains `Closed`.

### `link` puts a person's data on the network unencrypted

`link` is the one delivery that reaches another device with no tunnel in the
way: plain HTTP on this machine's own LAN-reachable address, with no
authentication beyond the credential already in the URL. Use it only on a
network you trust, and treat that URL the way you would treat a password —
give it to the person it is for, and nowhere else: not into a file, not into a
commit message, not into a chat transcript you do not control.

### When the page is not this crate's to serve

A Provider that already answers on a listener it bound itself hands AFUI no
`Router`. Name that private source with `UiUpstream` and give it to the same
plan:

```rust,ignore
let active = UiDeliveryPlan::resolve_allowing_link(explicit_mode)?
    .start_upstream(
        UiUpstream::new("inspector", "console", upstream_url_secret)?
            .with_subject("running service"),
    )
    .await?;

if let Some(url) = active.link_url_secret() {
    publish_secret_link(url)?;
}

let outcome = active.wait().await?;
```

The meanings do not change for an upstream. `window` opens its private URL
locally. `link` starts an AFUI-owned LAN listener and redirects to its sole provider page; the
upstream URL remains private behind the proxy, so its own listener may stay on
loopback. `hosted` only registers it and has no AFUI expiry. The Provider may
race `active.wait()` against its own shutdown signal; cancelling the wait drops
the announcement.

AFUI cannot mint or revoke a credential on a listener it does not own. The
upstream contract is therefore narrow: its owner keeps that private URL usable
for as long as the `ActiveUiUpstreamDelivery` exists and revokes it afterwards.
An internal crash-cleanup lease is fine; exposing that lease as the Link or
Session lifetime is not. The person-facing remote lifetime remains AFUI's
attention policy alone.

`window` may open an HTTP or HTTPS upstream directly. `link` and `hosted`
require a private HTTP upstream: both may pass the page through AFUI's
streaming proxy, which intentionally does not act as a TLS client or trust
arbitrary upstream certificates.

## Registry, launch files and discovery

Every live session announces itself in a registry so that other processes can
list, open and end it. The announcer takes an exclusive lock on a sidecar file before publishing
the registry entry by atomic replacement. On Unix each file is `0600` under
a `0700` directory. Listing prunes a successfully parsed entry when its lock
file is missing or its lock can be acquired. Unreadable or malformed records
and lock checks that encounter an I/O error are left in place.
The launch file's registry directory applies to `list_sessions`, `find_session`,
`watch_sessions`, and the CLI. Their explicit-directory variants and
`SessionServer::with_sessions_directory` can name a different registry.
The registering side creates the directory private to the user.

A host that serves sessions of several owners from one process cannot name the
directory with a process-wide variable, so `UiSession::with_registry_directory`
registers that one session (and records its input) in a directory of its own,
whatever the variable says.

A session remains registered while its announcement lock is held. Stopping
service should drop the announcement handle, and process exit releases the
lock automatically. The registry uses this rule on Unix and Windows.
The upstream owner remains responsible for revoking its credential when the
delivery ends.

### Launch files

Set `AFUI_LAUNCH_FILE` to the startup file for a Provider process. Paths in
the document are relative to the file unless absolute. Private delivery requires both directories.

```json
{
  "sessions_directory_path": "/private/example/sessions",
  "hosted_transport": {"kind":"unix","directory_path":"/private/example/ipc"},
  "context": "review",
  "config_directory_path": "/private/example/config",
  "restore_file_path": "/private/example/restore.json"
}
```

Before launching, require `hosted_transports.unix` in the tool manifest.
A missing capability means the executable cannot be managed this way.
Create the socket directory with mode 0700 and call
`transport::PrivateUnixListener::check_directory` before launch. A private launch rejects
window and link requests. Use `UiLaunchFile::for_session_children` to pass the
same policy and context to a child without transferring a restore claim.
A restarting host can call `transport::PrivateUnixListener::reclaim_abandoned` to remove
sockets left by a crashed process. A live shared listener keeps its lease.

Without a transport requirement, an explicit option takes precedence. A supplied registry selects
hosted delivery by default. A configured browser path belongs in
`config.json` under `browser_binary_path`.

The restore file contains `from_session_id` and optional Provider-defined
`state`. The relaunched process consumes that file once. Use
`UiLaunchFile::for_session_children()` when forwarding the registry and
context to child processes.

### Launcher labels and discovery

The launch file's `context` supplies a non-secret, opaque ownership label.
`UiSession::new` and `UiUpstream::new` read it when constructed.
A label must contain 1–256 Unicode characters with no controls. The SDK
preserves spaces, case and Unicode. Metadata, listings and Debug output carry
the label unchanged.

`UiSession::with_context(value)?` and `UiUpstream::with_context(value)?` can
replace an inherited label. The launch file's registry selects hosted delivery
unless the caller explicitly chooses another mode.

`list_sessions()` returns the current live entries. `watch_sessions(interval)`
returns a stream of `SessionChange::Announced(entry)`, `Updated(entry)`, and
`Ended { registration_id, session_id, ending }`, where `ending` is a `SessionEnding`
(`Withdrawn` when no ending record can be read). Existing entries are announced immediately in listing
order; subsequent polls use the same liveness rules. Only `subject`, `waits_for_decision` or
`last_input_epoch_ms` changes produce Updated. The label is session identity,
so filter the opaque label yourself and remember matching ids for Ended.
Polling can miss a session that starts and ends between snapshots.

Polls use blocking workers; failed registry reads retain the last successful
snapshot and retry after the interval, without inventing endings. Zero interval
is clamped to 1 ms. Drop the stream to stop future polls; an already submitted
read may finish. The stream needs a Tokio runtime while polled.
`afui host list --follow [--context <tag>] [--interval-ms <positive-ms>]`
uses this stream, with a default interval of 500 ms. Changes are AFDATA progress
events named by `progress.event`: `session_announced` and `session_updated`
carry the safe list entry under `progress.session`; `session_ended` carries
`progress.session_id`, `progress.registration_id` and `progress.ending`. The safe entry contains `session_id`, `registration_id`, `provider_slug`,
`ui_kind_slug`, `owner_pid`, `waits_for_decision`, `announced_at_epoch_ms`, and optional
`subject`, `context`, `declaration` and `last_input_epoch_ms`, with no credentials. Ctrl+C finishes with a
`session_list_stopped` result. Output is one ordered stream on stdout by default,
or stderr with `--output-to stderr`; `split` is refused.

## Opening a registered session in your own window

A host that owns its windows supplies a registry and ownership label through
`AFUI_LAUNCH_FILE`. The host presents the registered sessions in its own windows.

The host discovers entries with `list_sessions()` or `watch_sessions(interval)`
and matches `entry.context` exactly. Scope cached access and ending events to
the registration ID and endpoint. Import `ResolveSession` and use
`SessionResolver::from_env()?.resolve(&entry)?` together with
`entry.endpoint.logical_url_secret()?`. The resolver admits the launcher’s
`endpoint_kind: unix` transport. Supply `with_local(host)` for a live
`endpoint_kind: memory` registration and `with_external(dialer)` for approved
network access. An unconfigured resolver denies every carrier. Pass the same
policy to `SessionServer::with_resolver` for a multi-session view.

A Provider hosting several sessions keeps one `UiHost::from_env().await?`
alive and calls `attach` on it. The launcher selects private Unix delivery
when required. Otherwise this binds loopback. `UiHost::hosted` accepts a
specific private transport and `UiHost::in_process()` uses bounded memory
streams. Both use `PRIVATE_PROVIDER_ORIGIN`. Dropping the host revokes its
sessions and issued credentials. A standalone `UiMount` owns only routes.

Only for an explicitly accepted `endpoint_kind: external` entry, load
`window_url_secret` when present, otherwise `access_url_secret`. Keep the full
URL, including its fragment: the local runtime's window key lives there and
is what authorizes local external-link handoff. Neither URL belongs in logs or
ordinary listing output. For an announced upstream, the source owner still
keeps its credential valid during delivery and revokes it afterwards.

Each session gets its own WebView with a fresh **non-persistent** website data
store. Do not share cookies, storage, cache, or a persistent profile with the
system browser, other sessions, or any other page the host presents. Destroy
that view and its data store when its view ends. The host loads the Provider's
page as supplied: do not rewrite its content, inject scripts, or replace its
behavior. It is the same content `afui host open` loads.

Closing the host's window ends only that view. It must leave the registered
session running so another local or remote session can still use it. To end the
session itself, explicitly send `POST <access_url_secret>__afui/end`
(`SESSION_END_PATH`); the owner receives `Closed`, without a decision. For an
announced upstream use the source owner's external-end contract at that same
reserved path. Do not manufacture a completion from window closure.

A local window and a remote mount may show the same session concurrently.
Closing one view does not end the other; explicitly ending the underlying
session ends access for both. Only the remote mount runs AFUI's attention
clock. A registered session and the host's local window have no attention
expiry, and local traffic must not be used to keep an unattended remote mount
alive. The host's remote client follows the separate
[stable host HTTP contract](remote.md#a-hosts-own-client).

## Ending a session from outside it

Every session answers `POST <access_url>` + `agent_first_ui::SESSION_END_PATH`
under its own credential, on every delivery: `afui session close <id>` sends
it, so does a host's end control, and so does `afui.end()` from inside the
page itself. Whoever created
the session gets `Outcome::Closed` back — the same outcome as a person closing
its window — never a manufactured `Completed(T)`. However a session ends, its
credential stops working, and a Provider response still streaming under it —
an event stream, a long poll — ends with it. A WebSocket the Provider upgraded
itself is not ended this way.

The threshold for ending a session is the same as the threshold for seeing
it: whoever holds the URL already holds the whole credential, and can already
do worse from inside a Provider's own page (a terminal's `exit`, for one), so
refusing to let them end it from outside would be a boundary that only looks
like one.

**The whole `__afui/` prefix is reserved.** `SESSION_END_PATH` and `SESSION_SNAPSHOT_PATH` are the
public external-control paths; live-runtime paths are deliberately not public API.
Do not route on any name under the prefix, proxy through it, or otherwise give
it a second meaning in your own Router — this crate's dispatch answers for the
whole prefix before your router is ever reached, so a route of your own under
it is simply unreachable, not a conflict you would notice at runtime.
Reserving the prefix rather than only today's paths lets AFUI add another later
without silently colliding with something you already routed there.

## What an override may and may not do

An override supplies **presentation**. It may restructure freely — reorder,
regroup, drop, rename, restyle — and that freedom is the point: an agent
customises a Provider's UI by writing files, not by editing the Provider.

A frontend override and a [show template](show.md#where-a-name-is-found) are
the two kinds of one trusted directory pack (`agent_first_ui::pack`), and the
same rules hold for both: found in the workspace, then the global
configuration; a workspace pack used only once its exact contents are trusted;
its files captured when trust is decided; each file it supplies standing in for
the built-in of that name, the rest staying the built-in's; and safe mode
reading none of it. A rule added to the pack holds for every kind.

These limits hold regardless of what a template contains.

**Runtime data may not choose or inject the UI code that runs.** Data flows
*into* a template. Data must never select *which* template executes. If a domain
value can reach the page as markup rather than as text, that boundary is already
broken — escape everything, including the values a provider returned to you.

**The server stays authoritative.** An override is subject to the same
[provider responsibilities](#provider-responsibilities) as the stock page.

**A frontend supplies no behaviour.** AFUI refuses an override file whose name
says it is a script, and `reject_frontend_script` refuses one hidden inside a
template it does supply. The only JavaScript your page loads is yours.

The guard also refuses markup that runs no script but still sends the person, a
request, or the page's credentialed address somewhere: `<meta http-equiv>` (a
refresh navigates without a click), `<meta name=referrer>` and `referrerpolicy`
attributes (either would undo the session's `no-referrer`), the form request
attributes `action`, `formaction`, `method` and `formmethod`, and the `frame`,
`frameset`, `applet` and `base` elements beside `script`, `iframe`, `object`
and `embed`. A form your runtime reads is fine; a form that posts by itself
goes to whatever route it names, past the decision its button is labelled
with. In a rendered page `javascript:`, `vbscript:` and `data:` count only in
an attribute a browser loads or navigates to — `href`, `src`, `srcset`,
`poster`, `ping`, SVG animation values and the like — so a `title` or
`aria-label` that mentions one is text.

`UiPage::builder` (the `template` feature) assembles these limits for you: the
escaping policy, the render, the rendered-markup guard, and a check that every
element id your runtime binds to actually exists in the output — a page
missing one is reported by that id rather than opened as a window that does
nothing. It knows nothing about what your elements or your document mean; it
only checks that what you declared is there. A page missing several is
reported once, naming all of them: somebody writing a replacement cannot read
your contract from where they stand, and finding it one render at a time is
the same fix spread across as many sittings as there are ids.

The builder also covers template trees without weakening that boundary.
`entry_at` and `template_at` separate a stable logical template name from its
frontend-relative file path. `UiFrontend::files_under` plus
`UiPageBuilder::override_template_at` registers open-ended partial directories owned by an
override. `requires_element_map` derives the runtime's required ids from the
same serializable map exposed to templates, so a Provider need not maintain a
second list by hand.

Trusted Provider code may use `extend_environment` to add plain-value filters
and globals. The extension receives only `UiPageEnvironment`: it cannot add a
loader, change escaping or undefined-value behaviour, restore the reserved
`safe` or `tojson` filters, or replace the `afui` global, which carries the
page's data as `afui.document`. `tojson` is
removed with `safe` because its output skips escaping and keeps a string's own
quotes, which in an attribute is enough to write new attributes. Filter/global values also
cannot be raw MiniJinja `Value`s, so an extension cannot smuggle the engine's
“already safe” bit back to a frontend under another name. Those invariants
stay owned by `UiPage`, including when a page needs locale-aware formatting or
another domain-specific projection. A filter that needs to return a sequence
or map selected from its input can use `UiPageSerializedValue`; it rebuilds the
data through JSON and deliberately drops engine-only safety provenance.

## Errors: what happened, and what to do about it

`Error`'s `Display` says what happened. It does not say what to do — that is
`hint()`, and keeping the two apart is what stops a caller with a hint field of
its own from printing the same sentence twice, once inside the message and once
beside it.

```rust,ignore
Err(error) => fail(
    &format!("myprovider_{}", error.kind()),
    &error.to_string(),
    error.hint(),
),
```

A coarser code than that is yours to build, but build it out of named arms
rather than a default. A fallback that names one cause — "the frontend could
not be read" — reports a closed session runtime and a machine with no browser
as a broken frontend, and sends somebody to look at a file that is fine. If
you want a fallback at all, let it carry AFUI's own word through.

`kind()` returns `UiErrorKind`, a closed enum with no domain in it, so your own
error code is a prefix rather than a match over every AFUI variant. It is an
enum rather than a string on purpose: translating a dependency's failures into
your own vocabulary is your job, but you can only do it *completely* if
something tells you when you have missed one, and nothing exhaustively matches
a string. A `&'static str` would force every caller into a wildcard arm, which
is where a classification added later is mis-reported.

```rust,ignore
match error.kind() {
    UiErrorKind::WindowUnavailable | UiErrorKind::WindowWaitFailed => ...,
    // no wildcard: a classification added to AFUI stops this compiling
}
```

It is deliberately not `#[non_exhaustive]`, for that reason. `Display` and
`as_str()` give the stable `snake_case` word when a prefix is all you want.

| `kind()` | `as_str()` | Raised by |
| --- | --- | --- |
| `InvalidArgument` | `invalid_argument` | a path slug, a title or other text, a key, a list over its limit, a name given twice or one that names nothing declared, a URL, TTL, icon, or decision declaration, route or attribute AFUI cannot accept; a session whose declaration is not the one its tool manifest declares; an operation registration (a bad name or about text, a duplicate, an unregistered name); view input that fails validation (`Error::ViewInvalid` carries the specific `code`, such as `asset_name_invalid` or `component_mounted_twice`) |
| `SessionContextInvalid` | `session_context_invalid` | a launcher label is not Unicode, empty, longer than 256 characters, or contains controls |
| `DeliveryModeInvalid` | `delivery_mode_invalid` | an unsupported explicit delivery word |
| `EndpointInvalid` | `endpoint_invalid` | invalid session endpoint |
| `EndpointDenied` | `endpoint_denied` | session endpoint was not admitted |
| `EndpointMismatch` | `endpoint_mismatch` | session endpoint identity does not match |
| `TransportUnsupported` | `transport_unsupported` | requested transport is unsupported |
| `TransportUnavailable` | `transport_unavailable` | session transport is temporarily unavailable |
| `TransportInterrupted` | `transport_interrupted` | session transport was interrupted |
| `TransportLimit` | `transport_limit` | session transport limit exceeded |
| `RuntimeUnavailable` | `runtime_unavailable` | a Tokio runtime is required |
| `DeliveryModeNotOffered` | `delivery_mode_not_offered` | the resolved delivery is one this Provider did not offer |
| `UpstreamNotProxyable` | `upstream_not_proxyable` | an `https://` upstream behind a delivery that proxies plain HTTP |
| `LinkAddressUnavailable` | `link_address_unavailable` | no LAN-reachable address to advertise a `link` on |
| `RuntimeMisconfigured` | `runtime_misconfigured` | a second runtime, a zero capacity, or a page that cannot reach its runtime |
| `RuntimeClosed` | `runtime_closed` | the session or one of its calls has ended |
| `RuntimeBusy` | `runtime_busy` | a bounded in-process runtime state lock was temporarily unavailable |
| `RuntimeParticipantUnknown` | `runtime_participant_unknown` | a message, request or bytes read addressed to a participant the session does not have |
| `RuntimeFrameTooLarge` | `runtime_frame_too_large` | an encoded ordered frame exceeded `max_frame_bytes`, or a value exceeded `max_message_bytes` |
| `RuntimeBlob` | `runtime_blob` | no bytes policy was set, or bytes violated their declared policy |
| `RuntimePayload` | `runtime_payload` | a runtime payload could not be encoded or decoded |
| `FrontendUnreadable` | `frontend_unreadable` | a frontend that exists and is trusted but could not be read |
| `FrontendIncompatible` | `frontend_incompatible` | a frontend written for a `ui_api_version` the Provider's own does not satisfy |
| `ContractUnsupported` | `contract_unsupported` | a document written for a contract version this build does not implement, such as a tool manifest from a newer tool |
| `FrontendUnsafe` | `frontend_unsafe` | markup or a file name an override may not supply |
| `PageRender` | `page_render` | a template failed to compile or render |
| `PageIncomplete` | `page_incomplete` | a rendered page is missing an element id or its runtime marker |
| `ConfigUnreadable` | `config_unreadable` | AFUI's own configuration directory or attention config, or an invalid launch file |
| `WindowUnavailable` | `window_unavailable` | no browser found, or one that would not launch |
| `WindowWaitFailed` | `window_wait_failed` | waiting on an open window failed |
| `Io` | `io` | anything else AFUI could not read, write, or generate |

For invalid local documents, `Error::PackManifest` and `Error::AttentionConfigInvalid` carry every schema finding as a `SchemaFinding` with `code`, JSON `pointer`, `message`, and optional `hint`. A malformed JSON document remains a parse error; schema findings are not represented as a `serde_json::Error`.

The match behind `kind()` has no wildcard arm, so a new AFUI variant does not
compile until someone classifies it; `tests/error_kinds.rs` fails if that
classification invents a word missing from the test's own list of kinds, and
again if a kind on that list is one no error can actually raise. Keep this
table in step with that list.

`hint()` returns a recovery action or `None`. Safe mode is suggested only for a
failure an override could have caused — a built-in page that will not render is
the Provider's own bug, and sending a person to disable something they never
installed helps nobody.

## Hosting on private streams

Create a `UiMount` with the logical HTTP base of the provider, for example
`http://inspector.invalid/tools/`. Prepare a source of accepted streams
and drive `mount.serve_on(listener, shutdown)` in the runtime. It handles
the prefix, credentials and HTTP upgrades. Use `mount.router()` instead
when your own HTTP router already handles the prefix.

`UiDeliveryPlan::start_hosted(&mount, session, renderer)` attaches to
that mount synchronously. Report readiness only after it succeeds.
Registration failure releases the attachment. Cancelling the delivery
wait releases that session while other sessions on the mount stay live.
A `UiHost` provides the same mount interface with a bound IP listener.
`UiHost::bind(ip)` reserves an OS-chosen port itself; `UiHost::bind_with_listener(ip,
&factory)` reserves it through your own `transport::ListenerFactory`; and
`UiHost::from_listener(listener)` serves on a `transport::IpListener` you already
hold, advertising the address it reports. For a Provider whose both ends live in one
process, `transport::memory_channel(origin)` returns a matching `(Arc<dyn Dialer>,
Box<dyn Listener>)` pair over bounded in-process streams for that logical origin, so
a test or an embedded client needs no socket. `run_api_serve_with_listener` runs the
API serve command through a `ListenerFactory` the same way `run_api_serve` runs it
over TCP.

Use a private registry directory and a matching [host dialer](host-client.md)
for logical origins. A web browser can open an address directly only if it
can resolve the name and connect to its listener.

## When your own listener hands out access

The usual shape is one credential per session, minted when you hand AFUI a
session and dropped when that session ends. Some Providers have the other
shape: a long-lived listener with a domain API of its own that grants access to
the same UI on request, and takes it away again.

Do not reimplement credential routing for that. It is the same dispatch, driven
from outside:

```rust,ignore
let mount = UiMount::new("http://127.0.0.1:8080/ui/")?;
let app = provider_routes.nest_service("/ui", mount.router());
let access = mount.external_access(ui_routes, policy, Some(app_icon));

// From your own endpoint, when you decide a request deserves access:
let credential = access.issue(UiExpiry::Idle(Duration::from_secs(1800)))?;
credential.access_url_secret();  // the URL to hand back
access.renew(credential.secret()); // from your renew endpoint: true while still live
access.revoke(credential.secret());
```

If that mounted page is live, mint the credential and its runtime together:

```rust,ignore
let (credential, runtime) = access
    .issue_with_runtime(UiExpiry::Idle(Duration::from_secs(1800)))?;
```

Use `issue_with_runtime_options` with a `UiRuntimeOptions` when requests also return offered bytes, or the
default limits, gate or compression are not the right ones. The runtime is scoped to exactly that credential;
revoking, ending, or reaping it closes the runtime and wakes `recv`, and also
ends any Provider response still streaming under it — an event stream, a long
poll — because removing the credential only stops new requests. A Provider
WebSocket upgrade is not covered by that, so do not combine `issue` with a
Provider WebSocket route; carry live traffic on the runtime instead.

Everything a session gets comes with it: the 404 that does not confirm a UI is
here, the `Host` check that stops a rebound name reaching the same socket, the
response headers, the Provider icon route, the reserved `__afui/` prefix — and
`__afui/end`, which for these credentials revokes the one it arrived on, since
there is no session waiting on an outcome to wake. What stays yours is the part
that is genuinely yours: which request deserves a credential, what your endpoint
for asking looks like, and what you do with the URL afterwards.

**The idle expiry is crash cleanup, not a lifetime a person sees.** A process
that revokes on its way out never reaches it; one that dies without revoking
leaves a credential that stops working on its own. Do not present it to anyone
as how long their UI lasts — the delivery decides that.

### Holding a credential open from the other side

A process that was handed one of these URLs renews it while a person is still
using it:

```rust,ignore
let lease = UiCredentialLease::new(idle_timeout);
tokio::select! {
    outcome = delivery.wait() => { /* the person finished */ }
    failure = lease.keep_alive(async || my_api.renew(&credential).await) => { /* it stopped */ }
}
```

`keep_alive` renews three times per idle window, so one lost renewal is not a
lapsed credential, and resolves only when a renewal fails. The call itself is
yours: the endpoint that renews a credential is your domain API, and AFUI
inventing a wire protocol for your service is not a trade worth making.
`is_ui_credential` answers whether a string is the shape AFUI issues, for a
caller reading one back out of a URL — that fact belongs here rather than as
"sixty-four hex digits" written down somewhere else.

## The floor your page stands on

Every session serves one AFUI-owned stylesheet at `BASE_STYLE_PATH`. Link it
before your own, from the template:

```jinja
<link rel="stylesheet" href="{{ afui.base_style_path }}">
<link rel="stylesheet" href="style.css">
```

In that order, because yours loads second and wins at equal specificity; most
selectors in the baseline are wrapped in `:where()` so overriding one is never
a specificity fight.

It carries only rules of these kinds: what AFUI's own runtime decides —
what a control looks like while a call is in flight, what `hidden` does — and
what is *wrong* rather than plain when a page forgets it: a focus ring, a
`[hidden]` that beats an author `display`, a page inset that clears the edges
of the phone a `link` session was opened on, `prefers-reduced-motion`. There
are no components: no button variants, no grid, no utility classes.

The stylesheet's only vocabulary is the connection state:
`afui.connection(el)` writes AFUI's own connection word to
`data-afui-connection`, and `reconnecting` and `closed` are dressed here
because *this page may be showing something that is already wrong* is AFUI's
fact and no page should have to answer it for itself. `afui.status(el).set(text,
state)` is the other direction — that word is yours, it lands on `data-state`,
and what "busy" looks like is not AFUI's to say.

Everything tunable is a custom property on `:root`, so a different palette is
a declaration in your own stylesheet rather than a fork:

| | |
|---|---|
| Surfaces | `--afui-page` `--afui-panel` `--afui-panel-strong` |
| Text | `--afui-ink` `--afui-muted` |
| Lines and focus | `--afui-line` `--afui-line-strong` `--afui-focus` |
| Color families | `--afui-X` `--afui-on-X` `--afui-X-bg` `--afui-X-ink` for `accent`, `info`, `warn`, `danger`, and `ok` |
| State overlays | `--afui-fill` `--afui-fill-strong` `--afui-accent-fill` `--afui-accent-fill-strong` |
| Type | `--afui-font-ui` `--afui-font-mono` `--afui-text-ROLE-size` `--afui-text-ROLE-weight` `--afui-text-ROLE-line-height` `--afui-text-scale` |
| Space and shape | `--afui-space-page` and the other `--afui-space-*`, `--afui-radius-*`, `--afui-border-width`, `--afui-focus-width`, `--afui-elevation-N-*` |
| Controls and layout | `--afui-control-SIZE-*`, `--afui-collection-*`, `--afui-form-*` |

The baseline supplies light and dark values. A CSS override changes the named
value with ordinary cascade rules. The non-color variables are the CSS
projection of the theme's presentation parameters; [themes](theme.md) lists
every one with its baseline. Use the Rust resolver to recompute related color
roles when a color identity changes.

Use `X` for solid fills, `on-X` for their foregrounds, `X-bg` for tinted
surfaces, and `X-ink` for text, icons, and borders on those surfaces.
The state overlays already include opacity. A shadow is composed from its
level's parts, with ink as its color:

```css
.raised {
  box-shadow: 0 var(--afui-elevation-1-y) var(--afui-elevation-1-blur)
    color-mix(in srgb, var(--afui-ink) var(--afui-elevation-1-opacity), transparent);
}
```

To generate the variables of a theme from the command line, extract the
result's CSS field and load that stylesheet after the baseline. See
[themes](theme.md) for the model, the parameters and the diagnostics.

```sh
afui theme css theme.json --output json | afdata value - /result/css
```

`--afui-space-page` is how far your content sits from the edge of the
viewport: each edge takes the larger of it and the area the hardware
actually leaves reachable. A page that is edge-to-edge instead — a sticky
bar, a full-bleed deck — says so with `body { padding: 0 }` and places its
own insets, because a sticky bar pushed down by a body inset leaves content
scrolling past above it.

The floor is a route rather than bytes you serve yourself, because an override
replaces your stylesheet in full, and a baseline concatenated
into that file would go with it. Answered by the session, the floor survives
the replacement — which is what lets an override be one template and no CSS at
all and still open as an AFUI page. `page_base_style_source()` is
there for a build that assembles a page outside a session, such as a preview.

## The routes a page serves

A page is at `/`, its stylesheet is a route rather than an inline block, and
the override's `assets/` tree is nested under a fixed name so a template can
refer to it relatively. Nothing about that shape varies between pages:

```rust,ignore
page_routes(page, stylesheet, &frontend).merge(my_domain_routes)
```

For a page rebuilt per request — a live panel, or one reread because the
workspace behind it can change while a person is looking at it — route `/`
yourself and merge `page_asset_routes(stylesheet, &frontend)` instead.

### Bytes your page serves itself

A preview, a generated code, an attachment. `UiBytesPolicy` is a media-type
allowlist and a size bound; you supply both, because only you know what your
page is for.

```rust,ignore
let policy = UiBytesPolicy::new(max_bytes, ["image/png", "image/jpeg"]);
policy.respond(media_type, bytes)                     // bytes you already have
policy.respond_with_file(&root, relative, media_type) // one file under a root
policy.read(&root, relative)                          // just the bounded read
```

Every refusal is a `404`, whatever the reason — too large, a type you never
listed, a symlink, a path that tried to leave the root. A page asking for
something it may not have learns only that it is not there.

`respond_with_file` opens the supplied root as a directory handle. `relative`
must contain only plain names; each component is opened without following a
symlink relative to the preceding handle, so swapping a path component cannot
redirect the walk. Type and length checks inspect the opened file, and the
bound is applied again to what was actually read. `read` is the same walk without the
response, for a page that serves one part of a container it read off disk.

There is no caching, no `Range`, and no upload here. A page's own bytes are
small and generated per session, and each of those is a second thing to get
right in a response a session hands to a browser under a bearer credential.

## What your page may load

A Provider page denies everything and then names a small set of exceptions.
Say which with switches rather than a string:

```rust,ignore
let policy = UiPagePolicy::new(UiPageScript::Nonce(nonce.clone()))
    .allow_images()
    .allow_form_submission()
    .into_security_policy();
```

The floor `UiPagePolicy::new` starts from is `default-src 'none'` plus a
stylesheet from this session's own origin — no base URI, no framing, no plugin,
no form target, and no network destination. Everything else is an addition you
name:

| Switch | Adds |
| --- | --- |
| `UiPageScript::None` | nothing; the page has no behaviour and cannot be given any |
| `UiPageScript::Nonce(nonce)` | exactly one script, carrying this session's nonce |
| `UiPageScript::SameOrigin` | script files served from this session's own origin |
| `allow_images()` | images from this session's own origin |
| `allow_fonts()` | fonts from this session's own origin |
| `allow_media()` | audio and video from this session's own origin |
| `allow_runtime()` | the same-origin AFUI runtime connection |
| `allow_form_submission()` | form posts back to this session |
| `allow_inline_styles()` | inline `style` attributes and `<style>` blocks |

Assembling rather than formatting is the point. A hand-written policy is a
`format!` over every directive, where a typo produces a policy that is merely
*different* rather than invalid, and where the `HeaderValue::from_str` at the
end has a failure arm that is very tempting to answer by quietly serving some
other policy. That is the one outcome a security header must never have. Here
every part is fixed ASCII or a hex nonce, so there is no parse step and nothing
to fall back from.

Attaching a `UiSessionRuntime` to a page built without `allow_runtime()` is
refused when the session is mounted. It has to be caught there: the browser
refuses that connection, not AFUI, so nothing on this side would otherwise hear
about it and the page would simply sit there connected to nothing.

`UiSecurityPolicy::with_content_security_policy` remains the escape hatch for a
page these switches do not cover. Taking it has costs. The string is
yours, so a mistake in it is your error and must be reported as one — never
answered by falling back to a different policy, which turns a broken security
header into a page that looks like it worked. And AFUI can no longer tell
whether your page may reach its own session, so the runtime check above stops
applying to it.

## What your page runtime is written in

Every page that talks to a live session has the same work to do: deriving the
session root, reconnecting live state, keeping call identity straight,
releasing temporary byte bodies, and small pieces of care that are only
interesting when they are missing.

`page_kernel_source()` is that, as source to concatenate ahead of your own
runtime inside one function scope:

```rust,ignore
format!(
    "<script nonce=\"{}\">(function(){{\n{}\n{}\n}})();</script>",
    nonce.as_str(),
    page_kernel_source(),
    MY_RUNTIME,
)
```

It defines one lexical `afui` binding and writes nothing to `window`. That
scope also hides `afui` from an embedding host: a page that wants host theming
(`afui.setTheme`, see [Stable host theme tokens](#stable-host-theme-tokens))
loads the kernel as its own top-level `<script>`, as AFUI's built-in pages do.

The data the kernel hands a page (a failure, the context of a request, a bytes
reference) has the snake_case field names it has everywhere else in AFUI, such
as `retry_after_ms` and `request_id`. The kernel's functions, and the options
and handlers a page passes to them, are JavaScript and named as JavaScript names
them.

A live page is built out of these:

| Primitive | What it is |
| --- | --- |
| `afui.sessionRoot`, `afui.url` | a Provider-owned static or navigation URL kept under this session's credential |
| `afui.connect({onValue, onMessage, onRestart, onRequest, onConnectionState, onReady, onFocus, onRejected, content, caller, implements})` | the complete typed session runtime (`content` goes to the Provider; `caller` and `implements` are typed hello fields; `onConnectionState` receives `{state, error}`; `onRejected` receives the error of a frame the runtime refused while the connection goes on); `request` sends actions and receives progress/result/error, `setValue` and `sendMessage` send the rest |
| `runtime.bytesUrl`, `runtime.read`, `runtime.readRange`, `runtime.release` | AFUI-managed byte bodies without a Provider download protocol |
| `runtime.offerBytes(source, {mediaType, revokeOnRelease})` | offer a `Blob`, `File` or `Uint8Array` for the Provider to read; returns `{ref, revoke()}`, and `revokeOnRelease` withdraws the offer when the Provider releases it (see [Bytes](#bytes)) |
| `runtime.openExternal(url, {signal})` | a URL opened *outside* the page — through a host that answers `open_external` (AFUI itself, with the system browser, for the local window), else a new tab of the page's own browser — instead of navigating the surface (see below) |
| `runtime.requestHost(name, body, {signal})`, `runtime.hostMethods()` | a request to a host by method name, with the lifecycle of every request; the methods a host request from this page may name now |
| `runtime.watch(key, handler)` | register interest in a key and receive its watched values (published with `UiAudience::Watching(key)`; shared values of the same key go to `onValue` instead); returns a function that withdraws this registration. The kernel merges every registration on the page into the one set sent to the runtime |
| `runtime.setValue(key, value)` | send a droppable value; coalesced locally, including JSON `null` |
| `runtime.clearValue(key)` | remove a key |
| `runtime.rows({fetch})` | a long sequence of which only a window is shown, kept in step with the provider (see below) |
| `afui.list({...})` | equal-height rows of which only the visible ones exist (see below) |
| `afui.status(element)` | an aria-live region written as text, with `data-state` for the stylesheet |
| `afui.inFlight(elements)` | controls disabled while a call is pending: `begin()` sets `disabled` and `aria-disabled`, `end()` restores their original values. For a non-native control your handler must still reject activation while pending; ARIA alone does not suppress events |
| `afui.decide(client, binding)` | a decide page's controls, bound to the request channel from the `UiDecisions::binding()` the Provider declared: exact match, one answer, every control disabled on a press, `data-afui-decision-pending` on `<body>`, the Provider's pending words; resolves to `{declared, result}` once the Provider accepts an answer — see [decision controls](#decision-controls-declaration-is-theirs-binding-is-yours) |
| `afui.connection(element, words)` | the runtime's own connection state, marked for the baseline and worded by you |
| `afui.guardUnload(isDirty)` | warn before leaving, asked at the moment of leaving |
| `afui.place({at, show, hide, onFrame})` | a second screen inside one page: one history entry per place, `popstate` in both directions, Escape, and focus returned to whatever opened it |
| `afui.frame({onHead})` | what the window frame around your page should say about it — `title`, `status` — and whether it draws a head at all, so a framed page stops drawing a second one |

`runtime.openExternal` acknowledges handoff of an opening request. A remote
browser's `window.open` with `noopener,noreferrer` returns no window handle even
when it succeeds, so a null return is not evidence of popup blocking. AFUI keeps
those isolation flags; remote handoff cannot confirm that a tab is visible. A
framed session's sandbox allows popups and lets them escape it, so the tab
opens as an ordinary page of the person's browser rather than failing inside
the frame.
See the [HTML window-open steps](https://html.spec.whatwg.org/multipage/nav-history-apis.html#window-open-steps).

These fit narrower shapes. Reach for one only when your page has that shape;
each has a more common alternative that is usually the better fit.

| Primitive | What it is | When it applies |
| --- | --- | --- |
| `afui.autosave({save, baseHash})` | debounce, one save on the wire at a time, base-hash writeback, and a 409 reported as a conflict rather than an error. A value typed while a save is in flight waits — only the newest waiting value is kept — and goes out against the hash that save's reply returned, so the server never sees a second save made against a hash it has already moved past. On a 409 the waiting value is dropped and `onConflict` decides what happens to it. `pending()` is true while anything is unsaved: debounced, on the wire, or queued | a field that saves as somebody types. An explicit save control needs none of it |
| `afui.whileVisible(run, ms)` | poll only while somebody is looking, and refresh at once on return; `stop()` is final, and a later tab switch does not undo it | a page that has to poll something AFUI does not carry. A page whose Provider can publish retained state should receive that instead |
| `afui.end()` | end this session from inside its own page — the browser side of `SESSION_END_PATH`, so whoever created it sees the same `Closed` as a shut window | a page with its own "done" control. Otherwise the window, the host and `afui session close` are the ways out |

### `runtime.rows`: a window onto a long sequence

Every page showing a long, changing sequence does the same work: register the
key first and fetch second, remember the revision, refetch only the visible
range when it changes, send the hashes of the rows already held, abandon a
request whose range has been scrolled past, and bound how many rows stay in
memory. `rows` does that, and nothing about the wire: you give it a `fetch`
that turns your contract's action and reply into one shape.

```js
const store = runtime.rows({
  // knownHashes[i] is the hash of the row held at first + i, or 0.
  fetch(key, first, count, knownHashes, {signal}) {
    // resolve to {revision, count, rows: [{index, hash, value?}], next?}
    // A row without `value` means its hash did not change.
  },
  chunk: 200,  // most rows requested at once
  keep: 2000,  // most rows held per sequence
});
const seq = store.open('lines', {
  watch: true,                 // register the key as a topic (the default)
  onChange(info) {},           // rows or count changed; info.reset: everything was discarded
  onTopic(payload) {},         // optional; the topic payload, unchanged
});
seq.need([[first, count]]);    // what is shown now; replaces the previous declaration
seq.get(index);                // the row's value, or undefined
seq.count; seq.revision;       // null until the first reply
seq.close();
```

`open` registers the watch before anything is fetched; only `need` fetches.
The topic is the watched value of the key, published with
`UiAudience::Watching(key)`; a shared value of the same key is not the topic. A
reply that ends early (a byte budget) says where to continue with `next`, and
the next request starts there. A reply with a different `revision` discards the
held rows and reports `reset`. A failed fetch is tried again after a second,
and a closed sequence is not. The cache is a bounded copy of remote rows; it is
not application state.

A complete small example: a list of 100000 lines the provider serves by range.

```js
const runtime = afui.connect({});
const store = runtime.rows({
  async fetch(key, first, count, knownHashes, {signal}) {
    const reply = await runtime.request({type: 'lines', key, first, count, knownHashes}, {signal});
    return {revision: reply.revision, count: reply.count, rows: reply.rows, next: reply.next};
  },
});
const lines = store.open('log-1', {onChange: () => view.refresh()});
const view = afui.list({
  viewport, content, rowHeight: 20,
  create: () => document.createElement('div'),
  render(element, index) { element.textContent = lines.get(index) ?? ''; },
  onRange: (first, count) => lines.need([[first, count]]),
});
lines.need([[0, 50]]);
// once the first reply gives lines.count:
view.setCount(lines.count);
```

### `afui.list`: only the rows that can be seen

`afui.list({viewport, content, rowHeight, create, render, onRange})` windows a
large number of equal-height rows. You create the scrolling `viewport` and its
one child `content`; the kernel sets `content`'s height and each row's
position, height and `position: absolute`, and leaves everything else to your
stylesheet. Rows are `create()`d on demand and reused as the page scrolls;
`render(element, index)` should write only `textContent` and attributes.
`onRange(first, count)` reports the visible rows plus a screen above and below,
after a short pause, whenever they change.

`setCount(count, anchor)` sets the number of rows; passing
`anchor = {from, to}` after rows were inserted above the view moves the scroll
position by the inserted height so what the person is reading does not jump.
`refresh()`, `scrollTo(index)`, `first()` and `destroy()` do what they say.
A browser limits one element's height: past 15,000,000px the count is cut to fit
and `list.clamped` is true; there is no coordinate scaling. Keyboard handling is
yours — call `scrollTo` from your own selection logic.

The kernel does not know trees, tables, files or terminals. A page whose data
is a tree turns its own structure into row numbers.

There is deliberately no `location.hash` helper. Hash state differs from page
to page — repeated keys or not, which entry to evict — and a primitive that has
to be worked around is worse than none: the next person tries it first and
then writes theirs anyway.

`afui.connection` is the one primitive with a vocabulary of its own, so it is
worth a paragraph. The runtime's connection state is `connecting`, `live`,
`reconnecting` or `closed`. Only three of those are ever handed to
`onConnectionState`: `connecting` is where every page starts, so there is
nothing to announce — `afui.connection` paints it when you call it, and
`runtime.state` reports it. A handler with an `else if (state ===
'connecting')` arm has an arm that never runs. The word lands on `data-afui-connection`, which
[the baseline stylesheet](#the-floor-your-page-stands-on) dresses; the wording stays yours, and a line that
also carries your own messages passes no wording at all and keeps its text.

`onConnectionState({state, error})` gets `error` with `closed`, and only then: why the
runtime will not reconnect, in the one shape every failure has (`code`, `message`, `hint`,
`retryable`, `class`, `details`, `retry_after_ms`). A native client's
`ConnectionState::Closed(UiFailure)` carries the same error; its states are
`Connecting`, `Live`, `Reconnecting` and `Closed`.

The runtime says why it ends a connection in one `closed` frame, whose codes the
[session protocol](../spec/afui-session-v2/session.md#keepalive-and-closing) lists.
Two of them a page meets most: `ui_session_ended`, the session is over, and
`ui_participant_replaced`, this participant identity connected again elsewhere, such as the
same page opened in another tab, where reconnecting would only take it back. A page
that called `runtime.close()` (a native client, `close()`) is closed with
`ui_runtime_closed`. With `ui_protocol_unsupported`, `error.details` says which
protocol each side speaks, so the side that is out of date can be told. A runtime
of another session protocol cannot say so in this protocol's frames: when its first
frame is neither a welcome nor a close, or cannot be decoded, the connection closes
with `ui_protocol_unrecognized` instead of reconnecting for ever. When the
session declined the connection after reading its hello (`ui_panel_undeclared`, `ui_contract_unsupported` or `ui_implements_required`, see [Versions and what a renderer implements](#versions-and-what-a-renderer-implements)),
`error.details` says what it required and what is lacking. A refused connection gets
that frame and nothing else; `onRejected` is only for a single frame or request the
runtime refused while the connection goes on. A `ui_keepalive_timeout` close is not
final, so it is never handed over: the runtime connects again.

A request still in flight when the runtime closes fails with the same error; a local
close uses its own wording.

`afui.connection(element, words)` returns a function that takes the same
`{state, error}` object `onConnectionState` is given, and nothing else, so it
can be passed as `onConnectionState` itself.

The same object is dispatched on `window` as the event
`afui:connection-state`, whose `detail` is `{state}`, or `{state, error}` when
closed. It is for script in the same window that cannot reach the value
`afui.connect` returned, or its callbacks: a script a host injects into the
page is one.

**This is not a framework and will not become one.** There is no template here,
no DOM diff and no store for page state; every text write is `textContent` and every
element comes from you. A primitive that needed a third-party library would not
be collected — it would be declined.

The boundary is unchanged: a frontend still cannot supply JavaScript. This
source reaches a browser only because you spliced it into your own trusted
runtime. `socketUrl`, generic request wrappers, raw channels, and SSE helpers
are intentionally not exposed: they would recreate a second UI protocol beside
`afui.connect()`.

### A second screen inside your page is a place

The moment your page opens one record over its list, it has made a second
screen — and at the width these sessions are opened at most often, that record
covers the list completely. A person can then ask to leave it with the
system's own back gesture, the key that closes things, a control you drew, or
the navigation control of a window frame your page may be running inside. They
have to be one gesture with one result. A page that pushes no
history entry loses the first outright: back leaves the whole page from under
the record, which on a phone is the gesture people reach for first. A page that
pushes one per disclosure loses it the other way, and leaving takes a dozen
taps.

`afui.place` is that one entry and every one of those ways in and out of it. It renders
nothing: `show` and `hide` are yours, because whether a place is a pane beside
the list or a screen over it is a question about your width and your content.
Enter it after the place is on screen and *before* you write it into the
address — what is pushed is a duplicate of where the person already was, so the
entry below keeps your page as they left it and your own `replaceState` writes
the place into the new one.

`at` and `show` are a pair rather than one "you left" callback because a place
is somewhere a person can arrive: going forward again, or opening an address
that already names it. `at` is asked what the current address names; whatever
it returns is handed to `show`, and arriving that way pushes nothing.

Read what `at` returns off what your page has already been given, not off the
address as a name to fetch. An address is a person's to edit, and a place
restored by handing a raw identifier to a typed call is a page asking for
something nobody listed.

### Do not draw a second head inside a frame

A live page tends to draw a header: the program's name, what the session is
on, and a word about how it is going. A framed session then shows it
twice — once in the frame's own head, which already has the first two from the
listener, and once again underneath in the page. On the width these sessions
are opened at, the second one is a row of the screen spent on nothing.

`afui.frame` is the ask. `onHead(true)` means there is a head out there; a page
that hears it hides its own and sends up what a frame cannot know:

- `frame.title(text)` — where the page is now. `null` says nothing and leaves
  the frame showing whatever the session itself is on. A place is the usual
  reason it changes: set it as you enter and clear it as you leave.
- `frame.status(text, state)` — one short line about what is being shown. The
  optional `state` is one of AFUI's own connection words, and a frame that
  knows the vocabulary dresses the line exactly as your baseline would.

Identity is never sent. Whose program this is and what the session is on are the
listener's word, and a page repeating either into a head it does not own would
be a page naming itself in somebody else's chrome. That is also what makes the
rest safe to hand over: a card cannot be made to introduce itself as something
else.

`afui.place` uses the same channel for the one navigational fact — that your
page is somewhere with a way back — and a frame with navigation to offer draws
the control the person's window already keeps in that corner, reaching you as
`onFrame({navigation: true})`.

Keep drawing your own head and your own way back. Your page is delivered in its
own window and as a direct link as often as it is framed, and in those there is
no head but yours. What these callbacks are for is dropping the *second* one,
not having none.

Nothing else crosses. The frame cannot read your page and does not consume what
it is showing; it takes a boolean and two lines of text, and the only thing it
ever sends back is a request to leave the place you said you were in. Both lines
are flattened and capped before they are shown, so they are words and never a
lever on the frame's own layout.

## Decision controls: declaration is theirs, binding is yours

If your page returns an answer that moves money, runs a statement, or otherwise
cannot be taken back, a replaced template controls the markup — and therefore
controls which button is *labelled* "approve". Do not solve that by restricting
what a template may replace. Solve it by keeping the decision out of the
template:

- The **template declares what a control is for** — a semantic attribute you
  define, for example `data-yourprovider-decision="approve"`.
- **You decide what it does.** The map from that declaration to the request it
  sends is yours, declared server-side with `UiDecisions` and bound by AFUI's
  page kernel inside your own runtime, injected under a per-session
  `UiCspNonce` with `script-src 'nonce-…'` in the policy. A frontend cannot
  supply that script, cannot hide it in a template, and could not run it if it
  did — it does not know the nonce.

These rules make that hold up:

- **Match the declaration exactly, not by prefix.** `approve-all` starting with
  `approve` is how a page passes a completeness check and then opens with a
  control bound to nothing.
- **An unrecognised declaration binds to nothing** — it does not fall back to
  something plausible.
- **A page that declares no decision control refuses to open.** Erroring is
  correct; a window whose buttons do nothing is worse than no window.
- **Absence is refusal.** Make the closed window, the lapsed credential and the
  refuse button all mean *no*, in a match with no wildcard arm — so that adding
  an outcome later cannot compile until someone decides what it means.

What remains is that a trusted template can mislabel a control it declared. That
is the accepted model: the person enabled that exact fingerprint, and any later
byte revokes it. Encryption of intent is not on offer; what is on offer is that
the *binding* is never up for grabs.

### You do not write those rules again

Declare the controls with `UiDecisions`; the page kernel binds them. You own
the script tag, because only you know this session's nonce, and the session's
runtime, because the answer travels on it.

```rust,ignore
let decisions = UiDecisions::new("data-myprovider-decision")?
    .with_status_attribute("data-myprovider-decision-status")?
    .with_decision("approve", &Answer::Approve)?
    .with_pending_text("approve", "Approving…")?
    .with_decision("refuse", &Answer::Refuse)?
    .with_pending_text("refuse", "Refusing…")?;

let page = UiPage::builder(&frontend)
    .entry("templates/page.html.j2")
    .fallback(BUILTIN_PAGE)
    // The same list, read back as the page's contract.
    .requires_attribute_values(decisions.attribute(), decisions.declarations())
    .runtime_marker("<!-- myprovider:trusted-runtime -->")
    .runtime(Some(format!(
        "<script nonce=\"{}\">(function(){{\n{}\nafui.decide(afui.connect({{}}), {});\n}})();</script>",
        nonce.as_str(),
        page_kernel_source(),
        decisions.binding(),
    )))
    .render(&document)?;

// The page's policy allows the runtime: `UiPagePolicy::new(UiPageScript::Nonce(nonce)).allow_runtime()`.
let (session, runtime) = UiSession::<Answer>::new("myprovider", "confirm")?.with_runtime()?;
let completion = session.completion();
// …deliver it, then answer the one request a pressed control sends:
while let Some(UiIncoming::Request(request)) = runtime.recv().await? {
    match decisions.decision(&request) {
        Ok(_) => {
            let answer: Answer = match request.payload() {
                Ok(answer) => answer,
                Err(failure) => {
                    request.fail(failure)?;
                    continue;
                }
            };
            // Hold the outcome until the press has heard it was accepted.
            let Some(reservation) = completion.reserve(answer) else {
                request.fail(UiFailure::new("already_decided", "This was already decided."))?;
                break;
            };
            request.finish_before_session_end(&json!({})).await?;
            drop(reservation);
            break;
        }
        Err(refusal) => request.fail(refusal)?,
    }
}
```

`afui.decide(client, binding)` binds every `[attribute="<declared>"]` control
it finds: exactly the declared values, and nothing else. A press disables every
control, writes `data-afui-decision-pending` on `<body>` and your pending words
into the status element, and sends the declaration's payload as a request. A
request you refuse is not an answer — the controls come back with your
refusal's message — and once you accept one, nothing else is sent. On your side
`decision` accepts only a payload you declared, so a request carrying anything
else decides nothing; the payload is your own value, so it reads back as the
session's typed outcome.

Reserve the outcome before you answer the press, and drop the reservation once
the answer is out. `complete` settles the session at once, so the session can
end before the press hears that it was accepted, and the person is told the
session ended although their answer decided it. While a reservation lives no
window close or expiry can win, and `finish_before_session_end` waits only a
bounded time for the page, so an absent page cannot hold the session open.
`reserve` returns `None` when another ending got there first: refuse the press
then, because it decided nothing.

The declaration vocabulary, the payloads, and every word a person reads are
yours. AFUI carries no default text and never will: "Approving…" and "Sending
payment…" are the same moment in two domains, and a library that guessed
between them would be writing your product copy.

`requires_attribute_values` with the declared list is the reason the binding
and the page cannot drift: add a decision to one and the other stops rendering
until it catches up. `requires_attributes(names)` covers a contract whose
vocabulary is the attribute names themselves. Both match the same way
`requires_elements` does: the whole value, and only on an element a browser
would actually render, so a declaration surviving in a comment or inside
`<template>` does not count as a control anyone can press.

At least one carrier per value, not exactly one — the kernel binds every
control it finds, so an approve button at the top of a long page and another at
the bottom is a page that works.

### Partials the Provider has never heard of

A frontend that restructures a page needs partials of its own, and every
template has to be registered before an `{% include %}` resolves:

```rust,ignore
UiPage::builder(&frontend)
    .entry("templates/page.html.j2")
    .fallback(BUILTIN_PAGE)
    .template("templates/layout.html.j2", BUILTIN_LAYOUT)
    // Everything else the frontend put under `templates/`.
    .override_templates_under("templates", ".j2")?
```

Templates already named keep their own fallbacks; the rest are registered
override-only, so a partial that disappears between discovery and render fails
the page rather than silently resolving to a built-in of the same name.

### What is shown must be what happens

If the answer commits to something resolved earlier — a payment plan, a quoted
fee, a statement — carry that identity in your own code from the thing you
stored, never from anything the page could influence. The template renders the
plan; it does not get to say which plan.

## A link inside a window opens outside it

A `window` is a bare web view: no address bar, no tabs, nothing to navigate
away to. That is what makes it a window rather than a browser, and it is also
why a page must never let a link navigate *inside* it. A person who followed
one would be on a site whose address they cannot see, in a surface that has
just lost the session it existed for — and the content that put the link
there was usually not the Provider's own. A page that shows remote content
therefore renders links as text with a visible destination, and when a person
asks for the page itself, calls `runtime.openExternal(url)`.

Opening a link is the host method `open_external`, so who opens it is whoever
owns the surface's place on screen. For the local window AFUI opened, AFUI is
that host: the runtime answers `open_external` itself and opens the URL in the
system default browser, where the address bar and the browser's own
protections apply. An application hosting the session answers it when it
declares the method in its hello. In remote access — the person's own browser,
reached through `afui host serve` or a `link` — no host offers it to the page,
so the page opens a new tab right there; the runtime never opens anything on
the machine it runs on for someone who is not sitting at it, and answers such a
request from remote access with `ui_request_unsupported`. The page reads which
case it is from the methods the runtime announces (`runtime.hostMethods()`).

A surface is remote unless it proves it is local. Arriving without AFUI's
proxy proves nothing: your own listener behind a `UiMount`, a tunnel, or a
mapped container port reaches the runtime straight from another machine. So
when AFUI opens its own window — through `UiDeliveryPlan`, `open_window`, or
`afui host open` — it puts a per-session key in the URL's fragment, which
never reaches a server or a log, and the page kernel hands it back in the
runtime hello. Only that key makes a surface local, and a connection through
AFUI's proxy, which marks every request it forwards, is remote even with it.
A window you launch yourself with `UiWindow::launch` on a bare access URL has
no key, so its links open as remote access would.

The host, not the page, decides what is eligible: a plain `http` or `https`
URL of readable length, nothing else. `javascript:`, `data:`, `file:` and
`mailto:` are refused as `ui_open_external_url_invalid` before any opener
runs, and the URL is handed to the platform opener as one argument, never
through a shell. It is a request like any other: delivered once across a
reconnect, withdrawn with the `signal`, and ended with `ui_request_interrupted`
rather than sent again when the host started over, so a link a person clicked
once never opens twice. The promise resolves to `{opened, via}` or rejects with
a `code`.

## If your UI reads browser storage

`afui host serve` either puts every session on a path of its own origin or
gives each session an origin of its own, and only the second lets a framed UI
touch `localStorage`.

By default every session is a path on the listener's own origin and the frames
are sandboxed without `allow-same-origin`. That gives each one an opaque origin,
which is what keeps them from reading each other — and what leaves them with no
browser storage at all. A third-party client that reaches for storage unguarded
refuses to load there.

`afui host serve --session-origin-host <HOST>` gives every session an origin
of its own, `s-<credential>.<HOST>`. Isolation is then the browser's own origin
boundary, the frame is same-origin with itself, and storage works. It asks
something of whoever runs the listener rather than of you: `*.<HOST>` has to
resolve to that machine, and behind TLS the certificate has to cover it.
(`localhost` needs neither — browsers resolve `*.localhost` themselves.)

So: your UI is not required to avoid browser storage, but a UI that depends on
it is one that only works when the person serving it arranged that. Say so in
your own documentation, and remember the deliveries that never had the problem —
its own window and `afui host open`. A direct `link` redirects to a path-isolated mount, so it has no storage either.

## Your page must rebuild itself from its own URL

A host may embed a session in a frame or WebView. Reopening a lapsed view
replaces its credential and renderer instance. Any UI-local state disappears;
the runtime restores the provider's retained state but cannot infer that an
expanded disclosure or half-filled local form is domain state. Persist anything
that must survive through an explicit typed action.

The host does not consume provider DOM state. It must preserve origin and
storage isolation rather than reaching into other surfaces to copy their
contents. If view state must survive, make it provider-owned state with the
same typed validation as any other write.

So the requirement is on you: **your page has to be able to reconstruct what
it is showing from its own URL alone**, the same way a browser tab already
has to survive a reload. AFUI's own contract is that the address does not change
underneath a session that is still being watched: a session's mount stays the
same while its view is live or merely warning. Endings that come from outside
your code are the ones listed in
[Ending a session from outside it](#ending-a-session-from-outside-it). The one moment your page has to answer for is being loaded
fresh at a new address after its own view lapsed and someone asked for it
back.

## One page, handed over, waited on

Everything above composes, and for a page that is handed over and waited on the
composition is always the same sequence. `UiSurface` is that sequence:

```rust,ignore
let active = UiSurface::<Decision>::new("myprovider", "confirm")?
    .with_subject(subject)
    .with_app_icon(app_icon)
    .with_page_policy(policy)
    .on("approve", |_fields| Decision::Approve)
    .on("refuse", |_fields| Decision::Refuse)
    .with_answer_page(|decision, recorded| decided_page(decision, recorded))
    .merge(my_domain_routes)
    .start(plan, page, stylesheet, &frontend)
    .await?;

let facts = active.facts();
let outcome = active.wait().await?;
```

A submission arrives as `BTreeMap<String, String>` and is parsed by a function
you wrote. **AFUI does not learn what a field means, and this layer will never
gain validation, field types, conditional display, layout, or grouping.**
Anyone who needs those needs a Router, which they have always had. `with_answer_page`
is called with what was answered and whether that answer was the one that
counted — `false` for a click that arrived after the decision, which is the
only honest thing to show the person who made it.

This is deliberately the last layer, not the first. Everything it does is
reachable directly, and a page that does not fit this shape should use the
pieces rather than bend to it.

## Reserved names

In any namespace shared with a Provider page, names starting with `afui` belong
to AFUI and everything else belongs to the Provider. AFUI never takes a name
outside that prefix, and a Provider never needs to avoid anything else.

| Namespace | Reserved |
| --- | --- |
| Routes | the `__afui/` prefix |
| Fragment | `afui-window=`, one-shot and erased on load; the fragment is otherwise entirely the page's |
| Query | `afui_launch_id` |
| Tab storage | keys starting `afui-` (window key, viewer identity) |
| Attributes | `data-afui-connection`; `data-state` is the Provider's own |
| `window` events | `afui:connection-state` (see [`afui.connection`](#what-your-page-runtime-is-written-in)) |
| CSS | custom properties `--afui-*` |
| Proxy header | `afui-remote-view` |
| Template | the single global `afui` (the page's data is `afui.document`), and the MiniJinja built-ins `safe` and `tojson`, which the engine's safety boundary removes and which cannot be registered |
| Shared and watched value keys | nothing |

### AFUI's own routes, from inside your page

Every session reserves the whole `__afui/` prefix under its own credential.
AFUI uses it for the resolved application icon, the base stylesheet, ending,
snapshots, the typed runtime, and offered bytes. Provider routers must not claim anything below that prefix.

A `UiPage` render carries the paths a template may render directly as a
reserved `afui` global:

```jinja
<link rel="icon" href="{{ afui.app_icon_path }}" type="image/svg+xml">
```

`app_icon_path`, `base_style_path` and `end_path` are relative to the session
root, which makes them resolve under the session's own credential in every
delivery. `afui` is
reserved: an extension that registered that name is refused, because a replaceable layer may not redirect AFUI-owned behavior.
From Rust they are `APP_ICON_PATH`, `BASE_STYLE_PATH` and `SESSION_END_PATH`,
available without the `web` feature.

The runtime and bytes paths are deliberately absent from the template global.
Trusted JavaScript uses `afui.connect()` and its bytes methods; Provider code
uses `UiBytesRef`. Neither side names transport paths or builds their URLs.

## Your surface will live in someone else's pane

A surface does one job. Publish a list, a selected item's details, or an editor
as separate surfaces when each can be useful in its own pane. The host owns
splits, tabs, navigation between panes, and layout persistence. Do not draw a
second window manager inside your page.

Focus identifies what is selected; it does not carry the selected item's data.
Fetch that data in the provider. Publish complete state so a native renderer can
present the same surface without scraping the page. A one-shot decision surface
still ends after submission and returns its result to its caller; a list can
remain open for repeated actions.

### Stable host theme tokens

An embedding host injects its theme by evaluating `afui.setTheme(tokens)` in
the surface's own page after the kernel loads. The object maps CSS custom
property names to string values: the CSS projection of the host's resolved
theme, `ResolvedTheme::css_tokens()`. Each call replaces the whole host theme:
a known name the call does not carry is removed from the root element, so the
page falls back to its baseline for it, and switching from a full theme to an
empty one leaves nothing behind. The kernel validates every name and value
before it changes anything: the argument must be an object of strings whose
names match `--afui-[a-z0-9-]+`. A well-formed name the kernel does not know
is from a newer theme and is ignored. Inline custom properties take
precedence over both light and dark floor defaults. The host draws its native
renderers from the same resolved theme.

Rust hosts resolve a theme with `theme::resolve_theme` for the active scheme,
after stacking any themes with `theme::overlay`. Check the returned
diagnostics; they never stop resolution. Call `theme::derive_color_family`
for a color supplied by application data.

The allowed names are the variables listed in
[The floor your page stands on](#the-floor-your-page-stands-on).

The runtime exposes `afui.themeVersion` as `4`. A page without the AFUI
runtime can declare the same contract on its root element with
`data-afui-theme="4"`.

Pages reference these names with `var(...)`; they need no host-specific CSS.
Token values are trusted host presentation settings, never provider actions or
focus data. This API does not accept selectors, stylesheets, or layout hints.

### Surface declarations and focus delivery

Attach a `UiSurfaceDeclaration` with `UiSession::with_declaration` before
mounting a typed surface. It carries the provider's type name and version,
state/action/reply schema references, a `cardinality`, and the panels a host
may mount:

```json
{
  "contract": "inspector.inventory",
  "requires": {"version": "1.0"},
  "cardinality": "multiple",
  "schemas": {"state": "schemas/state.json"},
  "default_panel": "inventory",
  "panels": [
    {"id": "inventory", "title": "Inventory",
     "reads_focus": ["inspector:item"], "requests_focus": ["inspector:item"]},
    {"id": "detail", "title": "Detail", "reads_focus": ["inspector:item"]}
  ]
}
```

- A panel is one independently mountable view of the same session. Its `id`
  is ASCII letters, digits, `-` and `_`, unique within the declaration;
  `default_panel` must name one of them. A host opens a panel by adding
  `?panel=<id>` to the session URL; page code reads it as `afui.panel()`.
- Each panel declares the focus keys it reads and the keys it may request.
  Focus keys have the form `provider:key`.
- `cardinality` tells the host how to address instances of the type:
  `multiple` (the default when absent) addresses each session by its own
  surface ID; `singleton` means one live session per type in a host context,
  addressed by type and panel. AFUI publishes it; enforcing it is the host's job.

AFUI validates bounded references and names; it does not fetch or interpret
schemas. The declaration is published in the registry and in `afui host list`;
the welcome of every connection carries the same session identity, declaration and
ownership context. Page clients can observe that handshake through
`afui.connect({onReady(metadata) { ... }})`.

Host focus uses a separate runtime frame:

```json
{"kind":"focus","focus":{"values":{"inspector:item":"item-42"}}}
```

Each push replaces the entire selection map for that surface, so omitted keys
are cleared. The host sends only keys some panel declares in `reads_focus`.
AFUI rejects pushes with any other key, retains the newest map, and restores it
on reconnect.
Providers observe it through `runtime.subscribe_focus()`; pages receive
`onFocus(values)` from `afui.connect()`. Focus is independent of state and
ordered events: no revision or event sequence establishes an ordering between
them. The host owns the tab's full selection map and inter-surface routing.

### Delivering to a native host

Use `provider::Provider` with default features disabled. Return the surface
declaration and the exposed operation catalog in `document()`. In `handle`,
take the participant identity from the host, send a snapshot on attachment,
and address answers by participant and request id. Keep edits separate for
each participant. Release byte grants with `Offers::release` and remove them
on detach with `Offers::detach`. A viewer detaching leaves the provider live.

An in-process host calls `provider::dispatch` with an event sink. A Unix
launcher supplies a private directory, context and single-use `provider_host`
in the launch file. Reserve a live claim and admit its document with
`provider::accept`. In the child, read `UiLaunchFile::from_env()`, call
`provider::unix::connect` and pass the admitted stream to
`provider::unix::serve`. Only an absent offer permits standalone delivery.
Report rejection, expiry or disconnect to the caller. Never open a browser
or start a listener as recovery. The stream carries length-prefixed records
with bounded reads. Return promptly from handlers that start pending I/O
so the same stream can deliver cancellation.

### Native runtime consumers

Enable `web` to consume a standalone Web session.
`runtime_client::UiRuntimeClient::connect(access_url, client_id, role)` starts
one reconnecting task on the caller's Tokio runtime. `role` is the role its hello
takes: `UiParticipantRole::viewer()` for a viewer of the default panel,
`UiParticipantRole::Viewer { panel, locale, implements }` for a named one, and
`UiParticipantRole::Host(UiHostOffer)` for a host, the offer naming the host methods
it answers and its focus dispositions
(`UiHostOffer::default().with_focus(Default::default())`; `UiParticipantRole::host()` answers
none). Give each client lifetime a unique identity; clones share that identity
and one wire. `access_url` may be the address a window or a link was given as it
stands: the client resolves the runtime as the page kernel does, from the path
taken as the session's directory, and leaves the query and fragment behind; they
belong to one navigation of a page (a panel, a launch id, the window key) and are
never sent. The panel a native client draws is the one its `role` names.

- `subscribe_values()` (shared values), `subscribe_watched_values()` (watched
  values, for the keys this client watches) and `subscribe_focus()` retain only
  the latest value per key.
- `watch_key(key)` registers interest in a key and returns a `WatchHandle`;
  dropping the handle withdraws that registration. Registrations of one key
  add up, so a host showing several folders of a tree, or several panels, never
  has one part cancel another's. The client sends its watch set again after a
  reconnect; a key whose last registration is dropped also leaves the watched
  value table.
- `set_value(key, payload)` sets a droppable participant value and `clear_value(key)`
  clears it, the page's `runtime.setValue` with the same rules. Both return at
  once and are checked where they are called: an empty key fails with
  `ui_value_key_invalid`, and a payload over the per-value limit or a new key
  beyond the per-participant count with `ui_limit_exceeded` (updating a key that
  holds a value takes no new slot; clearing one that holds none does nothing).
  The limits are the baseline until the session's own arrive with the first
  connection. After the client closed, both fail with `ui_runtime_closed`.
  Writes are coalesced for the session's local coalescing
  interval: the Provider receives the latest value of each key once per
  interval, and every value again after a reconnect.
- `rows::RowsStore` is the page kernel's `runtime.rows` for native hosts, with
  the same flow and the same rules: `RowsStore::new(&client, fetch, options)`,
  then `open(key, watch)` registers the key before anything is fetched and
  `Sequence::need(ranges)` is what fetches. `fetch` turns your contract into a
  `RowsPage` (`revision`, `count`, rows with `value: None` for an unchanged
  hash, and `next`). `Sequence` exposes `count()`, `revision()`, `get(index)`,
  `topic()` and `changes()`, and dropping it cancels its request and withdraws
  its watch. There is no list here: a native host draws rows with its own list
  control.
- `subscribe_metadata()` holds the session's `UiSessionMetadata` as of the last
  welcome. `subscribe_connection()`
  reports `Connecting`, `Live`, `Reconnecting` or `Closed(error)`, with the
  page's codes (see [`afui.connection`](#what-your-page-runtime-is-written-in));
  a request in flight fails as it does on a page.
- `subscribe_events()` carries messages, restarts, requests from the Provider
  and their cancellation. A slow receiver gets an explicit broadcast lag error;
  it must rebuild its domain projection or reconnect rather than pretending no
  events were missed. `send_message(payload)` sends a message to the Provider.
- `request(payload)` returns a `ClientRequest`; `result()` gives the raw payload,
  `json::<Reply>()` decodes it, and `cancel()` (or dropping it) cancels it.
  `request_value(value)` serializes the request for you, and
  `call_operation(name, input)` calls one of the Provider's
  [operations](#operations-one-table-dispatched-by-name). Requests keep their
  identity across a reconnect of this instance and end with
  `ui_request_interrupted` when the session started over.
- `request_host(method)` asks a host with the same handle, read with
  `host_result()`. `request_focus(values)` is that with the `focus` method from
  the default panel; `request_panel_focus(panel, values, disposition)` names the
  panel that asks and how to open the request: `UiFocusDisposition::Default`,
  `New` or `Background` (see [Opening a focus request](#opening-a-focus-request)).
  It admits only that panel's `requests_focus` keys; read the answer with
  `focus_accepted()`. `subscribe_hosts()` holds what a host request may name.
- A host reads `subscribe_host_requests()`, the host requests it holds and has
  not answered (`HostRequest { request_id, method }`; a focus request carries
  the panel and the disposition the runtime admitted), and answers with
  `answer_host_request(request_id, Ok(wire::HostResult::focus(true)))` or an
  error. A request leaves that list when answered, withdrawn by its asker, or
  ended because its asker started over. The host routes selected values through
  `push_focus()` to surfaces that declare the corresponding read keys.
- `read_bytes(reference, offset, len)` and `read_all(reference, max_bytes)` read
  offered bytes with bounded memory over a bytes connection; `release(reference)`
  releases it (returning nothing, at once, and doing nothing after the client
  closed; see [Bytes](#bytes) for how a release is delivered), and `offer_bytes` offers bytes to the Provider. A host that
  fronts a session server names the panes actually visible with
  `UiControlClient::attend`.

Page code uses `runtime.requestFocus(values, {signal, panel, disposition})`, the
host request `focus`; `panel` defaults to the page's own `?panel=` and then to
the declaration's default. The returned promise resolves to `{accepted: true}`
or `{accepted: false}`. Cancellation, terminal errors and delivery across a
reconnect are the ordinary request contract.

#### Opening a focus request

A focus request says how the host should open what it selects:

| `disposition` | Meaning |
| --- | --- |
| `default` | The host's ordinary way, which may reuse a temporary place. Omitted means this. |
| `new` | Open in a place of its own that is kept, and go there. |
| `background` | Open in a place of its own that is kept, and leave the current focus where it is. |

On the wire it is the session protocol's `Disposition` enum. A number the runtime does
not know is read as `default` and the request is answered as usual.

Only a renderer asks for anything but `default`, from a person's gesture: the
Provider's own focus requests (`UiSessionRuntime::request_panel_focus`, a
script's `host_request`) are always `default`, and the runtime sets that itself
rather than trusting the sender.

A host says what it can distinguish in its hello, per focus key, as a map of
the dispositions beyond `default` (which is implicit):
`UiRuntimeClient::connect(access_url, id, UiParticipantRole::Host(offer))` with
`UiHostOffer::default().with_focus(UiFocusDispositions::default().with("inspector:item", [New, Background]))`,
or the `focus.dispositions` of the wire `HostOffer`. The runtime announces
each listed host's offer to every viewer. A native renderer reads the list with
`subscribe_hosts()`. A page reads `runtime.focusDispositions(keys)`, which
returns `default` plus each disposition offered by a single host for all
the keys. If no listed host can handle a requested non-default disposition,
the runtime retries with `default`. Among hosts that can handle the request,
connected hosts come first, followed by host identity order.

Native consumers use HTTP session URLs. A host doing encrypted remote access
supplies its authenticated loopback proxy URL to both the native renderer and
the page renderer. This tier does not select the host's TLS trust policy or
open a listener of its own. URL credentials are withheld from transport errors.

Run `scripts/test.sh native-client` for the three-surface fixture through
both direct sessions and real per-origin proxies. It drives both the native
client and the actual page kernel over real WebSockets (Node 22 or later),
including call reconnect deduplication, cancellation, state coalescing, focus
and byte bodies. This proves transport behavior, not browser layout or visual
quality. The fixture is also part of `unit` and `all`.

## Snapshot and restore

Before tearing down or shelving an active surface, a host asks the provider for a snapshot:
`POST <access_url>__afui/snapshot`. Register the callback with
`UiSession::on_snapshot`; it returns a `ProviderSnapshot`.

The response envelope is `UiSnapshot`:

```json
{
  "taken_epoch_ms": 0,
  "declaration": { "contract": "afui.view", "requires": {"version": "1.0"}, "default_panel": "inventory", "panels": [{ "id": "inventory", "title": "Inventory" }] },
  "data": { "views": { "inventory": [] } },
  "view": { "media_type": "text/html", "content": "..." },
  "restore": {
    "state": {},
    "relaunch": { "argv": ["program", "arg"], "cwd": "/dir" }
  }
}
```

Every field except `taken_epoch_ms` may be absent.

- **Declaration**: the session's `UiSurfaceDeclaration`, when it has one, so a
  host can file the snapshot under the right type and panels without a
  separate lookup.
- The live session's view requirements are carried in `declaration.requires`. Hosts use
  them to judge whether they can render the saved declarative data. If the
  renderer is incompatible, the host can show the static `view` when supplied.
- **Data**: structured, provider-owned JSON a host can render natively or use
  to reconnect. `ProviderSnapshot::data` supplies it; without it AFUI fills in
  the session's latest JSON values by key. Binary values are left out.
- **View**: a human-readable static document, present only when the provider
  supplies `body_html`. AFUI wraps the fragment into a complete document with
  `media_type` `text/html`: no scripts, no external resources, theme variables
  with standard fallbacks. The host renders it read-only without script
  execution. AFUI does not synthesise a view on its own.
- **Restore**: two optional sections. `state` is opaque JSON defined by the
  provider; the host preserves it untouched and hands it back when restoring.
  `relaunch` contains the command line arguments (`argv`) and working
  directory (`cwd`) required to restart the provider process. Without
  `relaunch` the provider declares that the host cannot restart it.
- **Handoff upon restart**: the host sets `AFUI_LAUNCH_FILE` with a private
  single-use restore file containing the previous session ID and saved state.
  The Provider reads its state through `snapshot::restore_state()` and
  registers with `restored_from` so the host can place the restored surface.
- **No callback**: a provider that registers no snapshot callback still answers
  with its declaration and the default `data`, and no `view` or `restore`.
  Hosts that possess independent launch information may still relaunch the
  provider without restored state.

## Testing your UI through AFUI

The examples below use a test-only module named `test_support`. Have your
test script locate the resolved AFUI package using locked Cargo metadata
and stage `tests/support/provider.rs` as that module. Its helpers use the
same public API as a production client. Enable the default features in
the test build.

```rust,ignore
use test_support::{InstalledFrontend, stub_browser, write_attention_config};

InstalledFrontend::new(&workspace, "myprovider", "console", agent_first_ui::UiVersion::new(1, 0))
    .with_frontend_id("custom")
    .with_file("templates/page.html.j2", MY_TEST_PAGE)
    .install()?
    .trust()?;
```

`install()` returns a `PackOnDisk`, which is any workspace pack — a frontend
here, a view template through `PackOnDisk::write` with a
`PackAddress::template`. `trust()` (or `trust_in(config_dir)` beside other
tests) records it the way `afui frontend enable` does, through AFUI's own trust
code. That is the whole point: a fingerprint
reimplemented in a Provider's tests agrees with AFUI today and goes on agreeing
right up until AFUI's algorithm changes, at which point that suite fails for a
reason it is not about. Keeping AFUI honest about not drifting
is AFUI's job; yours is to prove your UI works.

Drive a live session through AFUI's real wire with `RuntimeClient`:

```rust,ignore
use test_support::RuntimeClient;

let mut page = RuntimeClient::connect(&access_url, "integration-page").await?;
let state: Option<MyState> = page.opening_state().await?;
let reply: MyReply = page.request(&MyAction::Refresh).await?;
page.close().await?;
```

The test supplies only domain payloads. `RuntimeClient` owns the reserved path,
protocol hello, request identity, acknowledgements, JSON envelope, and
WebSocket framing. Do not reproduce those details in a Provider test any more
than you would reproduce the fingerprint algorithm. Both clients expose
`request_with_progress`; a synchronous process test uses `BlockingRuntimeClient`
so that callback can drive child stdin/stdout between typed progress and the
final reply without exposing transport identity.

The rest is arranging any suite would otherwise write for itself:
`stub_browser` records the URL instead of opening one, so window delivery is
testable on a machine with no screen. AFUI does not pass a Chromium binary the
session URL: it launches `--app=` on a private `launch.html` (`0600`) in the
window's temporary directory, which moves on to the session URL with
`location.replace`, so the credential never appears in the browser's process
arguments. A browser confined to a snap or Flatpak cannot read this machine's
temporary directory, so it alone is still given the URL directly. `stub_browser` reads that page and records `--app=<session URL>` in
its place; a stub browser of your own behind `browser_binary_path` has to read
the launch page the same way to learn the URL; `write_attention_config` writes the idle
and grace periods you pass to where AFUI reads them, so a test can make a Link
lapse in a second (by default nothing lapses); and
`wait_for_session` / `wait_for_no_session` poll the registry for a session this
process is not the one announcing.

Those last two are for a test that drives a Provider **as a child process**. In
a test that holds the session itself they buy nothing: announcing happens
inside `attach`, before the active session is handed back, so the entry is
already there on the line after `start`. Withdrawal is the direction that is
genuinely late — the entry goes when the handle drops — and both helpers block
the thread they are called on, so an async test reaches for them through
`spawn_blocking` rather than from inside a single-threaded runtime that the
session it is waiting for also needs.

Keep your own end-to-end tests driving the real library. `RuntimeClient` also
drives a real socket; what this removes is the arranging, not the proving.

## AFUI's own test gate

This is for changing AFUI itself rather than testing a Provider through it.

`scripts/test.sh all` runs the portable checks and binary smokes.
`scripts/test.sh kernel` runs only the JavaScript kernel regression checks,
which are also included in `unit` and `all`. `scripts/test.sh browser` runs one
optional real Chrome/Chromium smoke at a 360 × 640 viewport, checking iframe removal after attention expiry and
enforced CSP. The fixture uses the stock polling cadence with a 1-second idle
window and 3-second warning period. If no browser is available it reports a
visible skip. Set `browser_binary_path` in the launch file's AFUI configuration
to choose an explicit executable.
`scripts/test.sh release` adds that browser check to the portable gate, and the
release workflow runs it on its Linux x86_64 leg.

`scripts/test.sh webkit` checks text reads and sibling/parent isolation through
the real mount listener plus a disposable local fixture. The fixed entrypoint
installs the driver from `tests/package-lock.json` and its matching WebKit. To
audit another engine, set `AFUI_TEST_PLAYWRIGHT_MODULE` to the installed
package's ESM entry URL when it is outside the normal module search path. This
engine check supplements the Chromium gate; it does not claim validation on a
physical iPhone or iPad.

`scripts/test.sh window-shortcuts` checks native window closure: Command+W on
macOS, Ctrl+W and Alt+F4 on Windows/Linux, including process exit after closure.
It requires a desktop; Linux needs an X11 display, a window manager and
`xdotool`, and Windows needs an interactive desktop session rather than SSH
Session 0. Windows and Linux use Chrome or Chromium. The macOS fixture queues AppKit events
inside its own applet and does not require Accessibility permission.

## Discoverable command-line providers

A provider executable may implement `ui describe`. Run it from the directory
whose availability is being checked, with any provider-wide arguments before
`ui describe`. On success it writes one UTF-8 JSON document to stdout and
returns zero. The command should complete promptly, including when the directory
is uninitialized. A host can treat an unsupported command, a timeout, or invalid
output as a CLI-only provider.

```json
{
  "schema_version": "1.0",
  "hosted_transports": {"unix":true},
  "provider_slug": "reviewer",
  "available": true,
  "surfaces": [{
    "ui_kind_slug": "review",
    "title": "Review",
    "icon": "checkmark.circle",
    "shape": "watch",
    "arguments": ["ui", "review"],
    "declaration": {
      "contract": "afui.view",
      "requires": {"version": "1.0"},
      "cardinality": "singleton",
      "default_panel": "queue",
      "panels": [
        {"id": "queue", "title": "Queue"},
        {"id": "detail", "title": "Detail", "reads_focus": ["review:item"]}
      ]
    }
  }]
}
```

`ToolManifest::write_stdout` validates and writes this document.
`schema_version` is the manifest version the tool wrote, `major.minor`; a reader
handles a manifest whose version its own satisfies (the same major version and a
minor version no higher than its own, the one version rule of every AFUI
contract), and `describe_tool` treats any other as a CLI-only tool. A surface's
identity is the pair `(provider_slug, ui_kind_slug)`, both portable path slugs. Directory matching follows the filesystem,
including its case sensitivity. This is the pair
the session the surface starts registers under and the pair its frontend
overrides are found by, so `ui_kind_slug` is unique within a manifest. The
`declaration` is the render contract (`contract`, `requires`) and the panels:
which renderer draws the session, not which business UI it is. When a session
the host launched appears in the registry, `ToolManifest::surface_for` checks
that its `(provider_slug, ui_kind_slug)` names a surface of the manifest and that it
carries the declared declaration. `available` defaults to true. Use false
with `unavailable_reason` to explain a directory-local prerequisite while
keeping the surface descriptions visible. The optional `tool_version`
identifies the executable version. Unknown fields are ignored. An omitted or
unrecognized `shape` is treated as `watch`. A `decide` surface waits for a
person's decision.

A host invokes the executable directly, appending
`ToolSurfaceEntry::launch_arguments(selections)` to the provider-wide
arguments: the surface's `arguments`, then each parameter's, resolved from the
person's selections. The optional `parameters` object maps parameter names to
`LaunchParameter` descriptions. Each description has a `label` and may supply
a `default`, `placeholder`, `choices`, `allow_custom`, and a `flag`. Choices
carry a label and value. A parameter's value is its selection, or else its
default; `null` or `false` adds nothing and `true` adds the flag alone. A
single flag template with `{value}` takes the value inside it; one without is
followed by the value. Several templates each take the value; a conditional
flag takes the `args` of the first case whose `when` parameters all have one
of the listed values, or else `fallback`. A parameter with no flag adds the
bare value. The host calls this rather than reading the templates itself, so
every host launches a tool the same way. Launch with
the host's existing AFUI launch file and announce the declared surface.
Each declared panel can be mounted independently. A singleton shares one
provider instance across those mounts in the host context.

A host can use `describe_tool` for this probe: it appends `ui describe` to a
command the host built, runs it in its own process group without stdin or a
launch file, and kills the group after the timeout or 1 MiB of output. It
returns the validated manifest, or nothing for a CLI-only tool. Hosts do not
search the machine for tools; a person adds one or a workspace names it.
