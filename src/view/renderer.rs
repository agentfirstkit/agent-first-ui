use super::afui_catalog_v1;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub(super) const DEFAULT_VIEW_LABELS: &[(&str, &str)] = &[
    ("renderer_failure", "The interface could not be displayed."),
    ("view_refused", "This session cannot be shown here."),
    (
        "view_renderer_outdated",
        "This view needs a newer renderer: it is written for version {requires} and this one draws version {offered}. Update the app showing it.",
    ),
    (
        "view_session_outdated",
        "This view is written for version {requires}, which this renderer no longer draws (it draws version {offered}). Update the program that made it.",
    ),
    (
        "view_extension_missing",
        "This view needs the extension {name}, which this renderer does not have. Update the app showing it.",
    ),
    (
        "view_panel_missing",
        "This session does not offer the panel {name}.",
    ),
    ("action_error", "The action could not be completed."),
    ("action_rejected", "Please check your input."),
    ("edit_refused", "A change you made could not be kept."),
    ("action_already_settled", "This session has already ended."),
    ("action_cancelled", "The action was cancelled."),
    ("level_neutral", "neutral"),
    ("level_info", "info"),
    ("level_success", "success"),
    ("level_warning", "warning"),
    ("level_danger", "danger"),
    ("table_null", "NULL"),
    ("table_missing", "—"),
    ("table_sort", "Sort"),
    ("table_sort_original", "Original order"),
    ("table_sort_ascending", "▲"),
    ("table_sort_descending", "▼"),
    ("table_empty", "No data."),
    ("focus_refused", "Nothing can open it."),
    ("focus_open_new", "Open separately"),
    ("focus_open_background", "Open in the background"),
    ("menu_more", "More actions"),
    ("menu_copy", "Copy"),
    ("link_copy", "Copy link"),
    ("media_copy", "Copy address"),
    ("media_save", "Save"),
    ("search_clear", "Clear"),
    ("file_choose", "Choose file"),
    ("file_choose_many", "Choose files"),
    ("file_replace", "Replace file"),
    ("file_drop", "or drop here"),
    ("file_remove", "Remove {name}"),
    ("file_not_accepted", "That kind of file is not accepted."),
    ("toolbar", "Actions"),
    ("confirm_title", "Confirm action"),
    ("confirm_accept", "Confirm"),
    ("confirm_cancel", "Cancel"),
    ("filter_aria_label", "Filter options"),
    ("filter_placeholder", ""),
    ("date_aria_label", "Date"),
    ("time_aria_label", "Time"),
    (
        "video_unsupported",
        "Your browser does not support the video tag.",
    ),
    (
        "audio_unsupported",
        "Your browser does not support the audio tag.",
    ),
];

const RENDERER_BUNDLE: &str = include_str!("renderer-bundle.js");

pub(super) fn renderer_source(session_catalog: &Value) -> String {
    format!(
        "(function(){{const VIEW_SESSION={};const VIEW_VOCABULARY={};\n{}}})();",
        session_catalog,
        renderer_vocabulary(),
        RENDERER_BUNDLE,
    )
}

/// What a renderer may meet, read from the catalog the session validates against: each component with
/// its properties and the shape of each literal, the properties it requires, and the functions. A renderer
/// holds every message to it, so one vocabulary decides what is recognised. Null only if the bundled catalog
/// were unreadable, which a test rules out and which stops the page at load.
pub(super) fn renderer_vocabulary() -> &'static Value {
    static VOCABULARY: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    VOCABULARY
        .get_or_init(|| afui_catalog_v1().map_or(Value::Null, |catalog| vocabulary_of(&catalog)))
}

fn vocabulary_of(catalog: &Value) -> Value {
    let mut components = Map::new();
    for (name, schema) in catalog["components"].as_object().into_iter().flatten() {
        let mut properties = Map::new();
        let mut required = Vec::new();
        let mut conditions = Vec::new();
        // What every component carries, whatever its type, is defined once in the catalog.
        if let Some(shared) = catalog.pointer("/$defs/ComponentCommon") {
            collect_component(
                catalog,
                shared,
                &mut properties,
                &mut required,
                &mut conditions,
            );
        }
        collect_component(
            catalog,
            schema,
            &mut properties,
            &mut required,
            &mut conditions,
        );
        required.sort();
        required.dedup();
        let mut entry = json!({"properties": properties, "required": required});
        if !conditions.is_empty() {
            entry["conditions"] = json!(conditions);
        }
        components.insert(name.clone(), entry);
    }
    let functions: Vec<&String> = catalog["functions"]
        .as_object()
        .into_iter()
        .flat_map(Map::keys)
        .collect();
    json!({"components": components, "functions": functions})
}

