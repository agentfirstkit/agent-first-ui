//! `afui host list`, as a process: what it shows about a running session,
//! and what it never shows.
//!
//! In its own test binary because it sets `AFUI_LAUNCH_FILE`, which is process
//! global — sharing a binary with other tests would let them race over it.

// The `afui` binary and the registry it reads are both behind `session`.
#![cfg(all(feature = "web", feature = "template", feature = "cli"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "support/launch.rs"]
mod launch;

use std::net::TcpListener;
use std::process::Command;

use agent_first_ui::UiUpstream;
use serde_json::Value;

#[test]
fn a_listing_names_each_session_without_its_credential() {
    let config = tempfile::tempdir().unwrap();
    // SAFETY: the only test in this binary, and it sets the variable before
    // anything reads it.
    unsafe { std::env::set_var("AFUI_LAUNCH_FILE", launch::configuration(config.path())) };

    // Something has to accept connections for the entry to count as live.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let announced = UiUpstream::new(
        "reviewer",
        "panel",
        format!("http://{address}/panel?handoff_secret=canary-credential"),
    )
    .unwrap()
    .with_context("host:42")
    .unwrap()
    .announce()
    .unwrap();
    let session_id = announced.metadata().session_id.as_str().to_owned();

    let output = Command::new(env!("CARGO_BIN_EXE_afui"))
        .args(["host", "list"])
        .env("AFUI_LAUNCH_FILE", launch::configuration(config.path()))
        .output()
        .expect("afui should run");
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        !stdout.contains("canary-credential") && !stdout.contains(&address.to_string()),
        "a listing is safe to print, so it carries no way in: {stdout}"
    );
    let event: Value = serde_json::from_str(&stdout).unwrap();
    agent_first_data::assert_strict_event(&event).unwrap();
    assert_eq!(event["result"]["code"], "session_list");
    assert_eq!(event["result"]["session_count"], 1);
    let listed = &event["result"]["sessions"][0];
    assert_eq!(listed["session_id"], session_id.as_str());
    assert_eq!(listed["provider_slug"], "reviewer");
    assert_eq!(listed["ui_kind_slug"], "panel");
    assert_eq!(listed["owner_pid"], std::process::id());
    assert!(listed["waits_for_decision"].is_boolean(), "{listed}");
    assert!(listed["announced_at_epoch_ms"].is_u64(), "{listed}");

    assert_eq!(listed["context"], "host:42");
    for (filter, count) in [("host:42", 1), ("host:", 0), ("other", 0)] {
        let output = Command::new(env!("CARGO_BIN_EXE_afui"))
            .args(["host", "list", "--context", filter])
            .env("AFUI_LAUNCH_FILE", launch::configuration(config.path()))
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let event: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(event["result"]["session_count"], count);
    }
    drop(announced);
    drop(listener);
}
