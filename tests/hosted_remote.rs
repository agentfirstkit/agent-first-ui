//! A host drives a session server through its control connection, using an isolated registry.
#![cfg(all(feature = "web", feature = "template", feature = "cli"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "support/launch.rs"]
mod launch;

use agent_first_ui::runtime_client::{UiControlServerState, UiControlState};
use agent_first_ui::{
    SessionServer, UiAttentionPolicy, UiExpiry, UiSession, UiSessionIsolation, UiUrlDelivery,
};
use axum::Router;
use serde_json::Value;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};

#[path = "support/control.rs"]
mod control;

#[tokio::test]
async fn hosts_filter_before_mounting_and_use_the_control_connection() {
    let config = tempfile::tempdir().unwrap();
    // SAFETY: one current-thread test sets the environment before starting tasks.
    unsafe {
        std::env::set_var(
            agent_first_ui::LAUNCH_FILE_ENV,
            launch::configuration(config.path()),
        );
    }
    let first = UiSession::<()>::new("inspector", "console")
        .unwrap()
        .with_context("host:42")
        .unwrap()
        .with_subject("Inspection")
        .serve(Router::new(), UiUrlDelivery::new(UiExpiry::Never))
        .await
        .unwrap();
    let other = UiSession::<()>::new("inspector", "console")
        .unwrap()
        .with_context("host:420")
        .unwrap()
        .serve(Router::new(), UiUrlDelivery::new(UiExpiry::Never))
        .await
        .unwrap();
    let unlabelled = UiSession::<()>::new("inspector", "console")
        .unwrap()
        .serve(Router::new(), UiUrlDelivery::new(UiExpiry::Never))
        .await
        .unwrap();
    let first_id = first.metadata().session_id.as_str().to_owned();
    let other_id = other.metadata().session_id.as_str();
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_afui"))
        .args([
            "host",
            "serve",
            "--listen",
            "127.0.0.1:0",
            "--context",
            "host:42",
            "--idle-minutes",
            "0",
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
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let line = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let event: Value = serde_json::from_str(&line).unwrap();
    let base = event["progress"]["serve_url"].as_str().unwrap();
    let host = control::connect(base, "host").await;
    let (sessions, view) = control::fresh(&host).await;
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session_id, first_id);
    assert_eq!(sessions[0].context.as_deref(), Some("host:42"));
    assert_eq!(sessions[0].subject.as_deref(), Some("Inspection"));
    assert!(!sessions[0].waits_for_decision);
    assert_eq!(sessions[0].state, UiControlState::Live);
    let view = view.unwrap();
    assert_eq!(view.isolation, UiSessionIsolation::Opaque);
    assert_eq!(view.state, UiControlServerState::Live);
    assert!(!format!("{sessions:?}").contains(first.access_url()));
    host.attend(std::slice::from_ref(&first_id)).await.unwrap();
    for action in ["reopen", "end"] {
        let refused = match action {
            "reopen" => host.reopen(other_id).await.map(|_| ()),
            _ => host.end(other_id).await,
        };
        assert_eq!(refused.unwrap_err().code(), "ui_control_session_unknown");
    }
    let later = UiSession::<()>::new("inspector", "console")
        .unwrap()
        .with_context("host:42")
        .unwrap()
        .serve(Router::new(), UiUrlDelivery::new(UiExpiry::Never))
        .await
        .unwrap();
    control::eventually(&host, Duration::from_secs(5), |sessions| {
        sessions.len() == 2
    })
    .await;
    drop(later);
    control::eventually(&host, Duration::from_secs(5), |sessions| {
        sessions.len() == 1
    })
    .await;
    host.close();
    child.kill().await.unwrap();

    // The same filter is public library API; a short policy exercises real wire states.
    let served = SessionServer::new("127.0.0.1:0".parse().unwrap())
        .with_resolver(
            agent_first_ui::SessionResolver::default()
                .with_external(std::sync::Arc::new(agent_first_ui::transport::TcpDialer)),
        )
        .with_context_filter("host:42")
        .with_attention_policy(
            UiAttentionPolicy::default()
                .with_idle_timeout(Duration::from_millis(200))
                .with_grace_period(Duration::from_millis(600)),
        )
        .bind()
        .await
        .unwrap();
    assert_eq!(
        served.attention_policy().idle_timeout(),
        Some(Duration::from_millis(200))
    );
    let base = served.access_url().to_owned();
    let (shutdown, stopped) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(served.run(async {
        let _ = stopped.await;
    }));
    let host = control::connect(&base, "host").await;
    let (live, _) = control::fresh(&host).await;
    assert_eq!(live.len(), 1);
    let old_mount = live[0].mount.clone().unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    let (warning, view) = control::fresh(&host).await;
    assert!(
        matches!(view.unwrap().state, UiControlServerState::Expiring { expires_at_epoch_ms } if expires_at_epoch_ms > 0)
    );
    assert!(
        matches!(warning[0].state, UiControlState::Expiring { expires_at_epoch_ms } if expires_at_epoch_ms > 0)
    );
    tokio::time::sleep(Duration::from_millis(600)).await;
    let (lapsed, view) = control::fresh(&host).await;
    assert_eq!(view.unwrap().state, UiControlServerState::Unattended);
    assert_eq!(lapsed[0].state, UiControlState::Dead);
    assert!(lapsed[0].mount.is_none());
    host.attend(&[]).await.unwrap();
    assert_eq!(control::fresh(&host).await.0[0].state, UiControlState::Dead);
    let reopened = host.reopen(&first_id).await.unwrap();
    assert_ne!(reopened.mount_secret, old_mount.mount_secret);
    host.end(&first_id).await.unwrap();
    assert_eq!(first.wait().await.unwrap(), agent_first_ui::Outcome::Closed);
    control::eventually(&host, Duration::from_secs(5), |sessions| {
        sessions.is_empty()
    })
    .await;
    shutdown.send(()).unwrap();
    task.await.unwrap().unwrap();
    drop((other, unlabelled));
}
