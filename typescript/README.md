# Agent-First UI for TypeScript

Install with `npm install agent-first-ui`. The SDK runs on Node.js 22 or
later on Unix Provider hosts.

A `participants` handler receives the complete roster as `event.participants` with type `Participant[]`.
Each entry carries `participant_id`, `role`, `remote`, `connected`, `visibility`,
`caller`, and Provider-owned `content`. The viewer role is
`{"viewer": {…}}` with optional `panel`, `locale`, and `implements`.
A host's role is `{"host": {…}}` with its `focus` and `open_external` offers.

Use `createPageSession()` for a custom page or `createViewSession()` for
standard View messages. A View session sends them with `sendView(messages, panel?)`. Register `onRequest` or `onAction`, then call
`run` with a callback that publishes the initial content. A handler may
return a payload or throw a `UiError`, AFUI's one error shape (the exported `Failure` type is its plain-object form, as `toJSON()` returns and `UiError.fromJSON` reads): its `code`,
`message`, `hint`, `retryable`, `class`, `details` and `retry_after_ms` answer the
request. Use `request.progress` for intermediate updates and
`request.signal` to stop work when the participant cancels.

A Provider asks a host for something with `requestHost(method, body,
{signal})`: the host method's name (`focus`, `open_external`) and that
method's body, as the session protocol defines it. It resolves with the
method's result, or rejects with a `UiError` when the request failed,
`ui_request_unsupported` when no host of the session offers the method. When
the optional `AbortSignal` aborts first the request is withdrawn, the host is
told, and the promise rejects with the signal's reason; pass
`AbortSignal.timeout(ms)` for a deadline. `requestFocus(values, panel?,
{signal})` and `openExternal(url, {signal})` are `requestHost` with one method
each. At most 32 host requests are open at once; more wait their turn.

A page publishes with `publishValue(key, payload, audience?)` and
`sendMessage(payload, audience?)`. Without an audience they reach every
participant; `Audience.watching(key)` reaches the participants watching a key (for a
value, its own key), `Audience.participant(participantId)` one participant, and
`Audience.all()` says every participant explicitly. The `watched` event carries
the union of keys the participants watch, once at the start and on every change:
publish a watched value when its key enters it. With `gated: true` in the
launch configuration, a participant that starts from nothing (`participant_restarted`) or
misses downlink messages (`participant_fell_behind`) receives no ordered messages until `startParticipant(participantId, payload)` hands it
its full state.

A page asks one participant with `requestParticipant(participantId, payload, {timeoutMs,
signal, onProgress})`, shaped like `requestHost`: it resolves with the
participant's answer, `onProgress` hears its progress, a failure rejects with a
`UiError` (`ui_request_timeout`, `ui_participant_left`), and an aborted signal
withdraws the request and tells the participant.

Either session moves bytes under the launch configuration's `bytes_policy`.
`offerBytes(source, media_type, {revokeOnRelease})` offers `{memory: {data}}`,
`{file: {path}}` or `{growing: {sequential}}` and resolves with an offer
whose `reference` goes into a value, a message or an answer; `withdraw` ends
it, and a growing offer takes `append` and `finish`. An offer made with
`revokeOnRelease` ends when its reader releases it, and `bytes_revoked` says
so. `readBytes(participantId, refId, offset, maxLen, {signal})` reads a
reference a participant offered, such as the `ref` of a file a `FileInput` holds,
and resolves with the decoded `data` and whether the source `end`ed;
`readAllBytes` reads it to its end. `releaseBytes(participantId, refId)` tells
the participant the script is done with it.

During `run`, console output becomes AFDATA log events. Use `session.log`
with structured fields ending in `_secret` for sensitive diagnostic values.

From this source directory, run `npm ci` and `npm run build` to compile
the background task example. Set the launch configuration's `program_path`
to your absolute Node executable and pass the absolute path to
`dist/examples/background_task.js` in `arguments`. Select
`event_protocol: {"version": "1.0"}`, `renderer: "view"` and
`declaration.contract: "afui.view"`, and declare a default panel. Pass
the configuration to `afui session serve-script --request-file /absolute/launch.json`.

Publishing JSON `null` stores a value. Use `clearValue(key, audience?)` to clear the key.

A `participant_refused` event carries the offered `participant_id` and an `error` object containing the failure sent to the connection.
