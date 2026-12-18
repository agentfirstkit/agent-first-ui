//! What a view looks like after messages are applied to it: the components it
//! holds, its data model, and the checks that only the assembled whole can
//! answer (every reference lands, every table sort names a column).
//!
//! A view is one component tree with one data model. A session with several
//! panels has one view for each, kept apart by whoever holds them; no message
//! names a view, because a stream is the stream of exactly one.
//!
//! Nothing here knows a session. A stream applied to an empty view gives the
//! same result whether a viewer is watching or not.

use super::ViewViolation;
use super::edits::{ViewModelChange, element_index, segments};
use super::schema::Catalog;
use super::validate::{afui_catalog, validate_frame};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// One view as the messages applied so far have left it: its flat component
/// table and its data model. The default is the empty view every stream starts
/// from: no components, an empty object for a data model.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewState {
    /// The components, in the order they were first defined; a later definition
    /// of the same `id` replaces the earlier one in place.
    pub components: Vec<Value>,
    /// The view's data model.
    pub data_model: Value,
    /// The components mounted at the top of the view, as a ChildList; `None` shows nothing.
    pub content: Option<Value>,
    /// The `Button` that is the view's primary action, shown in the panel's toolbar. It is
    /// mounted there, not in the content.
    pub primary_action: Option<String>,
    /// The view's further actions, in order: `Button` and `Menu` references or action groups mounted
    /// in the panel's toolbar after the primary action.
    pub actions: Vec<Value>,
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            components: Vec::new(),
            data_model: json!({}),
            content: None,
            primary_action: None,
            actions: Vec::new(),
        }
    }
}

/// Applies `messages` to `state` and returns the state they leave, or the first
/// message that cannot be applied, such as a data-model path that is not one.
///
/// The messages are expected to have passed [`validate_messages_v1`]; applying
/// checks only what applying needs. `state` is not changed on failure.
///
/// [`validate_messages_v1`]: super::validate_messages_v1
pub fn apply_messages_v1(
    state: &ViewState,
    messages: &[Value],
) -> Result<ViewState, ViewViolation> {
    let mut view = Applier::new(state.clone());
    for (index, message) in messages.iter().enumerate() {
        view.apply(message).map_err(|mut fault| {
            fault.path = format!("/{index}{}", fault.path);
            fault
        })?;
    }
    Ok(view.finish())
}

/// The effect of a frame on the committed view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewCommit {
    /// One incremental operation was committed, with the changes it made to the data model in
    /// the order it made them; the edits a renderer holds follow each through
    /// [`ViewEditOverlay::reconcile`](super::ViewEditOverlay::reconcile).
    Incremental(Vec<ViewModelChange>),
    /// A replacement was committed.
    Replacement,
}

/// Reads a single renderer's version 1 view stream against the AFUI catalog.
/// Each accepted message is atomic. An invalid one leaves the committed state
/// unchanged.
pub struct ViewStream {
    catalog: &'static Catalog,
    applier: Applier,
}

impl ViewStream {
    /// Starts with an empty view and loads the built-in catalog.
    pub fn new() -> Result<Self, ViewViolation> {
        Ok(Self {
            catalog: afui_catalog()?,
            applier: Applier::new(ViewState::default()),
        })
    }

    /// The last committed view.
    pub fn state(&self) -> &ViewState {
        self.applier.state()
    }

    /// Judges and applies a view frame. Session control messages are handled by the caller.
    /// Resolve bindings against the viewer's model after reconciling any local edits.
    pub fn apply(&mut self, message: &Value) -> Result<ViewCommit, ViewViolation> {
        validate_frame(self.catalog, message, "").and_then(|()| {
            self.applier
                .apply_with_validation(message, Some(ViewState::validate_component_tree))
        })
    }
}

type ValidateCommit = fn(&ViewState) -> Result<(), ViewViolation>;

/// A view that messages are applied to one at a time.
pub(super) struct Applier {
    state: ViewState,
}

impl Applier {
    pub(super) fn new(state: ViewState) -> Self {
        Self { state }
    }

    pub(super) fn state(&self) -> &ViewState {
        &self.state
    }

    /// The view the messages left.
    pub(super) fn finish(self) -> ViewState {
        self.state
    }

