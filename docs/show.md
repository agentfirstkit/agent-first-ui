# Show a person a page from your data

`afui show` renders a **template** from the data you give it and puts the page in
front of one person. The page is view 1.0. The person acts on it, the template
decides which action is the answer, and one result comes back.

```sh
afui show ask --data '{"questions":[{"id":"next","question":"What should happen next?","options":[{"id":"retry","label":"Retry","recommended":true},{"id":"stop","label":"Stop"}]}]}'
```

The `view` preset shows the view messages you write. The `afui` command also
includes `ask`, the standard question template; it is part of the `cli` feature.
A library that links the `template` feature has the `view` preset only, and
supplies its own template packs for anything else.
Use `afui template list` to see the presets and template packs available.

## What a template is

A template is a directory:

| File | What it is |
| --- | --- |
| `template.json` | `{"contract": {"name":"ask","version":"1.0"}, "view": "1.0"}`. Required. |
| `request.json.j2` | Renders the data into the request: `messages`, optional `assets` and `title`. Required. |
| `input.schema.json` | A JSON Schema the data must satisfy, checked before anything opens. Without it the data only has to be a JSON object. |
| `submit.schema.json.j2` | Renders a JSON Schema from the data; an action the page sends back must satisfy it, or it is refused and the page stays open. Without it every action is accepted. |
| `result.json.j2` | Renders the result the caller receives from the data and the action. Without it the result is the action's `context`. |
| `snapshot.html.j2` | Renders the snapshot a host shows for the session. Without it the host's generic snapshot is used. |

Templates are [MiniJinja](https://docs.rs/minijinja). In the JSON files every
`{{ value }}` is written as one complete JSON value, quoted and escaped as JSON
needs, so what the data says cannot add structure to the output: write
`"text": {{ title }}`, not `"text": "{{ title }}"`. A name the data does not
define is an error. Test for one with `is defined`. The snapshot is HTML and
escapes what it prints.

What a template renders is checked like a request written by hand: it must be
view 1.0 messages that follow the catalog, inside the limits. A template can do exactly what a caller writing view directly could.

Every component has a non-empty opaque `id` of up to 256 UTF-8 bytes.
A reference to a component follows the same key rules. A component or function name is a
bare name from the catalog: a name carrying a namespace prefix (`acme.Gauge`,
`acme:format`, `acme/format`) is refused with `view_name_namespaced`, whether or
not anything defines it. Any other fault in a view message names the rule that
broke, as the error's own `code` (`view_component_unknown`,
`view_function_unknown`, `view_property_unknown`, `view_property_missing`,
`view_value_invalid`, `view_component_id_invalid`, `view_message_invalid`,
`view_data_model_invalid`, and so on), and the JSON Pointer where it broke,
never the value. A template declaring another view version is
`view_version_unsupported`.

### The contract

`contract` contains the opaque `name` and a `version` written as `major.minor`.
It describes what the template takes (`input.schema.json`) and gives back
(`result.json.j2`). A layout variant can keep the same contract under a
different template slug. A template serves the requested contract when the
name and major version match and its minor version is at least the requested
one. Pass `--expect-contract-name ask --expect-contract-version 1.0` to check
both fields before anything opens. The result carries the contract object.

In the raw submit `action.context.answers`, a single-choice answer has a string
or `null` in `choice`. A multiple-choice answer keeps an array of strings.
Version `1.0` of the `ask` result exposes `answers[].selected` as a list in both cases.

`view` is the view version the messages are written for. This build renders `1.0`
and says so in `afui --version`. A template declaring another version is refused
with `view_version_unsupported` at `/view`.

### Where a name is found

