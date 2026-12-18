#![cfg(all(feature = "web", feature = "template", feature = "cli"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The catalog and the renderer cannot drift apart unnoticed: every component, property and function the AFUI
//! catalog defines has a web implementation and is exercised by at least one conformance case. The catalog is
//! the one the renderer is held to (the single catalog file this crate maintains), the cases are the
//! ones the manifest lists, and the implementation is the renderer's own source.

#[path = "support/conformance.rs"]
mod conformance;

use agent_first_ui::view::afui_catalog_v1;
#[allow(dead_code)]
#[path = "../src/view/renderer.rs"]
mod renderer;
use renderer::renderer_vocabulary;
const RENDERER_SCRIPTS: &[&str] = &include!("../src/view/renderer_sources.in");
use serde_json::Value;
use std::collections::BTreeSet;

/// Properties no component draws, so that a renderer only has to accept them.
const ACCEPTED_ONLY: &[&str] = &["@metadata"];

/// The names a property goes by in the renderer's source.
fn source_tokens(property: &str) -> Vec<&str> {
    match property {
        "description" => vec!["description", "describe"],
        "@checks" => vec!["checks"],
        other => vec![other.trim_start_matches('@')],
    }
}

fn contains_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(start, _)| {
        let before = text[..start].chars().next_back();
        let after = text[start + word.len()..].chars().next();
        let part = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        !part(before) && !part(after)
    })
}

/// The functions an expression calls.
fn functions_in(value: &Value, found: &mut BTreeSet<String>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| functions_in(item, found)),
        Value::Object(object) => {
            if let Some(name) = object.get("@call").and_then(Value::as_str) {
                found.insert(name.to_owned());
            }
            object.values().for_each(|item| functions_in(item, found));
        }
        _ => {}
    }
}

#[derive(Default)]
struct Exercised {
    components: BTreeSet<String>,
    properties: BTreeSet<(String, String)>,
    functions: BTreeSet<String>,
}

fn exercised() -> Exercised {
    let mut used = Exercised::default();
    for case in conformance::cases() {
        let stem = case
            .path
            .rsplit('/')
            .next()
            .unwrap()
            .trim_end_matches(".json");
        assert_eq!(case.body["id"], stem, "{} names itself", case.path);
        for step in case.body["steps"].as_array().unwrap() {
            if step["op"] != "receive" {
                continue;
            }
            // The messages a step delivers: the one it is, or the ones a part of a replacement carries.
            let payload = &step["payload"];
            let messages: Vec<&Value> = match payload["replace"]["messages"].as_array() {
                Some(carried) => carried.iter().collect(),
                None => vec![payload],
            };
            for message in messages {
                for component in message
                    .pointer("/update_components/components")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let kind = component["component"].as_str().unwrap().to_owned();
                    used.components.insert(kind.clone());
                    for key in component.as_object().unwrap().keys() {
                        used.properties.insert((kind.clone(), key.clone()));
                    }
                    functions_in(component, &mut used.functions);
                }
            }
        }
    }
    used
}

