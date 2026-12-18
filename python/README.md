# Agent-First UI for Python

Install with `pip install agent-first-ui`. Run the Provider with
`afui session serve-script` and set the launch configuration's
`event_protocol` to `{"version": "1.0"}`.

The SDK exchanges Provider events with the local AFUI process. A Rust host
can configure network carriers independently of this event protocol.
See [Rust transport composition](https://github.com/agentfirstkit/agent-first-ui/blob/main/docs/remote.md#rust-transport-composition).

A `participants` handler reads the complete roster as `event["participants"]`, a list of `Participant` dictionaries.
Each entry carries `participant_id`, `role`, `remote`, `connected`, `visibility`,
`caller`, and Provider-owned `content`. The viewer role is
`{"viewer": {…}}` with optional `panel`, `locale`, and `implements`.
A host's role is `{"host": {…}}` with its `focus` and `open_external` offers.

Use `PageSession` for a custom page or `ViewSession` for standard View
messages. A View session sends them with `send_view(messages, *, panel=None)`. Register the request or action handler with `on_request` or
`on_action`. Return the response payload from the handler and use
`request.progress(payload)` to send intermediate updates. Long-running
handlers can wait on `request.cancelled_event` or check `request.cancelled`.

`UiError` is AFUI's one error shape: `code`, `message`, `hint`, `retryable`,
`error_class`, `details` and `retry_after_ms`. Raise it from a handler, or pass it
to `request.error(error)`, to answer the request with every field.

A Provider asks a host for something with `request_host(method, body,
timeout=30)`: the host method's name (`focus`, `open_external`) and that
method's body, as the session protocol defines it. It returns the method's
result, or raises `UiError` when the request failed, `ui_request_unsupported`
when no host of the session offers the method. When `timeout` passes first the
request is withdrawn, the host is told, and `TimeoutError` is raised.
`request_focus(values, panel=None)` and `open_external(url)` are
`request_host` with one method each. At most 32 host requests are open at
once; more wait their turn.

A page addresses participants with `publish_value(key, payload, *, audience=None)`
and `send_message(payload, *, audience=None)`. The audience is every participant when
left out, `Audience.watching(key)` for the participants watching a key (a value's
own key), or `Audience.participant(participant_id)` for one participant. A `watched` event
carries the keys the participants watch, at the start and on every change; publish
a watched value when its key enters them. With `gated` in the launch
configuration, answer `participant_restarted` or `participant_fell_behind` with `start_participant(participant_id,
payload)`: the participant's full state as one ordered message, which opens its
gate.

`request_participant(participant_id, payload, *, timeout_ms, on_progress=None)` asks
one participant and returns a `ParticipantRequest` at once. `on_progress` sees each
progress payload in order; `result()` waits for the answer and raises
`UiError` when the request failed. `cancel()` withdraws it: the participant is told
and `result()` raises `UiError` `ui_request_cancelled`. At most 32 are open
at once; more are sent as turns free.

Both session kinds share bytes under the launch configuration's
`bytes_policy`. `offer_bytes(source, media_type, *, revoke_on_release=False)`
takes a `BytesSource` (`memory(data)`, `file(path)`, `growing()`) and returns
a `BytesOffer` with the `reference` to hand a participant; a growing offer takes
`append(data)` and `finish()`, and `withdraw()` or leaving a `with` block takes
it away. An offer revoked on release ends with a `bytes_revoked` event naming
its `offer_id`. `read_bytes(participant_id, ref_id, offset, max_len)` reads what
a participant offered, such as a FileInput file's `ref`, and returns the decoded
`data` and whether it is the `end`; `read_all_bytes` reads to the end.
`release_bytes(participant_id, ref_id)` tells the participant the Provider is done.

The background task example publishes a View with Run task and Confirm
buttons. Point the launch configuration's absolute `program_path` at your
Python interpreter and pass the absolute path to
`examples/background_task.py` in `arguments`. Set `renderer` to `view`,
`declaration.contract` to `afui.view`, and `declaration.requires` to
`{"version": "1.0"}`. Declare a default panel.

`session.run(startup)` calls the optional startup callback with the running
session. Use that callback to publish the initial page value or View messages.
During `run`, Python stdout, stderr and standard logging use AFDATA log events.
Use structured fields ending in `_secret` for sensitive diagnostic values.

Publishing JSON `null` stores a value. Use `clear_value(key, *, audience=None)` to clear the key.

A `participant_refused` event carries the offered `participant_id` and an `error` object containing the failure sent to the connection.