    /// Applies one message, and returns the changes it made to the data model, in the order it
    /// made them; a replacement is a write at the root. One that cannot be applied leaves the
    /// view as it was.
    pub(super) fn apply(&mut self, message: &Value) -> Result<Vec<ViewModelChange>, ViewViolation> {
        Ok(match self.apply_with_validation(message, None)? {
            ViewCommit::Incremental(changes) => changes,
            ViewCommit::Replacement => vec![ViewModelChange::Written(Vec::new())],
        })
    }

    fn apply_with_validation(
        &mut self,
        message: &Value,
        validate: Option<ValidateCommit>,
    ) -> Result<ViewCommit, ViewViolation> {
        let Some(body) = message.get("replace") else {
            let mut proposed = self.state.clone();
            let changes = apply_operation(&mut proposed, message)?;
            if let Some(validate) = validate {
                validate(&proposed)?;
            }
            self.state = proposed;
            return Ok(ViewCommit::Incremental(changes));
        };
        let mut view = ViewState::default();
        for (index, inner) in body["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            apply_operation(&mut view, inner).map_err(|mut fault| {
                fault.path = format!("/replace/messages/{index}");
                fault
            })?;
        }
        if let Some(validate) = validate {
            validate(&view)?;
        }
        self.state = view;
        Ok(ViewCommit::Replacement)
    }
}

impl ViewState {
    /// Every reference in a view must land and not circle, and it must be a tree: a component
    /// is mounted once, from one place in the content or from one action slot. A component that
    /// nothing mounts is kept and not shown. What a
    /// reference may point at is judged last, so a rule about types never sees a missing target.
    pub(super) fn validate_component_tree(&self) -> Result<(), ViewViolation> {
        if self.components.is_empty()
            && self.content.is_none()
            && self.primary_action.is_none()
            && self.actions.is_empty()
        {
            return Ok(());
        }
        let by_id: BTreeMap<_, _> = self
            .components
            .iter()
            .filter_map(|component| component["id"].as_str().map(|id| (id, component)))
            .collect();
        let slots = self.slot_refs();
        for (target, path) in &slots {
            if !by_id.contains_key(target) {
                return Err(ViewViolation {
                    code: "dangling_component_reference",
                    path: path.clone(),
                    message: format!("the view references missing component `{target}`"),
                });
            }
        }
        let mut visiting = BTreeSet::new();
        let mut visited = BTreeSet::new();
        enum Visit<'a> {
            Enter {
                id: &'a str,
                source: &'a str,
                suffix: String,
            },
            Exit(&'a str),
        }
        // Check disconnected definitions too. A later update can attach them.
        let starts = slots
            .iter()
            .map(|(target, _)| *target)
            .chain(by_id.keys().copied());
        for start in starts {
            let mut stack = vec![Visit::Enter {
                id: start,
                source: "",
                suffix: String::new(),
            }];
            while let Some(visit) = stack.pop() {
                let (id, source, suffix) = match visit {
                    Visit::Enter { id, source, suffix } => (id, source, suffix),
                    Visit::Exit(id) => {
                        visiting.remove(id);
                        visited.insert(id);
                        continue;
                    }
                };
                if visited.contains(id) {
                    continue;
                }
                let component = by_id.get(id).ok_or_else(|| {
                    reference_fault(
                        "dangling_component_reference",
                        source,
                        &suffix,
                        format!(
                            "component `{source}` references missing component `{id}` at {suffix}"
                        ),
                    )
                })?;
                if !visiting.insert(id) {
                    return Err(reference_fault(
                        "cyclic_component_reference",
                        source,
                        &suffix,
                        format!("component `{id}` forms a cycle at {suffix}"),
                    ));
                }
                stack.push(Visit::Exit(id));
                stack.extend(
                    child_refs_of(component)
                        .into_iter()
                        .rev()
                        .map(|(target, suffix)| Visit::Enter {
                            id: target,
                            source: id,
                            suffix,
                        }),
                );
            }
        }
        self.validate_mounts(&by_id, &slots)?;
        self.validate_roles(&by_id)
    }