#[test]
fn the_renderer_reads_a_vocabulary() {
    let vocabulary = renderer_vocabulary();
    assert!(vocabulary["components"]["Progress"]["properties"]["value"].is_null());
    assert_eq!(
        vocabulary["components"]["Text"]["properties"]["variant"]["enum"],
        serde_json::json!(["caption", "body"])
    );
    assert!(
        vocabulary["functions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|name| name == "format_quantity")
    );
}

#[test]
fn every_catalog_entry_has_a_web_implementation() {
    let vocabulary = renderer_vocabulary();
    let components = vocabulary["components"].as_object().unwrap();
    let sources: Vec<&str> = RENDERER_SCRIPTS.to_vec();
    let catalog = afui_catalog_v1().unwrap();
    let shared = catalog["$defs"]["ComponentCommon"]["properties"]
        .as_object()
        .unwrap();
    // What every component carries is drawn by the page and the message code, not by a component file.
    let page = format!(
        "{}\n{}",
        sources.last().unwrap(),
        sources
            .iter()
            .find(|s| s.contains("function applyBatch"))
            .unwrap()
    );
    let mut missing = Vec::new();
    for property in shared
        .keys()
        .filter(|key| *key != "id" && !ACCEPTED_ONLY.contains(&key.as_str()))
    {
        if !source_tokens(property)
            .into_iter()
            .any(|token| contains_word(&page, token))
        {
            missing.push(format!(
                "shared property {property} is not read by the renderer"
            ));
        }
    }
    for (name, entry) in components {
        let Some(file) = sources
            .iter()
            .find(|source| source.contains(&format!("defineComponent('{name}'")))
        else {
            missing.push(format!("component {name} has no defineComponent"));
            continue;
        };
        for property in entry["properties"].as_object().unwrap().keys() {
            if property == "component"
                || shared.contains_key(property)
                || ACCEPTED_ONLY.contains(&property.as_str())
            {
                continue;
            }
            let place = if property == "children" && file.contains("renderLayout(") {
                sources
                    .iter()
                    .find(|source| source.contains("const renderLayout ="))
                    .unwrap()
            } else {
                *file
            };
            if !source_tokens(property)
                .into_iter()
                .any(|token| contains_word(place, token))
            {
                missing.push(format!("{name}.{property} is not read by the renderer"));
            }
        }
    }
    let functions = sources
        .iter()
        .find(|s| s.contains("function evaluateFunction"))
        .unwrap();
    for name in vocabulary["functions"].as_array().unwrap() {
        let name = name.as_str().unwrap();
        if !functions.contains(&format!("'{name}'")) {
            missing.push(format!("function {name} is not implemented"));
        }
    }
    assert!(missing.is_empty(), "{}", missing.join("\n"));
}

#[test]
fn every_catalog_entry_is_exercised_by_a_case() {
    let vocabulary = renderer_vocabulary();
    let used = exercised();
    let mut missing = Vec::new();
    let catalog = afui_catalog_v1().unwrap();
    let shared = catalog["$defs"]["ComponentCommon"]["properties"]
        .as_object()
        .unwrap();
    for property in shared.keys() {
        if property != "id" && !used.properties.iter().any(|(_, name)| name == property) {
            missing.push(format!("shared property {property}"));
        }
    }
    for (name, entry) in vocabulary["components"].as_object().unwrap() {
        if !used.components.contains(name) {
            missing.push(format!("component {name}"));
        }
        for property in entry["properties"].as_object().unwrap().keys() {
            if property != "component"
                && !shared.contains_key(property)
                && !used.properties.contains(&(name.clone(), property.clone()))
            {
                missing.push(format!("property {name}.{property}"));
            }
        }
    }
    for name in vocabulary["functions"].as_array().unwrap() {
        if !used.functions.contains(name.as_str().unwrap()) {
            missing.push(format!("function {name}"));
        }
    }
    assert!(
        missing.is_empty(),
        "no case exercises:\n{}",
        missing.join("\n")
    );
}

/// A step that expects the renderer to fail (a fatal report or the failed state) is a case about a refusal.
fn expects_refusal(step: &Value) -> bool {
    let expect = &step["expect"];
    expect["faulted"] == true
        || expect["reports"]
            .as_array()
            .is_some_and(|reports| reports.iter().any(|r| r["severity"] == "fatal"))
}

/// Every view stream a renderer is fed is one the crate's own reader accepts, and a step that expects the renderer
/// to refuse is left out (a renderer refuses more than the reader does), so that no case teaches a renderer a tree no runtime would ever deliver.
#[test]
fn every_case_and_example_stream_is_accepted_by_the_view_reader() {
    use agent_first_ui::view::ViewStream;
    let mut problems = Vec::new();
    for case in conformance::cases() {
        // A case of R-VARIANT-1 stands for a session written against a later catalog, one that lists a `variant` this
        // renderer does not know; the reader holds this catalog, which does not list it either.
        if case.body["covers"]
            .as_array()
            .is_some_and(|covers| covers.iter().any(|rule| rule == "R-VARIANT-1"))
        {
            continue;
        }
        let mut stream = ViewStream::new().unwrap();
        for (index, step) in case.body["steps"].as_array().unwrap().iter().enumerate() {
            match step["op"].as_str() {
                Some("restart") => stream = ViewStream::new().unwrap(),
                Some("receive") if step["payload"].get("edits_refused").is_some() => {}
                Some("receive") => {
                    let result = stream.apply(&step["payload"]);
                    if let (Err(fault), false) = (result, expects_refusal(step)) {
                        problems.push(format!(
                            "{} step {index}: {} at {}",
                            case.path, fault.code, fault.path
                        ));
                    }
                }
                _ => {}
            }
        }
    }
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/view");
    let mut files = vec![root.join("component-gallery.json")];
    for entry in std::fs::read_dir(root.join("catalog-examples")).unwrap() {
        files.push(entry.unwrap().path());
    }
    for file in files {
        let body: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        let streams: Vec<(String, &Vec<Value>)> =
            if let Some(messages) = body["messages"].as_array() {
                vec![("messages".to_owned(), messages)]
            } else {
                body["panels"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(name, messages)| (name.clone(), messages.as_array().unwrap()))
                    .collect()
            };
        for (name, messages) in streams {
            let mut stream = ViewStream::new().unwrap();
            for (index, message) in messages.iter().enumerate() {
                if let Err(fault) = stream.apply(message) {
                    problems.push(format!(
                        "{} {name} message {index}: {} at {}",
                        file.display(),
                        fault.code,
                        fault.path
                    ));
                }
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
