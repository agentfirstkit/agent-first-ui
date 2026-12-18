//! What draws a session is a parameter of the session. Everything else about
//! it is defined once, on `UiSession`, and means the same under a page and
//! under View.
#![cfg(all(feature = "web", feature = "template"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use agent_first_ui::view::{VIEW_CONTRACT, ViewOptions, ViewRenderer};
use agent_first_ui::{
    Error, UiExpiry, UiHost, UiPagePolicy, UiPageScript, UiPanelDeclaration, UiSession,
    UiSessionEntry, UiSessionRuntime,
};
use axum::Router;
use serde_json::Value;

fn panel(id: &str, reads: &[&str], requests: &[&str]) -> UiPanelDeclaration {
    UiPanelDeclaration {
        id: id.into(),
        title: id.into(),
        reads_focus: reads.iter().map(|key| (*key).to_owned()).collect(),
        requests_focus: requests.iter().map(|key| (*key).to_owned()).collect(),
    }
}

fn view_declaration() -> agent_first_ui::UiSurfaceDeclaration {
    ViewRenderer::declaration("inventory", vec![panel("inventory", &[], &[])])
}

/// The renderer for a session whose runtime AFUI attached the way View needs.
fn view_renderer<T: Send + 'static>(
    session: UiSession<T>,
    options: ViewOptions,
) -> (UiSession<T>, ViewRenderer, Arc<UiSessionRuntime>) {
    let (session, runtime) = session
        .with_runtime_options(ViewRenderer::runtime_options())
        .unwrap();
    let runtime = Arc::new(runtime);
    let renderer = ViewRenderer::new(&session, Arc::clone(&runtime), options).unwrap();
    (session, renderer, runtime)
}

fn listed(registry: &std::path::Path, session_id: &str) -> UiSessionEntry {
    agent_first_ui::find_session_in(registry, session_id)
        .unwrap()
        .expect("the session announces itself")
}

fn refusal(error: &Error) -> &str {
    match error {
        Error::ViewInvalid { code, .. } => code,
        other => panic!("expected a refusal under a View code, got {other:?}"),
    }
}

#[tokio::test]
async fn a_session_option_set_on_the_session_takes_effect_under_either_renderer() {
    let registry = tempfile::tempdir().unwrap();
    let host = UiHost::bind_local().await.unwrap();

    // `T = ()` hands nothing back, so whether a person is being waited on is
    // only what the session says. Set it, and the context and subject, on the
    // session alone; nothing in the page options or the View options names them.
    let configured = || {
        UiSession::<()>::new("reviewer", "queue")
            .unwrap()
            .with_registry_directory(registry.path())
            .with_context("project:alpha")
            .unwrap()
            .with_subject("the queue")
    };

    let page = host
        .attach(
            configured().awaiting_person(),
            Router::new(),
            UiExpiry::Never,
        )
        .unwrap();
    let (session, renderer, _runtime) = view_renderer(
        configured()
            .awaiting_person()
            .with_declaration(view_declaration())
            .unwrap(),
        ViewOptions::default(),
    );
    let drawn = host.attach(session, renderer, UiExpiry::Never).unwrap();

    let unset_page = host
        .attach(configured(), Router::new(), UiExpiry::Never)
        .unwrap();
    let (session, renderer, _runtime) = view_renderer(
        configured().with_declaration(view_declaration()).unwrap(),
        ViewOptions::default(),
    );
    let unset_drawn = host.attach(session, renderer, UiExpiry::Never).unwrap();

    for (active, waits) in [
        (page.metadata().session_id.as_str(), true),
        (drawn.metadata().session_id.as_str(), true),
        (unset_page.metadata().session_id.as_str(), false),
        (unset_drawn.metadata().session_id.as_str(), false),
    ] {
        let entry = listed(registry.path(), active);
        assert_eq!(entry.waits_for_decision, waits, "{active}");
        assert_eq!(entry.context.as_deref(), Some("project:alpha"));
        assert_eq!(entry.subject.as_deref(), Some("the queue"));
    }
}

#[tokio::test]
async fn an_view_session_may_declare_several_panels_with_their_own_focus_keys() {
    let registry = tempfile::tempdir().unwrap();
    let host = UiHost::bind_local().await.unwrap();
    let declaration = ViewRenderer::declaration(
        "inventory",
        vec![
            panel("inventory", &["inspector:item"], &["inspector:item"]),
            panel("reviewer", &["inspector:item"], &[]),
        ],
    );
    let (session, renderer, _runtime) = view_renderer(
        UiSession::<Value>::new("inspector", "console")
            .unwrap()
            .with_registry_directory(registry.path())
            .with_declaration(declaration.clone())
            .unwrap(),
        ViewOptions::default(),
    );
    let active = host.attach(session, renderer, UiExpiry::Never).unwrap();
    let entry = listed(registry.path(), active.metadata().session_id.as_str());
    assert_eq!(entry.declaration.as_ref(), Some(&declaration));
    assert_eq!(declaration.contract, VIEW_CONTRACT);
}

#[tokio::test]
async fn a_session_is_judged_against_its_renderer_when_it_is_mounted() {
    let host = UiHost::bind_local().await.unwrap();
    let attach = |session: UiSession<Value>, options: ViewOptions| {
        let (session, runtime) = session
            .with_runtime_options(ViewRenderer::runtime_options())
            .unwrap();
        // The renderer reads the panels from the declaration it is built for.
        let renderer = ViewRenderer::new(&session, Arc::new(runtime), options)?;
        host.attach(session, renderer, UiExpiry::Never)
    };
    let declared = || {
        UiSession::<Value>::new("inspector", "console")
            .unwrap()
            .with_declaration(view_declaration())
            .unwrap()
    };

    // No declaration, or one of another type, is not a session a host can
    // tell it may draw.
    let error = attach(
        UiSession::<Value>::new("inspector", "console").unwrap(),
        ViewOptions::default(),
    )
    .err()
    .unwrap();
    assert_eq!(refusal(&error), "declaration_contract_mismatch");
    let other_type = agent_first_ui::UiSurfaceDeclaration {
        contract: "inspector.console".into(),
        ..view_declaration()
    };
    let error = attach(
        UiSession::<Value>::new("inspector", "console")
            .unwrap()
            .with_declaration(other_type)
            .unwrap(),
        ViewOptions::default(),
    )
    .err()
    .unwrap();
    assert_eq!(refusal(&error), "declaration_contract_mismatch");

    // The renderer serves its own page, so a policy chosen for a page of the
    // Provider's own has nothing to apply to.
    let policy = UiPagePolicy::new(UiPageScript::SameOrigin).into_security_policy();
    let error = attach(
        declared().with_security_policy(policy),
        ViewOptions::default(),
    )
    .err()
    .unwrap();
    assert_eq!(refusal(&error), "security_policy_fixed");

    // A renderer needs the runtime it was built with on the session.
    let session = declared();
    let (with_runtime, runtime) = declared()
        .with_runtime_options(ViewRenderer::runtime_options())
        .unwrap();
    let renderer =
        ViewRenderer::new(&with_runtime, Arc::new(runtime), ViewOptions::default()).unwrap();
    drop(with_runtime);
    let error = host
        .attach(session, renderer, UiExpiry::Never)
        .err()
        .unwrap();
    assert_eq!(refusal(&error), "runtime_not_attached");

    // A renderer cannot replay to a viewer through an ungated runtime.
    let (session, runtime) = declared().with_runtime().unwrap();
    let error = ViewRenderer::new(&session, Arc::new(runtime), ViewOptions::default())
        .err()
        .unwrap();
    assert_eq!(refusal(&error), "runtime_not_gated");
}
