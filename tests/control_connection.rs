//! What a host sees and can do over a session server's control connection.
//!
//! Every test drives a real listener and a real host connection; what is
//! claimed is what crosses the socket, never what a helper computed.
#![cfg(all(feature = "web", feature = "template"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::time::Duration;

use agent_first_ui::runtime_client::{UiControlServerState, UiControlState};
use agent_first_ui::{
    ActiveUiSession, Outcome, SessionServer, UiAttentionPolicy, UiExpiry, UiSession, UiUrlDelivery,
};
use axum::Router;
use axum::routing::get;

#[path = "support/control.rs"]
mod control;

const IDLE: Duration = Duration::from_millis(500);
const GRACE: Duration = Duration::from_millis(1500);

async fn provider(registry: &Path) -> ActiveUiSession<()> {
    UiSession::<()>::new("inspector", "table_inspect")
        .unwrap()
        .with_registry_directory(registry)
        .serve(
            Router::new().route("/", get(|| async { "panel" })),
            UiUrlDelivery::new(UiExpiry::Never),
        )
        .await
        .unwrap()
}

async fn serve(
    registry: &Path,
    policy: UiAttentionPolicy,
) -> (String, tokio::task::JoinHandle<()>) {
    let served = SessionServer::new("127.0.0.1:0".parse().unwrap())
        .with_resolver(
            agent_first_ui::SessionResolver::default()
                .with_external(std::sync::Arc::new(agent_first_ui::transport::TcpDialer)),
        )
        .with_sessions_directory(registry)
        .with_attention_policy(policy)
        .bind()
        .await
        .unwrap();
    let url = served.access_url().to_owned();
    let task = tokio::spawn(async move {
        let _ = served.run(std::future::pending::<()>()).await;
    });
    (url, task)
}

fn lapsing() -> UiAttentionPolicy {
    UiAttentionPolicy::default()
        .with_idle_timeout(IDLE)
        .with_grace_period(GRACE)
}

#[tokio::test]
async fn renderer_requirements_match_across_declaration_surfaces() {
    use agent_first_ui::runtime_client::UiRuntimeClient;
    use agent_first_ui::tool_manifest::ToolManifest;
    use agent_first_ui::view::{ViewOptions, ViewRenderer};
    use agent_first_ui::{UiPanelDeclaration, UiParticipantRole, UiVersion};
    use serde_json::json;
    use std::sync::Arc;

    let registry = tempfile::tempdir().unwrap();
    let (url, task) = serve(registry.path(), UiAttentionPolicy::never()).await;
    let control = control::connect(&url, "host").await;
    let mut declaration = ViewRenderer::declaration(
        "main",
        vec![UiPanelDeclaration {
            id: "main".into(),
            title: "Main".into(),
            reads_focus: vec![],
            requests_focus: vec![],
        }],
    );
    declaration.requires = declaration
        .requires
        .with_extension("x:chart", UiVersion::new(1, 0));
    let manifest: ToolManifest = serde_json::from_value(json!({
        "schema_version": "1.0", "provider_slug": "inspector",
        "surfaces": [{"ui_kind_slug": "table_inspect", "title": "Table", "declaration": declaration}]
    }))
    .unwrap();
    manifest.validate().unwrap();
    let expected = &manifest.surfaces[0].declaration.requires;

    let (session, runtime) = UiSession::<()>::new("inspector", "table_inspect")
        .unwrap()
        .with_registry_directory(registry.path())
        .with_declaration(declaration)
        .unwrap()
        .with_runtime_options(ViewRenderer::runtime_options())
        .unwrap();
    let renderer = ViewRenderer::new(&session, Arc::new(runtime), ViewOptions::default()).unwrap();
    let active = session
        .serve(renderer.clone(), UiUrlDelivery::new(UiExpiry::Never))
        .await
        .unwrap();
    let id = active.metadata().session_id.as_str();
    let entry = agent_first_ui::find_session_in(registry.path(), id)
        .unwrap()
        .unwrap();
    assert_eq!(&entry.declaration.unwrap().requires, expected);

    let listed = control::eventually(&control, Duration::from_secs(5), |sessions| {
        sessions.iter().any(|session| session.session_id == id)
    })
    .await;
    let listed = listed
        .into_iter()
        .find(|session| session.session_id == id)
        .unwrap();
    assert_eq!(&listed.declaration.unwrap().requires, expected);
    assert_eq!(
        &control
            .snapshot(id)
            .await
            .unwrap()
            .declaration
            .unwrap()
            .requires,
        expected
    );

    let viewer = UiRuntimeClient::connect(
        active.access_url(),
        "renderer",
        UiParticipantRole::Viewer {
            panel: Some("main".into()),
            locale: None,
            implements: Some(expected.clone()),
        },
    )
    .unwrap();
    let mut metadata = viewer.subscribe_metadata();
    let welcome = tokio::time::timeout(Duration::from_secs(5), metadata.wait_for(Option::is_some))
        .await
        .unwrap_or_else(|_| panic!("no welcome: {:?}", viewer.last_connection_failure()))
        .unwrap()
        .clone()
        .unwrap();
    assert_eq!(&welcome.declaration.unwrap().requires, expected);
    task.abort();
}

