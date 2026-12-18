#![cfg(feature = "web")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use agent_first_ui::snapshot::{ProviderSnapshot, Relaunch, UiSnapshot, restore_state};
use agent_first_ui::{LAUNCH_FILE_ENV, UiDeliveryPlan, UiLaunchFile, UiRestoreFile, UiSession};
use axum::Router;
use axum::routing::get;

#[test]
fn restore_state_reads_a_launch_claim() {
    let dir = tempfile::tempdir().unwrap();
    let claim = dir.path().join("restore.json");
    let launch = UiLaunchFile {
        config_directory_path: Some(dir.path().to_owned()),
        restore_file_path: Some(claim.clone()),
        ..Default::default()
    }
    .write_temporary()
    .unwrap();
    std::fs::write(
        &claim,
        serde_json::to_vec(&UiRestoreFile {
            from_session_id: "session_prev_123".into(),
            state: Some(serde_json::json!({"selected_path": "/path/to/file.txt"})),
        })
        .unwrap(),
    )
    .unwrap();
    run_restore_fixture(Some(launch.path()), "present");
    assert!(!claim.exists());
    run_restore_fixture(Some(launch.path()), "absent");
    run_restore_fixture(None, "absent");
}

fn run_restore_fixture(launch: Option<&std::path::Path>, expectation: &str) {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child
        .args(["--exact", "restored_claim_populates_registry_entry"])
        .env("AFUI_SNAPSHOT_FIXTURE", expectation);
    match launch {
        Some(path) => child.env(LAUNCH_FILE_ENV, path),
        None => child.env_remove(LAUNCH_FILE_ENV),
    };
    let result = child.output().unwrap();
    assert!(result.status.success(), "{result:?}");
}

#[tokio::test]
async fn default_snapshot_without_registered_callback() {
    let router = Router::new().route("/", get(|| async { "Hello" }));

    let (session, runtime) = UiSession::<()>::new("provider", "test_kind")
        .unwrap()
        .with_subject("My Default Session <&>")
        .with_runtime()
        .unwrap();

    runtime
        .publish_value(
            agent_first_ui::UiAudience::All,
            "state",
            &serde_json::json!({"counter": 42}),
        )
        .unwrap();

    let plan = UiDeliveryPlan::resolve_allowing_link(Some(agent_first_ui::UiDeliveryMode::Window))
        .unwrap();
    let active = plan.start(session, router).await.unwrap();

    let entry = agent_first_ui::find_session(active.facts().session_id.as_str())
        .unwrap()
        .unwrap();

    let client = reqwest::Client::new();
    let snapshot_url = format!(
        "{}__afui/snapshot",
        entry.endpoint.logical_url_secret().unwrap()
    );
    let response = client.post(&snapshot_url).send().await.unwrap();
    assert_eq!(response.status(), 200);

    let snapshot: UiSnapshot = response.json().await.unwrap();
    assert!(snapshot.restore.is_none());

    assert!(snapshot.view.is_none());
    assert_eq!(
        snapshot.data,
        Some(serde_json::json!({"state": {"counter": 42}}))
    );
}

#[tokio::test]
async fn custom_registered_snapshot_callback() {
    let router = Router::new().route("/", get(|| async { "Hello" }));

    let count = Arc::new(AtomicUsize::new(10));
    let c = Arc::clone(&count);
    let session = UiSession::<()>::new("provider", "custom_kind")
        .unwrap()
        .with_subject("Custom Snapshot")
        .on_snapshot(move || ProviderSnapshot {
            data: None,
            body_html: Some(format!(
                "<div class=\"custom\"><p>Count: {}</p></div>",
                c.load(Ordering::SeqCst)
            )),
            state: Some(serde_json::json!({"saved_count": c.load(Ordering::SeqCst)})),
            relaunch: Some(Relaunch {
                argv: vec!["custom_cmd".into(), "--flag".into()],
                cwd: "/custom/cwd".into(),
            }),
        });

    let plan = UiDeliveryPlan::resolve_allowing_link(Some(agent_first_ui::UiDeliveryMode::Window))
        .unwrap();
    let active = plan.start(session, router).await.unwrap();

    let entry = agent_first_ui::find_session(active.facts().session_id.as_str())
        .unwrap()
        .unwrap();

    let client = reqwest::Client::new();
    let snapshot_url = format!(
        "{}__afui/snapshot",
        entry.endpoint.logical_url_secret().unwrap()
    );
    let response = client.post(&snapshot_url).send().await.unwrap();
    assert_eq!(response.status(), 200);

    let snapshot: UiSnapshot = response.json().await.unwrap();
    let restore = snapshot.restore.unwrap();
    assert_eq!(restore.state, Some(serde_json::json!({"saved_count": 10})));
    let relaunch = restore.relaunch.unwrap();
    assert_eq!(relaunch.argv, vec!["custom_cmd", "--flag"]);
    assert_eq!(relaunch.cwd, "/custom/cwd");

    let view = snapshot.view.unwrap();
    assert_eq!(view.media_type, "text/html");
    assert!(!view.content.contains("<script"));
    assert!(
        view.content
            .contains("<div class=\"custom\"><p>Count: 10</p></div>")
    );
}

#[tokio::test]
async fn restored_claim_populates_registry_entry() {
    match std::env::var("AFUI_SNAPSHOT_FIXTURE").as_deref() {
        Ok("absent") => {
            assert_eq!(restore_state(), None);
            return;
        }
        Ok("present") => assert_eq!(
            restore_state(),
            Some(serde_json::json!({"selected_path": "/path/to/file.txt"}))
        ),
        _ => return,
    }

    let router = Router::new().route("/", get(|| async { "Hello" }));

    let session = UiSession::<()>::new("provider", "restore_kind")
        .unwrap()
        .with_subject("Restored Session");

    let plan = UiDeliveryPlan::resolve_allowing_link(Some(agent_first_ui::UiDeliveryMode::Window))
        .unwrap();
    let active = plan.start(session, router).await.unwrap();

    let entry = agent_first_ui::find_session(active.facts().session_id.as_str())
        .unwrap()
        .expect("session in registry");
    assert_eq!(entry.restored_from, Some("session_prev_123".to_string()));
}
