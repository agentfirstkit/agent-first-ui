# View renderer contract

This is what a renderer owes AFUI. It is written for anyone who draws an AFUI
declarative session: the built-in web renderer, and renderers that a host
implements natively. The view protocol does not say these things, and AFUI
depends on them, so they are written down here and checked by a shared set of
fixtures instead of being rediscovered one renderer at a time.

The words MUST, MUST NOT and SHOULD carry their usual meaning. Every MUST has an
id of the form `R-AREA-n`. Ids are stable: they are never renumbered or reused,
and a rule that goes away leaves its id retired. A fixture names the ids it
verifies in `covers`, and every id is covered by at least one fixture.

## What the contract covers

A session has one runtime channel and one declaration. Which panels it has and
what they are called is the session's business. A renderer is a parameter of the
session, and it only draws what the session sends. This contract covers what a
renderer does with the content of one session: the messages it receives, the
person's input it holds, the actions it sends, and the faults it reports.
Delivery, credentials, expiry and the session's outcome are not the renderer's
concern.

**Every message has its shape in the catalog.** `catalog.json` beside this file
gives the shape of every message of a view in a table for each producer:
`authored` is what a Provider writes; `session` is what a renderer receives,
which is the Provider's messages with what the session adds to them (the
`revision` of a write, the `revision` and `edits` of a replacement) and the
messages the session sends of its own (`edits_refused`); `renderer` is what a
renderer sends back, the ordered messages `edit` and `fault` and `action`, the
body of a request. `#/$defs/SessionMessage` and `#/$defs/RendererMessage` are
one message of each direction. This contract says what a renderer does with them;
the tables say what they are, and a renderer needs nothing else to read or write
them.

