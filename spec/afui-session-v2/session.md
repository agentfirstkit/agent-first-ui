# Session protocol `afui-session-v2`

This is the protocol between a session's runtime and the connections to it: the
page kernel (`afui.connect()`), a native renderer, a host. `session.proto`
beside this file gives the shape of every frame; this file says how they are
used. `samples/` holds a batch for every frame kind as sent (`<name>.bin`) and
what a decoder reads out of it (`<name>.json`). Any implementation is held to
those pairs. The control protocol of a session server runs on top of this one,
and is described in `../afui-control-v1/control.md`. Endpoints exchange the
same WebSocket messages over any carrier that provides the HTTP byte stream.

## Session semantics

These rules describe what participants and the runtime observe. A host
relaying a session must preserve them. The [WebSocket binding](#websocket-binding)
defines the wire representation. The [key cases](fixtures/keys.json) test
semantic admission. All binary and decoded pairs in [samples](samples/)
test the binding, including those encoding semantic operations.
For behavioral conformance, check admission, visibility, values, focus,
request outcomes and reference ownership at the session boundary. Check
batch decoding, replay positions, duplicate suppression and size limits at
the binding boundary.

### Connections and roles

Each connection begins with a `Hello`. It names the protocol
contract the connection implements, the participant identity and the instance
identity, and takes one role.

`protocol` is a `Contract`: the version of this protocol, `major.minor`, and the
extensions the connection implements, each named by an opaque key with its own
version. This file describes version `2.0`. A minor version only adds, so the
runtime admits a connection whose version has the same major number as what it
requires and a minor number at least as high, and that implements every
extension it requires at such a version; it refuses any other with
`ui_protocol_unsupported`. The `Welcome` names the contract the runtime itself
implements, and a connection uses nothing beyond it. This is the one version
model of AFUI: the View catalog, the script protocol, a frontend's API and the
tool manifest are versioned and judged the same way.

The runtime accepts a main connection with `Welcome` or refuses it with
`Closed` before any state is exchanged.

`participant_id` and `instance_id` are opaque keys. The participant identity stays the
same across reconnects. The instance identity identifies one running instance,
including its reconnects.

An opaque key is non-empty and at most 256 UTF-8 bytes. It excludes the
following code points (Unicode White_Space, C0, DEL and C1):

- U+0000–U+0020, U+007F–U+009F
- U+00A0, U+1680, U+2000–U+200A, U+2028, U+2029, U+202F, U+205F, U+3000

U+FEFF is allowed. UUIDs, uppercase letters, leading digits and punctuation
are allowed. Focus keys and extension names use this same grammar. Use
`namespace:name` to avoid collisions across tools. See [key conformance cases](fixtures/keys.json).

- **`viewer`**: a connection that shows one panel of the session. `panel` names
  the declared panel it shows; empty is the declaration's default panel. One
  connection shows one panel: a viewer that shows several opens one connection
  for each (see [one connection, one panel](#one-connection-one-panel)). `locale` is the person's locale as the viewer shows it, a BCP 47
  tag (empty when it does not say): what a renderer formats for the person
  (numbers, dates, plurals) is formatted in it, and the Provider reads it in the
  participant roster. The optional `implements` contract declares the render version
  and extensions the viewer implements.
- **`host`**: the application that owns the session's place on screen. It pushes
  focus and declares its capabilities in `HostOffer`. Its `focus` offer lists
  dispositions by focus key and `open_external` declares support for opening URLs.
- **`bytes`**: the bytes connection of a participant already connected under the same
  participant and instance identity.

A viewer and a host are both participants: their `Participant` says what they
resume (delivery progress and `watch`), the local window key if the connection
presents one, and the self-reported `caller` (`person` by default or
`program`, never authentication). `content` belongs to the Provider. The
runtime forwards it as supplied without interpreting any of its members. A main connection takes the viewer or the
host role, and a bytes connection the bytes role; anything else is refused with
`ui_protocol_invalid`.

#### Viewer admission

The runtime checks a viewer before it lists the connection. If the session
declares a surface, the runtime applies the following rules in order:

1. A nonempty `panel` must name a declared panel.
2. If the viewer offers `implements`, it must satisfy `declaration.requires`.
3. A View viewer must offer `implements` because it supplies its own renderer.
   A page session carries its renderer and allows viewers to omit `implements`.

A malformed `implements` contract is a protocol error. Host connections and
viewers of sessions without a declaration have no renderer or panel requirements.
A refusal closes the connection before it joins and the Provider receives one
`ParticipantRefused` event (`participant_refused` in the script protocol)
carrying the same error.

#### One connection, one panel

A viewer connection shows exactly one panel, the one its role names, for as
long as it lives. Each panel resumes independently. Reconnecting or starting over on
one panel cannot hold up another.

### The handshake

The runtime answers a participant's hello with a `Welcome`. It reports
the runtime's delivery progress for this instance, whether it starts over
(`restarted`), whether the connection is remote, the session's `metadata`,
the session's `limits`, and the session protocol contract.

The runtime then sends every applicable `Value`, a `Focus` frame if a host
has pushed focus, and a `Hosts` frame even when the list is empty. `Synced`
marks the end of that state. Outstanding ordered deliveries follow this state.
For a page, `onReady` runs at `Synced`, then `onFocus` delivers any focus
received during synchronization. An empty focus map clears focus. When
no host has ever pushed focus, there is no `Focus` frame.

The connection resends the values it holds, reports its visibility, sends
`Synced`, and completes outstanding ordered deliveries.

#### Visibility

A participant that tracks its surface sends a `Visibility` update
before `Synced` and again when its state changes. A new instance starts
`unknown`, and a resumed instance retains its most recent report. The nominal
states are `visible`, `hidden` and `unknown`. Visibility is roster information
and does not enter the participant's published values.

### Delivery across reconnects

In each direction, deliver messages, requests, progress, results and
cancellations in order, at most once per hop. Resume outstanding deliveries
after synchronization when both sides retain state. Starting over abandons
the old delivery history and interrupts open requests as described below.
Current state such as visibility and values can change independently of
that order.

### Values

A `Value` is the latest of a key: a greater `version` replaces it, `cleared`
removes it. Downlink values are in one of two namespaces: shared (`watched`
false), for every participant or for one participant, and watched (`watched` true), for the
participants watching the key. One key may hold a value in each. `Watch` replaces the
set of keys a connection watches. A connection's own values go uplink.

### Requests

There is one request, whatever it asks and whoever answers it: a `Request`,
any `RequestProgress`, and one `RequestResult`; `RequestCancel` withdraws it.
`request_id` is the asker's, unique among its open requests on its
connection; the runtime gives each hop its own id, so an id is only read on the
connection it travels on. The request's `method` says where it goes:

- **`provider`**: a method of the Provider's, whose payload the runtime hands on
  unread. A participant's goes to the Provider, the Provider's to the participant it
  names. Only these report progress. Its answer is the `provider` of the result.
- **`host`**: a host method, one field of `HostMethod`: `focus` (take focus;
  `panel` and `disposition` as below) or `open_external` (open a plain `http`
  or `https` URL in the person's own browser). The answer is the field of the
  same name in `HostResult`. A method is added by adding a field to both; no
  frame kind changes.

A result's `error` ends any request as failed. Every request follows one
lifecycle:

- It travels on the ordered path, so each hop delivers it at most once.
- When a connection drops and the same instance comes back (its hello names the
  same instance), both ends keep what is open, and an answer is delivered as
  usual.
- When either end starts over, having lost its state (a new instance, or a
  welcome that says `restarted` to an instance it knew before), whatever was
  open toward it ends at the other end with `ui_request_interrupted` and is
  never sent again; what it had asked is withdrawn. Whether the lost end acted
  on it is unknown, so nothing is done twice: a host that opened a URL and
  restarted before answering is not asked to open it again.
- When the asker cancels, the request ends for it at once with
  `ui_request_cancelled`; whoever holds it is sent `RequestCancel`, and an
  answer that crosses the cancel is dropped.
- When the end holding it leaves for good (its grace period ran out), it ends
  with `ui_participant_left`.

A focus request names only keys its panel may request (`ui_focus_invalid`
otherwise). An empty `panel` selects the panel its viewer shows. The
Provider's own focus requests always use `DISPOSITION_DEFAULT`.

A request goes to one listed host that can handle it as sent. A focus host
must offer the requested disposition for every key. If no host can open a
non-default disposition, the runtime tries again with `DISPOSITION_DEFAULT`.
Among eligible hosts, a connected host comes first, then the lowest host
identity. A host still in its grace period remains eligible. When no host
offers `open_external`, the runtime handles it for a local window it opened.
If neither a host nor the runtime can handle the request, it ends with
`ui_request_unsupported`.

`Hosts` carries one `HostOffer` per listed host, ordered by identity.
The offers carry no identity. A local window receives the runtime's own offer
last. The list arrives before `Synced` and again whenever it changes.
A host's declaration stands from its hello until it leaves or provides a new offer.

Requests to the Provider and requests to the hosts are counted apart:
`max_provider_requests` bounds what one asker has open toward the Provider (and
what the Provider has open toward one participant), `max_host_requests` what one
asker has open toward the hosts. A request over either ends with `ui_requests_full`.

A `Request` with a `request_id` already open toward either the Provider or a
host is refused with `Rejected` and `ui_protocol_invalid`. The open request is
unaffected. When the runtime refuses a request itself, it answers with its
`RequestResult`: like the request, the result survives resumption and is
delivered once.

### Focus and activity

A host pushes the current selection with `Focus`, which the runtime admits
against the declared `reads_focus` keys and sends to every connection.
`ParticipantActive` says a person is acting on the participant now.

### Bytes

The offering side owns the source. Resolve a reference against that side's
offers for the participant, never against another participant's offers.
Cancelling a read stops that operation. Releasing a reference tells the owner
the reader is done. The owner can revoke on release or keep the offer alive
for other readers. Once revoked, new reads fail with `ui_bytes_not_found`.

`BytesWanted` asks a participant to open its bytes connection. On it either end reads
what the other offered: `BytesRead` asks for a range, `BytesChunk` answers with
data and says whether the source ended, `BytesFailed` answers with an error,
`BytesReadCancel` withdraws a read, and `BytesRelease` says a reference is no
longer needed.

### Errors

The [error catalog](errors.json) lists each code AFUI reports with its failure class and retryability.

Every failure has one shape, `Error`: `code`, stable, for a peer to branch on;
`message`, the same failure worded for a person; `hint`; `retryable`; `class`,
the kind of failure independent of any transport (`internal`, `invalid`,
`denied`, `not_found`, `conflict`, `too_large`, `unprocessable`, `unsupported`,
`unavailable`); `details`, structured detail for a peer to act on without
reading the words; and `retry_after_ms`. `Rejected` diagnoses one refused frame without settling a request;
the connection continues; `RequestResult` and `BytesFailed` carry the error of
what they answer.

### Closing a session connection

A refusal ends admission without publishing participant state. A terminal
close carries the reason. Only a keepalive timeout permits reconnecting
after an explicit close. Loss of contact without a close can be temporary.
See [close reasons](#keepalive-and-closing) for the applicable error codes.

## WebSocket binding

### Messages and batches

A connection is one WebSocket. Every WebSocket message is binary and holds one
`Batch` of `Frame`s. A text message is a protocol violation. A peer skips a
field or a frame kind it does not know, which is what lets a newer peer talk to
an older one. An enum number it does not know reads as the enum's zero value.
A `Payload` holds a value whose shape is not this protocol's: JSON, or bytes,
carried as it is. Every shape the protocol owns is a message or an enum of its
own.

On a main connection the first client frame is `Hello` and the first
runtime frame is `Welcome` or `Closed`. An unexpected first runtime frame
or an undecodable first batch ends the attempt with
`ui_protocol_unrecognized` without reconnecting. `Participant.last_received`
and the last uplink sequence in `Welcome` supply the two resume positions.
Each side replays missing ordered frames after its `Synced`. Each panel has
its own ordered path. Visibility updates are unordered.

### The ordered path

Messages, requests and their answers travel on the ordered path: each such frame
has a `sequence` above zero, and the receiver acknowledges with a cumulative
`Ack`. A frame that arrives again after a reconnect is acknowledged and not
delivered twice. A frame off the path has sequence zero.

#### Falling behind

Messages and progress are droppable; requests, results and cancellations are
not. When a participant's downlink backlog of droppable frames is full and
another droppable frame is due, the runtime discards every droppable frame
still unacknowledged, including the new one, and queues a `Restart` frame
(`Frame.kind` 13) on the ordered path in its place. Reliable frames stay queued
and are delivered, in order, ahead of the `Restart`. The Provider receives one
`ParticipantFellBehind` event.

The uplink never restarts and never drops. A message or request the Provider's
inbox has no room for is held by the runtime, unacknowledged, and handed to the
Provider once it has read what came before, in the order every participant
sent. The runtime acknowledges a participant's frames only up to the one before
its first held frame, and welcomes a reconnect with that same sequence, so a
held frame stays in the sender's backlog. That backlog is what slows a sender
down: when it is full, the sender refuses new messages and requests with the
retryable `ui_backlog_full` and sends nothing. Answers, progress and
cancellations still pass a held frame, so a Provider waiting on an answer is
never stuck behind the messages it has not read; a cancellation withdraws a
held request before the Provider sees it. A sender that sends past its backlog
is refused frame by frame with `ui_backlog_full`.

A viewer that receives `Restart` must treat its view as stale: it keeps showing
what it showed and applies nothing until the Provider sends a replacement
(R-REPLAY-3 in the renderer contract), because the discarded messages may have
carried updates it never saw.

#### Frames in pieces

The session measures both limits in encoded `Batch` bytes. `max_message_bytes`
bounds one WebSocket binary message. `max_frame_bytes` bounds a batch holding
one ordered frame with its sequence left at zero. A sender refuses a frame
over `max_frame_bytes` before numbering it, with `ui_frame_too_large`.

A frame travels whole if the batch containing it, measured with the largest
sequence, fits `max_message_bytes`. Otherwise the sender splits the encoded
zero-sequence batch into consecutive ordered `Piece` frames. The first piece
states the total size in `total_bytes`, and the rest leave it zero. Unordered
frames may pass between the pieces. The backlog counts the frame once.

A piece with a nonzero total starts a fresh frame, replacing any partial
bytes. If the total exceeds the frame limit, the runtime sends `Rejected`
with `ui_frame_too_large` under the first piece's sequence. A piece with a zero
total belongs to the partial frame, if any. Overshooting the announced total,
or reaching it with a batch that cannot be decoded as one zero-sequence
frame, is refused with `ui_protocol_invalid` at the first sequence. The viewer
drops these failures. Once the batch is complete, the receiver delivers the
frame under its first piece's sequence. Any other ordered frame discards a
partial batch before being delivered.

Acknowledgements cover pieces as they arrive. The receiver retains the
partial batch across resumption and the sender replays from the first piece
still unacknowledged. Starting over clears the partial batch.

A `Value` is unordered, never travels in pieces, and must fit
`max_message_bytes`.

### Keepalive and closing

Either end pings a quiet connection and answers a `Ping` with a `Pong`. The last
frame on a connection is `Closed`, which says why in its error; a connection the
runtime refuses gets that frame and nothing else.

| `error.code` | When |
| --- | --- |
| `ui_session_ended` | the session is over |
| `ui_participant_replaced` | another connection took this participant identity |
| `ui_keepalive_timeout` | nothing was heard in time; the only close after which a connection connects again |
| `ui_protocol_unsupported` | the hello's protocol contract does not satisfy what the runtime requires; `details` is `{"requires", "offered", "missing"}`: the two contracts, and each item lacking as `{"kind": "version", "requires", "offered"}` or `{"kind": "extension", "name", "requires", "offered"}` |
| `ui_protocol_unrecognized` | reported by a connection, not sent: the runtime's first frame is neither a welcome nor a closing frame, or is not a batch of frames, so it speaks another session protocol; final |
| `ui_protocol_invalid` | the first frame is not a hello, the hello names no protocol contract, the renderer contract is malformed, either connection identity is invalid, it takes the wrong role, or a message is not a batch |
| `ui_limit_exceeded` | a hello over a limit, or too many bytes connections |
| `ui_instance_mismatch` | a bytes connection names another instance of its participant |
| `ui_participant_left` | a bytes connection of a participant whose grace period ran out |
| `ui_panel_undeclared` | the named panel is absent from the declaration; `details` contains `panel` and the list of `declared` panels |
| `ui_contract_unsupported` | the viewer's `implements` does not satisfy the declaration; `details` has the same `requires`, `offered`, and `missing` shape as `ui_protocol_unsupported` |
| `ui_implements_required` | a View viewer omitted `implements`; `details.requires` is the declared render contract |
