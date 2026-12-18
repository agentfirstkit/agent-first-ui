//! Offline validation through the complete registry and the command line.
#![cfg(all(feature = "web", feature = "template", feature = "cli"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use agent_first_data::Schema;
use serde_json::{Value, json};

const ROOT: &str = "https://agentfirstkit.com/spec/agent-first-ui/";

fn uri(name: &str) -> String {
    format!("{ROOT}{name}.schema.json")
}

fn validate(input: &str, limit: Option<&str>) -> (bool, Value) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_afui"));
    command.args(["validate", "-", "--output", "json"]);
    if let Some(limit) = limit {
        command.args(["--max-file-bytes", limit]);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let success = output.status.success();
    let bytes = if success {
        output.stdout
    } else {
        output.stderr
    };
    (success, serde_json::from_slice(&bytes).unwrap())
}

#[test]
fn validates_all_document_contracts() {
    let registry = agent_first_ui::schema_registry().unwrap();
    let cases = [
        ("config-v1", json!({"attention": {"idle_timeout_s": 42}})),
        (
            "theme-v1",
            json!({"colors": {"inputs": {"accent": "#aabbcc"}}}),
        ),
        (
            "frontend-manifest-v1",
            json!({"frontend_id": "inspector", "ui_api_version": "1.0"}),
        ),
        (
            "template-manifest-v1",
            json!({"contract": {"name":"inspect","version":"1.0"}, "view": "1.0"}),
        ),
        (
            "tool-manifest-v1",
            json!({"schema_version": "1.0", "provider_slug": "inspector", "future_field": true}),
        ),
        (
            "afui-script-v1/launch-configuration",
            json!({
                "provider_slug": "inspector", "ui_kind_slug": "details", "context": "test",
                "program_path": "/bin/inspector", "event_protocol": {"version": "1.0"},
                "renderer": "view",
                "declaration": {"contract": "afui.view", "requires": {"version": "1.0"}, "default_panel": "main",
                    "panels": [{"id": "main", "title": "Main"}], "future_panel_option": true}
            }),
        ),
    ];
    for (name, mut value) in cases {
        assert_eq!(registry.identify(None, &value).unwrap().id(), uri(name));
        assert_eq!(registry.validate_value(None, &value), Ok(()), "{name}");
        value["$schema"] = json!(uri(name));
        assert_eq!(registry.validate_value(None, &value), Ok(()), "{name}");
    }
    let view = json!([{"update_components":{"components":[{"id":"root","component":"Text","text":"Ready"}]}}]);
    assert_eq!(
        registry.identify(None, &view).unwrap().id(),
        uri("view-messages-v1")
    );
    let show = json!({"messages": view, "future_field": true});
    assert_eq!(
        registry.identify(None, &show).unwrap().id(),
        uri("show-request-v1")
    );
    assert!(registry.validate_value(None, &show).is_ok());
}

#[test]
fn tool_and_launch_accept_the_same_surface_declarations() {
    let registry = agent_first_ui::schema_registry().unwrap();
    let declaration = json!({
        "contract": "afui.view", "requires": {"version": "1.0", "extensions": {"x:chart": "1.0"}},
        "default_panel": "main",
        "panels": [{"id": "main", "title": "Main", "reads_focus": ["item"], "requests_focus": ["item"]}]
    });
    for (changes, valid) in [
        (vec![], true),
        (
            vec![
                ("/panels/0/id", "wrong panel"),
                ("/default_panel", "wrong panel"),
            ],
            false,
        ),
        (vec![("/panels/0/reads_focus/0", "")], false),
        (vec![("/panels/0/requests_focus/0", "")], false),
        (vec![("/default_panel", "elsewhere")], false),
    ] {
        let mut declaration = declaration.clone();
        for (pointer, replacement) in &changes {
            *declaration.pointer_mut(pointer).unwrap() = json!(replacement);
        }
        let tool = json!({
            "$schema": uri("tool-manifest-v1"), "schema_version": "1.0", "provider_slug": "inspector",
            "surfaces": [{"ui_kind_slug": "details", "title": "Details", "declaration": declaration}]
        });
        let launch = json!({
            "$schema": uri("afui-script-v1/launch-configuration"),
            "provider_slug": "inspector", "ui_kind_slug": "details", "context": "test",
            "program_path": "/bin/inspector", "event_protocol": {"version": "1.0"},
            "renderer": "view", "declaration": declaration
        });
        for document in [tool, launch] {
            let result = registry.validate_value(None, &document);
            assert_eq!(result.is_ok(), valid, "{changes:?}: {result:?}");
        }
    }
}

#[test]
fn scoped_paths_win_and_overlaps_are_reported() {
    let workspace = Schema::from_value(json!({
        "$id":"https://example.com/spec/workspace.json","type":"object","required":["workspace"],
        "properties":{"workspace":{"type":"string"}},"additionalProperties":false
    }))
    .unwrap()
    .path(".example/config.json")
    .unwrap();
    let registry = agent_first_ui::schema_registry()
        .unwrap()
        .with(workspace)
        .unwrap();
    assert!(
        registry
            .validate_value(Some(Path::new("home/.afui/config.json")), &json!({}))
            .is_ok()
    );
    assert!(
        registry
            .validate_value(Some(Path::new("home/themes/compact.json")), &json!({}))
            .is_ok()
    );
    let config = json!({"workspace":"example"});
    assert!(
        registry
            .validate_value(Some(Path::new("home/.example/config.json")), &config)
            .is_ok()
    );
    assert!(registry.validate_value(None, &config).is_ok());
    let mixed = json!({"attention":{}, "colors":{}});
    let error = registry.identify(None, &mixed).err().unwrap();
    assert_eq!(error.code, "schema_ambiguous");
    let hint = error.hint.unwrap();
    assert!(hint.contains(&uri("config-v1")) && hint.contains(&uri("theme-v1")));
}

#[test]
fn cli_reads_stdin_and_emits_safe_structural_and_semantic_findings() {
    let (ok, _) = validate("frontend_id = 'inspector'\nui_api_version = '1.0'", None);
    assert!(ok);
    let (ok, result) = validate(
        "contract:\n  name: inspect@review\n  version: '1.0'\nview: '1.0'",
        None,
    );
    assert!(ok, "{result}");
    let (ok, report) = validate(r#"{"attention":{"invalid_timeout":"secret canary"}}"#, None);
    assert!(!ok);
    assert_eq!(
        report["error"]["findings"][0]["pointer"],
        "/attention/invalid_timeout"
    );
    assert!(!report.to_string().contains("secret canary"));
    let (_, report) = validate(
        r###"{"colors":{"pins":{"light":{"opaque":{"unknown-role":"#aabbcc"}}}}}"###,
        None,
    );
    assert_eq!(report["error"]["code"], "theme_role_invalid");
    let (_, report) = validate(
        r#"{"contract":{"name":"inspect","version":"1.0"},"view":"99.0"}"#,
        None,
    );
    assert_eq!(report["error"]["code"], "view_version_unsupported");
    let (_, report) = validate(r#"{"$schema":"https://example.com/unknown"}"#, None);
    assert_eq!(report["error"]["code"], "schema_unknown");
    let (_, report) = validate(r#"{"attention":{}}"#, Some("4"));
    assert_eq!(report["error"]["code"], "schema_input_invalid");
}
