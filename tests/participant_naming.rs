#![allow(clippy::unwrap_used)]

use serde_json::Value;

fn identifiers(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|word| !word.is_empty())
}

fn mentions_viewer(identifier: &str) -> bool {
    identifier.to_ascii_lowercase().contains("viewer")
}

#[test]
fn only_the_viewer_role_uses_viewer_in_the_session_protocol() {
    let protocol = include_str!("../spec/afui-session-v2/session.proto");
    let allowed = ["message Viewer {", "Viewer viewer = 4;"];
    for line in protocol.lines() {
        let declaration = line.split("//").next().unwrap().trim();
        if identifiers(declaration).any(mentions_viewer) {
            assert!(allowed.contains(&declaration), "{declaration}");
        }
    }
}

#[test]
fn only_the_viewer_role_uses_viewer_in_the_script_schema() {
    fn inspect(value: &Value, path: &str) {
        match value {
            Value::Object(fields) => {
                for (key, value) in fields {
                    let property = format!("{path}/{key}");
                    if mentions_viewer(key) {
                        assert_eq!(property, "/$defs/participant_role/properties/viewer");
                    }
                    inspect(value, &property);
                }
            }
            Value::Array(values) => {
                for element in values {
                    inspect(element, path);
                }
            }
            _ => {}
        }
    }
    let schema: Value =
        serde_json::from_str(include_str!("../spec/afui-script-v1/event.schema.json")).unwrap();
    inspect(&schema["$defs"], "/$defs");
}

#[test]
fn crate_reexports_use_participant_for_shared_concepts() {
    let library = include_str!("../src/lib.rs");
    for import in library.split("pub use ").skip(1) {
        let declaration = import.split(';').next().unwrap();
        assert!(
            !identifiers(declaration).any(mentions_viewer),
            "{declaration}"
        );
    }
}
