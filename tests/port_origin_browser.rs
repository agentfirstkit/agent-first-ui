//! The real multi-listener boundary, exercised by both fixed browser modes.
#![cfg(feature = "web")]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use agent_first_ui::{
    SessionServer, UiAttentionPolicy, UiExpiry, UiSession, UiSessionIsolation, UiUrlDelivery,
    session_mount_url,
};
use axum::{Router, response::Html, routing::get};
use std::time::Duration;

#[path = "support/control.rs"]
mod control;

#[tokio::test]
#[ignore = "selected through scripts/test.sh browser or webkit"]
async fn isolated_store_browser() {
    let config = tempfile::tempdir().unwrap();
    let mut binding = agent_first_ui::UiLaunchFile::from_env()
        .unwrap()
        .unwrap_or_default();
    binding.sessions_directory_path = Some(config.path().join("sessions"));
    binding
        .config_directory_path
        .get_or_insert_with(|| config.path().to_owned());
    let launch = binding.write_temporary().unwrap();
    // This integration binary runs exactly one test and no concurrent env readers.
    unsafe { std::env::set_var(agent_first_ui::LAUNCH_FILE_ENV, launch.path()) };
    let mut providers = Vec::new();
    for name in ["reviewer", "inspector"] {
        providers.push(UiSession::<()>::new(name, "storage_check").unwrap()
            .serve(Router::new().fallback(get(|| async {
                Html("<!doctype html><title>Store fixture</title><body>private fixture</body>")
            })), UiUrlDelivery::new(UiExpiry::Never)).await.unwrap());
    }
    let served = SessionServer::new("127.0.0.1:0".parse().unwrap())
        .with_resolver(
            agent_first_ui::SessionResolver::default()
                .with_external(std::sync::Arc::new(agent_first_ui::transport::TcpDialer)),
        )
        .with_attention_policy(UiAttentionPolicy::never())
        .with_session_origin_ports()
        .bind()
        .await
        .unwrap();
    let access_url = served.access_url().to_owned();
    let task = tokio::spawn(served.run(std::future::pending::<()>()));
    let host = control::connect(&access_url, "host").await;
    let (sessions, view) = control::fresh(&host).await;
    assert_eq!(view.unwrap().isolation, UiSessionIsolation::Port);
    let base = url::Url::parse(&access_url).unwrap();
    let mut urls = vec![access_url];
    for provider in &providers {
        let mount = sessions
            .iter()
            .find(|session| session.session_id == provider.metadata().session_id.as_str())
            .unwrap()
            .mount
            .clone()
            .unwrap();
        let address = session_mount_url(
            &base,
            UiSessionIsolation::Port,
            &mount.mount_secret,
            mount.mount_port,
        )
        .unwrap();
        urls.push(address.to_string());
    }
    let status = tokio::time::timeout(
        Duration::from_secs(120),
        tokio::process::Command::new("node")
            .arg("tests/storage_origins.mjs")
            .env(
                "AFUI_TEST_MOUNT_URLS",
                serde_json::to_string(&urls).unwrap(),
            )
            .kill_on_drop(true)
            .status(),
    )
    .await
    .expect("browser fixture deadline")
    .unwrap();
    task.abort();
    assert!(status.success(), "isolated store browser failed: {status}");
}