    /// The components the view itself mounts, each with the place of its reference.
    fn slot_refs(&self) -> Vec<(&str, String)> {
        let mut refs = Vec::new();
        if let Some(content) = &self.content {
            child_list_refs(content, "/view/content", &mut refs);
        }
        if let Some(id) = &self.primary_action {
            refs.push((id, "/view/primary_action".to_owned()));
        }
        action_refs(&self.actions, "/view/actions", &mut refs);
        refs
    }

    /// A view is a tree: of the components reachable from the view's own slots, none is mounted
    /// twice.
    fn validate_mounts(
        &self,
        by_id: &BTreeMap<&str, &Value>,
        slots: &[(&str, String)],
    ) -> Result<(), ViewViolation> {
        let mut pending = Vec::new();
        let mut mounted = BTreeSet::new();
        for (target, path) in slots {
            if !mounted.insert(*target) {
                return Err(twice(target, path.clone()));
            }
            pending.push(*target);
        }
        while let Some(id) = pending.pop() {
            let Some(component) = by_id.get(id) else {
                continue;
            };
            for (target, suffix) in child_refs_of(component) {
                if !mounted.insert(target) {
                    return Err(reference_fault(
                        "component_mounted_twice",
                        id,
                        &suffix,
                        format!("component `{target}` is mounted more than once"),
                    ));
                }
                pending.push(target);
            }
        }
        Ok(())
    }

