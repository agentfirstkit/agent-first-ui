# Standard questions

## Questions: options plus the person's own words

When the interaction is a few questions with suggested answers, use
`afui show ask`. Do not create a temporary program, server, or page for this
shape. Put everything the person needs to decide in the data: background goes in
context blocks (paragraphs, lists, code, local raster images, text tables,
diffs). Several related questions belong on one page, not in a series of windows.

```bash
afui show ask --data '{"questions":[{"id":"next","question":"What should happen next?","options":[{"id":"retry","label":"Retry","recommended":true},{"id":"details","label":"Inspect details"},{"id":"stop","label":"Stop"}]}]}'
```

For several questions and context, put the data in a UTF-8 JSON file and pass
`--data-file request.json` (or `--data-file -` for stdin), which has no argv size limit:

```json
{"context":[{"type":"paragraph","text":"Two proposed fixes are ready for review."}],"questions":[
  {"id":"scope","question":"Which fixes should be included?","multiple":true,"options":[{"id":"docs","label":"Documentation"},{"id":"validation","label":"Input validation"}]},
  {"id":"timing","question":"When should they be applied?","options":[]}
]}
```

Each context block names its `type`: `paragraph`, `code` and `diff` take
`text`; `list` takes `items`, an array of strings; `table` takes `columns`, an
array of strings, and `rows`, arrays of strings; `image` takes a local `path`
and a `title`. A page holds at most eight questions.

Question IDs and option IDs are stable answer keys: keep them unique yourself,
because the input schema cannot check that. `allow_custom` defaults to true; a
zero-option question is a written-answer question. Relative image paths resolve
from the command's working directory, not the data file's directory.

Give each option a stable ID and a human label; use descriptions for tradeoffs.
Mark your suggestion `recommended` rather than writing "(recommended)" into a
label; the page marks it in the label and preselects nothing. A question with
options offers its written answer as one more entry after them, and a
question without options is a written-answer box. Allow several choices only
when the choices genuinely combine. The person's own words are available by
default: do not add an "Other" option, and set `allow_custom` to false only when
the task requires a closed choice.

Only a `show_completed` result whose `action.name` is `submit` carries answers:
`result.answers`, one per question in question order. `action.context` carries the page's raw form state; read `result.answers`, not the context. Each `selected` entry has an
`option_id` and display `label`; `text` is the person's written answer, `null` when
there is none. In a multiple-choice question, text beside selections can express
an additional answer. Preserve the person's wording.

```json
{"kind":"result","result":{"code":"show_completed","contract":{"name":"ask","version":"1.0"},"action":{"name":"submit","source_component_id":"submit","context":{"answers":[{"choice":["docs"],"text":""},{"choice":null,"text":"After the tests pass"}]}},"result":{"cancelled":false,"answers":[
  {"question_id":"scope","selected":[{"option_id":"docs","label":"Documentation"}],"text":null},
  {"question_id":"timing","selected":[],"text":"After the tests pass"}
]}},"trace":{}}
```

`--render` prints the page's view request without starting a session or opening
a window; piping it into `afui show view --data-file -` shows the same page.
Waiting, `--detach` and delivery modes work as the skill's "Delivery and
waiting" section describes for every `afui show`.

A cancelled page (`result.cancelled` true), `show_closed` and `show_expired` have
no answers. Do not pick an option on the person's behalf, treat silence as
approval, or immediately reopen a cancelled question. A refusal on the page keeps
it open for correction; a `data_invalid` CLI error means fix the data first, and
its `path` says where.

The question page displays evidence for a judgment and collects choices and text.
Use its image, table, and diff context blocks for previews and comparisons; use a
Provider for domain operations, dynamic forms, or sustained interaction. Images
are local PNG/JPEG/WebP/GIF files, up to 8 MiB each, with stable titles such as
Image A; match ordinary option IDs to those titles. No arbitrary URLs, SVG,
HTML, or Markdown. The page reads each image while it is open, so keep the
files in place until the page ends. The page
does not execute commands or interpret option meanings.
