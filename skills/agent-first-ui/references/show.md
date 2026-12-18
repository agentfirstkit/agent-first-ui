# Templates and view pages

`afui show NAME --data ...` renders a template from your data and shows the page
to one person. The built-in templates are `ask` (see [questions.md](questions.md))
and `view`, which takes view 1.0 messages exactly as you wrote them. Use `view`
when a person needs an interface beyond a few questions and options. Write
against the AFUI catalog; a message names no catalog and no version.

## A view page

`afui show view --data` takes `messages`, optional `title` (what the host calls
the page, 1–80 characters) and optional `assets`, which map names (opaque keys, such as `logo`) to local
files referenced as `asset:<name>` from a URL property — an Image's or
AudioPlayer's `url`, a Video's `url` or `poster` — written literally or bound
from the data model. The extension names the media type; images, common video
and audio types up to 8 MiB each are offered, and the files are read while the
page is open, so keep them in place until it ends. External media is blocked. Messages build the one view in order: `update_components` adds or
replaces components by `id`, `update_view` mounts what the page shows in its
`content` slot, and `update_data_model`
writes a value at a JSON Pointer `path` (an empty pointer replaces the whole model). Every
update changes only what it gives; take something away with its `remove` (ids,
pointers or slot names), never with a null, which is stored as a value. An input
whose path holds nothing shows nothing chosen, so write no placeholder for it. Bind a
component to the model root with `{"@path": "/pointer"}`. In a Table column,
`{"@item": "/name"}` reads the current row.

```json
{"title":"Disk usage","messages":[
  {"update_components":{"components":[
    {"id":"summary","component":"Text","heading":1,"text":"Largest directories"},
    {"id":"table","component":"Table","rows":{"@path":"/rows"},"row_key":"path","columns":[
      {"key":"path","label":"Path"},
      {"key":"size_bytes","label":"Size","text":{"@call":"format_quantity","args":{"value":{"@item":"/size_bytes"},"unit":"byte"}}}
    ]},
    {"id":"done","component":"Button","label":"Done","action":{"event":{"name":"done"}}}
  ]}},
  {"update_view":{"content":["summary","table"],"primary_action":"done"}},
  {"update_data_model":{"value":{"rows":[{"path":"target","size_bytes":5368709120}]}}}
]}
```

The catalog's components are Text, Link, Image, Icon, Video, AudioPlayer,
List, FactList, Tabs, Tab, Section, Form, Item, Button, Menu, TextInput, BooleanInput,
ChoiceInput, NumberInput, DateTimeInput, FileInput, Table, CodeBlock, Markdown, Progress, Badge, Callout
and Disclosure; `afui view catalog /components` is the authoritative list. A Button's optional `confirm` opens a dialog first; `variant: "danger"`
marks a destructive action. Declare field validation with `@checks` on the
field rather than drawing error text yourself. Validation functions belong in
`@checks` only; write conditions such as `visible` with `eq`, `lt`, `lte`, `gt`,
`gte` or `contains`. The catalog says nothing about
size, colour or position. When a message is refused, `view_message_invalid`
names the JSON Pointer of the fault; run `--render` to check data before
opening anything.

Keep raw numbers, booleans, ISO timestamps, and null in the model. Use AFDATA
suffixes for quantities with units and JSON numbers for counts. Display
quantities with `format_quantity`, and use a Table column's `text` to evaluate
display text in the row's scope. Sorting uses the raw value under the column's
`key`; set `sortable: false` for a composed display column without a backing
value. Abbreviated values show the exact value on hover.

Without a submit schema the first action ends the page, and `show_completed`
carries the action (`name`, `source_component_id`, `context`) with its context
as the result. Name the action that means "done"; a cancel button is just
another action the caller reads by `action.name`.

## View catalog

[view-catalog.md](view-catalog.md) lists every message, component, property and
function with how to write them. Run `afui view catalog` for the machine-readable
catalog used by this installed binary.
Pass a JSON Pointer for a targeted read, for example
`afui view catalog /components/Button` or
`afui view catalog /functions/format_string`. Read `/authored` (the messages you write), `/components` or
`/functions` to discover names. To follow a local schema reference such as
`#/$defs/ComponentCommon`, pass the pointer without the leading `#` and quote it
in the shell, as in `afui view catalog '/$defs/ComponentCommon'`.

The result’s `catalog_version` is the bundled View contract version. Its
`pointer` identifies the selected subtree and `value` contains that subtree
with the original schema keys. A missing path returns
`view_catalog_path_not_found`. The generated reference is
[view-catalog.md](view-catalog.md); offline, `afui view catalog` prints the same
catalog (`afui --docs` prints the CLI reference, not the catalog).

## Templates of your own

Reach for a template of your own when the same page will be asked for more than
once with different data: write the page once and let the caller supply only the
data. `afui template init NAME --from ask` copies a whole template to start from;
the copy stays yours when AFUI changes. A name is looked up in the workspace's
`.afui/templates/`, then the global configuration; the first directory found
is the template, and each file it supplies stands in for the same file of the
preset of that name, if any — the trusted-pack overlay frontends use too.

A workspace template has to be enabled (`afui template enable NAME`) before it
is used; until then it does nothing (with nothing else by that name, `afui show`
fails with `template_untrusted`), and any change to it withdraws the trust. Do not enable a template you have not read, because
it decides what the person sees. A global template is the user's own
configuration and needs no enabling. `afui show --template-dir PATH` with data uses the supplied directory
without name lookup or workspace trust checks. A template can do what you could do by writing view
directly, and no more.

Declare the contract you expect with `--expect-contract-name NAME --expect-contract-version MAJOR.MINOR` when
you rely on a template's result shape: a template of another name or major
version, or an older minor version, may answer differently, and the mismatch is
reported before anything opens. `--render`
shows what a template would put in front of the person without opening it.

The first action the template accepts ends the page. A refusal on the page is
shown to the person and the page stays open. An error identifies a path without
repeating its value. A reload shows what the person had entered. Presentation
overrides follow the `afui` / `show` frontend contract in
[frontends.md](frontends.md); they cannot supply behavior.