    /// What each reference may point at, and what may stand inside what.
    fn validate_roles(&self, by_id: &BTreeMap<&str, &Value>) -> Result<(), ViewViolation> {
        let kind_of = |id: &str| by_id.get(id).and_then(|c| c["component"].as_str());
        let slots = self.slot_refs();
        if let Some(id) = &self.primary_action
            && kind_of(id) != Some("Button")
        {
            return Err(role_fault(
                "primary_action_not_button",
                "/view/primary_action".to_owned(),
                format!("the view's primary action `{id}` is not a Button"),
            ));
        }
        if let Some((target, path)) = slots
            .iter()
            .find(|(target, _)| kind_of(target) == Some("Tab"))
        {
            return Err(role_fault(
                "tab_outside_tabs",
                path.clone(),
                format!("the view mounts Tab `{target}`, which stands only in a Tabs"),
            ));
        }
        for (target, path) in slots
            .iter()
            .filter(|(_, path)| path.starts_with("/view/actions"))
        {
            if !matches!(kind_of(target), Some("Button" | "Menu")) {
                return Err(role_fault(
                    "action_member_invalid",
                    path.clone(),
                    format!("the view's action `{target}` is not a Button or Menu"),
                ));
            }
        }
        for component in &self.components {
            let Some(id) = component["id"].as_str() else {
                continue;
            };
            let kind = component["component"].as_str().unwrap_or_default();
            for (target, suffix) in child_refs_of(component) {
                let property = suffix.split('/').nth(1).unwrap_or_default();
                let target_kind = kind_of(target).unwrap_or_default();
                let wrong = |code: &'static str, expected: &str| {
                    Err(reference_fault(
                        code,
                        id,
                        &suffix,
                        format!(
                            "component `{id}` references `{target}` ({target_kind}) at {suffix}, which takes {expected}"
                        ),
                    ))
                };
                match (kind, property) {
                    (_, "primary_action" | "row_primary_action") if target_kind != "Button" => {
                        return wrong("primary_action_not_button", "a Button");
                    }
                    (_, "actions" | "row_actions") | ("Menu", "children")
                        if !matches!(target_kind, "Button" | "Menu") =>
                    {
                        return wrong("action_member_invalid", "a Button or Menu");
                    }
                    ("Item", "media") if !matches!(target_kind, "Image" | "Icon") => {
                        return wrong("item_media_invalid", "an Image or Icon");
                    }
                    ("Item", "trailing") if !matches!(target_kind, "Badge" | "Text") => {
                        return wrong("item_trailing_invalid", "a Badge or Text");
                    }
                    ("ChoiceInput", "custom") if target_kind != "TextInput" => {
                        return wrong("choice_custom_not_text_input", "a TextInput");
                    }
                    ("Tabs", "children") if target_kind != "Tab" => {
                        return wrong("tabs_member_invalid", "a Tab");
                    }
                    (_, _)
                        if target_kind == "Tab" && !(kind == "Tabs" && property == "children") =>
                    {
                        return wrong("tab_outside_tabs", "no Tab: a Tab stands only in a Tabs");
                    }
                    ("List", "children") if !matches!(target_kind, "Item" | "Section") => {
                        return wrong("list_member_invalid", "an Item or Section");
                    }
                    ("Section", "children") if target_kind != "Item" && self.in_list(id) => {
                        return wrong("list_member_invalid", "an Item");
                    }
                    _ => {}
                }
            }
        }
        self.validate_containment(by_id)
    }

    /// Whether a `Section` is a member of some `List`.
    fn in_list(&self, section: &str) -> bool {
        self.components.iter().any(|component| {
            component["component"] == "List"
                && child_refs_of(component)
                    .iter()
                    .any(|(target, suffix)| *target == section && suffix.starts_with("/children"))
        })
    }

    /// An entry that can be activated holds no other, and a form holds no form. Both are about
    /// what is anywhere inside, so each is found by walking the content below the component.
    fn validate_containment(&self, by_id: &BTreeMap<&str, &Value>) -> Result<(), ViewViolation> {
        for component in &self.components {
            let Some(id) = component["id"].as_str() else {
                continue;
            };
            let activatable = is_activatable(component);
            let form = component["component"] == "Form";
            if !activatable && !form {
                continue;
            }
            let mut pending: Vec<(&str, &str, String)> = content_refs_of(component)
                .into_iter()
                .map(|(target, suffix)| (target, id, suffix))
                .collect();
            let mut seen = BTreeSet::new();
            while let Some((target, source, suffix)) = pending.pop() {
                let Some(inner) = by_id.get(target) else {
                    continue;
                };
                if !seen.insert(target) {
                    continue;
                }
                if form && inner["component"] == "Form" {
                    return Err(reference_fault(
                        "form_nested",
                        source,
                        &suffix,
                        format!("form `{target}` is inside form `{id}` at {suffix}"),
                    ));
                }
                if activatable && is_activatable(inner) {
                    let property = if inner["component"] == "Table" {
                        "row_primary_action"
                    } else {
                        "primary_action"
                    };
                    return Err(reference_fault(
                        "activatable_nested",
                        target,
                        &format!("/{property}"),
                        format!(
                            "component `{target}` can be activated and is inside `{id}`, which can be too"
                        ),
                    ));
                }
                pending.extend(
                    content_refs_of(inner)
                        .into_iter()
                        .map(|(next, suffix)| (next, target, suffix)),
                );
            }
        }
        Ok(())
    }

    /// Every focus a `Button` asks for must be one the panel's declaration lets its view request:
    /// the session's own check of a request, made when the view is written rather than when a
    /// person acts.
    pub(super) fn validate_focus(&self, requests_focus: &[String]) -> Result<(), ViewViolation> {
        for component in &self.components {
            let Some(values) = component
                .pointer("/action/focus/values")
                .and_then(Value::as_object)
            else {
                continue;
            };
            let id = component["id"].as_str().unwrap_or_default();
            if let Some(key) = values.keys().find(|key| !requests_focus.contains(key)) {
                return Err(reference_fault(
                    "focus_key_undeclared",
                    id,
                    &format!(
                        "/action/focus/values/{}",
                        key.replace('~', "~0").replace('/', "~1")
                    ),
                    format!(
                        "component `{id}` requests focus `{key}`, which the panel does not declare in `requests_focus`"
                    ),
                ));
            }
        }
        Ok(())
    }

    pub(super) fn validate_table_sorts(&self) -> Result<(), ViewViolation> {
        // A model binding is shared; an item binding is checked at each instance.
        let tables = self
            .components
            .iter()
            .filter(|component| component["component"] == "Table");
        let mut scoped = false;
        for table in tables {
            let sort = &table["sort"];
            if let Some(path) = sort["@path"].as_str() {
                let id = table["id"].as_str().unwrap_or_default();
                self.validate_table_sort(id, table, path)?;
            } else if sort.get("@item").is_some() {
                scoped = true;
            }
        }
        if !scoped {
            return Ok(());
        }
        let components: BTreeMap<_, _> = self
            .components
            .iter()
            .filter_map(|component| Some((component["id"].as_str()?, component)))
            .collect();
        let mut pending = Vec::new();
        if let Some(content) = &self.content {
            let mut refs = Vec::new();
            child_list_refs(content, "/view/content", &mut refs);
            for (id, property) in refs {
                enqueue_child(
                    &mut pending,
                    &self.data_model,
                    content,
                    id,
                    &property,
                    None,
                    0,
                );
            }
        }
        let mut visited = BTreeSet::new();
        // Offline projection may contain fragments with no content, or a cycle
        // that the session's tree validation will diagnose separately.
        while let Some((id, base, level)) = pending.pop() {
            if level >= components.len() || !visited.insert((id, base.clone())) {
                continue;
            }
            let Some(component) = components.get(id) else {
                continue;
            };
            if component["component"] == "Table"
                && component["sort"].get("@item").is_some()
                && let Some(path) = model_pointer(&component["sort"], base.as_deref())
            {
                self.validate_table_sort(id, component, &path)?;
            }
            for (child, property) in child_refs_of(component) {
                let list = property.rsplit_once('/').map_or_default(|(path, _)| path);
                enqueue_child(
                    &mut pending,
                    &self.data_model,
                    component.pointer(list).unwrap_or(&Value::Null),
                    child,
                    &property,
                    base.as_deref(),
                    level + 1,
                );
            }
        }
        Ok(())
    }

    fn validate_table_sort(
        &self,
        id: &str,
        table: &Value,
        path: &str,
    ) -> Result<(), ViewViolation> {
        let Some(value) = self
            .data_model
            .pointer(path)
            .filter(|value| !value.is_null())
        else {
            return Ok(());
        };
        let sort_key = value["key"].as_str();
        let valid_key = sort_key.is_some()
            && table["columns"].as_array().is_some_and(|columns| {
                columns
                    .iter()
                    .any(|column| column["key"].as_str() == sort_key && column["sortable"] != false)
            });
        if !valid_key {
            return Err(ViewViolation {
                code: "view_table_sort_invalid",
                path: format!("{path}/key"),
                message: format!("Table '{id}' sort key must name a sortable column"),
            });
        }
        if !matches!(
            value["direction"].as_str(),
            Some("ascending" | "descending")
        ) {
            return Err(ViewViolation {
                code: "view_table_sort_invalid",
                path: format!("{path}/direction"),
                message: format!("Table '{id}' sort direction must be ascending or descending"),
            });
        }
        Ok(())
    }

    /// Takes away the components with the ids in `ids`. An id the view does not hold is passed
    /// over: what it names is already not there.
    fn remove_components(&mut self, ids: &[Value]) {
        self.components
            .retain(|held| !ids.iter().any(|id| held.get("id") == Some(id)));
    }

    pub(super) fn merge_components(&mut self, incoming: &[Value]) {
        for component in incoming {
            let id = component.get("id");
            match self.components.iter_mut().find(|held| held.get("id") == id) {
                Some(held) => *held = component.clone(),
                None => self.components.push(component.clone()),
            }
        }
    }
}