**A connection draws one view.** Each panel of a session has a view of its own,
with its own components and its own data model, and a viewer mounts one panel:
the one it names in the `panel` of the viewer role its hello takes (see the
[session protocol](../afui-session-v2/session.md#connections-and-roles)), or the
declaration's default panel when it names none. The session sends a viewer only
the messages of that panel's view, so a renderer holds exactly one view, and no
message names a panel or a view. A host that shows several panels opens one
connection for each.

Terms used below:

- A **view** is one tree of components with its own data model. It starts
  empty: no components, and an empty object for a data model.
- A **message** is one operation on the view: update its components, update its
  data model, update its own toolbar slots.
- An **incremental message** is one operation, applied on its own to what the
  renderer is showing.
- A **replacement** is one message that carries the messages that build the
  whole view from an empty one. The session sends one when a viewer starts or has
  to start over, and when it replaces the whole view, which is also how a view
  is emptied: a replacement with no messages leaves it empty.
- An **edit** is a change a person makes to a value that is bound to the data
  model.
- **Local UI state** is state that belongs to the view and not to the data.
- A **fault** is a condition the renderer reports to the session.

## Connection and replay

**R-REPLAY-1** A replacement is one message, and a renderer MUST read the whole
view from it: the messages it carries, applied in order to an empty view, build
the display, and a replacement whose messages are none leaves the view empty, so
that nothing is displayed. How a message too large for one frame of the
transport reaches the renderer is the transport's concern, not the view's: a
renderer is handed a replacement only once it is whole.

**R-REPLAY-2** A renderer MUST swap the display in one step from the view it
showed to the view a replacement builds. Nothing of the old view is left
afterwards, and nothing of the new one is shown before it is built.

**R-REPLAY-3** A renderer starts out waiting for a replacement, and goes back to
waiting when the runtime reports that this viewer must start over (a restart).
While it waits, the renderer MUST ignore every message that is not a
replacement. It MUST keep showing what it showed, and it applies nothing until a
replacement arrives.

**R-REPLAY-4** When a dropped connection resumes and the runtime does not report
a restart, the renderer MUST NOT rebuild, clear or reset anything. The view, its data
model, local UI state and the person's edits stay as they were.

A message the renderer receives from the runtime is an object with one key that
names it. It is an operation on the view (`update_components`, `update_data_model`,
`update_view`), applied on its own to what the renderer is showing, or a replacement:

```json
{"replace": {"messages": [
  {"update_data_model": {"value": {"name": ""}}},
  {"update_components": {"components": [{"id": "greeting", "component": "Text", "text": "Hello"}]}},
  {"update_view": {"content": ["greeting"]}}
]}}
```

The messages of a replacement are operations on the view; they build it from an
empty one. A view is not created or deleted: it is built by operations, replaced
whole, and emptied by a replacement with no messages. There is no version and no
catalog on a message: a session has one catalog, and no message names a view
or a panel. The renderer reads the restart as the runtime's `onRestart` signal.

## Panels

Only a viewer mounts a panel. It mounts its named panel or the declaration's
default panel. A host continues to push focus and answer host requests without
receiving the panel's handover or View updates.

**R-PANEL-1** A connection that mounts a panel the session does not declare is
declined under the [session protocol](../afui-session-v2/session.md#viewer-admission)
with `ui_panel_undeclared`. The renderer uses `view_panel_missing` with
the panel name in `details.panel`. The refusal is not a message of the view; the renderer reads it
from the end of its connection, as the runtime's closed state with its error, whose
code and details say why. A renderer MUST then draw no view, MUST show the person one sentence that
says the panel is not offered, built from the code and the detail and never from
the words the session sent with it, and MUST ignore every message after it. It MUST
NOT connect again, MUST NOT fall back to another panel, and MUST NOT report the
refusal to the session; the session is the one that refused.

The panel a renderer mounts is the `panel` of its hello's viewer role. The web renderer
takes it from the `?panel=` of the page address, as page code does, and sends none when
the address names none.

One connection draws one panel, for as long as it lives; a renderer that shows several
panels of a session opens one connection for each. This is the current invariant of the
contract, and a chosen one: a renderer keeps the state of a single panel, which keeps
its implementation simple, and each panel resumes on its own, so one panel reconnecting
or being handed its view whole again never holds up another. The panel is a field of the
hello's viewer role rather than an assumption of the frames, so a later version can let
one connection draw several panels without changing what a frame is.

## Versions

The catalog is versioned the way every AFUI contract is: a version, `major.minor`, and
a set of named extensions, each with a version of its own. A session is built with one
version of the catalog and the extensions it uses, if any; that contract is what a
renderer has to implement to draw it,
and it is written once, in the session's declaration, where a host can read it before it
connects. A renderer that draws sets `implements` in its hello’s viewer role, with the version
it draws and the extensions it has, a map from each extension's opaque key
to its version (`{"version": "1.1", "extensions": {"x:chart": "1.0"}}`,
the map left out when empty), so an extension is named at most once and the order it is
written in means nothing. Every viewer of a View session MUST declare its
`implements` contract. Minor versions only add entries to a major version, so
a renderer that implements `1.3` draws every session built with `1.0` to `1.3`.

**R-VERSION-1** The [session protocol](../afui-session-v2/session.md#viewer-admission)
closes a viewer that omits `implements` with `ui_implements_required`, or
one whose implementation falls short with `ui_contract_unsupported`. A renderer
MUST draw no view, ignore subsequent messages, and show one sentence using its own
labels. For `ui_implements_required` it uses `view_refused`. For
`ui_contract_unsupported` it reads `details.missing`. When it contains a
`version` item, it uses `view_session_outdated` if the offered major version
is higher and `view_renderer_outdated` otherwise, filling the required and
offered versions from that item. When there is no `version` item, it uses
`view_extension_missing` with the first missing extension's name and versions.
It MUST NOT reconnect or report the refusal to the session. A native renderer
may hand the session to a renderer that meets its requirements.

## The view and its data

**R-UPDATE-1** Every update follows one rule, and a renderer MUST apply it to each:
what the update gives overwrites, what it does not give is left as it is, and
taking something away is said in its `remove`. `update_components` adds or
replaces the components it gives, by id, and takes away the ids in its `remove`;
`update_view` sets the slots it gives and empties the slots its `remove` names;
`update_data_model` writes its value at its path and takes away the places its
`remove` names. Within one update the removals come first and what is given after
them. Removing an id or a place the view does not hold is not a fault. A view an
update leaves that still refers to a component it took away is refused like any
other dangling reference.

**R-DATA-1** A data model update MUST take away the places its `remove` names,
then write its value at its path. Every pointer in `remove` names a place in the
model as it was before the update, whatever else the update removes, so the places
are taken away from the last to the first, comparing indices as numbers: what lies
after a place, or inside it, goes first, and the removal of an array element never
moves a place still to be removed. Absolute paths are JSON Pointers. The empty
string addresses the root. A leading slash separates the first segment from the
root, and all segments after it are preserved, including empty keys. Decode
`~1` as a slash before decoding `~0` as a tilde. Every object key can be
addressed. An omitted or empty write path replaces the whole model, which is
always an object. The root cannot be removed. A null is a value like any other: written, it is
stored, and a path that holds it reads it back. The data a replacement sets MUST be
in place before its components read anything.

**R-DATA-2** Whatever a component shows from the data model MUST follow the
model: when the value at a path it reads changes, or the value at a path above or
below it does, the component shows the new value. A list whose children come from
a template over an array has one row for each element of the array. A
row follows its element, and when the array is replaced as a whole every row
shows the new element at its position. Rows beyond the end of a shorter array are
removed. The function `index` in a row gives the place of the element it stands
for, from zero, and follows it as the array changes. Removing an element of an array is the one change that moves paths: the
elements after it move down one index, and a component that reads a path at or
below one of those indices MUST then show what the element now at that index holds
(one bound to `/rows/1/id` shows the id of the row that was third). Whether a
segment is an index is read from the model: a member of an object named `0` is a
key, and its removal moves nothing.

**R-DATA-3** A binding MUST read a path that holds nothing as a null, the same
value a path that holds a null gives: absent and null are one value to every
expression. `eq` of such a binding and the literal `null` is true, and `null` is a
literal like `true` and `false`, in a value and inside a `format_string`
expression. A null placed into text by `format_string` shows as nothing; that is
a rule of display, and the null stays a null in every other place, an argument of
a function included.

## Human edits

A person's input reaches the provider by one road. The renderer reports each
edit to the session as it is made, on the ordered road it sends actions on, so
an action always arrives behind every edit that came before it; the session
keeps each viewer's edits apart from the view the provider wrote, and the
provider that receives an action is handed the data model with that viewer's
edits laid over it. That is a guarantee of the protocol, not an option, and an
action carries only its name and the explicit parameters its component defines.

What the renderer reports and hears, as messages:

- `#/renderer/edit`, `{"edit": {"path", "value", "revision", "number"}}`, goes up,
  one for each place the person changed. `revision` is the revision of the last
  write of the provider that the renderer had applied when the person made the
  edit, and `number` counts up by one for each edit message the renderer sends.
- `revision` rides on each `update_data_model` message and on each `replace` the
  session sends (`#/session/update_data_model`, `#/session/replace`): the number of
  the provider's writes the view is as of. A replacement carries `edits` too, the
  number of the last edit of this viewer's that the view in it already holds.
- `#/session/edits_refused`, `{"edits_refused": {"refused": [{"path", "code", "message"}]}}`,
  comes down when the session could not keep edits of this viewer, and says all
  of them each time; an empty list says there are none.

**R-INPUT-1** While an input method editor is composing text in a field, the
renderer MUST NOT write the intermediate text to the data model and MUST NOT
report it as an edit. The committed text is the edit, and it is reported once.
Echoing a value into a field, whether the person's own or the provider's, MUST
NOT reset the caret or the selection when the field already shows that text.

**R-EDIT-7** The renderer MUST report each edit a person makes, as one message
with the data model path, the value, the `revision` it had applied and the next
`number`. A change a person makes to the bound state of a control counts: a
text, a toggle, a selection, an expansion or a sort that is bound to a path. A
value the provider wrote is never reported as an edit.

**R-EDIT-8** The renderer MUST report edits by path: a later edit replaces the
edits it has not yet sent at its own path and beneath it, so one value goes out
for each place. It MUST send an edit no later than 300 ms after the
last change at its path and no later than 1000 ms after the first change it has
not yet sent, MUST send everything it holds at once when focus leaves a control,
and MUST send in the order the edits were made.

**R-EDIT-9** A write of the provider to the data model changes the edits the
renderer holds, and the session changes the edits it holds by the same rule,
which is the only one. A write at the path of an edit, or above it, takes the
edit whole. A write below the path of an edit takes that part of the edit's
value and leaves the rest, which the renderer MUST treat as one edit for each
piece the write did not reach; an array is not taken apart, so a write inside
an array the edit carries takes the whole array, and a value that is not an
object has no part to take and is kept whole. A write anywhere else leaves the
edit as it is, and a path that merely begins with the same characters is
elsewhere. A write at the root, with no path, is above every path. A removal
is a write at the place it removes. The removal of an array element `i` is in
addition the one change that moves an edit: the edits of element `i` go with it,
and an edit at or below a later element `j` MUST move to element `j - 1`, so that
it stays with the element it was made on and never lands on the element that took
its index. The removals of one update move the edits one after the other, in the
order R-DATA-1 takes the places away. A write takes edits the renderer holds
whether or not it has sent them, and an edit that survives is from then on made
after that write. An edit the session reports as refused (R-EDIT-13) follows its
place the same way.

**R-EDIT-10** Before the renderer sends an action it MUST send every edit it
has not yet sent, and MUST send the action after them. If the road to the
provider has no room for them yet, the renderer MUST NOT send the action: the
action ends in a failure the person can try again, the component is not left
waiting, and the action goes once there is room. If an edit can never be sent,
it is refused as R-EDIT-13 says, and the renderer MUST NOT send actions until the
person has made the edit again or a write of the provider has reached its path.

**R-EDIT-11** When the session starts this viewer over with a replacement that
says how many of the viewer's edits it holds (`edits`), the renderer MUST lay
over the view that replacement builds every edit it holds that has a higher
number than that, and the ones it has not yet sent, oldest first, and MUST NOT
lay over the ones the session says the view holds. An edit the new data model
cannot hold, because a value on its path is not an object where the path needs
one, is left out of the display; that is not a fault. The renderer holds, for
this, no more than it has not yet sent and the edits it sent last.

**R-EDIT-12** A replacement the provider sends, as against one that starts the
viewer over, is a write at the root: the renderer MUST discard every edit it
holds, sent or not, and report none of them.

**R-EDIT-13** While the session reports edits of this viewer as refused, the
renderer MUST show the person, near the interface, that a change was not kept,
and MUST stop showing it when the session reports none. An edit the renderer
could not send is shown the same way until it is made again, or until a write
of the provider reaches its path. The session turns the viewer's actions away
while it holds a refused edit, because the provider would otherwise be handed a
view without it; the renderer shows an action turned away for that reason with
its own notice, not the session's text.

**R-EDIT-14** What the session adds to a write of the provider is part of the
message: a replacement without an integer `revision` and `edits` of at least
zero, or an `update_data_model` without an integer `revision` of at least one, is
not a message the session sends, and the renderer MUST treat it as invalid
content, a fatal fault with the code `view_validation_failed` (R-FAULT-2) at the
missing place: `/revision` or `/edits` of a replacement, and
`/messages/0/update_data_model/revision` of an update. Without them the renderer
could not say which write an edit was made after, nor which of its edits a
handover holds.

The ids R-EDIT-1 to R-EDIT-6 are retired: they had the renderer hold the person's
edits and give them back itself.

## Actions

An action has one road, the session runtime's request: the renderer opens a
request, the provider may answer it with progress any number of times, and it
ends with a result, an error, or a cancellation. There is no other message an
action travels in and no other message that answers it, and a request carries nothing
but an action: no function is called across the road in either direction; what the person sees is
what R-REPLY-1 to R-REPLY-3 say of those answers.

**R-ACTION-1** An action the person triggers MUST be sent as one request whose
body is the action itself, `#/renderer/action`: one object that holds `name`, `source_component_id` (the component), `timestamp` (an ISO 8601 instant),
`user_message` when the action defines one, and `context`. `context` holds one value for each key the action
defines, each evaluated at the moment of the trigger. The keys keep their names,
whatever they are. It carries nothing else: what the person entered reaches the
provider as edits (R-EDIT-10), not in the action.

**R-ACTION-3** While an action of a component awaits its reply, the renderer
MUST NOT send another action from that component. The component shows that it is
waiting, and takes triggers again when the reply has come.

When the provider answers an action, the renderer shows the answer to the person
in a status notice near the interface, and marks the component with a state:
waiting, progress, succeeded or failed. The notice always belongs to the latest
action.

**R-ACTION-4** A request that is cancelled before the provider answers, which the
runtime reports as the code `ui_request_cancelled`, ends the action as failed.
The notice is the renderer's own text for a cancelled action, and the code MUST
NOT appear in it.

**R-ACTION-5** An action that ends in failure, whatever the reason and whether
or not the failure says it can be tried again, leaves the component ready for
the next trigger, and the renderer MUST send that trigger as a new action. It
MUST NOT send an action again by itself.

**R-REPLY-1** A progress answer sets the component's state to progress. When it
carries a message, the renderer MUST show that message in the notice. A code
that comes with it is a hook for customisation, not text for the person.

**R-REPLY-2** A successful answer sets the state to succeeded. When it carries a
message, the renderer MUST show it. Otherwise the notice is cleared.

**R-REPLY-3** A refusal sets the state to failed and the renderer MUST show the
person the message that came with it. A refusal without a message shows a generic
notice from the renderer's own labels. The error code is machine-readable and
MUST NOT appear in text the person reads. It stays available to hosts through an
attribute or property for customisation.

## Local UI state

A renderer keeps two kinds of state apart. State that is bound to a path in the
data model is business state: the data model holds it and the provider can read
and write it. State that nothing in the data model names is local UI state. The
renderer keeps it for as long as the component exists.

**R-UISTATE-1** The local UI state the renderer MUST keep is this.

| State | Local when |
| --- | --- |
| expanded or collapsed state of a `Disclosure` | always, with collapsed as the initial state |
| open confirmation on a `Button` | while that button has `confirm` |
| selected tab of `Tabs` | always |
| sort column and direction of a `Table` | its `sort` is not bound to a path |
| scroll position of a list or table | always |
| input focus, and the selection inside a focused text field | always |
| whether the custom entry of a `ChoiceInput` is open (R-CHOICE-3) | while its text is empty |
| the text the custom entry of a `ChoiceInput` last held (R-CHOICE-3) | while the entry is not chosen |

It is kept for each component and each instance of it. A component that a
template repeats once for each element of an array has an independent state for
each element. A tab is identified by its `Tab` component and, for a tab a
template repeats, the instance it stands for. Reordering tabs MUST preserve
the selected tab. When that tab disappears or is hidden, the renderer MUST show
the first visible tab, with zero model edits or faults. A sort key that names no column falls
back to the default.

**R-UISTATE-2** Local UI state MUST survive every incremental message, including
a component update that makes the renderer draw the view's tree again.

**R-UISTATE-3** Local UI state MUST survive a replacement. The view the
renderer builds from it shows the same expansion, tab, sort, custom entry, scroll
position and focus, for every component that is still there.

**R-UISTATE-4** State that is bound to a path is business state and nothing else.
The renderer MUST show what the data model says, and a change the person makes
MUST write the model and be held only there. Disclosure expansion and tab selection are local UI state. A bound `Table` writes `{"key", "direction"}` at its
`sort` path.

**R-UISTATE-5** The scroll position of the area a list or table is scrolled in,
the input focus and the selection inside the focused text field MUST survive every
incremental message and every replacement, for as long as the component is still
there. A renderer that draws the view again puts them back. A list has no
scrolling of its own in the web renderer: the page scrolls, and that scroll
position is the list's, and so is a table's (R-PANEL-3). The
fixtures name the position as the item at the start of the area.

## Media resources

A URL property of the catalog's `DynamicUrl` type — `Image.url`, `Video.url`,
`Video.poster`, `AudioPlayer.url` — names the bytes an element loads. Its
resolved value is either an address, loaded as it is, or `asset:<name>`, which
names one of the session's assets. The session's View metadata carries them as
`assets`: each name and the byte offer it is (`ref_id`, `media_type`,
`size_bytes`, and the session-relative `url` the offer is read from), the same
reference every byte offer of the session uses. A renderer resolves an
`asset:` reference where it resolves the property's value, so a literal and a
value bound from the data model are one reference with one check: a name the
assets have loads that offer's bytes through the session (the web renderer
loads the offer's `url` under the session's own address; a native renderer
reads the offer through the session's bytes channel), and a name they do not
have loads nothing and is reported once for the component as a non-fatal fault
with the code `view_asset_undeclared`. Rules and fixtures for this section wait on a
case step that gives a renderer a session's assets.

## The AFUI catalog

This contract covers View 1.0. [Catalog exclusions](../../docs/catalog-exclusions.md)
records the boundary between view semantics and renderer presentation.

These are the rules on which AFUI's own components and properties need a renderer
to agree. The rest of a component's behaviour follows the catalog definition.

**R-CATALOG-1** A renderer MUST accept and draw everything the catalog defines:
every component, every property of a component, every enumerated value and every
function. A conformance case exercises each component, each property and each
function, and a check fails when one is missing.

**R-BUTTON-1** A `Button` MUST show its `label` as its text when `icon_only` is false or omitted, and the label MUST be
the accessible name of the button unless overridden by R-ACCESS-1. An `icon`, when there is one, is shown beside the
label as decoration: it MUST be hidden from assistive technology and MUST NOT add to
the name.

**R-BUTTON-2** When `icon_only` is true, a `Button` MUST require `icon` and show
only that icon. It MUST use `label` for the accessible name unless overridden by
R-ACCESS-1. The web renderer MUST set the button's `title` to `label` and keep
the target at least 2.75 rem wide and high. An omitted `icon` MUST cause a fatal
validation fault at the `icon` property. This presentation adds no local UI state.

**R-CONFIRM-1** A `Button` with `confirm` MUST present its message in a modal
confirmation. It MUST close before sending an action on confirmation and MUST
send no action on cancellation. It MUST keep an open confirmation across
redraws of the same instance. The `danger` variant highlights a potentially
destructive action, independently of whether the button requests confirmation.

**R-BADGE-1** A Badge MUST show its text in an inline capsule with a distinct glyph and colour for each level. Its accessible name MUST include its text and level unless overridden by R-ACCESS-1. The level defaults to neutral when omitted. A resolved level outside the catalog enumeration MUST cause a fatal validation fault at the level property. A Badge has no local UI state.

**R-CALLOUT-1** A Callout MUST show its optional title and required text with the glyph of its current level. A neutral, info or success callout MUST be a status region, and a warning or danger callout MUST be an alert. Its accessible name MUST be the title when present and the localised level otherwise, subject to R-ACCESS-1. The defaults and faults for level follow R-BADGE-1. A Callout has no local UI state.

**R-CHECKS-1** Each false or failed `@checks` condition with a message MUST display one separate line below the control that declares the check, in declaration order. The control MUST reference its active messages through `aria-describedby` alongside its helper text. A grouped picker is described as a group. Each enabled part of a date and time field is described. Passing a check MUST remove its message and association. A failed button check MUST continue to block the action. The messages follow their current expressions and have no local UI state.

**R-TEXT-1** A `Text` MUST show its text exactly as given: no marker in it, such as a
leading `#`, changes how it is shown. A `Text` with `heading` 1, 2 or 3 MUST be a
heading of that level in the document outline, and a `Text` without `heading` MUST NOT be
one.

**R-LINK-1** A `Link` MUST show its `text` as a link to its `url`, a link that opens
outside the view without handing the page it came from to the one it opens: `rel` is
`noopener noreferrer`. The text MUST be the accessible name of the link unless overridden by R-ACCESS-1. Only an address
with the scheme `http`, `https` or `mailto` is followed, and the renderer MUST decide that
on the address as it stands after reading it, whether it is written in the component or
comes from the data model; no other scheme is followed, `javascript` and `data` and
`file` among them, and an address without a scheme is not one.

**R-LINK-2** A `Link` whose `url` is not an address that R-LINK-1 follows MUST show its `text`
as plain text with nothing to follow, and the renderer MUST report it, once for each
component and address, as a non-fatal fault with the code `view_link_url_refused`. A `url` that is
missing or empty is shown the same way and is not a fault.

**R-ACCESS-1** When a component with a semantic control has `@accessibility.label`, the
renderer MUST use it as the accessible name of the control itself. Composite
controls with individually named parts, such as a chooser, MUST retain those names
and name the group. A combined date and time control MUST distinguish the two
inputs in their names.

**R-FACT-1** A `FactList` MUST present its labels and values in order as a
definition list. Their columns align in a wide pane and each label sits above
its value in a narrow pane. Numbers follow the viewer's locale and structured
values use JSON. An absent bound list is empty. A supplied list or fact with
the wrong shape MUST cause a fatal validation fault. This component has no
local UI state.

**R-IMAGE-1** An `Image` MUST show the entire image for `figure`, the default.
An `avatar` MUST use a small circular frame that may crop the image. A `banner`
MUST fill a wide frame and may crop the image. The supplied description MUST
name the image unless overridden by R-ACCESS-1. These variants have no local
UI state.

**R-CHOICE-1** A choice option's `description`, when it resolves to text, MUST
appear below the label and be associated with the option for assistive
technology. The option's label remains its accessible name. An empty
description takes no space. A description changes no selection or other UI state.

**R-LIST-1** A `List` that has `empty_text` MUST show it while the list has no item,
including when the path of its template is missing from the data model, and MUST NOT
show it while the list has an item.

**R-VISIBLE-1** The `visible` property MUST change presentation only. A component
whose `visible` is false, and everything inside it, is not displayed, and nothing
in it can be reached. Its bindings keep tracking the data model, and the data it
holds stays in the model. A component that another rule of this contract does not
display, the `TextInput` of a custom entry that is not chosen (R-CHOICE-3), is
in every respect one whose `visible` is false.

**R-VISIBLE-2** A renderer MUST read boolean positions as true for `true` and
false for `false`, null, and missing values. Any other value fails expression
evaluation. When the `visible` expression fails, the component is displayed.

**R-PROGRESS-1** A `Progress` MUST be determinate when its `value` is a finite
number. Then its ratio is `value` held between 0 and `max`, divided by `max`.

**R-PROGRESS-2** A renderer MUST take `max` to be 1 unless it is a finite number
greater than zero. A missing, null, zero, negative or non-numeric `max` means 1.

**R-PROGRESS-3** A `Progress` whose `value` is missing, null or not a finite
number MUST be shown as having an unknown extent, the indeterminate state. It
MUST NOT be shown as empty. A number written as a string is not a number here.

**R-PROGRESS-4** When `label` is set, it MUST be the accessible name of the progress unless overridden by R-ACCESS-1,
and the renderer MUST also show it near the progress.

**R-TABLE-1** A `Table` MUST sort by the raw value of the sort key in each row's data unless R-TABLE-3 applies. Among the values that are not null the kinds
come in this order: numbers by magnitude, timestamps with an offset by the
instant they denote, other strings in natural order (runs of digits compare as
numbers), booleans with false first, and anything else together. Descending is the
reverse of that order.

**R-TABLE-2** Null values and rows without the key MUST sort after all the others,
whatever the direction. Rows that compare equal MUST keep their original order,
in both directions.

**R-TABLE-3** A column with `level` MUST evaluate it in each row and render its
existing text as a Badge. A resolved level outside the catalog enumeration MUST
cause a fatal fault at the column's level property. This column sorts by the
displayed value as text and keeps null or missing values last. It adds no local
UI state.

**R-CODE-1** A `CodeBlock` MUST show `code` as literal text. Line breaks and
indentation are kept, and markup in the text is not interpreted.

## Panels, actions and entries

A view has a toolbar of its own, and its `content` slot says what kind of panel it is. An action is a `Button`, and every object that
owns actions (the view, a `Section`, an `Item`, a table row, a `Form`) names one primary action and an ordered list of
others. The rules below say what a renderer draws and does for them.

**R-PANEL-2** The toolbar MUST draw the primary action of the view first, if it is shown, and then the actions in the order
they are declared; that is its order for the keyboard and for assistive technology. When the room is short it MUST fold
actions into a menu from the end, in order. The part that stays and the part that is folded MUST each lose the dividers
that are left at their start or end, or next to another divider, by the one same rule; a toolbar with nothing to show is not
drawn. A change of the view's slots (`update_view`) MUST be drawn at once; a slot that a message does not name stays as it was, and one it names in `remove` is emptied (R-UPDATE-1).

**R-PANEL-3** A panel MUST have exactly one vertical scroll, whatever its content is. Content that is one component is drawn
as that component: a `List` or `Table` runs to the edges of the panel, a `Form` or `Section` is drawn as grouped fields, and
each tab of `Tabs` is drawn as what its own content is. Content of several components, or a template, is presented as segments, in which a `List` or `Table` grows to its content and does not scroll. No container inside the panel
scrolls vertically (a long text input excepted). The toolbar, the header of a table and the header of a section in a list MUST stay at
the top of that one scroll as it moves.

**R-BUTTON-3** Where a `Button` is mounted decides which of its presentation properties apply. Alone, `label`, `icon`,
`icon_only` and `variant` all do. In the toolbar, a section header, the footer of a form and the buttons of a dialog `label`, `icon`
and `variant` do, `icon_only` is not asked, the renderer stands out the primary action and chooses between icon and label by the
room, and the accessible name stays the label. In a menu (a `Menu`'s members, the actions of an entry, folded actions, and
a primary action shown in a menu) the label, the icon and `danger` apply and `icon_only` and the other variants do not. A menu
item without an icon MUST NOT be refused or hidden: a renderer that wants an icon supplies one by meaning.

| Mounted in | Properties that apply |
| --- | --- |
| alone | `label`, `icon`, `icon_only`, `variant` |
| the toolbar, a section header, a form or dialog footer | `label`, `icon`, `variant`; icon or label by the room |
| a menu item, or the primary action in a menu | `label`, `icon`, `danger` |
| the target itself (an entry, a row) | none: it is the trigger |

**R-BUTTON-4** `visible`, `@checks`, `confirm` and the wait and result of R-ACTION-3 MUST apply wherever a `Button` is mounted: an
item that is not shown is not there, one whose checks fail is shown disabled. When an entry, a row or an item that closes its
menu at once starts an action, the wait and the failure MUST be shown on the entry or the row, or in a notice of the panel,
and MUST NOT be lost because the menu closed.

**R-BUTTON-5** Wherever a `Button` is mounted, `busy` MUST keep a shown button visible, prevent it from sending an action,
and mark it busy for assistive technology. If the expression fails to evaluate, the renderer MUST treat it as true.
When it becomes false, the renderer MUST restore activation subject to the other action rules.

**R-ACTION-6** A fault that is found only when a value is evaluated (a focus value that is missing, an expression that fails)
MUST NOT be dropped silently: the renderer degrades by the rule of the property and reports a non-fatal fault with a code
(the way `view_link_url_refused` is). What a person or the host decides (a refused focus request, the way a target was opened)
is not a fault and MUST NOT be reported as one.

### Focus actions

**R-FOCUS-1** An action whose kind is `focus` MUST be sent as a focus request through the runtime for the panel this view is
mounted in, with the values evaluated when it is triggered. It MUST NOT be sent to the provider as an action, and the provider
MUST receive no message.

**R-FOCUS-2** A page opens a focus target by the person's gesture: a click or Enter is `default`; a click with Shift and Ctrl
or Command is `new`; a click with Ctrl or Command, and a middle click, is `background`. A renderer MUST ask for a way only when
the host declares it for every key of the action, and MUST otherwise ask `default`. A menu item activates `default`. An action
that is an event MUST ignore the gesture, and the gesture MUST NOT come from the component's declaration.

**R-FOCUS-3** When a value of a focus action is missing or null, the target MUST NOT be activatable (disabled, in a menu too),
MUST send no request, and the renderer MUST report a non-fatal fault with the code `view_focus_value_missing`. It MUST become
activatable when the value arrives.

**R-FOCUS-4** The host's answer is the result of a focus action. While it is awaited the target is waiting (R-ACTION-3). A request
the host does not accept, or a connection that is lost, MUST show the renderer's own text and no text of the host, mark the target failed
and leave it ready to be triggered again.

**R-FOCUS-5** An entry whose primary action is a focus action with at least one value MUST be marked current, and exposed so to
assistive technology, exactly when every key of the action is read by the panel and every value, evaluated now, is JSON-equal to
the value of that key in the focus the host routes now. A missing or null focus does not match, and keys of the focus that the action
does not name do not matter.

### Items, lists and menus

**R-ITEM-1** An `Item` MUST lay out its media, title, description and trailing content in their places, and its `children` below
the text block. Its accessible name MUST be its title, or the label of its primary action when it has no title.

**R-ITEM-2** Entries of one `List` MUST line up whatever state they are in.
When any entry has media, every entry keeps the media column.

**R-ITEM-3** An entry's menu button MUST have a rail of its own that is kept for every entry of a list, so that it never moves or
covers the trailing content or the children. It MUST be there for assistive technology while the entry has a menu item, whether or not a
pointer is over the entry, and MUST NOT be there when no item is shown.

**R-ITEM-4** An entry with a primary action is one target: activating it, anywhere but on a control inside it, triggers the primary
action. While that action is not shown or not allowed the entry is still shown and cannot be activated. A control inside an
entry does its own work and MUST NOT trigger the primary action.

**R-LIST-2** Up and Down MUST move focus between entries of a `List`, Home
and End MUST move to its ends, and Enter MUST trigger the focused entry's
primary action.

**R-LIST-3** A `Section` in a `List` MUST be drawn as a titled section of the entries it holds, with its header kept at the top of the scroll.

**R-MENU-1** The menu of an entry or a row MUST be, in order, its primary action, the other ways of opening the primary action when
it is a focus action and the host declares them, the author's actions, a divider, and the standard items of the renderer. It MUST be
the same menu from the entry's menu button, its context menu and the keyboard.

**R-MENU-2** A menu MUST drop the dividers that are left at its start or end, or next to another divider, by members that are
not shown. A `Menu` none of whose members is shown MUST NOT be shown, and that MUST go up to the menu it is in; an entry with no item
shown MUST have no menu button.

**R-MENU-3** The standard copy item MUST copy the one text, value or cell the pointer is over, or the title of an entry when
the focus is on it, and MUST NOT copy a whole row or entry. It is part of the menu of an activatable entry or row, whose text cannot be
selected (R-AFFORD-3).

### Tables

**R-TABLE-4** `row_primary_action` and `row_actions` MUST be evaluated in the scope of the row: an `@item` binding reads the row's own data in a check or context value, for rows that come from the data model and for rows written in the component.

**R-TABLE-5** In a `Table` with `selection`, a click MUST only change the selection; Enter and the first item of the row's menu
trigger the primary action, and for a coarse pointer the renderer MUST draw a control at the end of the row that triggers it. The
primary action MUST NOT depend on a double click. Without `selection`, a click on a row is its primary action.

### Confirmations

**R-CONFIRM-2** A confirmation asked from the menu of a row is about that row. When every row has a distinct `row_key` the renderer
MUST find the row by it after the rows are reordered; without one it MUST find the row by its place only while the value there is
the one it was. When the row is gone the confirmation MUST be closed and no action sent. Before the action is sent the renderer
MUST check once more that its button is shown, its checks pass and what would be sent is what was confirmed, and MUST otherwise send
nothing and close the confirmation.

**R-CONFIRM-3** A confirmation asked from an entry, a row or a menu MUST survive a data refresh and a redraw of the tree that do not
concern its target.

### Sections and forms

**R-SECTION-1** A `Section` MUST draw its title and description with its primary action and actions in its header. It draws no
card of its own, and is not collapsible.

**R-SECTION-2** A `Section` in a `Form` MUST be drawn as a group of its fields, and elsewhere as a titled area.

**R-FORM-1** A `Form` MUST draw its primary action and actions in a footer after its fields, and not among them.

**R-FORM-2** Enter in a single-line field MUST trigger the primary action of the nearest enclosing `Form`, once, whatever
section the field is in, and the field's edit MUST arrive first (R-EDIT-10). A field in neither, or whose scope has no primary action that
can be used, takes only the rule of its own control: its value goes out. A `search` field outside a `Form` MUST NOT reach the
primary action of another.

**R-INPUT-2** Enter in a single-line field is a submission and nothing else is. The Enter that an input method uses to choose a
candidate, and the Enter that makes a newline in a multi-line field, are edits: they MUST send nothing. One Enter MUST make at
most one request.

**R-FORM-3** The primary action of a `Form` MUST check itself and every field
whose nearest form is that `Form` and that is displayed, by its own `visible`
and its ancestors' (R-VISIBLE-1). Collapsed disclosures and inactive tabs are
included. If a field fails, the renderer MUST select its tab, expand its
disclosure ancestors and focus the first failing field in content order.
Revealing and focusing it emits zero model edits and zero actions.

**R-FORM-4** A `Form` MUST put labels beside their controls when it is wide and above them when it is narrow, with description and
messages following the field. A form is wide from the width `form.wide_threshold_pt` names; beside its control, a label sits on the
baseline of the control's first line (see [Presentation parameters](#presentation-parameters)).

### Affordances of targets

**R-AFFORD-1** Every activatable target (a button, an entry, a row) MUST respond visibly to a pointer over it, a press and the
keyboard focus.

**R-AFFORD-2** On a pointer platform the `@accessibility.description` of a component MUST be seen as a tip over it.

**R-AFFORD-3** The text inside an activatable entry or row MUST NOT respond to selection by a pointer, and a click on it is the
primary action. A target that is not activatable keeps its text selectable.

**R-AFFORD-4** The text of a `Text`, a `Markdown`, the value of a `FactList`, a cell of a `Table` and the code of a `CodeBlock` MUST
be selectable by a pointer, and so can be copied, wherever it is not inside an activatable target (R-AFFORD-3).

**R-AFFORD-5** A `Link`, and a link in a `Markdown`, that is followed MUST have the standard entry that copies its address, in a menu
opened by the secondary gesture of a pointer (a context menu, a long press) and, with the keyboard on it, by the key that opens a
context menu. The address is copied as it is followed. A pointer is not made to open the link to copy it.

**R-AFFORD-6** An `Image` and a `Video` MUST have the standard entries that copy the address they come from and that save them, in a
menu opened as R-AFFORD-5 says. An `Image` is for that reason focusable, except inside an `Item`, whose own menu is the one the person
has there.

**R-AFFORD-7** A `CodeBlock` MUST have a control that copies all of its code, and it MUST be reachable with the keyboard and, for a
pointer that cannot hover, be there without one.

A `BooleanInput` may be drawn as a switch where that is what the platform does for a choice between two; it keeps the state, the
accessible name and the edit of a check box.

### Markdown

**R-MARKDOWN-1** A `Markdown` MUST show its `text` as the elements of a subset of CommonMark and no others: paragraphs (a soft
line break is a space; two spaces or a backslash before the line end make a line break), emphasis and strong emphasis (`*` and
`_`), inline code, links written `[text](address "title")`, bullet and ordered lists (an ordered list that does not count from 1
keeps where it starts), block quotes, fenced and indented code blocks, and headings written with `#`. A change of `text` MUST
change what is shown, and a `text` that is missing or null is no text.

**R-MARKDOWN-2** What the subset does not have MUST be shown as the characters that were written: raw HTML, images
(`![alt](address)`), tables, strikethrough (`~~`), an address that is not in a link, a heading underlined with `=` or `-`, a
thematic break, a link by reference and the entities of HTML. The renderer MUST NOT make markup out of the text: nothing in the
text makes an element but what R-MARKDOWN-1 lists.

**R-MARKDOWN-3** The headings of a `Markdown` MUST start under the nearest heading that holds it: going outwards from the
component, the `heading` of a `Text` before it among the components it is among, or the title of the `Section` it is in (level 2),
whichever comes first; with none, the title of the panel, which is level 1. A heading written with *n* `#` MUST be shown at that
level plus *n*, and never deeper than level 6, so that it is never larger than the heading it is under. A heading that is shown
at level 6 because it was deeper MUST be reported, once for each component, as a non-fatal fault with the code
`view_markdown_heading_clamped`. A `Text` stays literal (R-TEXT-1) and has no part in this.

**R-MARKDOWN-4** A link in a `Markdown` MUST follow R-LINK-1 and R-LINK-2: it is followed only to an `http`, `https` or `mailto`
address, any other address leaves the text of the link as plain text and is reported once for each component and address as a
non-fatal fault with the code `view_link_url_refused`, and a link that is followed has the standard entry of R-AFFORD-5.

### Files

**R-FILE-1** The value a `FileInput` writes MUST always be a list, whether `multiple` is set or not: empty when the person removes
the last file, one entry at most without `multiple`, each `{name, ref}`. A path that holds nothing, or a null, is no
file chosen (R-INPUT-5). Without `multiple` a file that is chosen replaces the one held;
with it, the files are added to the ones held.

**R-FILE-2** The bytes of a chosen file MUST NOT be written in the value. The renderer MUST offer each file to the provider through
the runtime's channel for the bytes a viewer gives the provider and put its complete `BytesRef` in `ref`.
The renderer reads the type and size from `ref.media_type` and `ref.size_bytes`. An offer MUST be held for as long as the value holds its entry, and MUST be withdrawn when the
person removes the file or the provider writes a value without it.

**R-FILE-3** The system's file picker and the dragging of files onto the control MUST be the same choice. A file that `accept`
does not list MUST NOT be taken, by either, and the person MUST be told so in the renderer's own words, not in a text that the
provider gave. `accept` lists media types, a type with `/*` for all of a kind, and extensions with a leading dot; omitted, it
accepts any file.

**R-FILE-4** The files a value holds MUST be listed by their names with their sizes, and each MUST have a control that removes it,
which writes the list without it. A value that is not a list, and an entry that has no name, MUST be shown as no file in their
place and be reported once for each component as a non-fatal fault with the code `view_file_value_invalid`. A value that is missing or
null is the empty list and is not a fault.

**R-FILE-5** The `@checks` of a `FileInput` MUST be shown below it as those of any control (R-CHECKS-1), and the `FileInput` is
one of the fields of the `Form` it is in, so that its checks are part of the joint check of R-FORM-3.

### Fields

**R-INPUT-5** Every input MUST read a path that holds nothing and a path that holds a null the same way: as nothing entered or
chosen. An empty `TextInput`, a `NumberInput` without a number, a `BooleanInput` that is not checked, a `ChoiceInput` with no
selection, a `DateTimeInput` with no date or time, a `FileInput` with no file. The provider writes nothing beforehand for it, the
renderer reports no fault for it and sends no edit for it until the person changes the input. When the person empties an input
that has no empty value of its own type, the renderer writes a null: a single selection that is cleared, a date or time that is
cleared. A `Progress` reads the two the same way too, as an extent that is not known (R-PROGRESS-3).

**R-INPUT-3** The `content_type` of a `TextInput` MUST tell the person's device what the text is, and nothing more: the keyboard
(search, email, address or telephone number), the autofill that suits it, and for `search` the style of a search field. It MUST NOT
validate, change or refuse the text, which is the work of `@checks`. It is independent of `obscured` and `multiline`: a `TextInput`
that is `obscured` stays masked, and one that is `multiline` stays a field of several lines.

**R-INPUT-4** A single-line `TextInput` of `content_type` `search` MUST have a control that empties it, which is there while the
field holds text and writes the empty text as the person's edit. Enter in it follows R-FORM-2 and R-INPUT-2: it reaches the primary
action of the `Form` it is in, and of none other.

**R-CHOICE-2** A `ChoiceInput` MUST expose its accessible name, selected
values, option descriptions and keyboard access in every presentation.
Single selection reads and writes a string, including the empty string.
Clearing writes `null`. Missing and null values show no selection and
produce no edit (R-INPUT-5). Multiple selection reads and writes an array
of strings and clears to an empty array.

A renderer can choose segments for a few short options, a popup for
many single-selection options and a list when option descriptions or
filtering benefit from more room.

**R-CHOICE-3** A `ChoiceInput` with `custom` MUST offer, after its options and
in every presentation, one more entry: the `TextInput` that `custom` names,
whose `label` names the entry. It counts the entry among the options when it
chooses a presentation. The answer has two parts that never share a value: the
options are read and written at the choice's `value` (R-CHOICE-2), and the text
the person writes at the `TextInput`'s own `value`. A value that no option has
is no option chosen, never the entry's text, and text that equals an option's
value is still only text.

The entry is chosen while it is open or its text is not empty, and, for a
single choice, no option is chosen. Open is local UI state (R-UISTATE-1): set
when the person chooses the entry or edits its text, and reset when they choose
an option, clear the choice or turn the entry off. When a single choice holds
both an option and text, which only the provider can write, the option is
chosen, the entry is not, and the renderer makes no edit for it. Neither the
focus nor the text decides which option is chosen.

While the entry is chosen the renderer MUST draw its `TextInput` below the
options, as it draws any `TextInput`; while it is not, the `TextInput` is not
displayed (R-VISIBLE-1). A `TextInput` whose own `visible` is false takes the
entry away.

The person's gestures write these edits, the one that empties a part always
first, so that a single choice never holds both parts:

- Choosing the entry writes `null` at `value` when a single choice has an
  option chosen, opens the entry, writes back the text the entry last held when
  it is empty and that text is not, and moves the focus into its field. With
  nothing to write it writes nothing (R-INPUT-5): the entry chosen and not yet
  written is no answer.
- Choosing an option of a single choice writes the empty text when the entry
  has text, then the option's value, and closes the entry.
- Clearing a single choice, by its clear control or by choosing the chosen
  entry again, writes the empty text when the entry is chosen and closes it,
  and writes `null` when an option is chosen.
- In a multiple choice the entry is turned on and off by itself: turning it off
  writes the empty text and leaves the options as they are.

The text the entry held when a gesture of the person's left it not chosen is
what choosing it again writes back.

## Presentation parameters

A host gives a renderer a theme: a partial assignment of the presentation parameters that AFUI's theme guide lists
([theme guide](../../docs/theme.md)), resolved once by the host into the theme's canonical JSON. A renderer that does not link this crate reads that
JSON and the parameter vocabulary in `conformance/theme/params.json`; the web renderer reads the CSS projection
of it.

**R-THEME-1** Each group of parameters (`text`, `space`, `shape`, `control`, `collection`, `form`) arrives in one of two states, and a
renderer MUST take one of two complete paths for each, never a mixture:

- `platform`: the theme left the whole group out. A native renderer draws the group with the platform's own primitives (system
  controls, system text styles, its own spacing); the web renderer draws it with the AFUI baseline.
- `resolved`: every value of the group is given, and the renderer MUST draw with exactly those values. A value the theme did not
  write is the AFUI baseline's, not the platform's.

Colors are always resolved. `font.ui` and `font.mono` are independent of the groups; an omitted one is the platform font.

**R-THEME-2** A renderer MUST map its parts to text roles and control sizes as this table does. The map belongs to the contract,
not to a theme.

| Part | Text role | Control size |
| --- | --- | --- |
| `Text` heading 1, 2, 3 | `title`, `title2`, `title3` | |
| `Text` heading 4 to 6, `Item` title, `Section` title, `Table` caption, `Disclosure` title, `FactList` label | `headline` | |
| `Text` body, `Markdown` body, a field's value | `body` | |
| `Item` description, `Section` description, a field's description and its messages, a `ChoiceInput` option's description, a `FileInput` hint, size and notice, the view's error | `callout` | |
| `Progress` label | `caption` | |
| A field's label | `label` | |
| `CodeBlock`, a monospaced `Table` cell, code in `Markdown` | `mono` | |
| `Markdown` heading 1, 2, 3 to 6 | `title2`, `title3`, `headline` | |
| A confirmation's title | `title3` | |
| `Button` alone, in a `Form`'s footer or in a dialog's button area; `TextInput`; `DateTimeInput`; a popup `ChoiceInput` | the size's `text` | `regular` |
| `Button` and `Menu` in a toolbar or a section header; a chip of a `ChoiceInput`; a `FileInput`'s choose button; a menu's entries; an entry's more button | the size's `text` | `small` |
| A check box or radio of a `ChoiceInput` | | `regular` (its `icon_pt`) |
| A `NumberInput` | | `control.number_width_pt` wide |

**R-THEME-3** A renderer MUST lay a view out by these rules, reading the parameters they name:

- A wide form's label column is `form.label_width_percent` of the form's width, between `form.label_min_width_pt` and
  `form.label_max_width_pt`; the label sits on the baseline of its control's first line, and the button area follows the
  content and ends at the form's trailing edge.
- The segments of a segmented panel share one leading edge, `space.page_pt` in from the panel's.
- A toolbar narrower than `collection.bar_threshold_pt` shows a button that has an icon as the icon alone; a panel narrower than
  `collection.narrow_threshold_pt` stacks fact lists and stretches lone buttons to its width.

**R-THEME-4** Under a coarse pointer, every activatable element MUST have a hit area at least 44 points in both directions. The
renderer extends the area beyond what it draws; the theme's sizes do not change, and no theme can lower the bound.

**R-THEME-5** Applying a theme MAY lay the view out again. It MUST NOT change the identity of a field, an entry or an action; a
draft, a selection, an input method's composition and the focus MUST stay as they were; the switch MUST NOT submit, or start any
action; and what is being edited MUST stay in view.

## Labels and locale

A renderer shows words of its own around what the Provider wrote: the notice in
place of a view it cannot draw, the name of a toolbar, the buttons of a
confirmation. The catalog's `labels` table is the closed set of their keys and
says where each one is shown and which placeholders its words take. A renderer
has its own words for every key, in its own locale. The Provider may give its
own words for any key; they reach every renderer of the session alike, in the
`labels` of the session's View metadata, which the welcome carries, and a
renderer shows them in place of its own for those keys. The one exception is a
refusal before the welcome (see R-PANEL-1 and the version refusals): no
metadata has arrived, and the renderer says it in its own words. The web
renderer also lets the page a frontend override supplies set a label with a
`data-afui-label-<key>` attribute (the key with `-` for `_`), which wins over
both.

The viewer's locale is the `locale` of its hello's viewer role, a BCP 47 tag.
Every format function, `pluralize`, and the order a table sorts text in are
computed in that locale, so the person reads what the Provider wrote in the
same locale the viewer reported. A viewer that reports none formats in the
platform's own locale. The web renderer reports the browser's language.

## Time

The current time is an input of evaluation, not something a function reads: the
same expression over the same data and the same time always gives the same text. A
renderer has one clock, shared by everything it draws.

**R-TIME-1** A `format_date` with `style` set to `relative`, and a `format_elapsed`
with no `until`, MUST give their text from the clock's time, wherever they stand: in a
`Text`, in a cell of a `Table`, and inside a `format_string`. The renderer MUST evaluate such an
expression again at each tick of the clock, which comes at least once a second, and MUST show the
new text, without drawing anything else again. An expression that does not read the time, one
with an `until` among them, MUST NOT be evaluated again for the clock.

**R-TIME-2** The renderer MUST stop following the clock for an expression the moment it no longer reads
the time: when its component is no longer part of the view, when a replacement takes the view's place, and when an
`until` is given to it. The clock itself MUST run only while something follows it.

**R-TIME-3** `format_elapsed` MUST count whole seconds from `since` to `until`, or to the clock's time
when there is no `until`, never fewer than zero, and write them in the viewer's language in the two largest
units that are not zero. A `since` that is missing or null gives a missing value, and one that is no time gives an
empty text.

## Unrecognised content

A renderer either supports a session completely or does not draw it. It does not
draw a placeholder for what it does not know, and it does not draw the part of an
interface it can. The session checks every message against its own vocabulary, so
a renderer that claims to support the session should never meet something it does
not recognise. When it does, its claim was wrong, and the rules below apply.

**R-UNKNOWN-1** A renderer MUST NOT substitute a placeholder for content it does
not recognise, and MUST NOT display a part of a message or replacement that contains such content.
It reports a fault, and the faulting message or replacement contributes nothing to the display.

**R-UNKNOWN-2** A renderer MUST treat a component type the vocabulary does not
define as a fatal fault.

**R-UNKNOWN-3** A renderer MUST treat a property the vocabulary does not define for
its component type as a fatal fault. The properties that apply to every component, and the reserved
keys with an `@` prefix that the vocabulary defines, are defined.

**R-UNKNOWN-4** A renderer MUST treat a value of an enumerated property that the
vocabulary does not list as a fatal fault, except for `variant` (R-VARIANT-1).

**R-VARIANT-1** A `variant` is a hint for how a component looks, and never what it
means: no `variant` changes what a component reads or writes, what an action does,
or what a person is told. A renderer MUST draw a `variant` it does not know as the
property's default, with no fault, and the result is still correct. Every
meaning that a renderer must not lose is a property of its own, such as `multiple`
of a `ChoiceInput`, `obscured` and `multiline` of a `TextInput`, `kind` of a
`DateTimeInput` and `confirm` of a `Button`.

**R-UNKNOWN-5** A renderer MUST treat a call to a function the vocabulary does not
define as a fatal fault. This is
a different case from a call to a defined function that fails when it runs,
which is the subject of the expression rules below.

**R-UNKNOWN-6** The framing around messages is read tolerantly. A renderer MUST
ignore a field of a transport message that it does not know, and this is not a
fault. Ignoring a field the renderer does not know never leaves a person looking
at an incomplete interface. An unknown component, property, enumerated value or
function does.

## Renderer faults

A fault is a condition the renderer reports about itself. It is **fatal** when it
leaves the content undisplayable: a message that is not valid, a reference to a
component that does not exist or that forms a cycle, unrecognised
content, or an internal failure of the renderer. Any other fault is **non-fatal**:
the view stays, and the report only tells the session.

A fault is one message sent up the road an edit takes, and no request: it is
ordered with the person's edits and actions and takes none of the room for
requests that are waiting for an answer. Nothing answers it.

**R-FAULT-1** On the first fatal fault the renderer MUST report it to the session,
exactly once. It MUST then ignore every later message. A second fatal fault is never
reported.

**R-FAULT-2** A renderer MUST check a message, or a replacement, in full before it
changes anything it shows or holds: the vocabulary (component types, properties, enumerated values,
required properties, the type of a literal and function names), and component references and cycles. A message or a replacement that fails this check is applied to nothing: no component it
defines, and no data model it writes, takes effect.

**R-FAULT-3** After any fatal fault, whether the check found it or it arose later
while applying or drawing, such as an enumerated value read from the data model, the
renderer MUST stop showing the view and show the person only a notice that the
interface could not be displayed. A view that remained could not be told from a
current one, so none remains.

**R-EXPR-1** A failure while evaluating one expression, such as an item binding outside a repeated scope
or a function that rejects its arguments, MUST NOT remove, freeze or
fault the view. The value of that expression is missing, and the place it fed
shows what it shows for a missing value, with no marker in it; every other component
carries on.

**R-EXPR-2** Where a verdict is needed, a failed expression MUST give one without
stopping anything. A failed `visible` displays the component. A failed check
counts as failed, so the control it guards is blocked, and the check's own message
is shown. A failed expression in an action's context stops that action, which is
not sent, and the person sees a generic notice.

**R-EXPR-3** A failed expression MUST be reported to the session as a non-fatal
fault with the code `view_expression_error` and the `path` of its component, once for each component
and expression: it is not reported again when it fails again, when the data it reads
changes, or in another instance of the same template. Another component with the same
expression, and another expression of the same component, are reported on their own.
A call to a function that is not in the vocabulary is not this: it is R-UNKNOWN-5. Only the Provider
can correct what it wrote, and this report is the only way it hears that it wrote it wrong.

**R-FAULT-4** A fault MUST be reported as one message, `#/renderer/fault`,
`{"fault": {"fatal", "code", "path", "message"}}`. `fatal` is `true` or `false`.
The `code` MUST be one of `#/$defs/FaultCode`, the closed list in the catalog:
`view_validation_failed` for invalid or unrecognised content and `view_renderer_failure`
for an internal failure, both fatal; `view_expression_error` for an expression that
failed, and the codes the rules of the components name for a value a renderer
degrades, all not fatal. A report with any other code reaches the provider as
`view_fault_invalid`. `path` is a JSON Pointer to the place in the message or the replacement,
counted from its first message, and is empty when the fault concerns no place. `message` says what
went wrong. The report MUST NOT contain any value from the content.

**R-FAULT-5** A fault that could not be sent yet is held, and the renderer MUST NOT send
an action behind it: the action ends in a failure the person can try again, as R-EDIT-10
says of an edit, and goes when the person tries again once the fault has gone.

**R-FAULT-6** A renderer MUST send a fault after every edit the person made before it,
including the edits it had not yet sent, and before every action the person
triggers after it. When the road to the session has no room for the fault yet, the
renderer holds it, and sends it in its place as soon as there is room.

## Fixtures

The fixtures are under `conformance/renderer/kept/`, beside this file.
The runner validates each case against `schema.json` before it runs it.

A case is a list of steps. Each step makes one thing happen to the renderer and
then states what must be true. The steps are abstract. Only the `payload` of a
`receive` step holds wire messages, so when the protocol changes the cases that
remain change their payloads and nothing else. A payload is what a session sends,
`#/$defs/SessionMessage` of the catalog, stamped as the session stamps it, except in a
step whose expectation is that the renderer refuses it with a fatal fault; a `variant`
is read as any string, as R-VARIANT-1 has a renderer read it.

| Step | What a renderer does |
| --- | --- |
| `receive` | hands the payload to the renderer as the runtime would deliver it: an incremental message or a replacement |
| `restart` | tells the renderer that the runtime reports this viewer must start over |
| `resume` | resumes a dropped connection without a restart |
| `declined` | the session declines the renderer's connection before it is listed: the connection ends for good with the refusal's code and its structured detail |
| `edit` | the person changes the value of the control that is bound to a path, as typing would; with `composition` the change is part of an input method's composition or its commit |
| `activate` | the person triggers a component, or responds to its confirmation when `target` is given |
| `choose-files` | the person chooses files for a `FileInput`, with the system's picker or by dragging them onto it |
| `remove-file` | the person removes a file that a `FileInput` lists |
| `key` | the person presses a key with the keyboard focus on a component (a field, an Item, a row, a part of one); `composing` marks a key that the input method takes |
| `menu` | the person opens a menu: by its own button, by the context menu of an Item or a row, by the keyboard, or by the button at the end of the toolbar that holds what was folded; the menu stays open for the assertions of the step and the next step closes it |
| `menu-choose` | the person chooses an item of the open menu by its label; a list of labels is a path through submenus |
| `host` | what the host says changes: the focus it routes to the panel, and what it can distinguish when it opens a focus request |
| `answer-focus` | the host answers the latest focus request of the renderer: accepted or not, or, with no `accepted`, the connection to the host is lost |
| `reply` | the provider answers the latest request the renderer sent, an action |
| `wait` | time passes while the person does nothing |
| `runtime` | what the road to the provider can take changes: while its backlog is full the renderer cannot send an edit, and the failure it gets is one that can be tried again |
| `set-ui-state` | the person changes local UI state: expands a disclosure, picks a tab, sorts a table, scrolls, moves the focus or the selection |
| `set-clock` | the renderer's clock is set to an instant; the clock is the runner's, and nothing moves it but these two steps |
| `advance-clock` | the clock moves forward by a number of seconds, and ticks as it would have |

The assertions of a step read the renderer's own model and its component tree. A
native renderer reads its data model and its view tree, not pixels. An assertion
a renderer cannot evaluate is a failure, never a skip.

| Assertion | What it reads |
| --- | --- |
| `model` | the value, or the absence of a value, at a path of the view's data model |
| `displayed` | whether the view is being shown; a view with no components is not |
| `component_visible` | whether a component is displayed to the person |
| `progress` | the ratio of a determinate `Progress`, or that it is indeterminate, and its label |
| `text` | the text a component shows, or that it shows a value |
| `check_messages` | separate validation messages below the owning control, in declaration order, and their association with that control alongside its optional helper |
| `accessible_names` | the accessible names and optional semantic roles of the components |
| `markdown` | what a `Markdown` shows, as the elements it is made of |
| `files` | the files a `FileInput` holds, and that each has an offer of bytes that is still held |
| `file_offers` | the offers of bytes the renderer made, and whether each is withdrawn |
| `field_hints` | the keyboard, autofill, masking and clear button of a `TextInput` |
| `choice_presentation` | what a `ChoiceInput` is drawn as |
| `choice_custom` | whether the custom entry of a `ChoiceInput` is chosen, which shows its `TextInput` |
| `button_area` | the labels of the buttons in the button area of a `Form`, in order |
| `text_includes` | strings that must appear in the text the person reads |
| `links` | the address a `Link` leads to and how it opens, or that it leads nowhere |
| `instances` | how many instances a component repeated by a template has |
| `fact_lists` | the labels, displayed values, name and layout of a fact list |
| `image_variants` | the fit, shape and accessible name of an image |
| `option_descriptions` | option label and secondary description |
| `table_badges` | the badge level and name in a table cell |
| `table_rows` | the keys of a table's rows, in the order shown |
| `ui_state` | the local UI state of a component |
| `action_state` | the state a component shows for its action |
| `notice` | the status notice, which is none, an exact text, or a generic one |
| `text_excludes` | strings that must not appear in any text the person reads |
| `busy` | whether a control is marked busy for assistive technology |
| `actions_sent` | how many actions the renderer has sent so far |
| `last_action` | the latest action the renderer sent |
| `clock_running` | whether the renderer is following the clock |
| `rebuilt` | whether the renderer drew the view again during the step |
| `reports` | the faults reported to the session during the step |
| `faulted` | whether the renderer is in the failed state |
| `copied` | every text the renderer has put on the clipboard since the case began, in order |
| `current` | whether an Item or a row is marked as current, and exposed so to assistive technology |
| `disabled` | whether a control cannot be used: a button, or the part of an Item or a row that activates it |
| `edits_sent` | every edit the renderer has sent to the session since the case began, in order: the path, the value, and optionally the revision of the provider's writes the edit says it was made after |
| `feedback` | that the target responds visibly to the states of a pointer and a keyboard: hover, press and focus |
| `focus_requests` | every focus request the renderer has made of the host since the case began, in order: the focus values, the panel it asked for, and how it asked to open them (default when it says nothing) |
| `geometry` | how parts are placed on the page: same-size, same-left, same-right, same-top and same-baseline for all targets; no-overlap for every pair; below for two (the second is below the first); inside for two (the first is within the second) |
| `headings` | the outline level of the heading a Text component shows, or null for a Text that is not a heading |
| `menu_items` | the items of the open menu, in order: the label of each, a dash for a divider, a label followed by > for a submenu and by (disabled) for an item that cannot be chosen |
| `parts` | whether a named part of a component is there, and whether the person can see it |
| `refusal_shown` | whether the person is shown that a change of theirs was not kept |
| `row_alignment` | how a component sits along the cross axis of its row: start, center or end |
| `sent_in_order` | everything the renderer has sent to the provider since the case began, in order: an edit by its path, a fault by its severity, an action by its name |
| `sticky` | parts that stay at the top of the view when the page is scrolled past them: the toolbar, the header of a table, the header of a section |
| `text_selectable` | whether the person can select the text of a part with a pointer |
| `toolbar` | what the view's toolbar shows, in order, and what it folded into its menu, in order: a label for an action, a dash for a divider |
| `tooltips` | the tip a pointer sees over a component: the text of its accessibility description |
| `vertical_scrolls` | how many containers inside the panel scroll vertically (long text inputs excepted), and whether the page itself does |

The viewer of a case reads English (`en-US`), and its clock starts at 2026-01-01T00:00:00Z in every case, so that what a
formatter writes does not depend on the machine the runner is on. `manifest.json` names the catalog version the cases are
written against (the `version` of `catalog.json`) and the wire format they are written in, and lists every case and the schema
by path and SHA-256. A renderer reads the cases through it and checks each against its hash, and it is regenerated, never
edited.

A component is named by its id. A component a template repeats
also names its instance, which is the path of the element it shows. Fixtures that
involve scrolling run in a viewport that `schema.json` can set; a renderer picks
the nearest size it has.

### Theme conformance

The theme cases are under `conformance/theme/` and are listed, with their hashes and the catalog version, in its `manifest.json`;
both are generated from the parameter table and the sample files, never edited. `themes/` holds four themes: `empty.json` (no
field), `compact.json` and `comfortable.json` (a density alone) and `full.json` (every group written, far from the baseline).
`views/` holds the sample views. Each case in `cases/` pairs one view with one theme and lists its expectations: the component, the
part (a selector inside the component's element, empty for the element itself), what is measured (`height`, `padding_x`,
`min_width`, `radius`, `font_size`, `line_height`, `gap` or `line_count`), the parameter, and the value in points. Where the case
writes `platform`, the group is the platform's: the web renderer asserts the baseline value, a native renderer its platform
primitive. `interaction/` holds two cases: `hit-area.json` checks R-THEME-4, and `form-switch.json` switches themes in the middle of an edit and checks R-THEME-5.

### The other conformance material

Everything a renderer in another language checks itself against is in this directory, and nothing outside it is needed:

- `conformance/logic/` holds the cases of the expression language (`expression-cases.json`), of reading and writing the data
  model by path (`model-cases.json`), of quantity formatting and table sorting (`values-and-sorting.json`), and of the
  comparison functions, of reading a path that holds nothing as a null (R-DATA-3) and of the fraction digits of the numeric
  formats (`comparisons-and-fraction-digits.json`), and of how an `@item` binding resolves against the path of the entry
  it is read in (`item-bindings.json`). Each is a list of inputs with the value they must produce.
- `conformance/protocol/` holds the cases the session decides on a renderer's behalf: which hello a view admits
  (`admission.json`, `extension-refusals.json`), how the edits of several viewers merge with the Provider's writes
  (`edits.json`), and which messages a view refuses (`write-refusals.json`). A renderer that also implements the session side
  runs them; one that does not reads them to know what it will be told.
- `conformance/protocol/messages.json` holds samples of every message by who produces it, each to be read with its table
  of the catalog: `authored` is what a Provider writes, accepted and refused with the code and the path of the refusal;
  `handover` and `edits_refused` are cases in the step language of `edits.json`, whose `frame` and `frames` are exactly
  what a live session hands a viewer that starts or starts over and sends it when an edit is refused and when the refusal
  is lifted; `renderer` is what a renderer sends, edits, faults and the bodies of actions, accepted and refused.
- The frames a renderer exchanges with the session are sampled, one binary frame and its JSON reading per frame kind, in the
  session protocol's `samples/` directory beside this one (`../afui-session-v2/samples/`).