#[tokio::test]
async fn sessions_appear_and_disappear_without_being_asked_for() {
    let registry = tempfile::tempdir().unwrap();
    let (url, task) = serve(registry.path(), UiAttentionPolicy::never()).await;
    let host = control::connect(&url, "host").await;
    let session = provider(registry.path()).await;
    let id = session.metadata().session_id.as_str().to_owned();
    let shown = control::eventually(&host, Duration::from_secs(5), |sessions| {
        sessions.iter().any(|session| session.session_id == id)
    })
    .await;
    let mine = shown
        .iter()
        .find(|session| session.session_id == id)
        .unwrap();
    assert_eq!(mine.provider_slug, "inspector");
    assert_eq!(mine.state, UiControlState::Live);
    assert!(mine.mount.is_some());
    drop(session);
    control::eventually(&host, Duration::from_secs(5), |sessions| {
        sessions.iter().all(|session| session.session_id != id)
    })
    .await;
    task.abort();
}

#[tokio::test]
async fn a_host_that_never_attends_sees_its_mounts_warn_and_lapse() {
    let registry = tempfile::tempdir().unwrap();
    let (url, task) = serve(registry.path(), lapsing()).await;
    let session = provider(registry.path()).await;
    let id = session.metadata().session_id.as_str().to_owned();
    // Connected, and saying nothing: being connected is not attending.
    let host = control::connect(&url, "host").await;
    let is_mine = |sessions: &[agent_first_ui::runtime_client::UiControlSession],
                   state: UiControlState| {
        sessions
            .iter()
            .any(|session| session.session_id == id && session.state == state)
    };
    control::eventually(&host, Duration::from_secs(5), |sessions| {
        is_mine(sessions, UiControlState::Live)
    })
    .await;
    let warned = control::eventually(&host, Duration::from_secs(5), |sessions| {
        sessions.iter().any(|session| {
            session.session_id == id && matches!(session.state, UiControlState::Expiring { .. })
        })
    })
    .await;
    let warned = warned
        .iter()
        .find(|session| session.session_id == id)
        .unwrap();
    assert!(
        matches!(warned.state, UiControlState::Expiring { expires_at_epoch_ms } if expires_at_epoch_ms > 0)
    );
    assert!(warned.mount.is_some());
    let lapsed = control::eventually(&host, Duration::from_secs(5), |sessions| {
        is_mine(sessions, UiControlState::Dead)
    })
    .await;
    let lapsed = lapsed
        .iter()
        .find(|session| session.session_id == id)
        .unwrap();
    assert!(lapsed.mount.is_none());
    let (_, view) = control::fresh(&host).await;
    assert_eq!(view.unwrap().state, UiControlServerState::Unattended);
    // The session itself is untouched: a view ended, not a Provider.
    assert!(!session.access_token().is_revoked());
    task.abort();
}

#[tokio::test]
async fn a_host_that_attends_keeps_its_mounts_alive() {
    let registry = tempfile::tempdir().unwrap();
    let (url, task) = serve(registry.path(), lapsing()).await;
    let session = provider(registry.path()).await;
    let id = session.metadata().session_id.as_str().to_owned();
    let host = control::connect(&url, "host").await;
    for _ in 0..8 {
        tokio::time::sleep(IDLE / 3).await;
        host.attend(std::slice::from_ref(&id)).await.unwrap();
    }
    let (sessions, view) = control::fresh(&host).await;
    let mine = sessions
        .iter()
        .find(|session| session.session_id == id)
        .unwrap();
    assert_eq!(mine.state, UiControlState::Live);
    assert_eq!(view.unwrap().state, UiControlServerState::Live);
    task.abort();
}

