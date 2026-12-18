#![cfg(all(feature = "web", feature = "template"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/script_host.rs"]
mod script_host;
#[path = "support/script_view.rs"]
mod script_view;

use script_host::{Rig, fixtures, python_executable};
use serde_json::json;
use std::time::Duration;

#[tokio::test]
async fn an_view_script_draws_hears_actions_and_survives_a_refused_batch() {
    let python = python_executable();
    let arguments = json!(["-u", fixtures().join("script-view/provider.py")]);
    tokio::time::timeout(
        Duration::from_secs(30),
        script_view::run(&python, &arguments),
    )
    .await
    .expect("script scenario completes");
}

/// What a host recognises as a session it can draw is the declaration's type,
/// so a View script that declares any other type is refused at start, with
/// the invalid declaration pointer, before its program runs.
#[tokio::test]
async fn an_view_script_that_declares_another_type_is_refused_at_start() {
    let rig = Rig::new();
    let request = json!({
        "event_protocol": {"version": "1.0"}, "provider_slug":"demo", "ui_kind_slug":"demo", "renderer":"view", "context":"script-work",
        "program_path":"/usr/bin/true",
        "declaration":{"contract":"demo.inventory", "requires": {"version": "1.0"}, "default_panel":"inventory",
            "panels":[{"id":"inventory", "title":"Demo"}]}
    });
    let output = rig.provider_command(&request).output().await.unwrap();
    assert!(!output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("/declaration/contract"),
        "the refusal names its code: {stdout}"
    );
}