fn fault(code: &'static str, message: String) -> ViewViolation {
    ViewViolation {
        code,
        path: String::new(),
        message,
    }
}

fn reference_fault(
    code: &'static str,
    source: &str,
    suffix: &str,
    message: String,
) -> ViewViolation {
    let source = source.replace('~', "~0").replace('/', "~1");
    ViewViolation {
        code,
        path: format!("/components/{source}{suffix}"),
        message,
    }
}

/// A component that is the target of a gesture on its own: an `Item` with a primary action, or
/// a `Table` with a primary action for its rows.
fn is_activatable(component: &Value) -> bool {
    match component["component"].as_str() {
        Some("Item") => component.get("primary_action").is_some(),
        Some("Table") => component.get("row_primary_action").is_some(),
        _ => false,
    }
}

fn role_fault(code: &'static str, path: String, message: String) -> ViewViolation {
    ViewViolation {
        code,
        path,
        message,
    }
}

fn twice(target: &str, path: String) -> ViewViolation {
    ViewViolation {
        code: "component_mounted_twice",
        path,
        message: format!("component `{target}` is mounted more than once"),
    }
}

/// The references of a component that are content, as opposed to the ones that mount an action.
fn content_refs_of(component: &Value) -> Vec<(&str, String)> {
    child_refs_of(component)
        .into_iter()
        .filter(|(_, suffix)| {
            ![
                "/primary_action",
                "/row_primary_action",
                "/actions",
                "/row_actions",
            ]
            .iter()
            .any(|slot| suffix.starts_with(slot))
        })
        .collect()
}

