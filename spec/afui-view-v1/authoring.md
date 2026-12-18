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
