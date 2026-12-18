<!-- Generated from spec/afui-view-v1/catalog.json and spec/afui-view-v1/authoring.md by examples/view_generate.rs. Do not edit: change those and run scripts/test.sh generate. -->

# View catalog 1.0

Every update follows one rule: **what it gives overwrites, what it does not give is left as it is, and taking something away is said in its `remove`.** Within one message the removals come first and what is given after them. Removing what is not there is not a fault.

| Message | Gives | Takes away with `remove` |
| --- | --- | --- |
| `update_components` | `components`, each added or replacing the one with its id | component ids |
| `update_data_model` | `value`, written at `path` (absent or an empty string is the whole model, which is an object) | JSON Pointers, the root excepted |
| `update_view` | `content`, `primary_action`, `actions` | slot names |

These and `replace` are what a Provider writes, the catalog's `authored` table. A Provider writes nothing else: what the session adds to its messages on the way (the number of each write), the messages the session sends a renderer of its own, and the edits, faults and actions a renderer sends back have their shapes in the `session` and `renderer` tables.

A null is a value like any other: written, it is stored, and it reads back as a null. It never removes anything. A path that holds nothing reads as a null too, so a view tests whether an optional value is set with `eq` and the literal `null`: `{"@call": "not", "args": {"value": {"@call": "eq", "args": {"left": {"@path": "/finished_at"}, "right": null}}}}` shows something only while `/finished_at` holds a value, without a boolean written beside it. An input whose path holds nothing, or a null, shows nothing entered or chosen, so a view writes no placeholder (no empty string, no empty list) for a field the person has yet to fill.

Every pointer in one `remove` names a place in the model as it was before the message: `{"update_data_model": {"remove": ["/rows/0", "/rows/2"]}}` drops the first and the third row. Removing an array element is the one change that moves paths: the elements after it move down one index, and a person's edits of those elements move with them, so a stream can drop a row without a `replace` and without what a person is typing landing on another row. Whether a segment is an index is read from the model: a member of an object named `"0"` is a key. Writing a whole array again instead is a write above every element, and takes the edits in it.

A view is a stream of messages, applied in order to a view that starts empty. `update_data_model` changes the data model, `update_components` the components, `update_view` the view's own slots, and `replace` carries those three as a whole: the view becomes exactly what they build. What the view shows is mounted in one place, the `content` slot of `update_view`; a component that nothing mounts is kept and not shown, and no id is special. A view a message leaves must hold together: removing a component that another still mounts is refused as a dangling reference, so take the reference away in the same message.

## Writing a view

- Names are snake_case: message names, property names, enum values, function names and error codes (`update_components`, `primary_action`, `date_time`, `format_number`, `view_validation_failed`). Component names are type names and stay PascalCase (`Button`, `DateTimeInput`).
- Component ids are opaque keys. Use non-empty strings of up to 256 UTF-8 bytes, following the key rules in `spec/afui-session-v2/session.md`. References use the exact same key.
- A component is mounted once: it is reached from one place in the content or from one action slot, never from two.
- There are no operators in values. To put data into text, use `format_string` with named placeholders and expressions in `with`. For example, `{"@call": "format_string", "args": {"value": "Hello {name}", "with": {"name": {"@path": "/user/name"}}}}`. A null placed into the text shows as nothing.
- Reads use bindings, writes use pointers: a binding uses `{"@path": "/absolute/path"}` to read from the model or `{"@item": "/name"}` to read from the innermost repeated element. The `path` and `remove` entries of `update_data_model` use plain JSON Pointers from the model root. Input values bound to a model-backed item write to that item. The empty string addresses the root. A slash alone addresses the root member named by the empty string. Preserve every segment after the leading slash, including empty ones. Escape a slash in a key as `~1` and a tilde as `~0`. No key names are reserved.
- A template repeats one component for each element of an array: `{"each": {"@path": "/breeds"}, "component": "breed"}`. Inside it, `{"@item": ""}` reads the entire element, and `{"@call": "index"}` returns its zero-based index. An item binding outside a template or table row reports an expression failure.
- A part of a component is written inline when it cannot be updated or addressed on its own, and is a component of its own otherwise. A table's `columns`, a fact list's `facts` and a choice's `options` change only with their component, so they are inline; a tab can be hidden on its own and is what a selection remembers, so each tab is a `Tab` component in the `children` of its `Tabs`.
- A `variant` only hints at how a component looks; a renderer that does not know it draws the default. What a component means is said by its own properties: `multiple` on a `ChoiceInput`, `multiline` and `obscured` on a `TextInput`, `kind` on a `DateTimeInput`.
- When the person may write an answer of their own besides the options, give the `ChoiceInput` a `custom` that names a `TextInput` with its own `value` path: `"custom": "model_text"`. The `TextInput`'s `label` names the entry, and its `placeholder`, `multiline` and `@checks` apply as anywhere; mount it only there, not in any `children`. The answer is then the chosen option at the choice's `value`, or else the text at the `TextInput`'s. Do not add an option that stands for "other" and a `TextInput` shown while it is chosen. A question that must be answered puts one check on the `ChoiceInput` that either part is filled: `{"@call": "or", "args": {"values": [{"@call": "required", "args": {"value": {"@path": "/model/choice"}}}, {"@call": "required", "args": {"value": {"@path": "/model/text"}}}]}}`.
- Nest components the way the request describes them: a component said to be inside another is that component's child, not its sibling.
- Put a validation message in the `message` of the check in `@checks`. Do not add a Text component to show it.
- Conditions such as `visible` and the `condition` of `if` read booleans. Null and absent values read as false. Show something only while there is at least one with `{"@call": "gt", "args": {"left": {"@path": "/count"}, "right": 0}}`. The comparisons order finite numbers only.
- The functions `required`, `regex`, `length`, `numeric`, and `email` return booleans. Use them in any condition, including in `and`, `or`, and `not`.
- `format_number`, `format_currency` and `format_quantity` take `minimum_fraction_digits` and `maximum_fraction_digits`. For time, `format_elapsed` says how long since a start, `format_date` with `style: "relative"` how far a moment is from now, and `format_quantity` with `unit: "second"` a length of time that does not change with the clock.

## Examples

A form bound to the data model, with a check:

```json
[
  {
    "replace": {
      "messages": [
        {
          "update_data_model": {
            "value": {
              "deal": {
                "amount": 1500,
                "representative": "Ada Lovelace"
              }
            }
          }
        },
        {
          "update_components": {
            "components": [
              {
                "id": "deal",
                "component": "Form",
                "children": ["representative", "amount"]
              },
              {
                "id": "representative",
                "component": "TextInput",
                "label": "Representative",
                "value": {"@path": "/deal/representative"},
                "placeholder": "Enter name"
              },
              {
                "id": "amount",
                "component": "NumberInput",
                "label": "Deal value",
                "value": {"@path": "/deal/amount"},
                "placeholder": "0.00",
                "@checks": [
                  {
                    "condition": {
                      "@call": "required",
                      "args": {"value": {"@path": "/deal/amount"}}
                    },
                    "message": "Deal value is required."
                  }
                ]
              }
            ]
          }
        },
        {"update_view": {"content": ["deal"]}}
      ]
    }
  }
]
```