fn collect_component(
    catalog: &Value,
    schema: &Value,
    properties: &mut Map<String, Value>,
    required: &mut Vec<String>,
    conditions: &mut Vec<[Value; 2]>,
) {
    if let Some(target) = schema
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|reference| catalog.pointer(reference.strip_prefix('#')?))
    {
        collect_component(catalog, target, properties, required, conditions);
    }
    for (name, property) in schema["properties"].as_object().into_iter().flatten() {
        properties.insert(name.clone(), literal_shape(catalog, property));
    }
    required.extend(
        schema["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned),
    );
    if let (Some(condition), Some(consequence)) = (schema.get("if"), schema.get("then")) {
        conditions.push([
            literal_shape(catalog, condition),
            literal_shape(catalog, consequence),
        ]);
    }
    for branch in schema["allOf"].as_array().into_iter().flatten() {
        collect_component(catalog, branch, properties, required, conditions);
    }
}

/// How a literal value of this property must look. Null leaves it open: a reference to a shared type,
/// which a binding or a call may also fill, is checked when it is read.
fn literal_shape(catalog: &Value, schema: &Value) -> Value {
    if let Some(reference) = schema["$ref"].as_str() {
        // A binding and a call are recognised before the literal is checked. Keep
        // the enum branch of a shared dynamic enum even at an unmounted component.
        let target = reference
            .strip_prefix('#')
            .and_then(|path| catalog.pointer(path));
        // A data binding is a finite object shape. Retaining it keeps unions
        // of a binding and structured literals checkable in the browser.
        if matches!(
            reference,
            "#/$defs/DataBinding" | "#/$defs/ComponentId" | "#/$defs/Extensions"
        ) {
            return target.map_or(Value::Null, |shape| literal_shape(catalog, shape));
        }
        if let Some(alternatives) = target.and_then(|shape| shape["oneOf"].as_array()) {
            let mut literals = alternatives.iter().filter(|shape| {
                !matches!(
                    shape["$ref"].as_str(),
                    Some("#/$defs/DataBinding" | "#/$defs/FunctionCall")
                )
            });
            if let Some(values) = literals.next().and_then(|shape| shape.get("enum"))
                && literals.next().is_none()
            {
                return json!({"enum": values, "dynamic": true});
            }
        }
        return Value::Null;
    }
    if let Some(value) = schema.get("const") {
        return json!({"const": value});
    }
    if let Some(values) = schema.get("enum") {
        return json!({"enum": values});
    }
    for key in ["oneOf", "anyOf"] {
        if let Some(alternatives) = schema.get(key).and_then(Value::as_array) {
            let shapes: Vec<Value> = alternatives
                .iter()
                .map(|shape| literal_shape(catalog, shape))
                .collect();
            return if shapes.iter().any(Value::is_null) {
                Value::Null
            } else {
                json!({"any": shapes})
            };
        }
    }
    if matches!(
        schema["format"].as_str(),
        Some("opaque-key" | "json-pointer")
    ) {
        return json!({"format": schema["format"]});
    }
    if schema["propertyNames"]["format"] == "opaque-key" {
        return json!({"type": "object", "opaqueKeys": true, "properties": {}, "required": []});
    }
    match schema.get("type").and_then(Value::as_str) {
        Some("array") => json!({
            "type": "array",
            "items": schema.get("items").map_or(Value::Null, |shape| literal_shape(catalog, shape)),
        }),
        Some("object") => {
            let properties: Map<String, Value> = schema["properties"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(name, property)| (name.clone(), literal_shape(catalog, property)))
                .collect();
            let required: Vec<&str> = schema["required"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            json!({
                "type": "object",
                "properties": properties,
                "required": required,
                "closed": schema.get("additionalProperties") == Some(&Value::Bool(false)),
            })
        }
        Some(kind @ ("string" | "number" | "integer" | "boolean")) => json!({"type": kind}),
        _ => Value::Null,
    }
}

/// The web renderer's own words for every label key, in its locale.
pub(super) fn default_renderer_labels() -> BTreeMap<String, String> {
    DEFAULT_VIEW_LABELS
        .iter()
        .map(|&(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}