A template is one kind of trusted directory pack, found and trusted exactly
as a [frontend override](providers.md#what-an-override-may-and-may-not-do) is.
`afui show NAME` looks in the workspace's `.afui/templates/NAME`, then in the
global configuration's `templates/NAME`; the first place with a directory by
that name supplies the template, and files are never mixed between those two.
Each file it supplies stands in for the file of the same name of the preset
called `NAME`, when there is one, and a file it leaves out is the preset's —
so a workspace `ask` that changes only `request.json.j2` keeps the preset's
schemas and result. A name with no directory is the preset's.

A workspace template is another person's checkout until someone trusts it. It
does nothing until `afui template enable NAME`, and any change to any file in it
withdraws that: the name resolves as if the directory were not there, and when
nothing else supplies it `afui show` fails with `template_untrusted`. A global
template is the user's own configuration and needs no enabling. `--safe-mode`
uses the presets only. `afui show --template-dir PATH` with data uses that directory with no name lookup
and no trust step, because it is exactly as trusted as the data you pass.

```sh
afui template list                          # what can be named
afui template init polite-ask --from ask    # copy a template to start from
afui template check polite-ask              # contract, view version, trust (--scope global for the global copy)
afui template enable polite-ask             # trust the workspace copy as it is now
afui template diff polite-ask               # workspace against global
afui template disable polite-ask
```

`init` copies a whole template into the workspace (`--scope global` for the global
configuration). The copy is yours: it does not follow the preset when AFUI
changes.

## Data, delivery and results

The data is supplied by exactly one option: `--data JSON` (the value itself),
`--data-file PATH` (the whole file; `-` is standard input), `--data-env VAR` or
`--data-fd N`. To pass one value out of a larger document, read it first and pipe
it in: `afdata read FILE /POINTER | afui show NAME --data-file -`. Sources are
capped at 16 MiB and a rendered request at 1 MiB. Relative asset paths resolve
from the working directory.

`--mode window|link|hosted` uses the delivery resolver, including
`AFUI_LAUNCH_FILE`. A `hosted` page requires a writable session registry.

`--render` prints the rendered request and stops: nothing opens, no credential is
issued. What it prints is the input of the `view` template, so
`afui show ask --data ... --render | afui show view --data-file -` shows the same
page. `--render` cannot be combined with `--mode` or `--detach`.

The readiness progress event has `phase: "show_ready"`, the contract, the session
ID and the resolved delivery facts. It never carries the data. Only link delivery
publishes its handoff URL, through the existing readiness helper.

The terminal result:

| `code` | Meaning | Fields |
| --- | --- | --- |
| `show_completed` | an action the template accepted ended the page | `contract`, `action` (`name`, `source_component_id`, `context`), `result` |
| `show_closed` | a person closed the window, or the session was ended from outside | none |
| `show_expired` | the attention policy lapsed | none |

All three are successful interactions (exit 0). Taking a cancel button is just
another action: the caller reads `action.name`. Setup, validation and transport
failures are structured errors with exit 1; CLI grammar errors keep exit 2.

The error codes say which part is at fault: `template_*` for the template itself
(`template_not_found`, `template_untrusted`, `template_invalid`,
`template_render_failed`, `template_contract_mismatch`), `data_invalid` for data
the input schema refuses, with a JSON Pointer `path` and never the value, and
`view_*` for what the template rendered (the rule that broke, such as
`view_component_unknown`, with the path of the fault; `view_asset_unreadable`,
`view_request_too_large`, and so on).
`submit_invalid` is the refusal shown to the person on the page; it names the
place in the submitted action, never the text.

### The session ends when the template accepts an action

The page sends actions and data to AFUI's Provider; the Provider decides whether
that is enough. For `afui show`, the Provider is the template: the first action
that satisfies `submit.schema.json.j2` (or any action, when there is none) ends
the session, and the page closes. A refused action leaves the page open with the
reason, so the person can correct it.

### Waiting without holding a command open

`afui show` blocks until the page ends. A caller whose commands have a time limit
uses `--detach`: the page runs in a background process and the command returns as
soon as it is ready. The data goes to the worker over stdin, never argv, and the
worker reads every image before reporting readiness, so after `show_started` the
source files may be removed:

```json
{"kind":"result","result":{"code":"show_started","contract":{"name":"ask","version":"1.0"},"frontend_id":null,"mode":"hosted","session_id":"4181c256…"},"trace":{}}
```

The result carries the contract, the frontend ID (`null` without an override) and
the resolved delivery facts, and never the data. `afui session wait <session_id>` returns the terminal result `afui show` would
have printed. With `--timeout-s N` it stops after N seconds and reports
`show_pending` with `waiting_s`, the page still open. Omit the flag or use `0` to
wait until it ends; negative values are CLI errors. A result is collected once:
a later wait returns `show_not_found`. The worker records its ending in an
owner-only directory beside the session registry, so `--detach` is refused with
`show_detach_unavailable` when that registry cannot be opened. The worker leaves the caller's process group, so a caller that kills
its command on timeout does not take the page with it. AFUI does not remind the
person: it does not know where they are.

Window failures keep AFUI's error kind with a `show_` prefix: a nonzero or
signal exit is `show_window_wait_failed`, and a successful exit without a page
request carrying this launch's query ID is `show_window_unavailable`. A
successful exit after the page arrived is `show_closed`, which supplies no result
and implies no consent.

## The `ask` template

An agent often needs a person's answer to a few questions, each with suggested
answers, while leaving room for something the list did not anticipate. `ask`
owns that interaction: background context, one to eight questions, one answer
per question. It displays evidence for a judgment and collects choices and text.
Domain operations, dynamic forms and sustained interaction belong in a template
of your own or a Provider page. Nothing the person answers is ever executed, and
the page renders no Markdown or HTML.

The data is `context` (optional) and `questions`:

```json
{"context":[
  {"type":"paragraph","text":"The review found two issues."},
  {"type":"table","columns":["ID","Status"],"rows":[["A","Ready"]]}
],"questions":[
  {"id":"scope","question":"Which should be fixed?","multiple":true,
   "options":[{"id":"readme","label":"README"},{"id":"subject","label":"Subject","description":"The session subject"}]},
  {"id":"when","question":"When to release?","allow_custom":false,
   "options":[{"id":"now","label":"Now","recommended":true},{"id":"later","label":"Later"}]}
]}
```

An option has a stable `id`, a human `label`, an optional `description` and an
optional `recommended` flag. A question has an `id`, the `question` text, its
`options`, optional `multiple` (several choices) and optional `allow_custom`
(default `true`). Context blocks are `paragraph {text}`, `list {items}`,
`code {text}`, `image {path,title}`, `table {columns,rows}` and `diff {text}`.
Images are local files offered to the page as the session's assets: the
extension names the media type, the session's bytes policy admits PNG, JPEG,
WebP and GIF images (with common video and audio types) up to 8 MiB each, URLs
and SVG are refused, and the page gets a controlled reference, never a local
path.

The input schema holds these bounds, and unknown fields and block types are
refused:

| Item | Bound |
| --- | --- |
| questions | 1–8 |
| question text | non-blank, at most 8192 characters |
| options per question | 0–32; none requires `allow_custom` true; at most one `recommended` |
| IDs | 1–64 ASCII letters, digits, underscores or hyphens |
| option label / description | non-blank label up to 1024 characters; description up to 4096 |
| context | at most 32 blocks; paragraph and code up to 8192 characters; lists of 1–32 items up to 1024 |
| table | 1–32 columns, up to 128 rows; headings non-blank, cells up to 1024 |
| diff | non-blank, up to 65536 characters |
| written answer | at most 16384 characters |

A schema cannot say that IDs are unique or that every table row is as long as
its columns, so those are left to whoever writes the request; a repeated ID makes
the result ambiguous.

The page shows the context, then the questions. A single-choice question takes one
option or the person's own words, never both; a multiple-choice question may
combine them. Recommended options are marked in their label and never
preselected. Written text is kept exactly as typed, and blank text counts as no
answer. A submission that does not satisfy that is refused with the place of the
fault and the page stays open. Cancel needs no answers.

The result of a submitted `ask` page:

```json
{"kind":"result","result":{"code":"show_completed","contract":{"name":"ask","version":"1.0"},
 "action":{"name":"submit","source_component_id":"submit","context":{"answers":[
  {"choice":["readme"],"text":"Also check the skill"},{"choice":"now","text":""}]}},
 "result":{"cancelled":false,"answers":[
  {"question_id":"scope","selected":[{"option_id":"readme","label":"README"}],"text":"Also check the skill"},
  {"question_id":"when","selected":[{"option_id":"now","label":"Now"}],"text":null}
 ]}},"trace":{}}
```

`selected` lists the chosen options with their labels, in the order chosen, and
`text` is the person's own words, `null` when they wrote none. A cancelled page has
`{"cancelled":true,"answers":[]}`. The registry subject of a page is the first
line of its first question, shortened to 80 characters.

## The `view` template

`afui show view --data` takes `messages` (view messages, which build the one view the page shows), optional `assets`
(opaque keys to local files, each offered to the page as a byte offer under the session's bytes
policy and referenced as `asset:<name>` from any URL property — an Image, a Video or its poster, an
AudioPlayer — written literally or bound from the data model) and
optional `title` (what the host calls the page, 1–80 characters). With no submit
schema the first action ends the session and the result is its context.

```json
{"messages":[
  {"update_components":{"components":[
    {"id":"label","component":"Text","text":"Ready?"},
    {"id":"button","component":"Button","label":"Done","action":{"event":{"name":"done"}}}
  ]}},
  {"update_view":{"content":["label"],"primary_action":"button"}}
],"title":"Review"}
```

The page renders the AFUI catalog: Text (shown literally; `heading` 1, 2 or 3 makes it
a heading of that outline level), Link (an `http`, `https` or `mailto` address that opens outside the page), Image (`figure`, `avatar`, or `banner`), Icon, Video, AudioPlayer, List, FactList (labels and values for one record),
Tabs (each a Tab), Section, Form, Item, Menu, Markdown, Button (with a visible `label` and optional `icon` by
default, or `icon_only: true` with `icon` to use the label as an accessible name
and tooltip. The optional `confirm` opens a dialog, and the independent
`danger` variant highlights destructive actions),
TextInput, BooleanInput, ChoiceInput (options can include secondary `description` text), NumberInput, DateTimeInput, FileInput, Table (including optional status columns), CodeBlock, Progress, Badge, Callout
and Disclosure, with the catalog's functions (`required`, `regex`, `length`,
`numeric`, `email`, `and`, `or`, `not`, `format_string`, `format_number`,
`format_currency`, `format_date`, `format_elapsed`, `pluralize`, `eq`, `lt`, `lte`, `gt`,
`gte`, `contains`, `if`, `index`,
`format_quantity`). A List shows its `empty_text` while it has no item.
Schema errors name a JSON Pointer without echoing the rejected value. A message
names no catalog and no version: a session has the one catalog.

Use `afui view catalog` to inspect the installed binary’s catalog offline. Pass
`/components/Button` for a component schema or
`/functions/format_string/properties/args` for a function’s argument schema.

Declare field validation with `@checks` on the field. Each failed check appears below it on a separate line and is included in the field’s accessible description.

Keep values such as byte counts and timestamps in the data model. Use
`format_quantity` for quantities and a Table column's `text` for formatted
cells. Abbreviated values expose their exact value on hover, and sorting
compares underlying values by default. A column with `level` uses Badge presentation and sorts by the displayed text. Set `sortable: false` for a composed column
without a model key to sort by. See the [values and sorting contract](providers.md#values-units-and-sorting).

External media is blocked. A reload shows what the person had entered. Presentation overrides
follow the `afui` / `show` frontend contract and cannot supply behavior.

A Rust program serving view itself draws its session with a [`ViewRenderer`](providers.md#view-sessions-messages-and-actions)
rather than a template.
