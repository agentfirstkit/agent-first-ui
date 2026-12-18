#![cfg(feature = "web")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/script_host.rs"]
mod script_host;
#[path = "support/script_page.rs"]
mod script_page;

use script_host::{Rig, fixtures, python_executable};
use serde_json::{Value, json};
use std::time::Duration;

#[tokio::test]
async fn python_surface_registry_requests_focus_credentials_and_exit() {
    let python = python_executable();
    let arguments = json!(["-u", fixtures().join("script-provider/provider.py")]);
    tokio::time::timeout(
        Duration::from_secs(30),
        script_page::run(&python, &arguments),
    )
    .await
    .expect("script scenario completes");
}

#[tokio::test]
async fn closing_the_surface_reaps_the_provider() {
    let python = python_executable();
    let arguments = json!(["-u", fixtures().join("script-provider/provider.py")]);
    tokio::time::timeout(
        Duration::from_secs(30),
        script_page::close_reaps_provider(&python, &arguments),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn malformed_output_fails_without_exposing_the_diagnostic() {
    let rig = Rig::new();
    let python = python_executable();
    // Successful process exit must not hide malformed JSONL or raw diagnostics.
    for program in [
        "print('not-json', flush=True)",
        "import sys; sys.stderr.write('private-canary-diagnostic')",
    ] {
        let mut invalid = Rig::request("page", &python, json!([]));
        invalid["arguments"] = json!(["-u", "-c", program]);
        let failed = rig.provider_command(&invalid).output().await.unwrap();
        assert!(!failed.status.success());
        let diagnostics = String::from_utf8(failed.stderr).unwrap();
        assert!(!diagnostics.contains("private-canary-diagnostic"));
        let stream = String::from_utf8(failed.stdout).unwrap();
        assert!(!stream.contains("private-canary-diagnostic"));
        let error: Value = serde_json::from_str(stream.lines().last().unwrap()).unwrap();
        assert_eq!(error["error"]["code"], "script_provider_failed");
    }
}