/// Every component a component mounts, each with the JSON Pointer of the reference inside it:
/// its content, and the actions it owns.
fn child_refs_of(component: &Value) -> Vec<(&str, String)> {
    let mut refs = Vec::new();
    for key in [
        "media",
        "trailing",
        "custom",
        "primary_action",
        "row_primary_action",
    ] {
        if let Some(id) = component[key].as_str() {
            refs.push((id, format!("/{key}")));
        }
    }
    for key in ["children", "actions", "row_actions"] {
        let value = &component[key];
        let path = format!("/{key}");
        if (key == "children" && component["component"] != "Menu") || value.is_object() {
            child_list_refs(value, &path, &mut refs);
        } else if let Some(items) = value.as_array() {
            action_refs(items, &path, &mut refs);
        }
    }
    refs
}

fn action_refs<'a>(items: &'a [Value], path: &str, refs: &mut Vec<(&'a str, String)>) {
    for (index, item) in items.iter().enumerate() {
        if let Some(id) = item.as_str() {
            refs.push((id, format!("{path}/{index}")));
        } else {
            child_list_refs(&item["actions"], &format!("{path}/{index}/actions"), refs);
        }
    }
}

fn child_list_refs<'a>(value: &'a Value, path: &str, refs: &mut Vec<(&'a str, String)>) {
    if let Some(items) = value.as_array() {
        refs.extend(
            items.iter().enumerate().filter_map(|(index, item)| {
                item.as_str().map(|id| (id, format!("{path}/{index}")))
            }),
        );
    }
    if let Some(id) = value["component"].as_str() {
        refs.push((id, format!("{path}/component")));
    }
}

fn enqueue_child<'a>(
    pending: &mut Vec<(&'a str, Option<String>, usize)>,
    model: &Value,
    list: &Value,
    child: &'a str,
    property: &str,
    base: Option<&str>,
    level: usize,
) {
    if property.ends_with("/component") {
        if let Some(pointer) = model_pointer(&list["each"], base)
            && let Some(rows) = model.pointer(&pointer).and_then(Value::as_array)
        {
            pending.extend(
                (0..rows.len()).map(|index| (child, Some(format!("{pointer}/{index}")), level)),
            );
        }
    } else {
        pending.push((child, base.map(str::to_owned), level));
    }
}

/// The absolute pointer a model-backed binding reads or writes.
fn model_pointer(binding: &Value, item_pointer: Option<&str>) -> Option<String> {
    if let Some(path) = binding["@path"].as_str() {
        return Some(path.to_owned());
    }
    Some(format!("{}{}", item_pointer?, binding["@item"].as_str()?))
}

fn path_invalid() -> ViewViolation {
    fault(
        "data_model_path_invalid",
        "Invalid data model path.".to_owned(),
    )
}

/// Writes `value` at `path` of `model`, a null as a null. The containers a path needs and does
/// not find are made: an array when the next segment is an index, an object otherwise.
fn write_data(model: &mut Value, keys: &[String], value: &Value) -> Result<(), ViewViolation> {
    let Some((last, parents)) = keys.split_last() else {
        *model = value.clone();
        return Ok(());
    };
    let mut current = model;
    for (index, key) in parents.iter().enumerate() {
        current = match current {
            Value::Array(items) => {
                let index = array_index(key).ok_or_else(path_invalid)?;
                if index >= items.len() {
                    items.resize(index + 1, Value::Null);
                }
                &mut items[index]
            }
            Value::Object(fields) => fields.entry(key.clone()).or_insert(Value::Null),
            _ => return Err(path_invalid()),
        };
        if current.is_null() {
            *current = if element_index(&keys[index + 1]).is_some() {
                json!([])
            } else {
                json!({})
            };
        }
    }
    match current {
        Value::Array(items) => {
            let index = array_index(last).ok_or_else(path_invalid)?;
            if index >= items.len() {
                items.resize(index + 1, Value::Null);
            }
            items[index] = value.clone();
        }
        Value::Object(fields) => {
            fields.insert(last.clone(), value.clone());
        }
        _ => return Err(path_invalid()),
    }
    Ok(())
}

