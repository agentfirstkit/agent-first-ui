# Write one surface

A surface is useful in one host pane. Start with its complete state shape and
provider-owned action/reply types. Write JSON schemas and choose a render
contract name and version for the declaration: they say which renderer draws the
surface, while `provider_slug` and `ui_kind_slug` say which surface it is and name its frontend pack directories.
Panel ids are opaque keys. Focus keys are opaque keys. Use `namespace:name` to avoid collisions. Focus identifies a
selection; it never carries the selected item's data. Split the surface into panels, each an independently mountable view of
the same session, and declare per panel only the keys it reads and requests.
Declare `cardinality: "singleton"` only when a host context should hold one
live session of the surface; the default is `multiple`. The host owns layout, tabs
and routing between surfaces.

## Files and launch configuration

Create a page directory with `index.html`, `app.js`, optional CSS and schemas.
The page loads AFUI's floor from `__afui/base.css` and its page kernel from
`runtime.js`, then loads its own trusted script. Use `afui.connect({onValue,
onFocus})` to render the values the provider publishes and
`runtime.request(payload)` for operations.
`runtime.requestFocus(values)` asks the host to change selection on behalf of
the panel named by the page URL's `?panel=` (read it with `afui.panel()`), or
the default panel. Pass
`{disposition: "new"}` or `"background"` only from a person's gesture, and only
for what `runtime.focusDispositions(keys)` lists; a Provider never asks for
anything but the ordinary opening. Do not draw a second window manager. Use stable `--afui-*`
theme tokens rather than inventing host-specific colors.

Create an absolute-path launch JSON file, mode `0600` if it contains credentials:

```json
{
  "event_protocol": {"version": "1.0"},
  "provider_slug": "inspector",
  "ui_kind_slug": "inventory",
  "context": "project-one",
  "page_directory_path": "/project/inventory/page",
  "program_path": "/project/inventory/.venv/bin/python",
  "arguments": ["-u", "/project/inventory/provider.py"],
  "environment_secret": {},
  "waits_for_decision": false,
  "declaration": {
    "contract": "inspector.inventory",
    "requires": {"version": "1.0"},
    "cardinality": "multiple",
    "schemas": {
      "state": "schemas/state.json",
      "action": "schemas/action.json",
      "reply": "schemas/reply.json"
    },
    "default_panel": "inventory",
    "panels": [{
      "id": "inventory",
      "title": "Inventory",
      "reads_focus": ["inspector:item"],
      "requests_focus": ["inspector:item"]
    }]
  }
}
```

`event_protocol` is the script protocol contract the script was written for:
`{"version": "1.N"}`, which `afui` satisfies when it implements the same major
version and a minor version of at least `N`. It is required: when `afui` does not
satisfy it, or the field is missing, the launch is refused before anything is
served, under `script_protocol_unsupported`, with what the script requires, what
`afui` offers and what is missing. Do not guess a version to make a launch pass;
update the script to the protocol `afui` implements.

Launch with `afui session serve-script --request-file /absolute/launch.json`.
`--request-file -` reads standard input; `--request-env VAR` and `--request-fd N`
are the other sources. There is no option that carries it on argv. The child inherits
no environment: explicitly list every needed credential or interpreter setting
in `environment_secret`. No ambient HOME, PATH or provider tokens are copied.
The program path must be absolute. The child starts in the page directory,
serves only loopback, and never opens a window. The ownership label is published
in the registry. A workspace host should keep module execution disabled until
explicitly enabled; authoring files does not authorize starting them.

## JSONL on the script's pipes

Use AFDATA's SDK builders, one JSON object per line, flushed after each write.
Every message has `kind`, its same-named payload and object-valued `trace`.
Runtime messages use `kind: "progress"` with `progress.event`:

| Direction | `event` | Other progress fields |
| --- | --- | --- |
| Into script | `request` | numeric `request_id`, `participant_id`, the page's `payload` |
| Into script | `message` | `participant_id`, the page's `payload` |
| Into script | `participants` | the current roster with `participant_id`, `role`, `remote`, `connected`, `visibility`, `caller`, and Provider-owned `content` |
| Into script | `participant_values` | each participant's latest `values`, by key |
| Into script | `participant_restarted` | `participant_id` that starts from nothing |
| Into script | `participant_fell_behind` | `participant_id` that needs a fresh snapshot after dropping downlink messages |
| Into script | `participant_refused` | `participant_id` and `error` (the same error object as `request_error`) of a connection the session declined before it was listed: its renderer cannot draw the session, or it asked for an undeclared panel. It never joined and is not retried; nothing is asked of the script |
| Into script | `watched` | page only: the `keys` the participants watch, as one union, once at the start and again on each change; publish a watched value when its key enters the union, since nothing is kept for a key nobody watches |
| Into script | `focus` | replacement `values` map; absent keys are cleared |
| Into script | `cancel` | numeric `request_id`; stop the corresponding work |
| Into script | `host_result` | outgoing host `request_id`, and `result` holding the answer under the method's name (`{"focus":{"accepted":true}}`, `{"open_external":{}}`) or `error`, the same error object as `request_error`; `ui_request_unsupported` when no host answers the method |
| Into script | `participant_progress` | page only: outgoing participant `request_id` and the participant's progress `payload` |
| Into script | `participant_result` | page only: outgoing participant `request_id`, and the participant's `payload` or `error` (`ui_request_timeout`, `ui_request_unhandled`, `ui_participant_left`, or why the request could not be opened) |
| Into script | `bytes_offered` | `offer_id`, and the `reference` (`ref_id`, `media_type`, `size_bytes`, `url`) to put in a value, message or answer, or `error` |
| Into script | `bytes_revoked` | `offer_id` of an offer made with `revoke_on_release` that a reader released; it is withdrawn |
| Into script | `bytes_chunk` | `read_id`, and `data_base64` with `end` (the source ended here), or `error`; `ui_bytes_connection_lost` may be read again |
| Out of script | `value` | `key`, JSON `payload` including `null`, optional `audience` |
| Out of script | `value_clear` | `key`, optional `audience` |
| Out of script | `message` | ordered `payload`, optional `audience` |
| Out of script | `start_participant` | page only: `participant_id` and its full state as `payload`, one ordered message; with `gated` it opens the gate for that participant |
| Out of script | `request_progress` / `request_result` | incoming `request_id`, typed `payload` |
| Out of script | `request_error` | incoming `request_id` and `error`: `code`, `message`, and optionally `hint`, `retryable`, `class` (one of `invalid`, `denied`, `not_found`, `conflict`, `too_large`, `internal`, `unprocessable`, `unsupported`, `unavailable`), `details` and `retry_after_ms`, the same error object every answer carries |
| Out of script | `session_waiting` | boolean `waits_for_decision` updates the live session’s advertised waiting state |
| Out of script | `host_request` | rising numeric `request_id` and `method`, one key naming the host method with its body: `{"focus":{"values":{...},"panel":"..."}}` (default panel when `panel` is absent) or `{"open_external":{"url":"..."}}` |
| Out of script | `host_cancel` | `request_id` of an open host request; it is withdrawn, the host is told, and no `host_result` follows |
| Out of script | `participant_request` | page only: rising numeric `request_id`, `participant_id`, `payload` and `timeout_ms`: ask one participant and wait for its single answer |
| Out of script | `participant_cancel` | `request_id` of an open participant request; it is withdrawn, the participant is told, and no `participant_result` follows |
| Out of script | `bytes_offer` | rising `offer_id`, `media_type`, `source` (`{"memory":{"data_base64":...}}`, `{"file":{"path":"/absolute"}}` read by position, or `{"growing":{"sequential":false}}`) and optional `revoke_on_release` |
| Out of script | `bytes_append` / `bytes_finish` | `offer_id` of a growing offer, and `data_base64` to add |
| Out of script | `bytes_withdraw` | `offer_id`; its reference no longer resolves |
| Out of script | `bytes_read` | rising `read_id`, `participant_id`, the `ref_id` the participant offered (a `FileInput` entry's `ref`), `offset` and `max_len` |
| Out of script | `bytes_read_cancel` | `read_id` of an open read; no `bytes_chunk` follows |
| Out of script | `bytes_release` | `participant_id` and `ref_id` the script no longer needs |

An `audience` says whom a value or a message is for, the same way for both: an
object with one key, `{"all":{}}` (also what an absent audience means),
`{"watching":{"key":"..."}}` for the participants watching that key, or
`{"participant":{"participant_id":"..."}}`. A value to watchers publishes a watched value
for `runtime.watch(key)`, separate from the shared value `onValue` sees, and its
audience names the value's own key.

`session_waiting` leaves the session open. Send `true` when a person needs to act and `false` once the outstanding work has been acknowledged. The launcher’s `waits_for_decision` sets the initial value.

`request_result` and `request_error` finish that request. A late reply to a
cancelled request is ignored. What the script opens itself (host requests,
participant requests, byte reads, offers) it numbers, each kind rising on its own for
the script's lifetime; more than 32 open host requests, participant requests or byte
reads at once ends the session. Values and messages have no ordering
relationship to each other: data that depends on each other belongs in one of
them.

A page that applies ordered messages to state it builds up sets `"gated": true`
in the launch configuration: a participant that starts from nothing then hears no
ordered message until the script answers `participant_restarted` or `participant_fell_behind` with
`start_participant`, so it never applies a change to state it does not have yet. A
view renderer gates every viewer itself and takes no `gated`.

Offers need a `bytes_policy` in the launch configuration
(`{"max_bytes":1048576,"media_types":["image/png"]}`): without one a page offers
nothing, and a view renderer keeps its own image policy. Bytes never travel in
a value or a message; put the reference there and let the viewer read it.

For Python, install the published `agent-first-data` package in the selected
interpreter's environment. Use its builder rather than writing another envelope:

```python
import json
import sys
from agent_first_data import json_progress, validate_protocol_event

def send(event, **fields):
    frame = json_progress({"event": event, **fields}).build().to_dict()
    print(json.dumps(frame), flush=True)

send("value", key="state", payload={"items": []})
for line in sys.stdin:
    frame = json.loads(line)
    validate_protocol_event(frame, strict=True)
    message = frame["progress"]
    if message["event"] == "request":
        send("request_result", request_id=message["request_id"], payload={"saved": True})
    elif message["event"] == "focus":
        selection = message["values"]
        # Load selected data in the provider, then publish the complete value.
```

These pipes are provider IPC; domain values reach the script intact. Public CLI
readiness/log output uses AFDATA redaction. Do not put credentials in prose or
argv. Write diagnostics as AFDATA `log` events on stdout; raw stderr is a protocol
error. Each JSONL line is bounded to 1 MiB. A mistake in one event refuses that
event only: `afui` writes a `log` event with the refusal's `code` and the session
goes on. The codes are `script_event_unknown` (an event this renderer has none of),
`script_event_invalid` (a field the event needs is missing or wrong),
`script_id_not_increasing` (a request, read or offer of the script's own whose
number did not go up), `script_request_unknown` (an answer to a request the
script was never given, or naming something of its own it never opened), and
the session runtime's own code when the runtime would not do what the event
asked (such as `runtime_participant_unknown` for a participant that is not there). Text that is not JSON, an invalid AFDATA
event or a line over the limit ends the session. A terminal AFDATA `result` completes the surface, a terminal
`error` fails it, and script exit ends it. Explicit session close also stops and
reaps the child. Do not leave a background server behind.

## Draw with view instead of a page

A script that needs only standard components (text, fields, choices, buttons,
lists, cards) can send view messages instead of serving a page. AFUI then
owns the renderer page, checks every message against the catalog, hands its
panel's view whole to a viewer that starts over, and a host with a native view renderer
draws them as native views. Set `"renderer": "view"`, leave out
`page_directory_path`, and declare the render contract `afui.view`. Everything else in the
declaration is yours, as for a page: any number of panels, each with its own title
and focus keys. Declaring another render contract is refused at start:

```json
{
  "event_protocol": {"version": "1.0"},
  "provider_slug": "inspector",
  "ui_kind_slug": "inventory",
  "renderer": "view",
  "context": "project-one",
  "program_path": "/usr/bin/python3",
  "arguments": ["-u", "/project/inventory/provider.py"],
  "declaration": {
    "contract": "afui.view",
    "requires": {"version": "1.0"},
    "default_panel": "surface",
    "panels": [{"id": "surface", "title": "Inventory", "requests_focus": ["inspector:item"]}]
  }
}
```

Each declared panel has a view of its own, with its own components and data model, and
messages go to one panel: name it with `panel` on the `view` event, or leave it out
for the default panel. A viewer sees only the panel it mounted. A `panel` the
declaration does not list is refused like any other invalid batch, so declare the panels
before sending to them; to empty a panel's view, send a `replace` with no messages
rather than inventing a delete.

A renderer that draws the session must implement the catalog version it was built with; one
that does not is declined with a code of its own and told which side has to update, and a
host reads the session's `requires` before it connects and opens the session's web page
instead. You do not choose the version and have nothing to negotiate: write for the
catalog `afui` ships.

The child starts in the working directory of `serve-script`. On the pipes, view
replaces values and page requests:

| Direction | `event` | Other progress fields |
| --- | --- | --- |
| Out of script | `view` | `messages`, ordered view messages, each applied on its own, for the optional `panel` (the default panel when it names none); a view starts empty, and what it shows is mounted by `update_view` `content` |
| Into script | `view_rejected` | `message` saying why the messages were refused; the view keeps what it showed; also sent for a `panel` the declaration does not list |
| Into script | `action` | numeric `request_id`, `participant_id`, the view `payload` (`name`, `context`, …), the `panel` the viewer mounted and its `data_model`: what the script wrote with every edit that viewer made before the action laid over it |
| Into script | `edit` | `participant_id`, `panel`, `path` and `value`: a person changed a value; nothing is asked of the script, which writes it into the view if everyone should see it |
| Out of script | `request_progress` / `request_result` | incoming `request_id`, `payload`; the renderer shows only the payload's `message` |
| Out of script | `request_error` | as for a page |
| Into script | `fault` | `participant_id`, `panel`, `fatal`, `code`, `path` and `message`: a renderer reported a condition of its own; `fatal` says the viewer can no longer see the view; nothing is asked of the script |
| Both | `focus`, `host_request`, `host_cancel`, `host_result` | as for a page |
| Both | `bytes_offer`, `bytes_offered`, `bytes_append`, `bytes_finish`, `bytes_withdraw`, `bytes_revoked`, `bytes_read`, `bytes_chunk`, `bytes_read_cancel`, `bytes_release` | as for a page; a `FileInput` value is a list of `{name, ref}`, and its `ref` is read from the `participant_id` of the `edit` or `action` that carried it |
| Out of script | `session_waiting` | as for a page |

Shape the view by what the person does with it. What the view's `content` mounts decides the kind of panel: one `List` or
`Table` is a collection, one `Form` or `Section` grouped fields, several components a set of segments, and the
panel's own actions go in the toolbar (`update_view`), not among the content. Make each entry an `Item` with a
`primary_action`, not a row of buttons; make each submission one `Form` whose `primary_action` submits it, and
write a field's rule once, on the field. To take a person to something another panel shows, use a `focus` action
and let the host choose how it opens; use an `event` action only when the script must do work, and
`Table.selection` only to hold a pick. Which tab is selected is the viewer's own; a tab the script offers only
sometimes is a `Tab` whose `visible` is bound to the data model. Prose that comes from a person or a model is `Markdown`, which
interprets nothing but plain formatting; `Text` shows a value exactly. A file the person chooses arrives as a
byte reference to read, not as bytes in the data.

Everything outside the event mapping is the same as for a page, including
`waits_for_decision`, the focus events, `cancel`, `participants` and the refusal of a
single mistaken event. Panels are not separate interfaces: every viewer of every panel is shown the same
messages, and a focus `host_request` names the panel it asks from, defaulting to the
declaration's default panel. Keep changing values in the data model and update them with
`update_data_model` at a path, dropping a row with `{"update_data_model":{"remove":["/rows/2"]}}` rather than
writing the list again, so what a person is typing in a later row stays on that row; send `update_components`
only when the structure changes. The message shapes and the catalog are the same as for
`afui show view`; see [show.md](show.md).

## Provider SDKs

Use the Python package or the Go or TypeScript module for Page and View scripts.
The SDKs own JSONL framing, request cancellation, and the limit of 32 open host
requests, participant requests and byte reads.
Use the Bash helper for a serial Provider that reads and replies to one request
at a time. Each runs as the child of the same `afui session serve-script`
command.

The AFUI source repository contains installation instructions and examples in
`python/`, `go/`, `typescript/`, and `bash/`. Its
`spec/afui-script-v1/` directory contains the launch and event schemas and
the conformance cases, and `spec/primitive-coverage.json` says which runtime
primitives the script protocol and each helper can express, and why the others
are missing. Run `scripts/test.sh provider-sdks` from the source repository to
exercise all four against the real host.

## Check the result

Check `afui host list --context project-one` and the declaration. Exercise
requests, focus clearing, cancellation, reconnect and script exit through the real
runtime. Capture the running provider page in the actual host or browser and
inspect the screenshot at a small and large viewport. Record visual checks that
were not run; a protocol test does not prove the page's layout. In the AFUI
repository, `scripts/test.sh script-provider` exercises the neutral Python
fixtures for a page and a view script and their credential boundary, and
`scripts/test.sh native-client` exercises surfaces through both page and native
clients, directly and behind real proxies.
