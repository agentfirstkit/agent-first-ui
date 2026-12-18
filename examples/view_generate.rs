//! Writes or checks the agent's View catalog reference, generated from the
//! catalog and the authoring notes beside it.
//!
//!   cargo run --example view_generate -- --write   (scripts/test.sh generate)
//!   cargo run --example view_generate -- --check   (scripts/test.sh static)
//!
//! Every description in the reference is the catalog's own, so the catalog's
//! descriptions are written for whoever generates a view.

// A build tool run by `scripts/test.sh`, not a runtime: it reports to a
// person on stderr and stops on an I/O failure.
#![allow(clippy::print_stderr, clippy::disallowed_macros, clippy::expect_used)]

use std::fmt::Write as _;
use std::path::Path;
use std::process::ExitCode;

use serde_json::{Map, Value};

const CATALOG: &str = "spec/afui-view-v1/catalog.json";
const AUTHORING: &str = "spec/afui-view-v1/authoring.md";
const REFERENCE: &str = "skills/agent-first-ui/references/view-catalog.md";

/// The shared types every component carries, shown once rather than in each component.
const COMMON: &str = "ComponentCommon";

fn main() -> ExitCode {
    let write = match std::env::args().nth(1).as_deref() {
        Some("--write") => true,
        Some("--check") => false,
        _ => {
            eprintln!("usage: view_generate --write|--check");
            return ExitCode::from(2);
        }
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let catalog: Value = serde_json::from_str(
        &std::fs::read_to_string(root.join(CATALOG)).expect("read the catalog"),
    )
    .expect("the catalog is JSON");
    let authoring = std::fs::read_to_string(root.join(AUTHORING)).expect("read the notes");
    let fresh = render(&catalog, &authoring);
    let target = root.join(REFERENCE);
    let current = std::fs::read_to_string(&target).unwrap_or_default();
    if current == fresh {
        return ExitCode::SUCCESS;
    }
    if write {
        std::fs::write(&target, fresh).expect("write the reference");
        ExitCode::SUCCESS
    } else {
        eprintln!("{REFERENCE} is stale: run scripts/test.sh generate");
        ExitCode::FAILURE
    }
}

fn render(catalog: &Value, authoring: &str) -> String {
    let mut out = String::new();
    let version = catalog["version"].as_str().unwrap_or_default();
    let _ = writeln!(
        out,
        "<!-- Generated from {CATALOG} and {AUTHORING} by examples/view_generate.rs. Do not edit: change those and run scripts/test.sh generate. -->\n"
    );
    let _ = writeln!(out, "# View catalog {version}\n");
    out.push_str(authoring.trim_end());
    out.push_str("\n\n");

    out.push_str("## Messages\n\n");
    out.push_str("What a Provider writes: the catalog's `authored` table.\n\n");
    messages(&mut out, catalog, "authored", "###");

    out.push_str("## Components\n\n");
    if let Some(common) = catalog["$defs"].get(COMMON) {
        let _ = writeln!(out, "### {COMMON}\n");
        out.push_str("Every component has these, besides its own properties:\n\n");
        rows(&mut out, &[common], "Property");
    }
    for (name, component) in table(catalog, "components") {
        let _ = writeln!(out, "### {name}\n");
        paragraph(&mut out, component);
        let mut parts = vec![component];
        for mixin in component["allOf"].as_array().into_iter().flatten() {
            parts.push(resolve(catalog, mixin));
        }
        rows(&mut out, &parts, "Property");
    }

    out.push_str("## Functions\n\n");
    out.push_str(
        "A function is called where a value is expected: `{\"@call\": name, \"args\": {...}}`.\n\n",
    );
    for (name, function) in table(catalog, "functions") {
        let returns = function["return_type"].as_str().unwrap_or("any");
        let _ = writeln!(out, "### `{name}` → {returns}\n");
        paragraph(&mut out, function);
        let arguments = &function["properties"]["args"];
        if arguments["properties"]
            .as_object()
            .is_some_and(|names| !names.is_empty())
        {
            rows(&mut out, &[arguments], "Argument");
        }
    }

    // What the session and the renderer exchange is not written by the author, but it is what a
    // Provider hears back and what its messages become on the way: context, after the vocabulary.
    out.push_str("## What the session and the renderer send\n\n");
    out.push_str(
        "A Provider does not write these. The session sends a renderer the Provider's messages with what it adds to them, and messages of its own (the catalog's `session` table); a renderer sends back edits, faults and actions (the `renderer` table), which reach the Provider as events.\n\n",
    );
    for (name, heading) in [
        ("session", "From the session to a renderer"),
        ("renderer", "From a renderer to the session"),
    ] {
        let _ = writeln!(out, "### {heading}\n");
        messages(&mut out, catalog, name, "####");
    }

    out.push_str("## Shared types\n\n");
    for (name, shared) in table(catalog, "$defs") {
        if name == COMMON {
            continue;
        }
        let _ = writeln!(out, "### {name}\n");
        paragraph(&mut out, shared);
        let shape = type_of(shared);
        if shape != "object" {
            let _ = writeln!(out, "{shape}\n");
        }
        rows(&mut out, &[shared], "Property");
    }
    let trimmed = out.trim_end().len();
    out.truncate(trimmed);
    out.push('\n');
    out
}

/// The entries of one of the catalog's message tables, each under a heading at `level`: a message
/// that names its kind by the fields of its body, a request's body by its own.
fn messages(out: &mut String, catalog: &Value, name: &str, level: &str) {
    for (kind, message) in table(catalog, name) {
        let _ = writeln!(out, "{level} `{kind}`\n");
        paragraph(out, message);
        let body = &message["properties"][kind];
        rows(
            out,
            &[if body.is_object() { body } else { message }],
            "Field",
        );
    }
}

/// The entries of one of the catalog's tables, by name.
fn table<'a>(catalog: &'a Value, name: &str) -> Vec<(&'a str, &'a Value)> {
    catalog[name]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, value)| (key.as_str(), value))
        .collect()
}