/// Removes what is at `keys` of `model`, and says what that changed. Whether a segment is an
/// array index is read from the model, never from how the segment looks: a member named `"0"` of
/// an object is a key like any other. Nothing there is nothing to remove, and not a fault; it is
/// still a change at that place, which takes the edits there.
fn remove_data(model: &mut Value, keys: &[String]) -> ViewModelChange {
    let written = || ViewModelChange::Written(keys.to_vec());
    let Some((last, parents)) = keys.split_last() else {
        return written();
    };
    let mut current = model;
    for key in parents {
        let child = match current {
            Value::Array(items) => element_index(key).and_then(|index| items.get_mut(index)),
            Value::Object(fields) => fields.get_mut(key),
            _ => None,
        };
        let Some(child) = child else {
            return written();
        };
        current = child;
    }
    match current {
        Value::Array(items) => match element_index(last).filter(|index| *index < items.len()) {
            Some(index) => {
                items.remove(index);
                ViewModelChange::ElementRemoved {
                    array: parents.to_vec(),
                    index,
                }
            }
            None => written(),
        },
        Value::Object(fields) => {
            fields.remove(last);
            written()
        }
        _ => written(),
    }
}

/// The places an `update_data_model` removes, in the order they are taken away. Every pointer names
/// a place in the model as it was before the message, so the places are taken from the last to
/// the first: what lies after a place, or inside it, goes before the place itself, and the
/// removal of an array element never moves a place that is still to be removed.
fn removal_order(paths: &[Value]) -> Result<Vec<Vec<String>>, ViewViolation> {
    let mut places = Vec::new();
    for path in paths.iter().filter_map(Value::as_str) {
        let keys = segments(path);
        if keys.is_empty() {
            return Err(fault(
                "data_model_path_invalid",
                "The root of the data model is not removed; write an empty object at the root to empty it."
                    .to_owned(),
            ));
        }
        places.push(keys);
    }
    places.sort_by(|left, right| place_order(right, left));
    places.dedup();
    Ok(places)
}

/// Document order of two places: segment by segment, an index before a larger index, a place
/// before what is inside it.
fn place_order(left: &[String], right: &[String]) -> std::cmp::Ordering {
    for (a, b) in left.iter().zip(right) {
        let order = match (element_index(a), element_index(b)) {
            (Some(a), Some(b)) => a.cmp(&b),
            _ => a.cmp(b),
        };
        if order.is_ne() {
            return order;
        }
    }
    left.len().cmp(&right.len())
}

fn array_index(key: &str) -> Option<usize> {
    element_index(key).filter(|index| *index <= 10_000)
}

/// Writes a person's edit into `model`: the value is stored at the path, a null as a null.
pub(super) fn set_value(model: &mut Value, path: &str, value: &Value) -> Result<(), ViewViolation> {
    write_data(model, &segments(path), value)
}

