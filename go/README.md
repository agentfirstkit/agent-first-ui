# Agent-First UI for Go

Install with `go get github.com/agentfirstkit/agent-first-ui/go` and import it as `afui`. The SDK
requires Go 1.21 and runs on Unix Provider hosts.

A `participants` event exposes the complete roster as `Event.Participants`.
Each entry carries `participant_id`, `role`, `remote`, `connected`, `visibility`,
`caller`, and Provider-owned `content`. The viewer role is
`{"viewer": {…}}` with optional `panel`, `locale`, and `implements`.
A host's role is `{"host": {…}}` with its `focus` and `open_external` offers.

Create a `PageSession` for custom pages or a `ViewSession` for standard View
messages. A View session sends them with `SendView(messages, panel)`. Register a handler with `OnRequest` or `OnAction`, then call
`Run` with a startup callback that publishes the initial content. Handlers
receive a `context.Context` that is cancelled when the participant cancels the
request or the session closes. Return a payload or a `*UIError`, AFUI's one
error shape: its `Code`, `Message`, `Hint`, `Retryable`, `Class`, `Details` and
`RetryAfterMs` answer the request. Use `RequestContext.Progress` for
intermediate updates.

A Provider asks a host for something with `RequestHost(ctx, method, body)`:
the host method's name (`focus`, `open_external`) and that method's body, as
the session protocol defines it. It returns the method's result, or a
`*UIError` when the request failed, `ui_request_unsupported` when no host of
the session offers the method. When `ctx` ends first the request is withdrawn
and the host is told. `RequestFocus` and `OpenExternal` are `RequestHost` with
one method each. At most 32 host requests are open at once; more wait their
turn.

A page addresses its participants with an `Audience`: `afui.All()` (also the zero
value), `afui.Watching(key)` for the participants watching a key, or
`afui.ToParticipant(id)`. `PublishValue` and `SendMessage` take the same audience;
a watched value names its own key. Register for `watched` to learn the keys
the participants watch, and publish a watched value when its key enters that set.
In a launch with `gated: true`, answer `participant_restarted` or `participant_fell_behind` with
`StartParticipant(id, payload)`: the participant's full state as one ordered message,
which opens its gate.

`RequestParticipant(ctx, participantID, payload, timeout, onProgress)` asks one participant
and returns its answer, calling `onProgress` with each progress payload first.
It fails with a `*UIError` such as `ui_request_timeout` or `ui_participant_left`;
when `ctx` ends first the request is withdrawn and the participant is told. Requests
to participants are numbered and limited to 32 open apart from host requests.

Both renderers move bytes under the launch's `bytes_policy`. `OfferBytes(ctx,
source, mediaType, revokeOnRelease)` takes `MemoryBytes`, `FileBytes` (an
absolute path) or `GrowingBytes` and returns a `*BytesOffer` once the host
answers with its `Reference`, the `BytesRef` to put in a value, a message or
an answer. A growing offer takes `Append` and `Finish`; `Withdraw` takes any
offer back. With `revokeOnRelease` the first reader's release withdraws it and
a `bytes_revoked` event carries its `OfferID`. `ReadBytes(ctx, participantID,
refID, offset, maxLen)` reads a reference a participant offered, such as the
`ref` of a file a FileInput holds, and returns the decoded chunk and whether
it ended; `ReadAllBytes` reads it to the end, and `ReleaseBytes` tells the
participant the script is done with it.

During `Run`, standard Go logging and the session's `Logger` write AFDATA
log frames. For structured fields use `Log`, which redacts values in fields
ending in `_secret`.

Build the background task example from this directory with
`go build -o background-task ./examples/background_task`. Use the absolute
binary path as `program_path` in an AFUI launch configuration with
`event_protocol: {"version": "1.0"}`, `renderer: "view"` and
`declaration.contract: "afui.view"`. Set `declaration.requires` to
`{"version": "1.0"}`, declare a default panel, and pass the
configuration to `afui session serve-script --request-file /absolute/launch.json`.

Publishing JSON `null` stores a value. Use `ClearValue(key, audience)` to clear the key.

A `participant_refused` event carries the offered `participant_id` and an `error` object containing the failure sent to the connection.