A list whose items come from an array in the data model:

```json
[
  {
    "replace": {
      "messages": [
        {
          "update_data_model": {
            "value": {
              "breeds": [
                {"name": "Poodle", "url": "https://example.com/poodle.jpg"},
                {"name": "Labrador", "url": "https://example.com/lab.jpg"}
              ]
            }
          }
        },
        {
          "update_components": {
            "components": [
              {
                "id": "breeds",
                "component": "List",
                "children": {"each": {"@path": "/breeds"}, "component": "breed"}
              },
              {
                "id": "breed",
                "component": "Item",
                "title": {"@item": "/name"},
                "media": "photo"
              },
              {
                "id": "photo",
                "component": "Image",
                "url": {"@item": "/url"},
                "variant": "avatar"
              }
            ]
          }
        },
        {"update_view": {"content": ["breeds"]}}
      ]
    }
  }
]
```

Later, the same view drops the first item and records who removed it, without a replacement; the item that was second is now the first, and so is whatever a person was typing in it:

```json
[
  {
    "update_data_model": {
      "remove": ["/breeds/0"],
      "path": "/removed_by",
      "value": "Ada"
    }
  }
]
```

## Messages

What a Provider writes: the catalog's `authored` table.

### `replace`

Replaces the whole view: it becomes exactly what the operations build from an empty view, and a replacement with no operations empties it.

