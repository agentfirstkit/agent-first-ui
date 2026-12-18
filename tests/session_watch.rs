//! Live registry and CLI streams share one isolated registry in this process.
#![cfg(all(feature = "web", feature = "template", feature = "cli"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "support/launch.rs"]
mod launch;

use agent_first_ui::{
    SessionChange, UiExpiry, UiSession, UiSessionEntry, UiUrlDelivery, sessions_directory,
    watch_sessions,
};
use axum::Router;
use futures_util::StreamExt;
use serde_json::Value;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};

/// Session files use the BLAKE3 hash of the opaque ID as their filename stem.
fn file_key(session_id: &str) -> String {
    blake3::hash(session_id.as_bytes()).to_hex().to_string()
}

fn rewrite(entry: &UiSessionEntry) {
    let root = sessions_directory().unwrap();
    let tmp = root.join("update.tmp");
    std::fs::write(&tmp, serde_json::to_vec(entry).unwrap()).unwrap();
    std::fs::rename(
        tmp,
        root.join(format!("{}.json", file_key(&entry.session_id))),
    )
    .unwrap();
}

#[tokio::test]
async fn watchers_emit_each_change_once_and_cli_streams_are_safe_and_routed() {
    let config = tempfile::tempdir().unwrap();
    // SAFETY: one current-thread test sets its environment before starting tasks.
    unsafe {
        std::env::set_var(
            agent_first_ui::LAUNCH_FILE_ENV,
            launch::configuration(config.path()),
        );
    }
    polling_options_require_follow_and_a_positive_interval();
    let changes = watch_sessions(Duration::from_millis(10));
    tokio::pin!(changes);
    assert!(
        tokio::time::timeout(Duration::from_millis(30), changes.next())
            .await
            .is_err()
    );
    let active = UiSession::<()>::new("inspector", "console")
        .unwrap()
        .with_context("host:42")
        .unwrap()
        .serve(Router::new(), UiUrlDelivery::new(UiExpiry::Never))
        .await
        .unwrap();
    let id = active.metadata().session_id.as_str().to_owned();
    let Some(SessionChange::Announced(mut entry)) =
        tokio::time::timeout(Duration::from_secs(3), changes.next())
            .await
            .unwrap()
    else {
        unreachable!("initial snapshot must announce");
    };
    assert_eq!(entry.session_id, id);
    assert!(
        tokio::time::timeout(Duration::from_millis(60), changes.next())
            .await
            .is_err()
    );
    entry.waits_for_decision = true;
    rewrite(&entry);
    let Some(SessionChange::Updated(updated)) =
        tokio::time::timeout(Duration::from_secs(3), changes.next())
            .await
            .unwrap()
    else {
        unreachable!("decision flag must update");
    };
    assert_eq!(updated.session_id, id);
    assert!(updated.waits_for_decision);
    entry = updated;
    entry.subject = Some("new subject".into());
    rewrite(&entry);
    let Some(SessionChange::Updated(updated)) =
        tokio::time::timeout(Duration::from_secs(3), changes.next())
            .await
            .unwrap()
    else {
        unreachable!("subject must update");
    };
    assert_eq!(updated.subject, entry.subject);
    assert!(
        tokio::time::timeout(Duration::from_millis(60), changes.next())
            .await
            .is_err()
    );
    entry = updated;
    entry.last_input_epoch_ms = Some(123_456_789);
    rewrite(&entry);
    let Some(SessionChange::Updated(updated)) =
        tokio::time::timeout(Duration::from_secs(3), changes.next())
            .await
            .unwrap()
    else {
        unreachable!("last_input_epoch_ms must update");
    };
    assert_eq!(updated.last_input_epoch_ms, Some(123_456_789));
    entry = updated;
    assert!(
        tokio::time::timeout(Duration::from_millis(60), changes.next())
            .await
            .is_err()
    );
    // Rewriting identical data and changing unrelated fields do not emit Updated.
    entry.owner_pid = std::process::id();
    rewrite(&entry);
    assert!(
        tokio::time::timeout(Duration::from_millis(60), changes.next())
            .await
            .is_err()
    );

    let other = UiSession::<()>::new("inspector", "console")
        .unwrap()
        .with_context("host:420")
        .unwrap()
        .serve(Router::new(), UiUrlDelivery::new(UiExpiry::Never))
        .await
        .unwrap();
    for destination in ["stdout", "stderr"] {
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_afui"))
            .args([
                "host",
                "list",
                "--follow",
                "--context",
                "host:42",
                "--interval-ms",
                "10",
                "--output-to",
                destination,
            ])
            .env(
                agent_first_ui::LAUNCH_FILE_ENV,
                launch::configuration(config.path()),
            )
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let pipe: Box<dyn tokio::io::AsyncRead + Unpin> = if destination == "stdout" {
            Box::new(child.stdout.take().unwrap())
        } else {
            Box::new(child.stderr.take().unwrap())
        };
        let mut lines = BufReader::new(pipe).lines();
        let first = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let event: Value = serde_json::from_str(&first).unwrap();
        agent_first_data::assert_strict_event(&event).unwrap();
        agent_first_data::assert_no_lint_findings(&event).unwrap();
        assert_eq!(event["progress"]["event"], "session_announced");
        assert_eq!(event["progress"]["session"]["session_id"], id);
        assert!(!first.contains(active.access_url()));
        assert!(!first.contains("access_url_secret"));
        entry.waits_for_decision.toggle();
        rewrite(&entry);
        let line = tokio::time::timeout(Duration::from_secs(3), lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let event: Value = serde_json::from_str(&line).unwrap();
        agent_first_data::assert_strict_event(&event).unwrap();
        agent_first_data::assert_no_lint_findings(&event).unwrap();
        assert_eq!(event["progress"]["event"], "session_updated");
        assert!(
            tokio::time::timeout(Duration::from_millis(70), lines.next_line())
                .await
                .is_err()
        );
        std::fs::remove_file(
            sessions_directory()
                .unwrap()
                .join(format!("{}.json", file_key(&id))),
        )
        .unwrap();
        let line = tokio::time::timeout(Duration::from_secs(3), lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let event: Value = serde_json::from_str(&line).unwrap();
        agent_first_data::assert_strict_event(&event).unwrap();
        agent_first_data::assert_no_lint_findings(&event).unwrap();
        assert_eq!(event["progress"]["event"], "session_ended");
        assert_eq!(event["progress"]["session_id"], id);
        #[cfg(unix)]
        {
            // SAFETY: this child is still owned and running; SIGINT exercises graceful shutdown.
            unsafe {
                libc::kill(child.id().unwrap() as i32, libc::SIGINT);
            }
            let line = tokio::time::timeout(Duration::from_secs(3), lines.next_line())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let event: Value = serde_json::from_str(&line).unwrap();
            agent_first_data::assert_strict_event(&event).unwrap();
            assert_eq!(event["result"]["code"], "session_list_stopped");
            assert!(child.wait().await.unwrap().success());
        }
        #[cfg(not(unix))]
        {
            child.kill().await.unwrap();
        }
        rewrite(&entry);
    }
    drop(other);
    // Drain the other session's appearance/ending; the target ending is unique.
    drop(active);
    loop {
        if let Some(SessionChange::Ended { session_id, .. }) =
            tokio::time::timeout(Duration::from_secs(3), changes.next())
                .await
                .unwrap()
            && session_id == id
        {
            break;
        }
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(70), async {
            while let Some(change) = changes.next().await {
                if matches!(change, SessionChange::Ended { session_id, .. } if session_id == id) {
                    break;
                }
            }
        })
        .await
        .is_err()
    );
}

fn polling_options_require_follow_and_a_positive_interval() {
    for args in [
        vec!["--interval-ms", "10"],
        vec!["--follow", "--interval-ms", "0"],
        vec!["--follow", "--output-to", "split"],
    ] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
            .args(["host", "list"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        let event: Value = serde_json::from_slice(&output.stderr).unwrap();
        agent_first_data::assert_strict_event(&event).unwrap();
    }
}
