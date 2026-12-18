#![allow(clippy::unwrap_used)]
//! One naming rule for the View contract: message names, property names, enum
//! values, function names and error codes are snake_case; component names are
//! PascalCase type names. The catalog and the code that reports View errors are
//! held to it here, so that a camelCase name or an uppercase code cannot come back.

use serde_json::Value;
use std::path::Path;

fn snake(name: &str) -> bool {
    let mut words = name.split('_');
    let first = words.next().unwrap_or_default();
    first.starts_with(|c: char| c.is_ascii_lowercase())
        && std::iter::once(first).chain(words).all(|word| {
            !word.is_empty()
                && word
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

/// A name a data key may have: snake_case, or a key the catalog reserves (`@path`, `@call`, ...).
fn data_key(name: &str) -> bool {
    snake(name.strip_prefix('@').unwrap_or(name))
}

/// The JSON Schema and OpenAPI words the catalog is written in: vocabulary of the schema language, not of the View.
const SCHEMA_WORDS: &[&str] = &[
    "$schema",
    "$id",
    "$ref",
    "$comment",
    "$defs",
    "additionalProperties",
    "allOf",
    "anyOf",
    "const",
    "contains",
    "default",
    "description",
    "discriminator",
    "else",
    "enum",
    "examples",
    "exclusiveMaximum",
    "exclusiveMinimum",
    "format",
    "if",
    "items",
    "maxItems",
    "maxLength",
    "maxProperties",
    "maximum",
    "minItems",
    "minLength",
    "minProperties",
    "minimum",
    "not",
    "oneOf",
    "pattern",
    "patternProperties",
    "prefixItems",
    "properties",
    "propertyName",
    "propertyNames",
    "required",
    "then",
    "title",
    "type",
    "unevaluatedProperties",
    "uniqueItems",
];

struct Walk<'a> {
    components: &'a serde_json::Map<String, Value>,
    wrong: Vec<String>,
}

impl Walk<'_> {
    fn name(&mut self, at: &str, name: &str) {
        if !data_key(name) {
            self.wrong.push(format!("{at}: {name}"));
        }
    }

    /// A value the View defines: an enum member or a constant. A constant may be a component name.
    fn value(&mut self, at: &str, value: &Value) {
        if let Some(text) = value.as_str()
            && !snake(text)
            && !self.components.contains_key(text)
        {
            self.wrong.push(format!("{at}: \"{text}\""));
        }
    }

    /// A schema node: its keys are schema words or names the View defines.
    fn schema(&mut self, at: &str, node: &Value) {
        match node {
            Value::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    self.schema(&format!("{at}/{index}"), item);
                }
            }
            Value::Object(object) => {
                for (key, child) in object {
                    let here = format!("{at}/{key}");
                    match key.as_str() {
                        "properties" | "$defs" => {
                            for (name, schema) in child.as_object().into_iter().flatten() {
                                if key == "properties" {
                                    self.name(&here, name);
                                }
                                self.schema(&format!("{here}/{name}"), schema);
                            }
                        }
                        "required" => {
                            for name in child
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(Value::as_str)
                            {
                                self.name(&here, name);
                            }
                        }
                        "enum" => {
                            for value in child.as_array().into_iter().flatten() {
                                self.value(&here, value);
                            }
                        }
                        "const" => self.value(&here, child),
                        "description" | "$comment" | "title" | "examples" | "default"
                        | "pattern" | "format" | "$ref" | "type" => {}
                        word if SCHEMA_WORDS.contains(&word) => self.schema(&here, child),
                        // A word of the catalog's own, such as `return_type`, with its value.
                        word => {
                            self.name(at, word);
                            if let Some(text) = child.as_str() {
                                self.value(&here, &Value::String(text.to_owned()));
                            } else {
                                self.schema(&here, child);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn catalog() -> Value {
    serde_json::from_str(include_str!("../spec/afui-view-v1/catalog.json")).unwrap()
}

#[test]
fn every_name_and_value_the_catalog_defines_is_snake_case_except_component_names() {
    let catalog = catalog();
    let components = catalog["components"].as_object().unwrap();
    let mut walk = Walk {
        components,
        wrong: Vec::new(),
    };
    for table in ["authored", "session", "renderer"] {
        for (message, schema) in catalog[table].as_object().unwrap() {
            walk.name(&format!("/{table}"), message);
            walk.schema(&format!("/{table}/{message}"), schema);
        }
    }
    for (function, schema) in catalog["functions"].as_object().unwrap() {
        walk.name("/functions", function);
        walk.schema(&format!("/functions/{function}"), schema);
    }
    for (name, schema) in components {
        assert!(
            name.starts_with(|c: char| c.is_ascii_uppercase()),
            "component {name} is a PascalCase type name"
        );
        walk.schema(&format!("/components/{name}"), schema);
    }
    for label in catalog["labels"]["keys"].as_object().unwrap().keys() {
        walk.name("/labels/keys", label);
    }
    // A `$defs` name is a JSON Schema type name, like a component name; what it defines is held to the rule.
    for (name, schema) in catalog["$defs"].as_object().unwrap() {
        walk.schema(&format!("/$defs/{name}"), schema);
    }
    assert!(
        walk.wrong.is_empty(),
        "names that are not snake_case:\n{}",
        walk.wrong.join("\n")
    );
}

#[test]
fn every_fault_code_is_a_lowercase_view_code() {
    let catalog = catalog();
    let codes = catalog["$defs"]["FaultCode"]["enum"].as_array().unwrap();
    assert!(!codes.is_empty());
    for code in codes {
        let code = code.as_str().unwrap();
        assert!(code.starts_with("view_") && snake(code), "{code}");
    }
}

/// A quoted literal that reads as an uppercase error code, such as `"VALIDATION_FAILED"`.
fn uppercase_codes(source: &str) -> Vec<String> {
    let mut found = Vec::new();
    for quote in ['"', '\''] {
        for (index, piece) in source.split(quote).enumerate() {
            let literal = index % 2 == 1
                && piece.contains('_')
                && piece.starts_with(|c: char| c.is_ascii_uppercase())
                && piece
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
            if literal {
                found.push(piece.to_owned());
            }
        }
    }
    found
}

fn sources(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, out);
        } else if matches!(path.extension().and_then(|e| e.to_str()), Some("rs" | "js"))
            // Generated from the sources below.
            && path.file_name().is_some_and(|name| name != "renderer-bundle.js")
        {
            out.push(path);
        }
    }
}

#[test]
fn the_view_code_reports_no_uppercase_error_code() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/view");
    let mut files = Vec::new();
    sources(&root, &mut files);
    files.sort();
    assert!(!files.is_empty());
    let mut wrong = Vec::new();
    for file in files {
        // The environment variable a test locates its fixtures by is not a code.
        let text = std::fs::read_to_string(&file)
            .unwrap()
            .replace("env!(\"CARGO_MANIFEST_DIR\")", "");
        for code in uppercase_codes(&text) {
            wrong.push(format!("{}: {code}", file.display()));
        }
    }
    assert!(
        wrong.is_empty(),
        "uppercase error codes:\n{}",
        wrong.join("\n")
    );
}