| Field | Type | Required | Description |
| --- | --- | --- | --- |
| `messages` | array of [Operation](#operation) | yes | The operations, applied in order. |

### `update_components`

Changes the view's components. The components given are added, or replace the ones with the same id; the ids in `remove` are taken away; every other component is left as it is. Removals come first, so a message can take a component away and give it anew. An id the view does not hold is passed over. A component may refer to components that arrive in later messages, but the view a message leaves must not refer to one it took away.

| Field | Type | Required | Description |
| --- | --- | --- | --- |
| `components` | array of [Component](#component) |  |  |
| `remove` | array of [ComponentId](#componentid) |  | The ids of the components to take away. |

### `update_data_model`

Changes the data model. `value` is written at `path`, replacing what was there, a null as a null; the places in `remove` are taken away; every other place is left as it is. Removals come first, then the write. Every pointer in `remove` names a place in the model as it was before the message, whatever else the message removes. Removing an array element moves the elements after it down one index, and nothing else moves a path. Removing a place that holds nothing is not a fault.

| Field | Type | Required | Description |
| --- | --- | --- | --- |
| `path` | string (json-pointer) |  | A JSON Pointer into the data model, where `value` is written. An omitted or empty path addresses the whole model, which is always an object. A slash alone addresses its member named by the empty string. |
| `remove` | array of string (json-pointer) |  | JSON Pointers of the places to take away. The empty pointer cannot be removed. |
| `value` | any |  | The value to write at `path`. Any JSON value, null included, is stored as it is. |

### `update_view`

Changes the view's own slots. A slot given is set; a slot named in `remove` is emptied; every other slot is left as it is. Removals come first.

| Field | Type | Required | Description |
| --- | --- | --- | --- |
| `actions` | [ActionItems](#actionitems) |  | The view's other actions, Buttons or Menus, shown in its toolbar outside the content. |
| `content` | [ChildList](#childlist) |  | The view's content: the components mounted at the top of the view, in order. A view whose content slot is empty shows nothing, whatever components it holds. |
| `primary_action` | [ComponentId](#componentid) |  | The Button that is the view's main action, shown in its toolbar outside the content. |
| `remove` | array of `"content"` or `"primary_action"` or `"actions"` |  | The slots to empty. |

## Components

### ComponentCommon

Every component has these, besides its own properties:

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `@accessibility` | [AccessibilityAttributes](#accessibilityattributes) |  |  |
| `@metadata` | object |  | Optional component-level metadata for vendor extensions. |
| `@metadata.extensions` | [Extensions](#extensions) |  |  |
| `id` | [ComponentId](#componentid) | yes |  |
| `visible` | [DynamicBoolean](#dynamicboolean) |  | Whether the component and its subtree are shown. Defaults to true. Hiding changes presentation only: values in the data model are kept. |

### AudioPlayer

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `component` | `"AudioPlayer"` | yes |  |
| `description` | [DynamicString](#dynamicstring) |  | A description of the audio, such as a title or summary. |
| `url` | [DynamicUrl](#dynamicurl) | yes | The URL of the audio to be played. |

### Badge

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `component` | `"Badge"` | yes |  |
| `level` | [SemanticLevel](#semanticlevel) |  | Default `"neutral"`. |
| `text` | [DynamicString](#dynamicstring) | yes |  |

### BooleanInput

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `component` | `"BooleanInput"` | yes |  |
| `description` | [DynamicString](#dynamicstring) |  | Helper text shown with the control and linked to it for assistive technology. |
| `label` | [DynamicString](#dynamicstring) | yes | The text to display next to the checkbox. |
| `value` | [DynamicBoolean](#dynamicboolean) | yes | The current state of the checkbox (true for checked, false for unchecked). |
| `@checks` | array of [CheckRule](#checkrule) |  | Validation rules for this component. Each failed check with a message describes this control on its own line. Failed button checks disable the action. |

### Button

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `action` | [Action](#action) | yes |  |
| `busy` | [DynamicBoolean](#dynamicboolean) |  | Work associated with this action is in progress. The button stays visible and cannot be activated while busy. Its label and icon can describe the work. |
| `component` | `"Button"` | yes |  |
| `confirm` | object |  | Ask for confirmation before running this action. This is independent of the button variant. |
| `confirm.confirm_label` | [DynamicString](#dynamicstring) |  |  |
| `confirm.message` | [DynamicString](#dynamicstring) | yes |  |
| `confirm.title` | [DynamicString](#dynamicstring) |  |  |
| `@checks` | array of [CheckRule](#checkrule) |  | Validation rules for this component. Each failed check with a message describes this control on its own line. Failed button checks disable the action. |
| `icon` | [IconName](#iconname) |  | The icon shown with the label. |
| `icon_only` | boolean |  | Show only the icon. Requires icon when true. Default `false`. |
| `label` | [DynamicString](#dynamicstring) | yes | The accessible name. Also its visible text, or its hover tooltip when icon_only is true. |
| `variant` | `"default"` or `"primary"` or `"borderless"` or `"danger"` |  | A hint for the style; a renderer that does not know the value draws the default style. 'primary' indicates the main call-to-action. 'borderless' uses link-like styling. 'danger' indicates an operation with potentially destructive effects; what makes the action safe is `confirm`, never the style. Default `"default"`. |

### Callout

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `component` | `"Callout"` | yes |  |
| `level` | [SemanticLevel](#semanticlevel) |  | Default `"neutral"`. |
| `text` | [DynamicString](#dynamicstring) | yes |  |
| `title` | [DynamicString](#dynamicstring) |  |  |

### ChoiceInput

A component that allows selecting one or more options from a list.

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `component` | `"ChoiceInput"` | yes |  |
| `custom` | [Child](#child) |  | The ID of a TextInput, offered as one more entry after the options whose answer is the text the person writes. The entry is named by the TextInput's label and drawn as that TextInput below the options while it is chosen. The options are read and written at `value` and the text at the TextInput's own `value`, two paths of which a single choice holds at most one at a time. For a single or a multiple choice. |
| `description` | [DynamicString](#dynamicstring) |  | Helper text shown with the control and linked to it for assistive technology. |
| `filterable` | boolean |  | If true, displays a search input to filter the options. Default `false`. |
| `label` | [DynamicString](#dynamicstring) |  | The label for the group of options. |
| `multiple` | boolean |  | Whether more than one option may be chosen. Default `false`. |
| `options` | array of objects | yes | The list of available options to choose from. |
| `options[].description` | [DynamicString](#dynamicstring) |  | Optional secondary text below this option's label, linked to the option as its accessible description. |
| `options[].icon` | [IconName](#iconname) |  | An optional decorative icon alongside the option label. |
| `options[].label` | [DynamicString](#dynamicstring) | yes | The text to display for this option. |
| `options[].value` | string | yes | The stable value associated with this option. |
| `value` | [DynamicStringList](#dynamicstringlist) or [DynamicString](#dynamicstring) | yes | A string, or an array of strings when `multiple` is true. Nothing chosen is a path that holds nothing, or a null, for both; the data model needs no value written for it beforehand. |
| `@checks` | array of [CheckRule](#checkrule) |  | Validation rules for this component. Each failed check with a message describes this control on its own line. Failed button checks disable the action. |

### CodeBlock

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `code` | [DynamicString](#dynamicstring) | yes |  |
| `component` | `"CodeBlock"` | yes |  |
| `label` | [DynamicString](#dynamicstring) |  |  |
| `language` | [DynamicString](#dynamicstring) |  |  |
| `wrap` | boolean |  | Default `false`. |

### DateTimeInput

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `component` | `"DateTimeInput"` | yes |  |
| `description` | [DynamicString](#dynamicstring) |  | Helper text shown with the control and linked to it for assistive technology. |
| `kind` | `"date"` or `"time"` or `"date_time"` | yes | What is chosen: a calendar date, a time of day, or both. It decides the form of `value`, `min` and `max`: an ISO 8601 date, time, or date-time. |
| `label` | [DynamicString](#dynamicstring) |  | The text label for the input field. |
| `max` | [DynamicString](#dynamicstring) and any |  | The maximum allowed date/time in ISO 8601 format. |
| `min` | [DynamicString](#dynamicstring) and any |  | The minimum allowed date/time in ISO 8601 format. |
| `value` | [DynamicString](#dynamicstring) | yes | The chosen date, time or date-time in ISO 8601 format, as `kind` says. Nothing chosen is a path that holds nothing, or a null; the data model needs no value written for it beforehand. |
| `@checks` | array of [CheckRule](#checkrule) |  | Validation rules for this component. Each failed check with a message describes this control on its own line. Failed button checks disable the action. |

### Disclosure

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `children` | [ChildList](#childlist) | yes |  |
| `component` | `"Disclosure"` | yes |  |
| `description` | [DynamicString](#dynamicstring) |  |  |
| `title` | [DynamicString](#dynamicstring) | yes |  |

### FactList

Shows the labels and values of one record.

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `component` | `"FactList"` | yes |  |
| `facts` | array of objects or [DataBinding](#databinding) | yes | The facts in order, given inline or read from a data-model path. |

### FileInput

Chooses files. What the person chooses is written as a list of `{name, ref}`, whether `multiple` is set or not. No file chosen is a path that holds nothing, a null, or an empty list; the data model needs no value written for it beforehand.

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `accept` | array of string |  | The media types accepted, such as `image/*`. Omitted means any. |
| `component` | `"FileInput"` | yes |  |
| `description` | [DynamicString](#dynamicstring) |  | Helper text shown with the control and linked to it for assistive technology. |
| `label` | [DynamicString](#dynamicstring) | yes | The text label for the control. |
| `multiple` | boolean |  | Whether more than one file may be chosen. Default `false`. |
| `value` | [DataBinding](#databinding) | yes | Where the chosen files are kept. |
| `@checks` | array of [CheckRule](#checkrule) |  | Validation rules for this component. Each failed check with a message describes this control on its own line. Failed button checks disable the action. |

### Form

The fields that are submitted together. Its primary action submits them, and runs only when the checks of the fields it holds pass; Form does not nest.

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `actions` | [ActionList](#actionlist) |  | The other actions of the form, such as reset or cancel: Button or Menu components, in order. |
| `children` | [ChildList](#childlist) | yes | The form's fields and Sections. |
| `component` | `"Form"` | yes |  |
| `primary_action` | [Child](#child) |  | The ID of the Button that submits the form. |

### Icon

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `component` | `"Icon"` | yes |  |
| `name` | [IconName](#iconname) | yes | The name of the icon to display. |

### Image

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `component` | `"Image"` | yes |  |
| `description` | [DynamicString](#dynamicstring) |  | Accessibility text for the image. |
| `url` | [DynamicUrl](#dynamicurl) | yes | The URL of the image to display. |
| `variant` | `"figure"` or `"avatar"` or `"banner"` |  | A hint for what the image is for: figure is content and is always shown whole, avatar identifies a person or thing, banner is decoration that may be cropped. A renderer that does not know the value draws a figure. Default `"figure"`. |

### Item

One entry of a List, with named content slots. It draws no border or background of its own; the List decides how entries look.

At least one of `title`, `children`.

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `actions` | [ActionList](#actionlist) |  | Secondary actions: Button or Menu components, in order. |
| `children` | [ChildList](#childlist) |  | Further content that is none of the above, such as progress. |
| `component` | `"Item"` | yes |  |
| `description` | [DynamicString](#dynamicstring) |  | A line of secondary text. |
| `media` | [Child](#child) |  | The ID of an Image or Icon shown as the entry's leading media. |
| `primary_action` | [Child](#child) |  | The ID of a Button. With it the whole entry is activatable. An entry that has one holds no other activatable entry. |
| `title` | [DynamicString](#dynamicstring) |  | The entry's name and its accessible name. |
| `trailing` | [Child](#child) |  | The ID of a Badge or Text shown at the entry's end. |

### Link

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `component` | `"Link"` | yes |  |
| `text` | [DynamicString](#dynamicstring) | yes | The text of the link, shown literally. |
| `url` | [DynamicString](#dynamicstring) | yes | Where the link leads. Only an http, https or mailto address is followed; any other is shown as plain text and reported to the Provider as a non-fatal fault with the code view_link_url_refused. |

### List

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `children` | [ChildList](#childlist) | yes | The members: Item or Section components. Use an array of IDs for a fixed set, or a template object to generate them from a data list. A Section in a List holds only Items. |
| `component` | `"List"` | yes |  |
| `empty_text` | [DynamicString](#dynamicstring) |  | Shown in place of the items when the list has none, including when the path of its template is missing. |

### Markdown

Formatted text in a subset of CommonMark: paragraphs, emphasis, inline code, links, lists, quotes, code blocks and headings. Raw HTML, images and extensions of CommonMark are shown literally.

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `component` | `"Markdown"` | yes |  |
| `text` | [DynamicString](#dynamicstring) | yes | The Markdown source. |

### Menu

A menu of actions opened from one trigger.

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `children` | [ActionList](#actionlist) | yes | The menu's items: Button or Menu (a submenu) components, in order. |
| `component` | `"Menu"` | yes |  |
| `icon` | [IconName](#iconname) |  | The icon shown with the label. |
| `icon_only` | boolean |  | Show only the icon. Requires icon when true. Default `false`. |
| `label` | [DynamicString](#dynamicstring) | yes | The accessible name. Also its visible text, or its hover tooltip when icon_only is true. |
| `variant` | `"default"` or `"primary"` or `"borderless"` or `"danger"` |  | A hint for the style; a renderer that does not know the value draws the default style. 'primary' indicates the main call-to-action. 'borderless' uses link-like styling. 'danger' indicates an operation with potentially destructive effects; what makes the action safe is `confirm`, never the style. Default `"default"`. |

### NumberInput

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `component` | `"NumberInput"` | yes |  |
| `description` | [DynamicString](#dynamicstring) |  | Helper text shown with the control and linked to it for assistive technology. |
| `label` | [DynamicString](#dynamicstring) |  | The label for the numeric input. |
| `max` | number |  | The optional upper bound. |
| `min` | number |  | The optional lower bound. |
| `placeholder` | [DynamicString](#dynamicstring) |  | The placeholder text for the input field. |
| `step` | number |  | The optional increment between valid values. |
| `unit` | [QuantityUnit](#quantityunit) |  |  |
| `value` | [DynamicNumber](#dynamicnumber) | yes | The value of the numeric input. |
| `@checks` | array of [CheckRule](#checkrule) |  | Validation rules for this component. Each failed check with a message describes this control on its own line. Failed button checks disable the action. |

### Progress

A read-only bar showing how far a task has come. Without a numeric value it shows work whose extent is unknown.

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `component` | `"Progress"` | yes |  |
| `label` | [DynamicString](#dynamicstring) |  | What is progressing, shown beside the bar and given to assistive technology. |
| `max` | [DynamicNumber](#dynamicnumber) |  | The value that means done. Defaults to 1; a value that is not a positive number also means 1. |
| `value` | [DynamicNumber](#dynamicnumber) |  | How much is done, from 0 to max. Absent, null or not a finite number: indeterminate. |

### Section

A titled group. In a Form it is a group of fields, in a List a section of Items, elsewhere a titled area. It is not collapsible: use Disclosure for that.

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `actions` | [ActionList](#actionlist) |  | Further actions of the group: Button or Menu components, in order. |
| `children` | [ChildList](#childlist) | yes | The group's content. |
| `component` | `"Section"` | yes |  |
| `description` | [DynamicString](#dynamicstring) |  | A line of text about the group. |
| `primary_action` | [Child](#child) |  | The ID of a Button shown with the title. |
| `title` | [DynamicString](#dynamicstring) | yes | The group's heading. |

### Tab

One tab of a Tabs: its title and its content. A Tab stands only in a Tabs. A hidden tab is not offered; when the selected tab is hidden, the first visible one is shown.

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `children` | [ChildList](#childlist) | yes | The tab's content. |
| `component` | `"Tab"` | yes |  |
| `title` | [DynamicString](#dynamicstring) | yes | The tab's title and its accessible name. |

### Table

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `caption` | [DynamicString](#dynamicstring) |  |  |
| `columns` | array of objects | yes |  |
| `columns[].align` | `"start"` or `"center"` or `"end"` |  | Default `"start"`. |
| `columns[].key` | string | yes |  |
| `columns[].label` | [DynamicString](#dynamicstring) | yes |  |
| `columns[].level` | [SemanticLevel](#semanticlevel) |  | A level evaluated in each row. The cell uses the Badge presentation and sorts by its displayed value. |
| `columns[].monospace` | boolean |  | Default `false`. |
| `columns[].sortable` | boolean |  | Default `true`. |
| `columns[].text` | [DynamicString](#dynamicstring) |  |  |
| `component` | `"Table"` | yes |  |
| `empty_text` | [DynamicString](#dynamicstring) |  |  |
| `row_actions` | [ActionList](#actionlist) |  | The other actions of each row: Button or Menu components, in order. Evaluated in the scope of the row's data. |
| `row_key` | string |  |  |
| `row_primary_action` | [Child](#child) |  | The ID of a Button run when a row is activated. Evaluated in the scope of the row's data. |
| `rows` | array of object or [DataBinding](#databinding) | yes |  |
| `selection` | [DataBinding](#databinding) |  | Data binding path holding the selected row's row_key value (string, number, or null when nothing is selected). |
| `sort` | [DataBinding](#databinding) |  | Holds null or an object with a sortable column key and an ascending or descending direction. |

### Tabs

Content in tabs, one shown at a time. Which tab is selected is the viewer's own state, kept with the tab's id.

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `children` | [ChildList](#childlist) | yes | The tabs in order: Tab components. |
| `component` | `"Tabs"` | yes |  |

### Text

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `component` | `"Text"` | yes |  |
| `heading` | `1` or `2` or `3` |  | Makes the text a heading at this outline level. A level of the document outline, not a size. |
| `text` | [DynamicString](#dynamicstring) | yes | The text to display, shown literally. |
| `variant` | `"caption"` or `"body"` |  | A hint for the base text style. A renderer that does not know the value draws body text. Default `"body"`. |

### TextInput

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `component` | `"TextInput"` | yes |  |
| `content_type` | `"search"` or `"email"` or `"url"` or `"tel"` or `"address"` |  | What the text is, for the keyboard, autofill and field style. It validates nothing. |
| `description` | [DynamicString](#dynamicstring) |  | Helper text shown with the control and linked to it for assistive technology. |
| `label` | [DynamicString](#dynamicstring) | yes | The text label for the input field. |
| `multiline` | boolean |  | Whether the text may hold line breaks. Default `false`. |
| `obscured` | boolean |  | Whether the text is secret, such as a password: it is not shown as typed. A secret is one line, so it does not combine with `multiline`. Default `false`. |
| `placeholder` | [DynamicString](#dynamicstring) |  | The placeholder text for the input field. |
| `value` | [DynamicString](#dynamicstring) | yes |  |
| `@checks` | array of [CheckRule](#checkrule) |  | Validation rules for this component. Each failed check with a message describes this control on its own line. Failed button checks disable the action. |

### Video

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `component` | `"Video"` | yes |  |
| `poster` | [DynamicUrl](#dynamicurl) |  | The URL of the poster image to display before the video plays. |
| `url` | [DynamicUrl](#dynamicurl) | yes | The URL of the video to display. |

## Functions

A function is called where a value is expected: `{"@call": name, "args": {...}}`.

### `and` → boolean

True when every value is true. Each value is read as a boolean (see DynamicBoolean).

| Argument | Type | Required | Description |
| --- | --- | --- | --- |
| `values` | array of [DynamicBoolean](#dynamicboolean) | yes | The list of boolean values to evaluate. |

### `contains` → boolean

Whether an array has an element deeply equal to item. False when items is not an array.

| Argument | Type | Required | Description |
| --- | --- | --- | --- |
| `item` | [DynamicValue](#dynamicvalue) | yes |  |
| `items` | [DynamicValue](#dynamicvalue) | yes |  |

### `email` → boolean

Checks that the value is a valid email address.

| Argument | Type | Required | Description |
| --- | --- | --- | --- |
| `value` | [DynamicString](#dynamicstring) | yes |  |

### `eq` → boolean

Whether two JSON values are deeply equal. A path that holds nothing reads as null, so `eq` with the literal `null` tests whether a value is unset, and `not` of it whether it is set.

| Argument | Type | Required | Description |
| --- | --- | --- | --- |
| `left` | [DynamicValue](#dynamicvalue) | yes |  |
| `right` | [DynamicValue](#dynamicvalue) | yes |  |

### `format_currency` → string

Formats a number as an amount of a currency in the viewer's locale, with the fraction digits of the currency's minor unit unless minimum_fraction_digits or maximum_fraction_digits say otherwise. Null or absent values return null.

| Argument | Type | Required | Description |
| --- | --- | --- | --- |
| `currency` | [DynamicString](#dynamicstring) | yes | The ISO 4217 currency code (e.g., 'USD', 'EUR'). |
| `grouping` | [DynamicBoolean](#dynamicboolean) |  | Optional. If true, uses locale-specific grouping separators (e.g. '1,000'). If false, returns raw digits (e.g. '1000'). Defaults to true. |
| `maximum_fraction_digits` | integer |  | Optional. The most fraction digits shown; the amount is rounded half away from zero to this many. Defaults to the digits of the currency's minor unit (2 for USD, 0 for JPY), raised to minimum_fraction_digits when that is larger. |
| `minimum_fraction_digits` | integer |  | Optional. The fewest fraction digits shown, padded with zeros. Defaults to the digits of the currency's minor unit, lowered to maximum_fraction_digits when that is smaller. Larger than a given maximum_fraction_digits is an evaluation error. |
| `value` | [DynamicNumber](#dynamicnumber) or null |  |  |

### `format_date` → string

Formats a timestamp into a string in the viewer's locale: with a TR35 pattern, with `date_style` and `time_style`, or with `style` set to relative. A pattern or styles show the moment itself. `style: relative` says how far the moment is from now, in the past or the future (3 minutes ago, in 2 days), and is recomputed against the renderer's clock. For how long something has been going on since a start use format_elapsed; for a length of time that does not change with the clock use format_quantity with a duration unit.

| Argument | Type | Required | Description |
| --- | --- | --- | --- |
| `date_style` | `"short"` or `"medium"` or `"long"` or `"full"` |  |  |
| `format` | [DynamicString](#dynamicstring) |  | A Unicode TR35 date pattern string. Token Reference: - Year: 'yy' (26), 'yyyy' (2026) - Month: 'M' (1), 'MM' (01), 'MMM' (Jan), 'MMMM' (January) - Day: 'd' (1), 'dd' (01), 'E' (Tue), 'EEEE' (Tuesday) - Hour (12h): 'h' (1-12), 'hh' (01-12) - requires 'a' for AM/PM - Hour (24h): 'H' (0-23), 'HH' (00-23) - Military Time - Minute: 'mm' (00-59) - Second: 'ss' (00-59) - Period: 'a' (AM/PM) Examples: - 'MMM dd, yyyy' -> 'Jan 16, 2026' - 'HH:mm' -> '14:30' (Military) - 'h:mm a' -> '2:30 PM' - 'EEEE, d MMMM' -> 'Friday, 16 January' |
| `style` | `"relative"` |  |  |
| `time_style` | `"short"` or `"medium"` or `"long"` or `"full"` |  |  |
| `value` | [DynamicValue](#dynamicvalue) or null |  |  |

### `format_elapsed` → string

Formats how long it has been from a start to an end in the viewer's locale, in whole seconds and in the two largest units (for example 2 hr, 5 min). With no `until` the end is the current time and the text keeps up with it; with one the result does not change. A start after the end gives zero. Null or absent `since` returns null. Use it for how long since something started (running for, waiting for): without `until` it is recomputed against the renderer's clock. For how far a moment is from now, past or future, use format_date with `style: relative`; for a length of time that is a value of its own and does not change with the clock, use format_quantity with `unit: second`.

| Argument | Type | Required | Description |
| --- | --- | --- | --- |
| `since` | [DynamicValue](#dynamicvalue) or null | yes | The start: a timestamp string or a number of milliseconds since the Unix epoch. |
| `until` | [DynamicValue](#dynamicvalue) |  | Optional. The end, written like `since`. Without it the elapsed time runs up to the current time. |

### `format_number` → string

Formats a number in the viewer's locale with the given grouping and notation, and 0 to 3 fraction digits unless minimum_fraction_digits or maximum_fraction_digits say otherwise. Null or absent values return null.

| Argument | Type | Required | Description |
| --- | --- | --- | --- |
| `grouping` | [DynamicBoolean](#dynamicboolean) |  | Optional. If true, uses locale-specific grouping separators (e.g. '1,000'). If false, returns raw digits (e.g. '1000'). Defaults to true. |
| `maximum_fraction_digits` | integer |  | Optional. The most fraction digits shown; the number is rounded half away from zero to this many. Defaults to 3, raised to minimum_fraction_digits when that is larger. |
| `minimum_fraction_digits` | integer |  | Optional. The fewest fraction digits shown, padded with zeros. Defaults to 0. Larger than a given maximum_fraction_digits is an evaluation error. |
| `notation` | `"standard"` or `"compact"` |  |  |
| `value` | [DynamicNumber](#dynamicnumber) or null |  |  |

### `format_quantity` → string

Formats a quantity in the viewer's locale, with 0 to 2 fraction digits unless minimum_fraction_digits or maximum_fraction_digits say otherwise. Percent values are already percentages: 38 means 38%. A duration unit such as `second` formats a length of time that is a value of its own and does not change with the clock (a measured run time, a timeout), in the two largest units; from a second up the units are whole, so fraction digits apply only below a second. For time since a moment use format_elapsed, for a moment relative to now format_date with `style: relative`. Null or absent values return null.

| Argument | Type | Required | Description |
| --- | --- | --- | --- |
| `maximum_fraction_digits` | integer |  | Optional. The most fraction digits shown; the number is rounded half away from zero to this many. Defaults to 2, raised to minimum_fraction_digits when that is larger. |
| `minimum_fraction_digits` | integer |  | Optional. The fewest fraction digits shown, padded with zeros. Defaults to 0. Larger than a given maximum_fraction_digits is an evaluation error. |
| `style` | `"short"` or `"long"` or `"narrow"` |  | Default `"short"`. |
| `unit` | [QuantityUnit](#quantityunit) | yes |  |
| `value` | [DynamicNumber](#dynamicnumber) or null |  |  |

### `format_string` → string

Replaces each {name} in value with the expression of that name in with. Other text, including unknown placeholders and dollar-prefixed placeholders, stays literal. A null or missing value shows as empty text, arrays and objects show as JSON, and other values show as strings.

| Argument | Type | Required | Description |
| --- | --- | --- | --- |
| `value` | [DynamicString](#dynamicstring) | yes |  |
| `with` | object of [DynamicValue](#dynamicvalue) |  | Expressions keyed by placeholder name. |

### `gt` → boolean

Whether left is greater than right. Only two finite numbers are compared: when either side is anything else (null, absent, a string, a boolean, an array or an object) the result is false.

| Argument | Type | Required | Description |
| --- | --- | --- | --- |
| `left` | [DynamicValue](#dynamicvalue) | yes |  |
| `right` | [DynamicValue](#dynamicvalue) | yes |  |

### `gte` → boolean

Whether left is greater than or equal to right. Only two finite numbers are compared: when either side is anything else (null, absent, a string, a boolean, an array or an object) the result is false.

| Argument | Type | Required | Description |
| --- | --- | --- | --- |
| `left` | [DynamicValue](#dynamicvalue) | yes |  |
| `right` | [DynamicValue](#dynamicvalue) | yes |  |

### `if` → any

The value of then when condition is true, otherwise the value of else. Only the chosen branch is evaluated.

| Argument | Type | Required | Description |
| --- | --- | --- | --- |
| `condition` | [DynamicBoolean](#dynamicboolean) | yes |  |
| `else` | [DynamicValue](#dynamicvalue) | yes |  |
| `then` | [DynamicValue](#dynamicvalue) | yes |  |

### `index` → number

The place, from zero, of the element of the innermost template this expression is evaluated in. It is only valid inside a repeated scope, where an @item binding reads the element.

### `length` → boolean

Checks string length constraints.

| Argument | Type | Required | Description |
| --- | --- | --- | --- |
| `max` | integer |  | The maximum allowed length. |
| `min` | integer |  | The minimum allowed length. |
| `value` | [DynamicString](#dynamicstring) | yes |  |

### `lt` → boolean

Whether left is less than right. Only two finite numbers are compared: when either side is anything else (null, absent, a string, a boolean, an array or an object) the result is false.

| Argument | Type | Required | Description |
| --- | --- | --- | --- |
| `left` | [DynamicValue](#dynamicvalue) | yes |  |
| `right` | [DynamicValue](#dynamicvalue) | yes |  |

### `lte` → boolean

Whether left is less than or equal to right. Only two finite numbers are compared: when either side is anything else (null, absent, a string, a boolean, an array or an object) the result is false.

| Argument | Type | Required | Description |
| --- | --- | --- | --- |
| `left` | [DynamicValue](#dynamicvalue) | yes |  |
| `right` | [DynamicValue](#dynamicvalue) | yes |  |

### `not` → boolean

True when the value, read as a boolean (see DynamicBoolean), is not true.

| Argument | Type | Required | Description |
| --- | --- | --- | --- |
| `value` | [DynamicBoolean](#dynamicboolean) | yes | The boolean value to negate. |

### `numeric` → boolean

Checks numeric range constraints.

| Argument | Type | Required | Description |
| --- | --- | --- | --- |
| `max` | number |  | The maximum allowed value. |
| `min` | number |  | The minimum allowed value. |
| `value` | [DynamicNumber](#dynamicnumber) | yes |  |

### `or` → boolean

True when any value is true. Each value is read as a boolean (see DynamicBoolean).

| Argument | Type | Required | Description |
| --- | --- | --- | --- |
| `values` | array of [DynamicBoolean](#dynamicboolean) | yes | The list of boolean values to evaluate. |

### `pluralize` → string

Returns the string for the Common Locale Data Repository (CLDR) plural category of the count (zero, one, two, few, many, other) in the viewer's locale, the `locale` its hello reports. Requires an 'other' fallback; a category the count falls in but the call does not give uses 'other'. For English, just use 'one' and 'other'.

| Argument | Type | Required | Description |
| --- | --- | --- | --- |
| `few` | [DynamicString](#dynamicstring) |  | String for the 'few' category (e.g., small groups in Slavic languages). |
| `many` | [DynamicString](#dynamicstring) |  | String for the 'many' category (e.g., large groups in various languages). |
| `one` | [DynamicString](#dynamicstring) |  | String for the 'one' category (e.g., 1 item). |
| `other` | [DynamicString](#dynamicstring) | yes | The default/fallback string (used for general plural cases). |
| `two` | [DynamicString](#dynamicstring) |  | String for the 'two' category (used in Arabic, Welsh, etc.). |
| `value` | [DynamicNumber](#dynamicnumber) | yes | The numeric value used to determine the plural category. |
| `zero` | [DynamicString](#dynamicstring) |  | String for the 'zero' category (e.g., 0 items). |

### `regex` → boolean

Checks that the value matches a regular expression string.

| Argument | Type | Required | Description |
| --- | --- | --- | --- |
| `pattern` | string | yes | The regular expression to search for in the value. Uses the View regex dialect: a portable subset of ECMAScript pattern syntax in Unicode mode with no flags. Matching is case-sensitive, '.' excludes line terminators, and '^' and '$' match only at the ends of the value. Backreferences, lookbehind, named groups and '\p{...}' are not allowed. Patterns longer than 256 code points or that could backtrack catastrophically are rejected. |
| `value` | [DynamicString](#dynamicstring) | yes |  |

### `required` → boolean

Checks that the value is not null, undefined, or empty.

| Argument | Type | Required | Description |
| --- | --- | --- | --- |
| `value` | any | yes | The value to check. |

## What the session and the renderer send

A Provider does not write these. The session sends a renderer the Provider's messages with what it adds to them, and messages of its own (the catalog's `session` table); a renderer sends back edits, faults and actions (the `renderer` table), which reach the Provider as events.

### From the session to a renderer

#### `edits_refused`

Which edits of this viewer the session holds as refused, sent by the session alone to that viewer whenever that changes and again after each handover while any is refused. Each message says all of them, and an empty list lifts them all. While an edit is refused the session turns the viewer's actions away with `view_edits_unsynced`, and a refusal is lifted when the person makes an edit at its path, or above it, that is kept, or when a write of the Provider reaches its path; the removal of an earlier array element moves it as it moves an edit.

| Field | Type | Required | Description |
| --- | --- | --- | --- |
| `refused` | array of objects | yes | The refused edits, one for each path, in the order of their paths. Past 1024 paths they are held as one, at `/`. |
| `refused[].code` | `"view_edit_invalid"` or `"view_edit_stale"` or `"view_overlay_full"` | yes | Why it was refused: `view_edit_invalid` for an edit that does not follow the protocol, says it was made on a view the session has not written, or does not fit the data model; `view_edit_stale` for one made before writes the session no longer keeps; `view_overlay_full` when the viewer already has as many edits waiting as the session keeps. |
| `refused[].message` | string | yes | What the session says of it, in English, for a log. A renderer shows the person its own text. |
| `refused[].path` | string | yes | The JSON Pointer of the edit, where its place now is. |

#### `replace`

A replacement, which is either the Provider's or a handover. A handover is the session's own: it hands a viewer that starts, or has to start over, the view as it stands with that viewer's own edits laid over it, and it is the first message of the connection after the runtime starts the viewer. Every other replacement is the Provider's, sent on with what the session adds, and is a write at the root that takes every edit the renderer holds.

| Field | Type | Required | Description |
| --- | --- | --- | --- |
| `edits` | integer | yes | The `number` of the last edit of this viewer that the view already holds; zero when it holds none. A renderer lays over a handover the edits it holds with a higher number. |
| `revision` | integer | yes | The number of the Provider's writes the view is as of; zero before the first. |

#### `update_components`

The Provider's `update_components`, sent on as it was written.

#### `update_data_model`

The Provider's `update_data_model`, sent on with the number the session gave the write. The session counts the writes the Provider makes to a view, a replacement being one, and a renderer says with each edit which of them it had applied.

| Field | Type | Required | Description |
| --- | --- | --- | --- |
| `revision` | integer | yes | The number of this write among the Provider's writes to the view, counted from one. |

#### `update_view`

The Provider's `update_view`, sent on as it was written.

### From a renderer to the session

#### `action`

The body of the request a renderer opens when a person triggers an event action: the action itself, with nothing around it. It is not an ordered message and names no kind; the Provider answers the request. What the person entered reaches the Provider as edits ahead of it, never in it.

| Field | Type | Required | Description |
| --- | --- | --- | --- |
| `context` | object | yes | The event's `context`, each value evaluated when it was triggered, under the keys the event gives. |
| `name` | string | yes | The `name` of the action's event. |
| `source_component_id` | [ComponentId](#componentid) | yes | The component the person triggered. |
| `timestamp` | string (date-time) | yes | When the person triggered it. |
| `user_message` | string |  | The event's `user_message`, evaluated when it was triggered; present only when the event defines one. |

#### `edit`

One place a person changed, sent on the ordered road ahead of whatever the person does next. A later edit at the same path, or above it, takes the place of one not yet sent.

| Field | Type | Required | Description |
| --- | --- | --- | --- |
| `number` | integer | yes | This edit's place among the edits the renderer has sent on this page, counted from one. |
| `path` | string | yes | The JSON Pointer of the place in the data model. |
| `revision` | integer | yes | The `revision` of the last write of the Provider's the renderer had applied when the person made the edit, from `#/session/update_data_model` or `#/session/replace`; zero before the first. |
| `value` | any | yes | The value the person put there. Any JSON value, null included. |

#### `fault`

A condition the renderer met while reading or drawing the view, sent on the ordered road after every edit the person made before it. Nothing answers it. A report that does not have this shape reaches the Provider as `view_fault_invalid`, at the path of what was wrong, and as fatal only when its `fatal` says so.

| Field | Type | Required | Description |
| --- | --- | --- | --- |
| `code` | [FaultCode](#faultcode) | yes | What kind of condition it is, from the closed list of `FaultCode`. |
| `fatal` | boolean | yes | Whether the renderer can no longer show the view. After a fatal fault it shows only a notice, ignores every later message, and reports nothing more. |
| `message` | string | yes | What went wrong. It holds no value from the content. |
| `path` | string | yes | A JSON Pointer to the place in the message or the replacement the renderer was reading, counted from its first message; empty when the fault concerns no place. |

## Shared types

### AccessibilityAttributes

Attributes to enhance accessibility when using assistive technologies like screen readers or model understanding.

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `description` | [DynamicString](#dynamicstring) |  | Additional information provided by assistive technologies about an element such as instructions, format requirements, or result of an action. For example, a mute button might have a label of 'Mute' and a description of 'Silences notifications about this conversation'. |
| `hidden` | [DynamicBoolean](#dynamicboolean) |  | Hides the element and its children from assistive technologies when true. Default is false. |
| `label` | [DynamicString](#dynamicstring) |  | A short string, typically 1 to 3 words, used by assistive technologies to convey the purpose or intent of an element. For example, an input field might have an accessible label of 'User ID' or a button might be labeled 'Submit'. |
| `live` | `"off"` or `"polite"` or `"assertive"` |  | Controls screen reader announcements for dynamic updates (WAI-ARIA aria-live). 'polite' waits for user pause; 'assertive' interrupts immediately for alerts. Default `"off"`. |

### Action

What happens when the person activates the component: exactly one of an event for the Provider or a request to take a focus value somewhere else in the session.

Exactly one of `event`, `focus`.

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `event` | object |  | The event sent to the Provider. |
| `event.context` | object of [DynamicValue](#dynamicvalue) |  | A JSON object containing the key-value pairs for the action context. Values can be literals or paths. Use literal values unless the value must be dynamically bound to the data model. Do NOT use paths for static IDs. |
| `event.name` | string | yes | The name of the action, which the Provider receives as the `name` of `#/renderer/action`. |
| `event.user_message` | [DynamicString](#dynamicstring) |  | An optional human-readable message describing the action performed by the user, resolved by the renderer and sent as the `user_message` of `#/renderer/action`. |
| `focus` | object |  | Asks the session to move the focus: the renderer sends a focus request for the panel this view is mounted in. The Provider receives no message. Each key must be one the panel declares in `requests_focus`. |
| `focus.values` | object of [DynamicValue](#dynamicvalue) | yes | Focus values by `provider:key`, evaluated when the action is triggered. A value that is missing or null makes the action unavailable. |

### ActionItems

Ordered action references and semantic groups. A group is omitted when none of its actions are visible.

array of [Child](#child) or object

### ActionList

[ActionItems](#actionitems) or [Template](#template)

### ActionPresentation

How a component that carries an action presents it: shared by Button and the trigger of a Menu. Where the action is mounted decides which of these apply; a renderer may drop the icon or the label to the platform's convention, never the accessible name.

When `{"properties":{"icon_only":{"const":true}},"required":["icon_only"],"type":"object"}`, also `{"required":["icon"],"type":"object"}`.

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `icon` | [IconName](#iconname) |  | The icon shown with the label. |
| `icon_only` | boolean |  | Show only the icon. Requires icon when true. Default `false`. |
| `label` | [DynamicString](#dynamicstring) |  | The accessible name. Also its visible text, or its hover tooltip when icon_only is true. |
| `variant` | `"default"` or `"primary"` or `"borderless"` or `"danger"` |  | A hint for the style; a renderer that does not know the value draws the default style. 'primary' indicates the main call-to-action. 'borderless' uses link-like styling. 'danger' indicates an operation with potentially destructive effects; what makes the action safe is `confirm`, never the style. Default `"default"`. |

### AuthoredMessage

One message a Provider writes: an object that names exactly one of the kinds in `#/authored`. A field a reader does not know is ignored. A view starts empty and its messages are applied in order. Some rules span messages and are not stated here: component ids are unique within a view; a component is mounted once, reached from one place in the content or from one action slot, never from two.

[OneAuthoredKind](#oneauthoredkind)

### CheckRule

A boolean condition and an optional message for a failed check. Every check on a component must pass.

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `condition` | [DynamicBoolean](#dynamicboolean) | yes | Whether the check passes. |
| `message` | [DynamicString](#dynamicstring) |  | Text to display while the check fails. |

### Checkable

Components pass their checks when every condition is true.

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `@checks` | array of [CheckRule](#checkrule) |  | Validation rules for this component. Each failed check with a message describes this control on its own line. Failed button checks disable the action. |

### Child

A reference to a single child component ID.

[ComponentId](#componentid)

### ChildList

A list of child component IDs or a template that repeats one component for each element of an array in the data model.

When `{"type":"object"}`, also `{"$ref":"#/$defs/Template"}`.

array of [ComponentId](#componentid) or object

### Component

One component: the properties every component has and the ones of its own type, nothing else.

[ComponentCommon](#componentcommon) and [anyComponent](#anycomponent)

### ComponentId

The unique identifier of a component, used for both its definition and the references to it within one view. It is an opaque key: non-empty, at most 256 UTF-8 bytes, and excludes the code points listed in the AFUI session specification.

string (opaque-key)

### DataBinding

A JSON Pointer into the model or the innermost repeated item. An empty pointer reads the entire object or item. A missing value reads as null.

object or object

### DynamicBoolean

A boolean literal, binding, or call. True reads as true. False, null, and absent values read as false. An expression that gives any other value fails.

boolean or null or [DataBinding](#databinding) or [FunctionCall](#functioncall)

### DynamicNumber

Represents a value that can be either a literal number, a path to a number in the data model, or a function call returning a number.

number or [DataBinding](#databinding) or [FunctionCall](#functioncall)

### DynamicString

Represents a string

string or [DataBinding](#databinding) or [FunctionCall](#functioncall)

### DynamicStringList

Represents a value that can be either a literal array of strings, a path to a string array in the data model, or a function call returning a string array.

array of string or [DataBinding](#databinding) or [FunctionCall](#functioncall)

### DynamicUrl

The address of bytes an element loads: a URL as written, or `asset:<name>`, which names one of the session's assets — a byte offer the session declared, listed in its View metadata. A renderer resolves an `asset:` reference where it resolves the value, so a literal and a value bound from the data model are the same reference; one that names no asset loads nothing and is reported as `view_asset_undeclared`.

string or [DataBinding](#databinding) or [FunctionCall](#functioncall)

### DynamicValue

A value that can be a literal, null included, a path, or a function call returning any type. A path that holds nothing reads as null.

null or string or number or boolean or array or object or [DataBinding](#databinding) or [FunctionCall](#functioncall)

### Extensions

Optional extension metadata. Property names are opaque keys with the same rules as component ids.

### FaultCode

What kind of condition a renderer reports, stable enough to act on. Fatal: `view_validation_failed` for content that is not valid or not recognised, including a component, property, value or function the renderer does not have, and `view_renderer_failure` for a failure of the renderer's own. Not fatal, each reported once for each component and expression: `view_expression_error` for an expression that failed, `view_link_url_refused` for a link whose address the renderer does not follow, `view_focus_value_missing` for a focus action whose value is missing or null, `view_markdown_heading_clamped` for a heading deeper than the outline goes, `view_file_value_invalid` for a `FileInput` value that is not a list of entries with names, and `view_asset_undeclared` for an `asset:` reference to a name the session's assets do not have.

`"view_validation_failed"` or `"view_renderer_failure"` or `"view_expression_error"` or `"view_link_url_refused"` or `"view_focus_value_missing"` or `"view_markdown_heading_clamped"` or `"view_file_value_invalid"` or `"view_asset_undeclared"`

### FunctionCall

Invokes a named function. `@call` names it, and `args` carry what the function defines.

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `@call` | string | yes | The name of the function to call. |

### IconName

An icon: a catalog name, or a binding to one. Names describe what the icon means, not how it is drawn. The loading icon may animate according to the renderer and reduced-motion preferences.

`"account_circle"` or `"add"` or `"arrow_back"` or `"arrow_forward"` or `"attach_file"` or `"calendar_today"` or `"call"` or `"camera"` or `"check"` or `"close"` or `"delete"` or `"download"` or `"edit"` or `"event"` or `"error"` or `"fast_forward"` or `"favorite"` or `"favorite_off"` or `"folder"` or `"help"` or `"home"` or `"info"` or `"location_on"` or `"loading"` or `"lock"` or `"lock_open"` or `"mail"` or `"menu"` or `"more_vert"` or `"more_horiz"` or `"notifications_off"` or `"notifications"` or `"pause"` or `"payment"` or `"person"` or `"phone"` or `"photo"` or `"play"` or `"print"` or `"refresh"` or `"rewind"` or `"search"` or `"send"` or `"settings"` or `"share"` or `"shopping_cart"` or `"skip_next"` or `"skip_previous"` or `"star"` or `"star_half"` or `"star_off"` or `"stop"` or `"upload"` or `"visibility"` or `"visibility_off"` or `"volume_down"` or `"volume_mute"` or `"volume_off"` or `"volume_up"` or `"warning"` or `"copy"` or `"duplicate"` or `"open_elsewhere"` or `"archive"` or `"link"` or `"save"` or `"filter"` or `"sort"` or `"terminal"` or `"web"` or `"dashboard"` or `"workflow"` or `"ordered_list"` or `"branch"` or `"package"` or `"window"` or `"chip"` or `"sparkles"` or `"columns"` or `"bolt"` or `"key"` or [DataBinding](#databinding)

### OneAuthoredKind

No more than one kind is named, whether or not the others are well formed.

any

### Operation

A message that changes the view in place: what a replacement carries.

[OneAuthoredKind](#oneauthoredkind)

### QuantityUnit

`"bit"` or `"byte"` or `"nanosecond"` or `"microsecond"` or `"millisecond"` or `"second"` or `"minute"` or `"hour"` or `"day"` or `"week"` or `"celsius"` or `"fahrenheit"` or `"percent"` or `"meter"` or `"kilometer"` or `"centimeter"` or `"millimeter"` or `"inch"` or `"foot"` or `"yard"` or `"mile"` or `"gram"` or `"kilogram"` or `"ounce"` or `"pound"` or `"liter"` or `"milliliter"` or `"gallon"` or `"fluid_ounce"` or `"bit_per_second"` or `"byte_per_second"` or `"kilometer_per_hour"` or `"mile_per_hour"` or `"meter_per_second"`

### RendererMessage

One ordered message a renderer sends the session: an object that names exactly one of `edit` and `fault`. A field a reader does not know is ignored. An action is not one of them: it is the body of a request, `#/renderer/action`.

edit or fault

### SemanticLevel

A status level or an expression resolving to one.

`"neutral"` or `"info"` or `"success"` or `"warning"` or `"danger"` or [DataBinding](#databinding) or [FunctionCall](#functioncall)

### SessionMessage

One message a renderer receives from the session: an object that names exactly one of the kinds in `#/session`. A field a reader does not know is ignored. The Provider's messages arrive as `#/session` gives them, in the order the Provider sent them, and `edits_refused` comes between them as the session sends it.

update_components or update_data_model or update_view or replace or edits_refused

### Template

Repeats `component` once for each element of the array `each` reads. Inside each instance, an `@item` binding reads from that element, and `index` gives its place.

| Property | Type | Required | Description |
| --- | --- | --- | --- |
| `component` | [ComponentId](#componentid) | yes | The component each instance repeats. |
| `each` | [DataBinding](#databinding) | yes | The array the instances are made from. |

### anyComponent

Text or Link or Image or Icon or Video or AudioPlayer or List or FactList or Tabs or Tab or Button or TextInput or BooleanInput or ChoiceInput or NumberInput or DateTimeInput or CodeBlock or Disclosure or Progress or Table or Badge or Callout or Item or Menu or Form or Section or Markdown or FileInput

### anyFunction

required or regex or length or numeric or email or format_string or format_number or format_currency or format_date or format_elapsed or pluralize or index or and or or or not or contains or eq or lt or lte or gt or gte or format_quantity or if
