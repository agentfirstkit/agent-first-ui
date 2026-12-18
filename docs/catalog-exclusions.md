# AFUI View Catalog Exclusions

This document records components, properties, and state bindings that are **deliberately excluded** from the AFUI view catalog, along with the rationale for each decision.

AFUI's view catalog is a **semantic catalog**, not a cross-platform widget toolkit. A provider declares *what* the user is reading, deciding, or editing; each renderer decides *how* to present and interact with it according to its own platform conventions, viewport width, and input modality.

Any feature that requires bespoke layout, custom drawing, or direct control over visual chrome belongs in an HTML page surface rather than in the view catalog (see [Building a Provider UI](providers.md) and [View renderer contract](../spec/afui-view-v1/renderer-contract.md)).

Do not re-introduce the items below without refuting the underlying design reasons documented here.

---

## Criterion: Business State vs. Ephemeral Local UI State

A property belongs in the data model **if and only if** its value can be interpreted independently of any UI control as a query parameter, a submittable field, or a business result.

- **Belongs in the data model**: form field values, query filters, server-side sort criteria (`Table.sort` when bound), pagination cursors, and domain results.
- **Must stay renderer-local UI state**: scroll position, input focus, temporary client-side sorting of already-loaded rows, local option-filter text inside a choice picker, whether a disclosure is expanded, and which tab a viewer currently has open.

---

## `Modal`

A modal dialog is a **presentation mechanism**, not a business semantic. Declaring `Modal` in the catalog forces every renderer to interrupt the current surface with an overlay, regardless of whether that pattern fits the host or device. On a desktop host with ample space and keyboard-driven workflows, secondary edits belong in inline editors, inspectors, or sibling panels; on a narrow mobile screen, a sheet or navigation push is more natural; on a terminal or voice client, an overlay dialog does not exist at all.

`Modal` also creates an irreconcilable state-ownership problem. When a dialog contains a server-validated form, the renderer cannot know whether to dismiss the dialog after submission until the provider responds. Binding `Modal.open` into the data model solves dismissal only by leaking ephemeral UI state into business data—and simultaneously grants the provider the ability to pop up an uninvited overlay whenever it writes to the model.

**Use instead:**
- Simple confirmation before a destructive or significant action: `Button.confirm` (pure semantic intent; each platform chooses its own native confirmation affordance).
- Secondary or optional details: `Disclosure`.
- Multi-field input or server-validated secondary workflows: a dedicated `Form` panel (opened via a `focus` action) or an inline `Section` / `Form`.

---

## `Disclosure.open` and `Tabs.selected`

Whether a disclosure section is expanded or which tab is currently selected cannot be interpreted as a query parameter, submittable field, or business result—both are purely **ephemeral local UI state**.

- **`Disclosure.open` is excluded completely** (both data-model binding and static literal): a static literal would only take effect on first mount before local UI state takes precedence, making a property named `open` misleading. A `Disclosure` always represents secondary content that starts collapsed; content that should be visible by default belongs in a `Section`. When a form submission fails on a field inside a collapsed `Disclosure`, the renderer automatically expands it to reveal the error.
- **`Tabs.selected` is excluded completely**: `Tabs` itself remains in the catalog because "mutually exclusive peer content in the same location" is a genuine structural semantic, not a layout trick. Which tab a person is currently viewing is strictly renderer-local UI state (keyed by tab identity across updates and replacements). If switching views corresponds to distinct server-side resources or post-action navigation, model them as separate panels navigated via `focus` actions rather than as a data-bound tab index.

---

## `ChoiceInput.displayStyle` (`chips`, `checkbox`, etc.)

Whether a choice is single-select or multi-select, how many options exist, whether options carry descriptions, and whether the list is filterable are **semantic facts** known to the provider. Whether those choices should be drawn as segmented controls, a popup menu, radio buttons, checkboxes, or pill chips is a **platform and viewport decision** that only the renderer can make accurately.

Allowing providers to specify `displayStyle` lets authors hardcode desktop or web widget aesthetics that break in narrow panes, clash with native platform HIGs, and produce inconsistent controls across providers within the same host. Presentation heuristics (such as option-count thresholds for segments versus popups) also do not belong as MUST requirements in the shared renderer contract; the contract locks only semantic invariants (selected value, edits, accessibility, and option descriptions).

**Use instead:**
- Declare only the semantic properties of `ChoiceInput` (cardinality, options, optional descriptions, filterability) and let each renderer pick its idiomatic native control form.

---

## Single-Element Array Values for Single-Select `ChoiceInput`

Representing a single-select (`multiple` false) choice as a one-element array (for example, `["pdf"]` instead of `"pdf"`) leaks an internal widget convenience—sharing one code path with multi-select—into the provider's business data model. Domain schemas naturally represent a single choice as a scalar string (or `null` when unset), not as a list constrained to length 0 or 1.

**Use instead:**
- Single-select `ChoiceInput` binds to a scalar value (or `null` / absent when unselected); multi-select `ChoiceInput` binds to an array of values.

---

## Visual Layout & Chrome Primitives (`Card`, `Divider`, `Column`, `Row`)

`Card`, `Divider`, `Column`, and `Row` are visual layout primitives inherited from web and widget-tree frameworks. Exposing them in a semantic catalog turns the provider into a layout engine—deciding borders, elevation, horizontal hairlines, and side-by-side box arrangements without knowing the host's screen width, font scale, or visual system.

In practice, this causes narrow-pane clipping, inconsistent spacing across providers, nested "card inside card" chrome clutter, orphaned hairlines when adjacent items are hidden, and brittle renderer heuristics trying to guess structural intent from arbitrary box trees.

**Use instead:**
- Express structure with semantic containers: `Section` (titled logical grouping), `Form` (submittable group of fields), `List` + `Item` (homogeneous collection of entries), `Table` (tabular data), and `FactList` (key-value summary).
- Where a container already provides its own heading or context (the view root, a `Tabs` pane, or a `Disclosure`), accept an ordered `children` list directly rather than requiring an anonymous box wrapper.
- Group actions in `actions` slots and `Menu` using semantic action groups instead of flat `Divider` nodes so empty groups disappear automatically when their members are hidden.
- For UIs that genuinely require custom 2D layout or bespoke visual composition, use an HTML page surface rather than rebuilding CSS Flexbox in the view catalog.

---

## Visual-Widget Naming (`CheckBox`, `Slider`, `TextField`, `ChoicePicker`) and `List.variant: "grid"`

Naming input components after specific visual widgets (`CheckBox`, `Slider`) or mixing naming families (`TextField`, `ChoicePicker`, `DateTimeInput`, `FileInput`) conflates data semantics with one desktop-era depiction. A boolean setting is often rendered as a toggle switch rather than a checkbox; a bounded number may be rendered as a slider, stepper, or numeric input depending on precision and available width.

Similarly, `List.variant: "grid"` instructs the renderer to draw a multi-column tile grid regardless of viewport width. In a narrow side panel or phone screen, a grid degrades back into a list anyway, leaving the variant ignored or cramped.

**Use instead:**
- Use a single semantic `*Input` family across all inputs: `TextInput`, `ChoiceInput`, `BooleanInput`, `NumberInput` (with optional `min` / `max` / `step`), `DateTimeInput`, and `FileInput`.
- Describe collection items semantically (e.g. whether items carry media previews or compact metadata) and let the renderer choose list versus grid density according to available space.