#[tokio::test]
async fn a_host_that_connects_late_is_told_the_same_expiry() {
    let registry = tempfile::tempdir().unwrap();
    let (url, task) = serve(registry.path(), lapsing()).await;
    let session = provider(registry.path()).await;
    let id = session.metadata().session_id.as_str().to_owned();
    let first = control::connect(&url, "first").await;
    let warned = |sessions: &[agent_first_ui::runtime_client::UiControlSession]| {
        sessions.iter().any(|session| {
            session.session_id == id && matches!(session.state, UiControlState::Expiring { .. })
        })
    };
    control::eventually(&first, Duration::from_secs(5), warned).await;
    let second = control::connect(&url, "second").await;
    control::eventually(&second, Duration::from_secs(5), warned).await;
    let ends = |host: &agent_first_ui::runtime_client::UiControlClient| {
        host.sessions()
            .into_iter()
            .find(|session| session.session_id == id)
            .unwrap()
            .state
    };
    assert_eq!(ends(&first), ends(&second));
    let views = |host: &agent_first_ui::runtime_client::UiControlClient| host.server().unwrap();
    assert_eq!(views(&first), views(&second));
    task.abort();
}

#[tokio::test]
async fn an_expired_mount_can_still_be_ended_and_its_snapshot_taken() {
    let registry = tempfile::tempdir().unwrap();
    let (url, task) = serve(registry.path(), lapsing()).await;
    let session = provider(registry.path()).await;
    let id = session.metadata().session_id.as_str().to_owned();
    let host = control::connect(&url, "host").await;
    control::eventually(&host, Duration::from_secs(8), |sessions| {
        sessions
            .iter()
            .any(|session| session.session_id == id && session.state == UiControlState::Dead)
    })
    .await;

    let snapshot = host.snapshot(&id).await.unwrap();
    assert!(snapshot.taken_epoch_ms > 0, "{snapshot:?}");
    // Asking for it was not attending: the mount is still lapsed.
    let (sessions, view) = control::fresh(&host).await;
    assert_eq!(
        sessions
            .iter()
            .find(|session| session.session_id == id)
            .unwrap()
            .state,
        UiControlState::Dead
    );
    assert_eq!(view.unwrap().state, UiControlServerState::Unattended);

    host.end(&id).await.unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), session.wait())
            .await
            .unwrap()
            .unwrap(),
        Outcome::Closed
    );
    task.abort();
}

#[tokio::test]
async fn reopening_asks_for_a_lapse_and_a_known_session() {
    let registry = tempfile::tempdir().unwrap();
    let (url, task) = serve(registry.path(), UiAttentionPolicy::never()).await;
    let session = provider(registry.path()).await;
    let id = session.metadata().session_id.as_str().to_owned();
    let host = control::connect(&url, "host").await;
    control::eventually(&host, Duration::from_secs(5), |sessions| {
        sessions.iter().any(|session| session.session_id == id)
    })
    .await;
    assert_eq!(
        host.reopen(&id).await.unwrap_err().code(),
        "ui_control_no_lapse"
    );
    assert_eq!(
        host.reopen("nobody").await.unwrap_err().code(),
        "ui_control_session_unknown"
    );
    assert_eq!(
        host.snapshot("nobody").await.unwrap_err().code(),
        "ui_control_session_unknown"
    );
    task.abort();
}

#[tokio::test]
async fn losing_the_control_connection_does_not_take_the_mounts_with_it() {
    let registry = tempfile::tempdir().unwrap();
    let (url, task) = serve(registry.path(), UiAttentionPolicy::never()).await;
    let session = provider(registry.path()).await;
    let id = session.metadata().session_id.as_str().to_owned();
    let host = control::connect(&url, "host").await;
    let shown = control::eventually(&host, Duration::from_secs(5), |sessions| {
        sessions.iter().any(|session| session.session_id == id)
    })
    .await;
    let before = shown
        .iter()
        .find(|session| session.session_id == id)
        .unwrap()
        .mount
        .clone();
    host.close();
    tokio::time::sleep(Duration::from_millis(800)).await;

    let again = control::connect(&url, "host").await;
    let (sessions, _) = control::fresh(&again).await;
    let mine = sessions
        .iter()
        .find(|session| session.session_id == id)
        .unwrap();
    assert_eq!(mine.state, UiControlState::Live);
    assert_eq!(mine.mount, before, "the same credential, not a new one");
    task.abort();
}