fn resolve<'a>(catalog: &'a Value, schema: &'a Value) -> &'a Value {
    schema["$ref"]
        .as_str()
        .and_then(|reference| reference.strip_prefix('#'))
        .and_then(|pointer| catalog.pointer(pointer))
        .unwrap_or(schema)
}

fn paragraph(out: &mut String, schema: &Value) {
    if let Some(description) = schema["description"].as_str() {
        let _ = writeln!(out, "{}\n", one_line(description));
    }
    for (keyword, words) in [("oneOf", "Exactly one of"), ("anyOf", "At least one of")] {
        if let Some(names) = choice_of_required(schema, keyword) {
            let _ = writeln!(out, "{words} {}.\n", names.join(", "));
        }
    }
    if let (Some(condition), Some(then)) = (schema.get("if"), schema.get("then")) {
        let _ = writeln!(out, "When `{condition}`, also `{then}`.\n");
    }
}

/// A union whose branches only require one property each: which properties it asks for.
fn choice_of_required(schema: &Value, keyword: &str) -> Option<Vec<String>> {
    let branches = schema[keyword].as_array()?;
    branches
        .iter()
        .map(|branch| {
            let object = branch.as_object()?;
            let required = object.get("required")?.as_array()?;
            (object.len() == 1 && required.len() == 1)
                .then(|| required[0].as_str().map(|name| format!("`{name}`")))
                .flatten()
        })
        .collect()
}

/// The property table of the objects in `parts`, read together: a property one part names may be
/// required by another.
fn rows(out: &mut String, parts: &[&Value], header: &str) {
    let required: Vec<&str> = parts.iter().flat_map(|part| required_of(part)).collect();
    let mut lines = Vec::new();
    for part in parts {
        collect(part, "", &required, &mut lines);
    }
    if lines.is_empty() {
        return;
    }
    let _ = writeln!(
        out,
        "| {header} | Type | Required | Description |\n| --- | --- | --- | --- |"
    );
    for line in lines {
        out.push_str(&line);
        out.push('\n');
    }
    out.push('\n');
}

fn required_of(schema: &Value) -> Vec<&str> {
    schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

fn collect(schema: &Value, prefix: &str, required: &[&str], lines: &mut Vec<String>) {
    let empty = Map::new();
    for (name, property) in schema["properties"].as_object().unwrap_or(&empty) {
        let path = format!("{prefix}{name}");
        let mut description = property["description"].as_str().map_or_default(one_line);
        if let Some(default) = property.get("default") {
            if !description.is_empty() {
                description.push(' ');
            }
            let _ = write!(description, "Default `{default}`.");
        }
        lines.push(format!(
            "| `{path}` | {} | {} | {} |",
            cell(&type_of(property)),
            if required.contains(&name.as_str()) {
                "yes"
            } else {
                ""
            },
            cell(&description),
        ));
        if property.get("$ref").is_none() {
            if property["properties"].is_object() {
                collect(property, &format!("{path}."), &required_of(property), lines);
            } else if property["items"]["properties"].is_object() {
                let items = &property["items"];
                collect(items, &format!("{path}[]."), &required_of(items), lines);
            }
        }
    }
}

/// How a value of this schema is written, in a few words.
fn type_of(schema: &Value) -> String {
    if let Some(reference) = schema["$ref"].as_str() {
        let name = reference.rsplit('/').next().unwrap_or(reference);
        return if reference.starts_with("#/$defs/") {
            format!("[{name}](#{})", name.to_lowercase())
        } else {
            name.to_owned()
        };
    }
    if let Some(constant) = schema.get("const") {
        return format!("`{constant}`");
    }
    if let Some(options) = schema["enum"].as_array() {
        return options
            .iter()
            .map(|option| format!("`{option}`"))
            .collect::<Vec<_>>()
            .join(" or ");
    }
    if let Some(parts) = schema["allOf"].as_array()
        && schema.get("type").is_none()
    {
        return parts.iter().map(type_of).collect::<Vec<_>>().join(" and ");
    }
    for keyword in ["oneOf", "anyOf"] {
        if let Some(branches) = schema[keyword].as_array()
            && choice_of_required(schema, keyword).is_none()
        {
            return branches
                .iter()
                .map(type_of)
                .collect::<Vec<_>>()
                .join(" or ");
        }
    }
    let kinds: Vec<String> = match &schema["type"] {
        Value::String(kind) => vec![kind.clone()],
        Value::Array(kinds) => kinds
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    };
    let kinds: Vec<String> = kinds
        .into_iter()
        .map(|kind| match kind.as_str() {
            "array" => match schema.get("items") {
                Some(items) if items.get("properties").is_some() => "array of objects".to_owned(),
                Some(items) => format!("array of {}", type_of(items)),
                None => "array".to_owned(),
            },
            "object" => match &schema["additionalProperties"] {
                Value::Object(_) => {
                    format!("object of {}", type_of(&schema["additionalProperties"]))
                }
                _ => "object".to_owned(),
            },
            "string" => match schema["format"].as_str() {
                Some(format) => format!("string ({format})"),
                None => kind,
            },
            _ => kind,
        })
        .collect();
    if kinds.is_empty() {
        "any".to_owned()
    } else {
        kinds.join(" or ")
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cell(text: &str) -> String {
    text.replace('|', "\\|")
}
