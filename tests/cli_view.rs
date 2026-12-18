//! Queries the View catalog through the installed binary's CLI contract.
#![cfg(all(feature = "web", feature = "template", feature = "cli"))]
#![allow(clippy::unwrap_used)]

use std::process::{Command, Output};

use serde_json::{Value, json};

fn query(pointer: Option<&str>) -> Output {
    let workspace = tempfile::tempdir().unwrap();
    Command::new(env!("CARGO_BIN_EXE_afui"))
        .args(["view", "catalog"])
        .args(pointer)
        .current_dir(workspace.path())
        .env(
            "AFUI_LAUNCH_FILE",
            workspace.path().join("missing-launch.json"),
        )
        .output()
        .unwrap()
}

#[test]
fn reads_the_bundled_catalog_and_its_subtrees_without_configuration() {
    let catalog = agent_first_ui::view::afui_catalog_v1().unwrap();
    for pointer in [
        "",
        "/components/Button",
        "/functions/format_string/properties/args",
        "/$defs/DynamicString",
    ] {
        let output = query((!pointer.is_empty()).then_some(pointer));
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stderr.is_empty());
        let event: Value = serde_json::from_slice(&output.stdout).unwrap();
        agent_first_data::assert_strict_event(&event).unwrap();
        agent_first_data::assert_no_lint_findings(&event).unwrap();
        assert_eq!(
            event["result"],
            json!({
                "code": "view_catalog",
                "catalog_version": catalog["version"],
                "pointer": pointer,
                "value": catalog.pointer(pointer).unwrap(),
            })
        );
    }
}

#[test]
fn a_missing_pointer_is_a_domain_error() {
    let pointer = "/functions/unknown";
    let output = query(Some(pointer));
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let event: Value = serde_json::from_slice(&output.stderr).unwrap();
    agent_first_data::assert_strict_event(&event).unwrap();
    assert_eq!(event["error"]["code"], "view_catalog_path_not_found");
    assert_eq!(event["error"]["path"], pointer);
}