/// Applies one operation, an update of the components, of the data model or of the view's own
/// slots, to `view`, and returns the changes it made to the data model in the order it made them.
///
/// Every update follows one rule: what it gives overwrites, what it does not give is left as it
/// is, and taking something away is said in its `remove`. Within one message the removals come
/// first and what is given after them, so a message can take a thing away and give it anew.
pub(super) fn apply_operation(
    view: &mut ViewState,
    message: &Value,
) -> Result<Vec<ViewModelChange>, ViewViolation> {
    let removed = |body: &Value| body["remove"].as_array().cloned().unwrap_or_default();
    if let Some(body) = message.get("update_components") {
        view.remove_components(&removed(body));
        if let Some(components) = body["components"].as_array() {
            view.merge_components(components);
        }
    } else if let Some(body) = message.get("update_data_model") {
        let mut changes = Vec::new();
        for place in removal_order(&removed(body))? {
            changes.push(remove_data(&mut view.data_model, &place));
        }
        if let Some(value) = body.get("value") {
            let path = body["path"].as_str().unwrap_or("");
            let keys = segments(path);
            if keys.is_empty() && !value.is_object() {
                return Err(fault(
                    "data_model_root_invalid",
                    "The root of the data model is an object.".to_owned(),
                ));
            }
            write_data(&mut view.data_model, &keys, value)?;
            changes.push(ViewModelChange::Written(keys));
        }
        return Ok(changes);
    } else if let Some(body) = message.get("update_view") {
        for slot in removed(body) {
            match slot.as_str() {
                Some("content") => view.content = None,
                Some("primary_action") => view.primary_action = None,
                Some("actions") => view.actions = Vec::new(),
                _ => {}
            }
        }
        if let Some(content) = body.get("content") {
            view.content = Some(content.clone());
        }
        if let Some(primary) = body["primary_action"].as_str() {
            view.primary_action = Some(primary.to_owned());
        }
        if let Some(actions) = body["actions"].as_array() {
            view.actions = actions.clone();
        }
    }
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::{ViewEdit, ViewEditOverlay};

    #[test]
    fn shared_item_bindings_preserve_json_pointer_segments() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../spec/afui-view-v1/conformance/logic/item-bindings.json"
        ))
        .unwrap();
        for case in fixture["cases"].as_array().unwrap() {
            let pointer = model_pointer(&case["binding"], case["base"].as_str());
            assert_eq!(pointer.as_deref(), case["pointer"].as_str(), "{case}");
            if let Some(pointer) = pointer {
                assert_eq!(
                    fixture["model"].pointer(&pointer),
                    case.get("value"),
                    "{case}"
                );
            }
        }
    }

    #[test]
    fn view_messages_reject_invalid_json_pointers() {
        for message in [
            json!({"update_components": {"components": [
                {"component": "Text", "id": "value", "text": {"@path": "name"}}
            ]}}),
            json!({"update_components": {"components": [
                {"component": "Text", "id": "value", "text": {"@path": "/a~2"}}
            ]}}),
            json!({"update_data_model": {"path": "a/b", "value": true}}),
        ] {
            let error = crate::view::validate_messages_v1(&[message]).unwrap_err();
            assert_eq!(error.code, "view_value_invalid", "{error:?}");
        }
    }

    #[test]
    fn shared_model_cases_follow_json_pointer_semantics() {
        let cases: Value = serde_json::from_str(include_str!(
            "../../spec/afui-view-v1/conformance/logic/model-cases.json"
        ))
        .unwrap();
        for case in cases.as_array().unwrap() {
            let mut view = ViewState::default();
            if let Some(initial) = case.get("initial") {
                view.data_model.clone_from(initial);
            }
            for step in case["steps"].as_array().unwrap() {
                let at = || format!("{}: {step}", case["name"]);
                if let Some(path) = step["read"].as_str() {
                    let read = view.data_model.pointer(path);
                    assert_eq!(read, step.get("equals"), "{}", at());
                    continue;
                }
                if let Some(path) = step["edit"].as_str() {
                    let mut held = ViewEditOverlay::default();
                    held.push(ViewEdit::new(path, step["value"].clone()))
                        .unwrap();
                    view.data_model = held.laid_over(&view.data_model).unwrap();
                    continue;
                }
                let update = if let Some(path) = step["write"].as_str() {
                    crate::view::update_data(path, step["value"].clone())
                } else {
                    json!({"update_data_model": {"remove": [step["remove"]]}})
                };
                let applied = apply_operation(&mut view, &update);
                if step.get("error").is_some() {
                    assert!(applied.is_err(), "{}", at());
                    continue;
                }
                let changes = applied.unwrap_or_else(|error| panic!("{}: {error:?}", at()));
                if let Some(expected) = step.get("change") {
                    let actual = match &changes[..] {
                        [ViewModelChange::Written(keys)] => json!({"written": keys}),
                        [ViewModelChange::ElementRemoved { array, index }] => {
                            json!({"removed": {"array": array, "index": index}})
                        }
                        _ => panic!("{}: expected one change", at()),
                    };
                    assert_eq!(&actual, expected, "{}", at());
                }
            }
        }
    }
}
