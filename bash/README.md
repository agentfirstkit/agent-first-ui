# Agent-First UI for Bash

Source `afui.sh` from Bash 3.2 or later. Install `afdata`, then call `afui_init /absolute/path/to/afdata`.
The path is optional when `afdata` is available through the process PATH.
Without a path, `afui_init` reads `AFDATA_BIN`, then falls back to `afdata`.
The SDK uses `afdata type` for shape checks and `afdata object --field`
to pass forwarded JSON through stdin and inherited
descriptors. Initialization reserves fd 9 for protocol frames and redirects ordinary
stdout and stderr to the null device. Use `afui_log LEVEL MESSAGE` for
diagnostics and avoid putting credentials in the diagnostic message.

The SDK exchanges Provider events with the local AFUI process. A Rust host
can configure network carriers independently of this event protocol.
See [Rust transport composition](../docs/remote.md#rust-transport-composition).

For a `participants` event, read the complete roster from `/participants` in `AFUI_EVENT_JSON`.
Each entry carries `participant_id`, `role`, `remote`, `connected`, `visibility`,
`caller`, and Provider-owned `content`. The viewer role is
`{"viewer": {…}}` with optional `panel`, `locale`, and `implements`.
A host's role is `{"host": {…}}` with its `focus` and `open_external` offers.

Send View messages with `afui_send_view MESSAGES_JSON [PANEL]`, where MESSAGES_JSON is a JSON array.

Call `afui_read_event` in a loop to read known host events. Each successful
read sets `AFUI_EVENT`, `AFUI_REQUEST_ID`, `AFUI_PARTICIPANT_ID`, `AFUI_PANEL`,
`AFUI_PAYLOAD`, `AFUI_ERROR` and `AFUI_EVENT_JSON` in the current shell.
Payloads and event bodies are compact JSON. The helper handles requests
serially. An answer to something the script opened (a host request, a request
to a participant, an offer or a read) is delivered only while that thing is open.

`afui_send_value KEY PAYLOAD [AUDIENCE]` publishes a value and
`afui_send_message PAYLOAD [AUDIENCE]` sends an ordered message. AUDIENCE is
one JSON object naming whom it is for: `{"all":{}}`,
`{"watching":{"key":"K"}}` or `{"participant":{"participant_id":"V"}}`; empty means
every participant. A value for the participants watching a key names its own key. On a
page, a `watched` event carries the keys the participants watch as one union; publish
a watched value when its key enters it. In a session launched with `gated`,
answer `participant_restarted` or `participant_fell_behind` with `afui_start_participant PARTICIPANT_ID PAYLOAD`, the
participant's full state as one message, which opens the gate for that participant.

`afui_request_participant PARTICIPANT_ID PAYLOAD TIMEOUT_MS` asks one participant, sets
`AFUI_PARTICIPANT_REQUEST_ID` and returns without waiting. The participant's progress
arrives as `participant_progress` events and its answer as one `participant_result`, both
with that `AFUI_REQUEST_ID`: `AFUI_PAYLOAD` on success, `AFUI_ERROR` when there
is no answer. `afui_cancel_participant ID` withdraws it; the participant is told and no
`participant_result` follows. At most 32 are open at once.

Bytes need a `bytes_policy` in the launch configuration.
`afui_offer_bytes SOURCE MEDIA_TYPE [revoke]` offers bytes from SOURCE,
`{"memory":{"data_base64":"..."}}`, `{"file":{"path":"/absolute"}}` or
`{"growing":{"sequential":true}}`, and sets `AFUI_OFFER_ID`. The answer is a
`bytes_offered` event with that `AFUI_OFFER_ID`: the reference to hand participants
in `AFUI_PAYLOAD`, or `AFUI_ERROR`. With `revoke`, the first reader's release
withdraws the offer and a `bytes_revoked` event follows.
`afui_append_bytes ID FILE` and `afui_finish_bytes ID` feed a growing offer;
`afui_withdraw_bytes ID` withdraws any offer.
`afui_read_bytes PARTICIPANT_ID REF_ID OFFSET MAX_LEN` reads bytes a participant
offered, such as the `ref` of a file a FileInput holds, and sets
`AFUI_READ_ID`. One `bytes_chunk` event answers it with `AFUI_DATA_BASE64` and
`AFUI_BYTES_END` (`true` at the end), or `AFUI_ERROR`; decode with
`base64 --decode` and read again from the next offset until the end.
`afui_cancel_read ID` withdraws a read, and `afui_release_bytes PARTICIPANT_ID
REF_ID` tells the participant the script is done with it. At most 32 reads are
open at once.

`afui_request_host METHOD BODY` asks a host: the host method's name (`focus`,
`open_external`) and that method's body as JSON, as the session protocol
defines it. It sets `AFUI_HOST_REQUEST_ID` and returns without waiting; the
answer arrives as a `host_result` event with that `AFUI_REQUEST_ID`, its
`AFUI_PAYLOAD` the method's result, or `AFUI_ERROR` set when the request
failed, `ui_request_unsupported` when no host of the session offers the
method. `afui_cancel_host ID` withdraws an open host request; no `host_result`
follows it. `afui_request_focus VALUES [PANEL]` and `afui_open_external URL`
are `afui_request_host` with one method each. At most 32 host requests are
open at once.

An error is one JSON object, AFUI's one error shape, in both directions:
`code` and `message`, and optionally `hint`, `retryable`, `class` (one of
`invalid`, `denied`, `not_found`, `conflict`, `too_large`, `internal`,
`unprocessable`, `unsupported`, `unavailable`), `details` and `retry_after_ms`.
`afui_send_error ID ERROR` answers a request with it, and a `host_result` that
failed sets it in `AFUI_ERROR` (empty otherwise).

To run the approval example, set `program_path` to your absolute Bash
executable and pass the absolute example and `afdata` path in
`arguments`. Select `event_protocol: {"version": "1.0"}`, `renderer: "view"`
and `declaration.contract: "afui.view"`. Set `declaration.requires` to
`{"version": "1.0"}` and declare a default panel.
Serve the configuration with
`afui session serve-script --request-file /absolute/launch.json`.

Publishing JSON `null` stores a value. Use `afui_send_value_clear KEY [AUDIENCE]` to clear the key.

A `participant_refused` event carries the offered `participant_id` and an `error` object containing the failure sent to the connection.
