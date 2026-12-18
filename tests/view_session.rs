//! The Provider's handle on a live View session, through real connections.
#![cfg(all(feature = "web", feature = "template"))]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use agent_first_ui::runtime_client::{ClientEvent, ConnectionState, UiRuntimeClient, json_value};
use agent_first_ui::view::{ViewEvent, ViewOptions, ViewRenderer, ViewSession};
use agent_first_ui::{
    SessionLimits, UiDeliveryMode, UiDeliveryPlan, UiPanelDeclaration, UiRuntimeOptions, UiSession,
    UiSessionRuntime,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::broadcast;

/// The one panel the sessions of these tests declare.
const PANEL: &str = "surface";

/// Sessions register in one directory for the whole test binary.
fn registry() -> &'static std::path::Path {
    static DIRECTORY: std::sync::OnceLock<(tempfile::TempDir, agent_first_ui::UiLaunchFileHandle)> =
        std::sync::OnceLock::new();
    DIRECTORY
        .get_or_init(|| {
            let directory = tempfile::tempdir().unwrap();
            let launch = agent_first_ui::UiLaunchFile {
                sessions_directory_path: Some(directory.path().to_owned()),
                config_directory_path: Some(directory.path().join("config")),
                ..Default::default()
            }
            .write_temporary()
            .unwrap();
            // Set once, before any session starts, and never changed.
            unsafe { std::env::set_var(agent_first_ui::LAUNCH_FILE_ENV, launch.path()) };
            (directory, launch)
        })
        .0
        .path()
}

/// The session a View provider builds: identity, subject and declaration are
/// the session's own, exactly as for a page.
fn session_of(provider_slug: &str, kind: &str) -> UiSession<Value> {
    UiSession::<Value>::new(provider_slug, kind)
        .unwrap()
        .with_subject("View")
        .with_declaration(ViewRenderer::declaration(
            "surface",
            vec![UiPanelDeclaration {
                id: "surface".into(),
                title: "View".into(),
                reads_focus: Vec::new(),
                requests_focus: Vec::new(),
            }],
        ))
        .unwrap()
}

/// Attach the runtime View needs (with the session's own limits), build the
/// renderer for it and deliver `session` with it.
async fn begin(
    session: UiSession<Value>,
    limits: SessionLimits,
    options: ViewOptions,
    plan: UiDeliveryPlan,
) -> Result<(ViewSession<Value>, Arc<UiSessionRuntime>), agent_first_ui::Error> {
    let (session, runtime) = session.with_runtime_options(UiRuntimeOptions {
        limits,
        ..ViewRenderer::runtime_options()
    })?;
    let runtime = Arc::new(runtime);
    let renderer = ViewRenderer::new(&session, Arc::clone(&runtime), options)?;
    let delivery = plan.start(session, renderer.clone()).await?;
    Ok((ViewSession::new(renderer, delivery), runtime))
}

async fn begin_review(
    options: ViewOptions,
    plan: UiDeliveryPlan,
) -> Result<ViewSession<Value>, agent_first_ui::Error> {
    begin(
        session_of("afui", "review"),
        SessionLimits::default(),
        options,
        plan,
    )
    .await
    .map(|(session, _)| session)
}

async fn start() -> (ViewSession<Value>, String) {
    start_with(ViewOptions::default()).await
}

async fn start_with(options: ViewOptions) -> (ViewSession<Value>, String) {
    start_in(
        session_of("afui", "review"),
        SessionLimits::default(),
        options,
    )
    .await
}

async fn start_in(
    session: UiSession<Value>,
    limits: SessionLimits,
    options: ViewOptions,
) -> (ViewSession<Value>, String) {
    let (session, _runtime, url) = start_with_runtime(session, limits, options).await;
    (session, url)
}

async fn start_with_runtime(
    session: UiSession<Value>,
    limits: SessionLimits,
    options: ViewOptions,
) -> (ViewSession<Value>, Arc<UiSessionRuntime>, String) {
    let registry = registry();
    let plan = UiDeliveryPlan::resolve(Some(UiDeliveryMode::Hosted)).unwrap();
    let (session, runtime) = begin(session, limits, options, plan).await.unwrap();
    let id = session.facts().session_id;
    let entry = agent_first_ui::find_session_in(registry, &id)
        .unwrap()
        .expect("the session registers itself");
    (
        session,
        runtime,
        entry.endpoint.logical_url_secret().unwrap(),
    )
}

async fn start_review_with_runtime() -> (ViewSession<Value>, Arc<UiSessionRuntime>, String) {
    start_with_runtime(
        session_of("afui", "review"),
        SessionLimits::default(),
        ViewOptions::default(),
    )
    .await
}

/// What a panel starts with, for the one panel these sessions declare.
fn opening(messages: Vec<Value>) -> BTreeMap<String, Vec<Value>> {
    BTreeMap::from([(PANEL.to_owned(), messages)])
}

fn started_operations(first: &Value) -> &Vec<Value> {
    first["replace"]["messages"].as_array().unwrap()
}

fn surface(text: &str) -> Vec<Value> {
    vec![json!({"update_components":{"components":[
        {"id":"root","component":"Text","text":text}
    ]}})]
}

/// The next message the viewer is shown, which is a view message as it was sent.
async fn next_message(events: &mut broadcast::Receiver<ClientEvent>) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let ClientEvent::Message(payload) = events.recv().await.unwrap() {
                return serde_json::from_slice(&payload.data).unwrap();
            }
        }
    })
    .await
    .expect("a message arrives")
}

/// Wait for the Provider to start this viewer: the replacement its gate opens with. It is the
/// first message the viewer hears, and holds the whole view when the view fits one message.
async fn started(events: &mut broadcast::Receiver<ClientEvent>) -> Value {
    let first = next_message(events).await;
    assert!(first.get("replace").is_some(), "{first}");
    first
}

#[tokio::test]
async fn sends_and_provider_tests_check_the_same_model_contracts() {
    let (session, _) = start().await;
    let mut messages = surface("size");
    messages.push(json!({"update_data_model":{"value":{"properties": {"total_bytes": "8 MB"}}}}));
    let error = session.send(PANEL, &messages).unwrap_err().to_string();
    assert!(
        error.contains("/1/update_data_model/value/properties/total_bytes"),
        "{error}"
    );
    assert!(error.contains("suffix_type_mismatch"), "{error}");
    assert!(error.contains("view_data_model_invalid"), "{error}");

    #[cfg(all(feature = "web", feature = "template", feature = "cli"))]
    assert!(
        std::panic::catch_unwind(|| test_support::assert_clean_view_data_models(&messages))
            .is_err()
    );

    messages[1] = json!({"update_data_model":{"value":{"rows": "1,200"}}});
    session.send(PANEL, &messages).unwrap();
    #[cfg(all(feature = "web", feature = "template", feature = "cli"))]
    test_support::assert_clean_view_data_models(&messages);

    let update = |path: &str, value: Value| {
        json!({"update_data_model":{
            "path":path,"value":value
        }})
    };
    let invalid = [update("/detail~1stats~0/total_bytes", json!("8 MB"))];
    #[cfg(all(feature = "web", feature = "template", feature = "cli"))]
    assert!(
        std::panic::catch_unwind(|| test_support::assert_clean_view_data_models(&invalid)).is_err()
    );
    let error = session.send(PANEL, &invalid).unwrap_err().to_string();
    assert!(
        error.contains("/0/update_data_model/value/detail~1stats~0/total_bytes"),
        "{error}"
    );
    assert!(error.contains("suffix_type_mismatch"), "{error}");

    session
        .send(
            PANEL,
            &[
                update("/detail", json!({"total_bytes": 8_000_000})),
                update("/detail/total_bytes", json!(null)),
            ],
        )
        .unwrap();
}

#[tokio::test]
async fn messages_reach_a_viewer_in_the_order_they_were_sent() {
    let (session, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "viewer-order", default_viewer()).unwrap();
    let mut events = client.subscribe_events();
    started(&mut events).await;

    let messages = surface("hello");
    session.send(PANEL, &messages).unwrap();
    session
        .send(
            PANEL,
            &[json!({"update_data_model":{"path":"/n","value":1}})],
        )
        .unwrap();
    for expected in &messages {
        assert_eq!(&next_message(&mut events).await, expected);
    }
    assert_eq!(
        next_message(&mut events).await["update_data_model"]["value"],
        1
    );
    // What does not follow the schemas is refused before any viewer sees it.
    assert!(
        session
            .send(
                PANEL,
                &[json!({"update_components":{"components":[{"id":"root","component":"Gauge"}]}})]
            )
            .is_err()
    );
}

#[tokio::test]
async fn a_viewer_that_starts_over_is_handed_its_panels_view_whole() {
    let (session, url) = start().await;
    session.send(PANEL, &surface("first")).unwrap();
    session
        .send(PANEL, &[json!({"update_components":{"components":[{"id":"root","component":"Text","text":"merged"}]}})])
        .unwrap();
    for n in 0..600 {
        session
            .send(
                PANEL,
                &[json!({"update_data_model":{"path":"/n","value":n}})],
            )
            .unwrap();
    }
    // Nobody was connected for any of that: a viewer arriving now is started
    // from the surfaces as they stand, without the Provider's attention.
    let client = UiRuntimeClient::connect(&url, "viewer-late", default_viewer()).unwrap();
    let mut events = client.subscribe_events();
    let started_first = started(&mut events).await;
    let operations = started_operations(&started_first).clone();
    assert_eq!(operations[0]["update_data_model"]["value"]["n"], 599);
    assert_eq!(
        operations[1]["update_components"]["components"][0]["text"],
        "merged"
    );
    // Nothing was handed to the Provider: its receive stays quiet.
    assert!(
        tokio::time::timeout(Duration::from_millis(300), session.recv())
            .await
            .is_err()
    );
}

fn action_message(name: &str, context: Value) -> Value {
    json!({"name":name,"source_component_id":"button","timestamp":"2026-01-01T00:00:00Z","context":context})
}

#[tokio::test]
async fn a_renderer_that_reports_an_action_and_a_fault_is_heard() {
    let (session, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "viewer-report", default_viewer()).unwrap();
    let provider = tokio::spawn(async move {
        let Some(ViewEvent::Action(action)) = session.recv().await.unwrap() else {
            panic!("expected an action");
        };
        assert_eq!(action.payload()["name"], "save");
        assert_eq!(action.payload()["context"]["note"], "x");
        assert_eq!(action.panel(), PANEL);
        action.accept().await.unwrap();
        let Some(ViewEvent::Fault(fault)) = session.recv().await.unwrap() else {
            panic!("expected a fault");
        };
        assert_eq!(fault.code, "view_expression_error");
        assert!(!fault.fatal);
        assert_eq!(fault.panel, PANEL);
        // A message that does not follow the schemas never reaches the Provider.
        session
    });
    let message = action_message("save", json!({"note": "x"}));
    client
        .request_value(&message)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    // What is not an action in full is refused, and so is an action in the wrapper it once came in
    // and the calls of functions that no longer cross the wire.
    for body in [
        json!({"name":"save"}),
        json!({"action": action_message("save", json!({}))}),
        json!({"callAgentFunction":{"functionCallId":"c1","callFunction":{"@call":"required","args":{"value":1}}}}),
        json!({"rendererFunctionResponse":{"functionCallId":"c1","value":true}}),
    ] {
        let invalid = client.request_value(&body).await.unwrap();
        assert_eq!(
            invalid.json::<Value>().await.unwrap_err().code(),
            "view_renderer_message_invalid",
            "{body}"
        );
    }
    client
        .send_message(
            json_value(&json!({"fault":{
                "fatal":false,"code":"view_expression_error","path":"","message":"failed"
            }}))
            .unwrap(),
        )
        .await
        .unwrap();
    drop(provider.await.unwrap());
}

/// The code a View input was refused under; anything else fails the test.
fn view_refusal(error: &agent_first_ui::Error) -> &str {
    match error {
        agent_first_ui::Error::ViewInvalid { code, .. } => code,
        other => panic!("expected an invalid View input, got {other:?}"),
    }
}

#[tokio::test]
async fn invalid_view_input_is_refused_under_its_own_code_rather_than_as_busy() {
    let (session, _url) = start().await;
    session.send(PANEL, &surface("Valid")).unwrap();
    let error = session
        .send(
            PANEL,
            &[json!({"update_components":{"components":[{"id":"root","component":"Gauge"}]}})],
        )
        .unwrap_err();
    // A bad message is not a retry: the kind is the argument's, not the runtime's.
    assert_eq!(error.kind(), agent_first_ui::UiErrorKind::InvalidArgument);
    assert_eq!(view_refusal(&error), "view_component_unknown");
    assert!(
        error
            .to_string()
            .contains("/0/update_components/components/0/component")
    );

    let plan = || UiDeliveryPlan::resolve(Some(UiDeliveryMode::Hosted)).unwrap();
    registry();

    let mut missing = ViewOptions::default();
    missing
        .assets
        .insert("logo".into(), "no-such-image.png".into());
    let error = begin_review(missing, plan()).await.err().unwrap();
    assert_eq!(view_refusal(&error), "asset_unreadable");
    assert_eq!(error.kind(), agent_first_ui::UiErrorKind::InvalidArgument);
}

#[tokio::test]
async fn a_hosted_session_under_its_own_provider_hears_edits_and_actions() {
    let root = tempfile::tempdir().unwrap();
    let registry = root.path().join("sessions");
    std::fs::create_dir_all(&registry).unwrap();
    let host = agent_first_ui::UiHost::bind_local().await.unwrap();
    let options = ViewOptions {
        workspace_root: Some(root.path().to_owned()),
        messages: BTreeMap::from([(
            PANEL.to_owned(),
            vec![
                json!({"update_data_model":{"value":{"form":{"name":""}}}}),
                json!({"update_components":{"components":[
                    {"id":"root","component":"TextInput","label":"Name","value":{"@path":"/form/name"}}]}}),
            ],
        )]),
        ..ViewOptions::default()
    };
    // Context and registry are the session's own, set exactly as for a page.
    let (session, runtime) = session_of("inspector", "launch")
        .with_context("inspector-1")
        .unwrap()
        .with_registry_directory(&registry)
        .with_runtime_options(ViewRenderer::runtime_options())
        .unwrap();
    let renderer = ViewRenderer::new(&session, Arc::new(runtime), options).unwrap();
    let delivery = UiDeliveryPlan::start_hosted(&host, session, renderer.clone()).unwrap();
    let session = ViewSession::new(renderer, delivery);
    let entry = agent_first_ui::find_session_in(&registry, &session.facts().session_id)
        .unwrap()
        .expect("the hosted session registers itself");
    assert_eq!(entry.provider_slug, "inspector");
    assert_eq!(entry.context.as_deref(), Some("inspector-1"));

    let client = UiRuntimeClient::connect(
        &entry.endpoint.logical_url_secret().unwrap(),
        "viewer-edit",
        default_viewer(),
    )
    .unwrap();
    let mut events = client.subscribe_events();
    let start = started(&mut events).await;
    assert_eq!(
        start["replace"]["messages"][0]["update_data_model"]["value"]["form"]["name"],
        ""
    );

    let edit = |value: &str, number: u64| json!({"edit": {"path": "/form/name", "value": value, "revision": 0, "number": number}});
    client
        .send_message(json_value(&edit("Ada", 1)).unwrap())
        .await
        .unwrap();
    let event = tokio::time::timeout(Duration::from_secs(10), session.recv())
        .await
        .unwrap()
        .unwrap();
    let Some(ViewEvent::Edit {
        participant_id,
        panel,
        path,
        value,
    }) = event
    else {
        panic!("expected an edit");
    };
    assert_eq!(panel, PANEL);
    assert_eq!((path.as_str(), value), ("/form/name", json!("Ada")));
    assert_eq!(participant_id, "viewer-edit");

    // Another viewer's typing is its own: the Provider is told whose it is.
    let other = UiRuntimeClient::connect(
        &entry.endpoint.logical_url_secret().unwrap(),
        "viewer-other",
        default_viewer(),
    )
    .unwrap();
    started(&mut other.subscribe_events()).await;
    other
        .send_message(json_value(&edit("Lin", 1)).unwrap())
        .await
        .unwrap();
    let event = tokio::time::timeout(Duration::from_secs(10), session.recv())
        .await
        .unwrap()
        .unwrap();
    let Some(ViewEvent::Edit {
        participant_id,
        value,
        ..
    }) = event
    else {
        panic!("expected the other viewer's edit");
    };
    assert_eq!(participant_id, "viewer-other");
    assert_eq!(value, "Lin");

    let provider = tokio::spawn(async move {
        let Some(ViewEvent::Action(action)) = session.recv().await.unwrap() else {
            panic!("expected an action");
        };
        assert_eq!(action.payload()["name"], "save");
        assert_eq!(action.payload()["context"], json!({}));
        // The viewer's own typing, and not the other viewer's.
        assert_eq!(action.data_model()["form"]["name"], "Ada");
        action.accept().await.unwrap();
        session
    });
    client
        .request_value(&action_message("save", json!({})))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    drop(provider.await.unwrap());
}

#[tokio::test]
async fn a_provider_cannot_send_what_only_the_session_says() {
    let (session, _) = start().await;
    for message in [
        json!({"edits_refused":{"refused":[]}}),
        json!({"edit":{"path":"/x","value":1,"revision":0,"number":1}}),
    ] {
        assert!(session.send(PANEL, &[message]).is_err());
    }
}

#[cfg(all(feature = "web", feature = "template", feature = "cli"))]
#[tokio::test]
async fn a_provider_frontend_overlays_the_shell_styles_icon_and_message_projection() {
    let workspace = tempfile::tempdir().unwrap();
    let registry = registry();
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg"><circle r="4"/></svg>"#;
    let shell = r#"<!doctype html><html><head><title>{{ afui.document.title }}</title></head>
        <body><main id="app" data-provider="{{ afui.document.provider_slug }}"
          data-kind="{{ afui.document.ui_kind_slug }}"></main><!-- afui:trusted-runtime --></body></html>"#;
    let css = ":root { --afui-space-page-max-width: 44rem; }";
    let entry = "templates/surface.json.j2";
    test_support::InstalledFrontend::new(
        workspace.path(),
        "inspector",
        "console",
        agent_first_ui::UiVersion::new(2, 0),
    )
    .with_frontend_id("custom")
    .with_file("templates/page.html.j2", shell)
    .with_file("style.css", css)
    .with_file("assets/app-icon.svg", svg)
    .with_file("renderer.js", "/* renderer override marker */")
    .with_file("assets/renderer.js", "/* renderer override marker */")
    .with_file(
        entry,
        r#"[{"update_components":{"components":[{"id":"root","component":"Text","text":{{ afui.document.note }}}]}}]"#,
    )
    .install()
    .unwrap()
    .trust_in(registry.join("config"))
    .unwrap();

    let console = || session_of("inspector", "console").with_subject("Inspect the record");
    let options = || ViewOptions {
        ui_api_version: agent_first_ui::UiVersion::new(2, 0),
        workspace_root: Some(workspace.path().to_owned()),
        labels: [("confirm_cancel".to_owned(), "Dismiss".to_owned())].into(),
        ..ViewOptions::default()
    };
    let (session, url) = start_in(console(), SessionLimits::default(), options()).await;
    assert_eq!(session.frontend_id(), Some("custom"));
    let http = reqwest::Client::new();
    let fetch = |path: &str| {
        let request = http.get(format!("{url}{path}"));
        async move {
            request
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .text()
                .await
                .unwrap()
        }
    };
    let html = fetch("").await;
    assert!(html.contains("<title>Inspect the record</title>"));
    assert!(html.contains(r#"data-provider="inspector""#));
    assert!(html.contains(r#"data-kind="console""#));
    assert_eq!(fetch("style.css").await, css);
    assert_eq!(fetch(agent_first_ui::APP_ICON_PATH).await, svg);
    // The page carries the web renderer's own words; the Provider's reach every renderer alike, in the
    // session's View metadata.
    let renderer = fetch("renderer.js").await;
    assert!(renderer.contains(r#""confirm_cancel":"Cancel""#));
    assert!(!renderer.contains("Dismiss"));
    assert!(!renderer.contains("renderer override marker"));
    let override_response = http
        .get(format!("{url}assets/renderer.js"))
        .send()
        .await
        .unwrap();
    assert_eq!(override_response.status(), reqwest::StatusCode::FORBIDDEN);

    let note = "A literal \"title\" with {braces} and a newline\n";
    session
        .send_rendered(PANEL, entry, "not JSON", &json!({"note": note}))
        .unwrap();
    let client = UiRuntimeClient::connect(&url, "viewer-projection", default_viewer()).unwrap();
    let mut events = client.subscribe_events();
    let text = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let ClientEvent::Message(payload) = events.recv().await.unwrap() {
                let value: Value = serde_json::from_slice(&payload.data).unwrap();
                if let Some(text) =
                    value["replace"]["messages"][0]["update_components"]["components"][0]["text"]
                        .as_str()
                {
                    return text.to_owned();
                }
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(text, note);
    let metadata = client.subscribe_metadata().borrow().clone().unwrap();
    let view = metadata.view.unwrap();
    assert_eq!(
        view.labels,
        [("confirm_cancel".to_owned(), "Dismiss".to_owned())].into()
    );
    assert_eq!(
        metadata.declaration.unwrap().requires.version,
        agent_first_ui::view::catalog_version()
    );
    assert!(
        session
            .send_rendered(PANEL, "templates/invalid.json.j2", "[{}]", &json!({}))
            .is_err()
    );
    drop(session);

    let mut mismatch = options();
    mismatch.ui_api_version = agent_first_ui::UiVersion::new(1, 0);
    let plan = UiDeliveryPlan::resolve(Some(UiDeliveryMode::Hosted)).unwrap();
    let error = begin(console(), SessionLimits::default(), mismatch, plan)
        .await
        .err()
        .unwrap();
    assert!(matches!(
        error,
        agent_first_ui::Error::FrontendIncompatible { .. }
    ));
    assert_eq!(
        error.kind(),
        agent_first_ui::UiErrorKind::FrontendIncompatible
    );

    let mut safe = options();
    safe.safe_mode = true;
    safe.app_icon_svg = Some(
        r#"<svg xmlns="http://www.w3.org/2000/svg"><rect width="4" height="4"/></svg>"#.into(),
    );
    let (session, url) = start_in(console(), SessionLimits::default(), safe).await;
    assert_eq!(session.frontend_id(), None);
    let html = http.get(&url).send().await.unwrap().text().await.unwrap();
    assert!(html.contains("<title>Inspect the record</title>"));
    assert!(!html.contains("data-provider"));
    assert!(html.contains(agent_first_ui::BASE_STYLE_PATH));
    assert!(html.contains(agent_first_ui::APP_ICON_PATH));
    let icon = http
        .get(format!("{url}{}", agent_first_ui::APP_ICON_PATH))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(icon.contains("<rect"));
}

#[tokio::test]
async fn an_oversized_projection_or_update_does_not_leave_an_unreplayable_surface() {
    use agent_first_ui::view::ViewProjection;
    let oversized = "x".repeat(SessionLimits::default().max_frame_bytes);
    let mut options = ViewOptions::default();
    options.initial_projections.push(ViewProjection {
        panel: PANEL.into(),
        entry: "templates/surface.json.j2".into(),
        fallback: "{{ afui.document }}".into(),
        document: json!(surface(&oversized)),
    });
    registry();
    let plan = UiDeliveryPlan::resolve(Some(UiDeliveryMode::Hosted)).unwrap();
    let error = begin_review(options, plan).await.err().unwrap();
    assert!(matches!(
        error,
        agent_first_ui::Error::SessionRuntimeFrameTooLarge { .. }
    ));

    let options = ViewOptions {
        messages: opening(surface("The accepted snapshot")),
        ..ViewOptions::default()
    };
    let (session, url) = start_with(options).await;
    let update = json!({"update_data_model":{
        "path":"/large","value":oversized
    }});
    assert!(session.send(PANEL, &[update]).is_err());
    let client = UiRuntimeClient::connect(&url, "viewer-size", default_viewer()).unwrap();
    let first = started(&mut client.subscribe_events()).await;
    let operations = first["replace"]["messages"].as_array().unwrap();
    assert_eq!(
        operations[0]["update_components"]["components"][0]["text"],
        "The accepted snapshot"
    );
    // The refused update left no data model behind.
    assert!(
        operations
            .iter()
            .all(|operation| operation.get("update_data_model").is_none())
    );
}

/// The replacement a viewer is started with: one message, within the session's payload limit.
async fn handed_over(events: &mut broadcast::Receiver<ClientEvent>) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let ClientEvent::Message(payload) = events.recv().await.unwrap() {
                assert!(payload.data.len() <= SessionLimits::default().max_frame_bytes);
                let frame: Value = serde_json::from_slice(&payload.data).unwrap();
                if frame.get("replace").is_some() {
                    return frame;
                }
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn a_view_is_handed_over_as_one_replacement() {
    let (session, url) = start().await;
    session.send(PANEL, &surface("small")).unwrap();
    let client = UiRuntimeClient::connect(&url, "viewer-small", default_viewer()).unwrap();
    let frame = handed_over(&mut client.subscribe_events()).await;
    assert!(frame["replace"].get("part").is_none());
    assert_eq!(
        frame["replace"]["messages"][0]["update_components"]["components"][0]["text"],
        "small"
    );
}

#[tokio::test]
async fn a_send_that_leaves_a_view_over_the_payload_limit_is_refused_and_changes_nothing() {
    let (session, url) = start().await;
    session.send(PANEL, &surface("before")).unwrap();
    // Every message is within the payload limit on its own, but the view they leave is not
    // within it as one replacement, so no viewer that starts over could be handed it.
    let value = "x".repeat(SessionLimits::default().max_frame_bytes / 6);
    let messages: Vec<Value> = (0..8)
        .map(|i| json!({"update_data_model":{"path":format!("/data/key{i}"),"value":value}}))
        .collect();
    let error = session.send(PANEL, &messages).unwrap_err();
    assert_eq!(
        error.kind(),
        agent_first_ui::UiErrorKind::RuntimeFrameTooLarge
    );
    let client = UiRuntimeClient::connect(&url, "viewer-large", default_viewer()).unwrap();
    let frame = handed_over(&mut client.subscribe_events()).await;
    assert!(!frame.to_string().contains(&value));
}

#[tokio::test]
async fn nulls_and_removals_reach_a_viewer_that_joins_later_as_they_were_sent() {
    use agent_first_ui::view::{ViewState, apply_messages_v1};
    let (session, url) = start().await;
    let mut messages = vec![json!({"update_components":{"components":[
        {"id":"root","component":"Section","title":"Rows","children":["first","second"]},
        {"id":"first","component":"Text","text":"A"},
        {"id":"second","component":"Text","text":"B"}
    ]}})];
    messages.push(json!({"update_data_model":{"value":{
        "choice":null,"rows":[{"id":"A"},null,{"id":"C"},{"id":"D"}]
    }}}));
    // A stream drops rows and a component without a replacement, each removal named.
    messages.push(json!({"update_data_model":{"remove":["/rows/0","/rows/2"]}}));
    messages.push(
        json!({"update_components":{"remove":["second"],"components":[
            {"id":"root","component":"Section","title":"Rows","children":["first"]}
        ]}}),
    );
    session.send(PANEL, &messages).unwrap();
    // Removing a component another still mounts leaves a dangling reference, and is refused.
    let dangling = session
        .send(PANEL, &[json!({"update_components":{"remove":["first"]}})])
        .unwrap_err();
    assert!(
        dangling
            .to_string()
            .contains("dangling_component_reference"),
        "{dangling}"
    );
    let client = UiRuntimeClient::connect(&url, "viewer-nulls", default_viewer()).unwrap();
    let frame = handed_over(&mut client.subscribe_events()).await;
    let rebuilt = apply_messages_v1(&ViewState::default(), &[frame]).unwrap();
    assert_eq!(
        rebuilt.data_model,
        json!({"choice":null,"rows":[null,{"id":"D"}]})
    );
    assert_eq!(
        rebuilt,
        apply_messages_v1(&ViewState::default(), &messages).unwrap()
    );
    assert_eq!(rebuilt.components.len(), 2);
}

#[tokio::test]
async fn a_view_handed_over_keeps_its_nulls() {
    use agent_first_ui::view::{ViewState, apply_messages_v1};
    let (session, url) = start().await;
    let mut messages = surface("Nulls");
    messages.push(json!({"update_data_model":{"value":{"nothing":null,"list":[null,null,null]}}}));
    messages.push(json!({"update_data_model":{"path":"/list/1","value":"middle"}}));
    session.send(PANEL, &messages).unwrap();
    let client = UiRuntimeClient::connect(&url, "viewer-null-parts", default_viewer()).unwrap();
    let frame = handed_over(&mut client.subscribe_events()).await;
    let rebuilt = apply_messages_v1(&ViewState::default(), &[frame]).unwrap();
    assert_eq!(rebuilt.data_model["nothing"], Value::Null);
    assert!(rebuilt.data_model.get("nothing").is_some());
    assert_eq!(rebuilt.data_model["list"], json!([null, "middle", null]));
}

#[tokio::test]
async fn a_message_over_the_payload_limit_is_refused_by_its_own_code() {
    let options = ViewOptions {
        messages: opening(surface("Root")),
        ..ViewOptions::default()
    };
    let (session, _) = start_with(options).await;
    let error = session
        .send(
            PANEL,
            &[json!({"update_data_model":{
                "path":"/leaf","value":"x".repeat(SessionLimits::default().max_frame_bytes)
            }})],
        )
        .unwrap_err();
    assert_eq!(
        error.kind(),
        agent_first_ui::UiErrorKind::RuntimeFrameTooLarge
    );
}

#[tokio::test]
async fn a_replacement_the_provider_sends_swaps_the_view_for_every_viewer() {
    let (session, url) = start().await;
    session.send(PANEL, &surface("before")).unwrap();
    let client = UiRuntimeClient::connect(&url, "viewer-swap", default_viewer()).unwrap();
    let mut events = client.subscribe_events();
    started(&mut events).await;

    let other = json!({"update_components":{"components":[
        {"id":"root","component":"Text","text":"after"}
    ]}});
    let replacement = json!({"replace":{"messages":[
        other,
        {"update_data_model":{"value":{"n":1}}}
    ]}});
    session
        .send(PANEL, std::slice::from_ref(&replacement))
        .unwrap();
    // The viewer is told which write of the Provider's the replacement is, and how many of its own
    // edits it already holds.
    let mut expected = replacement.clone();
    expected["replace"]["revision"] = json!(1);
    expected["replace"]["edits"] = json!(0);
    assert_eq!(next_message(&mut events).await, expected);
    // A viewer that starts over afterwards is handed the new view, and only it.
    let late = UiRuntimeClient::connect(&url, "viewer-after", default_viewer()).unwrap();
    let first = started(&mut late.subscribe_events()).await;
    let messages = first["replace"]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["update_data_model"]["value"]["n"], 1);
    assert_eq!(
        messages[1]["update_components"]["components"][0]["text"],
        "after"
    );
}

#[tokio::test]
async fn an_update_over_one_message_reaches_a_viewer_whole() {
    let options = ViewOptions {
        messages: opening(surface("Root")),
        ..ViewOptions::default()
    };
    let (session, url) = start_with(options).await;
    let client = UiRuntimeClient::connect(&url, "viewer-live", default_viewer()).unwrap();
    let mut events = client.subscribe_events();
    started(&mut events).await;
    // Larger than one WebSocket message: the session's link sends it in pieces, and the client
    // puts them back together before anything above it sees the message.
    let value = "x".repeat(SessionLimits::default().max_message_bytes * 5 / 2);
    session
        .send(
            PANEL,
            &[json!({"update_data_model":{
                "path":"/value","value":value
            }})],
        )
        .unwrap();
    let live = next_message(&mut events).await;
    assert_eq!(live["update_data_model"]["value"], value);
    // A viewer that starts afterwards is handed a replacement over one message as well.
    let late = UiRuntimeClient::connect(&url, "viewer-late", default_viewer()).unwrap();
    let message = started(&mut late.subscribe_events()).await["replace"]["messages"][0].clone();
    assert_eq!(message["update_data_model"]["value"]["value"], value);
}

#[tokio::test]
async fn invalid_view_batches_are_refused_before_delivery() {
    let (session, _) = start().await;
    let cases = [
        (
            "dangling_component_reference",
            vec![json!({"update_view":{"content":["orphan"]}})],
        ),
        (
            "dangling_component_reference",
            vec![json!({"update_components":{
                "components":[{"id":"root","component":"Section","title":"Details","children":["missing"]}]
            }})],
        ),
        (
            "cyclic_component_reference",
            vec![json!({"update_components":{
                "components":[
                    {"id":"root","component":"Section","title":"Details","children":["child"]},
                    {"id":"child","component":"Section","title":"Details","children":["root"]}
                ]
            }})],
        ),
    ];
    for (code, messages) in cases {
        let error = session.send(PANEL, &messages).unwrap_err();
        assert!(
            matches!(error, agent_first_ui::Error::ViewInvalid { code: actual, .. } if actual == code)
        );
        let options = ViewOptions {
            messages: opening(messages),
            ..ViewOptions::default()
        };
        let plan = UiDeliveryPlan::resolve(Some(UiDeliveryMode::Hosted)).unwrap();
        let error = begin_review(options, plan).await.err().unwrap();
        assert!(
            matches!(error, agent_first_ui::Error::ViewInvalid { code: actual, .. } if actual == code)
        );
    }
    // Each message of a send is applied on its own, so a view made in two messages is refused at
    // the first: no renderer could draw it between them. What starts a session is one stream whose
    // end is what is shown, so the same two messages are fine there.
    let in_two = vec![
        json!({"update_components":{"components":[
            {"id":"root","component":"Section","title":"Content","children":["late"]}
        ]}}),
        json!({"update_components":{"components":[
            {"id":"late","component":"Text","text":"late"}
        ]}}),
    ];
    let error = session.send(PANEL, &in_two).unwrap_err();
    assert_eq!(view_refusal(&error), "dangling_component_reference");
    let options = ViewOptions {
        messages: opening(in_two),
        ..ViewOptions::default()
    };
    start_with(options).await;
    session.send(PANEL, &surface("Valid")).unwrap();
}

async fn next_action(session: &ViewSession<Value>) -> agent_first_ui::view::ViewAction {
    match tokio::time::timeout(Duration::from_secs(10), session.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
    {
        ViewEvent::Action(action) => action,
        _ => panic!("expected an action"),
    }
}

#[tokio::test]
async fn action_replies_and_cancellation_are_directed() {
    use agent_first_ui::view::{ViewActionProgress, ViewActionReply};
    let (session, url) = start().await;
    let a = UiRuntimeClient::connect(&url, "viewer-a", default_viewer()).unwrap();
    let b = UiRuntimeClient::connect(&url, "viewer-b", default_viewer()).unwrap();
    let mut events_a = a.subscribe_events();
    let mut events_b = b.subscribe_events();
    started(&mut events_a).await;
    started(&mut events_b).await;
    let message = action_message("review", json!({}));
    let mut request_a = a.request_value(&message).await.unwrap();
    let action_a = next_action(&session).await;
    let mut request_b = b.request_value(&message).await.unwrap();
    let action_b = next_action(&session).await;
    let progress = ViewActionProgress {
        code: Some("working".into()),
        ..Default::default()
    };
    action_a.progress(&progress).unwrap();
    assert_eq!(
        request_a
            .progress_json::<ViewActionProgress>()
            .await
            .unwrap()
            .unwrap(),
        progress
    );
    let reply = ViewActionReply {
        message: Some("Ready".into()),
        ..Default::default()
    };
    action_a.accept_with(&reply).unwrap();
    action_b
        .reject(agent_first_ui::UiFailure::new("refused", "Try again"))
        .await
        .unwrap();
    assert!(request_b.progress().await.is_none());
    assert_eq!(request_b.result().await.unwrap_err().code(), "refused");
    assert_eq!(request_a.json::<ViewActionReply>().await.unwrap(), reply);

    let request = a.request_value(&message).await.unwrap();
    let mut action = next_action(&session).await;
    request.cancel();
    tokio::time::timeout(Duration::from_secs(10), action.cancelled())
        .await
        .unwrap();
    assert!(action.is_cancelled());
}

/// An action is the session runtime's request and nothing else: these four follow one through
/// its life, and none of them needs a message of the view protocol.
#[tokio::test]
async fn an_action_opens_as_a_request_and_the_provider_hears_what_it_names() {
    let (session, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "viewer-open", default_viewer()).unwrap();
    started(&mut client.subscribe_events()).await;
    let request = client
        .request_value(&action_message("review", json!({"row": 3})))
        .await
        .unwrap();
    let action = next_action(&session).await;
    assert_eq!(action.participant_id(), "viewer-open");
    assert_eq!(action.panel(), PANEL);
    assert_eq!(action.payload()["name"], "review");
    assert_eq!(action.payload()["context"], json!({"row": 3}));
    assert!(!action.is_cancelled());
    action.accept().await.unwrap();
    request.result().await.unwrap();
}

#[tokio::test]
async fn an_action_the_provider_accepts_completes_with_its_reply() {
    use agent_first_ui::view::ViewActionReply;
    let (session, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "viewer-done", default_viewer()).unwrap();
    started(&mut client.subscribe_events()).await;
    let request = client
        .request_value(&action_message("review", json!({})))
        .await
        .unwrap();
    let reply = ViewActionReply {
        code: Some("saved".into()),
        message: Some("Saved".into()),
        ..Default::default()
    };
    next_action(&session).await.accept_with(&reply).unwrap();
    assert_eq!(request.json::<ViewActionReply>().await.unwrap(), reply);
}

#[tokio::test]
async fn an_action_the_provider_rejects_fails_and_the_same_action_can_be_tried_again() {
    let (session, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "viewer-retry", default_viewer()).unwrap();
    started(&mut client.subscribe_events()).await;
    let message = action_message("review", json!({}));
    // A failure the Provider says may be tried again keeps that.
    let first = client.request_value(&message).await.unwrap();
    next_action(&session)
        .await
        .reject(agent_first_ui::UiFailure::new("busy", "Try again").with_retryable(true))
        .await
        .unwrap();
    let failure = first.result().await.unwrap_err();
    assert_eq!(failure.code(), "busy");
    assert!(failure.is_retryable());
    // The person tries again: a new action reaches the Provider as if it were the first.
    let second = client.request_value(&message).await.unwrap();
    next_action(&session)
        .await
        .reject(agent_first_ui::UiFailure::new("refused", "No"))
        .await
        .unwrap();
    let failure = second.result().await.unwrap_err();
    assert_eq!(failure.code(), "refused");
    assert!(!failure.is_retryable());
    let third = client.request_value(&message).await.unwrap();
    next_action(&session).await.accept().await.unwrap();
    third.result().await.unwrap();
}

#[tokio::test]
async fn an_action_the_viewer_cancels_is_cancelled_for_the_provider() {
    let (session, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "viewer-cancel", default_viewer()).unwrap();
    started(&mut client.subscribe_events()).await;
    let request = client
        .request_value(&action_message("review", json!({})))
        .await
        .unwrap();
    let mut action = next_action(&session).await;
    assert!(!action.is_cancelled());
    request.cancel();
    tokio::time::timeout(Duration::from_secs(10), action.cancelled())
        .await
        .unwrap();
    assert!(action.is_cancelled());
    // The viewer has already been told: the request ended as cancelled on its side.
    assert_eq!(
        request.result().await.unwrap_err().code(),
        "ui_request_cancelled"
    );
}

#[tokio::test]
async fn one_action_wins_terminal_arbitration() {
    let (session, url) = start().await;
    let a = UiRuntimeClient::connect(&url, "viewer-a", default_viewer()).unwrap();
    let b = UiRuntimeClient::connect(&url, "viewer-b", default_viewer()).unwrap();
    let mut events_a = a.subscribe_events();
    let mut events_b = b.subscribe_events();
    started(&mut events_a).await;
    started(&mut events_b).await;
    let message = action_message("review", json!({}));
    let request_a = a.request_value(&message).await.unwrap();
    let action_a = next_action(&session).await;
    let request_b = b.request_value(&message).await.unwrap();
    let action_b = next_action(&session).await;
    let (winner, loser) = tokio::join!(
        session.decide(action_a, json!("first")),
        session.decide(action_b, json!("second"))
    );
    assert!(winner.unwrap());
    assert!(!loser.unwrap());
    assert_eq!(request_a.json::<Value>().await.unwrap(), json!({}));
    assert_eq!(
        request_b.result().await.unwrap_err().code(),
        "ui_session_already_settled"
    );
    assert!(
        matches!(session.wait().await.unwrap(), agent_first_ui::Outcome::Completed(value) if value == "first")
    );
}

#[tokio::test]
async fn visibility_is_unknown_during_disconnect_grace() {
    use agent_first_ui::UiParticipantVisibility::{Hidden, Unknown, Visible};
    let (_session, runtime, url) = start_review_with_runtime().await;
    let mut viewers = runtime.subscribe_participants();
    let id = "viewer-visibility";
    let client = UiRuntimeClient::connect(&url, id, default_viewer()).unwrap();
    let timeout = Duration::from_secs(10);
    started(&mut client.subscribe_events()).await;
    assert_eq!(viewers.borrow()[id].visibility, Unknown);
    client.set_visibility(Visible).unwrap();
    tokio::time::timeout(
        timeout,
        viewers.wait_for(|all| all[id].is_actively_visible()),
    )
    .await
    .unwrap()
    .unwrap();
    client.set_visibility(Hidden).unwrap();
    tokio::time::timeout(
        timeout,
        viewers.wait_for(|all| all[id].visibility == Hidden),
    )
    .await
    .unwrap()
    .unwrap();
    client.close();
    let roster = tokio::time::timeout(timeout, viewers.wait_for(|all| !all[id].connected))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(roster[id].visibility, Unknown);
    assert!(!roster[id].is_actively_visible());
}

#[tokio::test]
async fn an_view_session_registers_under_its_context_and_reads_and_requests_focus() {
    let registry = registry();
    let declaration = ViewRenderer::declaration(
        "inventory",
        vec![
            UiPanelDeclaration {
                id: "inventory".into(),
                title: "Inventory".into(),
                reads_focus: vec!["inspector:item".into()],
                requests_focus: vec!["inspector:item".into()],
            },
            UiPanelDeclaration {
                id: "reviewer".into(),
                title: "Reviewer".into(),
                reads_focus: vec!["inspector:item".into()],
                requests_focus: Vec::new(),
            },
        ],
    );
    let session = UiSession::<Value>::new("inspector", "console")
        .unwrap()
        .with_context("project:alpha")
        .unwrap()
        .with_declaration(declaration.clone())
        .unwrap();
    let options = ViewOptions {
        messages: BTreeMap::from([("inventory".to_owned(), surface("Inventory"))]),
        ..ViewOptions::default()
    };
    let (active, runtime, url) =
        start_with_runtime(session, SessionLimits::default(), options).await;
    let entry = agent_first_ui::find_session_in(registry, &active.facts().session_id)
        .unwrap()
        .unwrap();
    assert_eq!(entry.context.as_deref(), Some("project:alpha"));
    assert_eq!(entry.declaration.as_ref(), Some(&declaration));

    // A host pushes focus; the provider reads it from the session's runtime.
    let host = UiRuntimeClient::connect(
        &url,
        "host",
        agent_first_ui::UiParticipantRole::Host(
            agent_first_ui::UiHostOffer::default().with_focus(Default::default()),
        ),
    )
    .unwrap();
    let mut host_events = host.subscribe_events();
    let mut connection = host.subscribe_connection();
    tokio::time::timeout(
        Duration::from_secs(10),
        connection.wait_for(|state| *state == ConnectionState::Live),
    )
    .await
    .unwrap()
    .unwrap();
    let mut focus = runtime.subscribe_focus();
    host.push_focus([("inspector:item".to_owned(), json!("item-42"))].into())
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(10),
        focus.wait_for(|values| values.get("inspector:item") == Some(&json!("item-42"))),
    )
    .await
    .unwrap()
    .unwrap();

    // A host can answer after a View update without receiving any View messages.
    active
        .send(
            "inventory",
            &[json!({"update_data_model":{"path":"/notice","value":"updated"}})],
        )
        .unwrap();
    // The provider asks the host to focus from the panel that declares the
    // key; the host's answer is the provider's answer.
    let mut requests = host.subscribe_host_requests();
    let asking = Arc::clone(&runtime);
    let asked = tokio::spawn(async move {
        asking
            .request_panel_focus(
                "inventory",
                &[("inspector:item".to_owned(), json!("item-7"))].into(),
            )
            .await
    });
    let request = tokio::time::timeout(
        Duration::from_secs(10),
        requests.wait_for(|requests| !requests.is_empty()),
    )
    .await
    .unwrap()
    .unwrap()[0]
        .clone();
    let agent_first_ui::wire::host_method::Method::Focus(focus) = &request.method else {
        panic!("a focus request");
    };
    assert_eq!(focus.panel, "inventory");
    assert_eq!(focus.focus_values().unwrap()["inspector:item"], "item-7");
    host.answer_host_request(
        &request.request_id,
        Ok(agent_first_ui::wire::HostResult::focus(true)),
    )
    .unwrap();
    assert!(asked.await.unwrap().unwrap());

    assert!(
        tokio::time::timeout(Duration::from_millis(150), async {
            loop {
                if let ClientEvent::Message(_) = host_events.recv().await.unwrap() {
                    return;
                }
            }
        })
        .await
        .is_err(),
        "hosts receive no View messages"
    );

    // A panel that does not declare the key may not ask for it.
    let refused = runtime
        .request_panel_focus(
            "reviewer",
            &[("inspector:item".to_owned(), json!("item-8"))].into(),
        )
        .await
        .unwrap_err();
    assert_eq!(refused.code(), "ui_focus_invalid");
}

/// A session with two panels, each with a view of its own.
async fn start_two_panels() -> (ViewSession<Value>, String) {
    let (session, _runtime, url) = start_two_panels_with_runtime().await;
    (session, url)
}

async fn start_two_panels_with_runtime() -> (ViewSession<Value>, Arc<UiSessionRuntime>, String) {
    let declaration = ViewRenderer::declaration(
        "inventory",
        ["inventory", "reviewer"]
            .map(|id| UiPanelDeclaration {
                id: id.into(),
                title: id.into(),
                reads_focus: Vec::new(),
                requests_focus: Vec::new(),
            })
            .to_vec(),
    );
    let session = UiSession::<Value>::new("inspector", "console")
        .unwrap()
        .with_declaration(declaration)
        .unwrap();
    let options = ViewOptions {
        messages: BTreeMap::from([
            (
                "inventory".to_owned(),
                vec![
                    json!({"update_data_model":{"value":{"note":"stock"}}}),
                    json!({"update_components":{"components":[
                        {"id":"root","component":"Text","text":{"@path":"/note"}}]}}),
                ],
            ),
            (
                "reviewer".to_owned(),
                vec![
                    json!({"update_data_model":{"value":{"note":"review"}}}),
                    json!({"update_components":{"components":[
                        {"id":"root","component":"Section","title":"Content","children":["line"]},
                        {"id":"line","component":"Text","text":{"@path":"/note"}}]}}),
                ],
            ),
        ]),
        ..ViewOptions::default()
    };
    start_with_runtime(session, SessionLimits::default(), options).await
}

fn mount(url: &str, viewer: &str, panel: Option<&str>) -> UiRuntimeClient {
    let implements = Some(agent_first_ui::UiContract::new(
        agent_first_ui::view::catalog_version(),
    ));
    UiRuntimeClient::connect(url, viewer, viewing(panel, implements)).unwrap()
}

fn default_viewer() -> agent_first_ui::UiParticipantRole {
    viewing(
        None,
        Some(agent_first_ui::UiContract::new(
            agent_first_ui::view::catalog_version(),
        )),
    )
}

/// A viewer of `panel`, or of the declaration's default panel.
fn viewing(
    panel: Option<&str>,
    implements: Option<agent_first_ui::UiContract>,
) -> agent_first_ui::UiParticipantRole {
    agent_first_ui::UiParticipantRole::Viewer {
        panel: panel.map(str::to_owned),
        locale: None,
        implements,
    }
}

#[tokio::test]
async fn each_panel_has_its_own_component_tree_and_data_model() {
    let (session, url) = start_two_panels().await;
    let inventory = mount(&url, "viewer-inventory", None);
    let reviewer = mount(&url, "viewer-reviewer", Some("reviewer"));
    let mut inventory_events = inventory.subscribe_events();
    let mut reviewer_events = reviewer.subscribe_events();
    let first = started(&mut inventory_events).await;
    let operations = started_operations(&first);
    assert_eq!(operations[0]["update_data_model"]["value"]["note"], "stock");
    assert_eq!(
        operations[1]["update_components"]["components"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let first = started(&mut reviewer_events).await;
    let operations = started_operations(&first);
    assert_eq!(
        operations[0]["update_data_model"]["value"]["note"],
        "review"
    );
    assert_eq!(
        operations[1]["update_components"]["components"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // The same path in the two models and the same component id in the two trees do not collide.
    session
        .send(
            "inventory",
            &[json!({"update_data_model":{"path":"/note","value":"counted"}})],
        )
        .unwrap();
    session
        .send(
            "reviewer",
            &[json!({"update_components":{"components":[
                {"id":"line","component":"Text","text":"changed"}]}})],
        )
        .unwrap();
    // A replacement of one panel's view leaves the other's alone.
    session
        .send("reviewer", &[json!({"replace":{"messages":[]}})])
        .unwrap();

    // Each viewer hears only its own panel, in order.
    let heard = next_message(&mut inventory_events).await;
    assert_eq!(heard["update_data_model"]["value"], "counted");
    assert_eq!(
        next_message(&mut reviewer_events).await["update_components"]["components"][0]["text"],
        "changed"
    );
    assert_eq!(
        next_message(&mut reviewer_events).await["replace"]["messages"],
        json!([])
    );
    assert!(
        tokio::time::timeout(
            Duration::from_millis(300),
            next_message(&mut inventory_events)
        )
        .await
        .is_err(),
        "the inventory viewer heard nothing of the reviewer panel"
    );

    // A viewer arriving later is started from the view of its panel as it stands.
    let late = mount(&url, "viewer-late-inventory", Some("inventory"));
    let first = started(&mut late.subscribe_events()).await;
    assert_eq!(
        started_operations(&first)[0]["update_data_model"]["value"]["note"],
        "counted"
    );
    let late = mount(&url, "viewer-late-reviewer", Some("reviewer"));
    let first = started(&mut late.subscribe_events()).await;
    assert_eq!(started_operations(&first), &Vec::<Value>::new());
}

#[tokio::test]
async fn a_viewer_that_names_no_panel_mounts_the_default_panel() {
    let (session, url) = start_two_panels().await;
    assert_eq!(session.default_panel(), "inventory");
    let viewer = mount(&url, "viewer-default", None);
    let mut events = viewer.subscribe_events();
    let first = started(&mut events).await;
    assert_eq!(
        started_operations(&first)[0]["update_data_model"]["value"]["note"],
        "stock"
    );
    session
        .send(
            "reviewer",
            &[json!({"update_data_model":{"path":"/note","value":"x"}})],
        )
        .unwrap();
    session
        .send(
            "inventory",
            &[json!({"update_data_model":{"path":"/note","value":"y"}})],
        )
        .unwrap();
    assert_eq!(
        next_message(&mut events).await["update_data_model"]["value"],
        "y"
    );
}

/// What a connection that was turned away ended with: the code and the structured detail the
/// session sent. Waits for the end, which is final.
async fn refusal_of(client: &UiRuntimeClient) -> (String, Value) {
    let mut connection = client.subscribe_connection();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let state = connection.borrow_and_update().clone();
            if let ConnectionState::Closed(error) = state {
                return (
                    error.code().to_owned(),
                    error.details().cloned().unwrap_or(Value::Null),
                );
            }
            connection.changed().await.unwrap();
        }
    })
    .await
    .expect("the refusal arrives")
}

/// The next refused connection the Provider hears of.
async fn next_refusal(session: &ViewSession<Value>) -> agent_first_ui::UiParticipantRefusal {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(ViewEvent::ParticipantRefused(refusal)) = session.recv().await.unwrap() {
                return refusal;
            }
        }
    })
    .await
    .expect("the Provider hears of the refusal")
}

fn listed(runtime: &UiSessionRuntime, viewer: &str) -> bool {
    runtime
        .subscribe_participants()
        .borrow()
        .contains_key(viewer)
}

#[derive(Deserialize)]
struct RefusalFixture {
    cases: Vec<RefusalCase>,
    host_only: HostCase,
}

#[derive(Deserialize)]
struct HostCase {
    participant_id: String,
    view_message_count: usize,
}

#[derive(Deserialize)]
struct RefusalCase {
    viewer: String,
    #[serde(default)]
    panel: Option<String>,
    #[serde(default)]
    content: Value,
    #[serde(default)]
    implements: Value,
    code: String,
    details: Value,
}

#[tokio::test]
async fn a_connection_the_session_cannot_be_drawn_by_is_refused_before_it_is_listed() {
    let (session, runtime, url) = start_two_panels_with_runtime().await;
    let fixture: RefusalFixture = serde_json::from_str(include_str!(
        "../spec/afui-view-v1/conformance/protocol/admission.json"
    ))
    .unwrap();
    assert!(!fixture.cases.is_empty());
    for RefusalCase {
        viewer,
        panel,
        content: hello,
        implements,
        code,
        details,
    } in fixture.cases
    {
        let client = UiRuntimeClient::connect_with_options(
            &url,
            &viewer,
            viewing(
                panel.as_deref(),
                agent_first_ui::UiContract::from_declared(&implements),
            ),
            agent_first_ui::runtime_client::UiRuntimeConnectOptions {
                hello: agent_first_ui::runtime_client::ClientHello {
                    content: Some(json_value(&hello).unwrap()),
                    ..Default::default()
                },
            },
        )
        .unwrap();
        let (reason, detail) = refusal_of(&client).await;
        assert_eq!(reason, code, "{hello}");
        assert_eq!(detail, details, "{hello}");
        // The Provider is told once, with the same code and detail.
        let heard = next_refusal(&session).await;
        assert_eq!(heard.participant_id, viewer);
        assert_eq!(heard.error.code(), code);
        assert_eq!(heard.error.details(), Some(&detail));
        // It never joined: not listed, and no grace period to wait out.
        assert!(!listed(&runtime, &viewer), "{hello}");
    }
    // Nobody tries again: a refusal ends the connection for good, so the Provider hears
    // nothing more however long it waits, and nobody stayed in the list.
    assert!(
        tokio::time::timeout(Duration::from_millis(600), session.recv())
            .await
            .is_err()
    );
    assert!(runtime.subscribe_participants().borrow().is_empty());
}

#[tokio::test]
async fn a_renderer_of_a_higher_minor_version_draws_the_session() {
    let (_session, runtime, url) = start_two_panels_with_runtime().await;
    let client = UiRuntimeClient::connect(
        &url,
        "viewer-newer-minor",
        viewing(
            Some("reviewer"),
            Some(agent_first_ui::UiContract::new(
                agent_first_ui::UiVersion::new(1, 7),
            )),
        ),
    )
    .unwrap();
    let first = started(&mut client.subscribe_events()).await;
    assert_eq!(
        started_operations(&first)[0]["update_data_model"]["value"]["note"],
        "review"
    );
    assert!(listed(&runtime, "viewer-newer-minor"));
}

#[tokio::test]
async fn a_host_does_not_declare_a_renderer_and_a_viewer_may_choose_the_default_panel() {
    let (session, runtime, url) = start_two_panels_with_runtime().await;
    let fixture: RefusalFixture = serde_json::from_str(include_str!(
        "../spec/afui-view-v1/conformance/protocol/admission.json"
    ))
    .unwrap();
    let host_id = fixture.host_only.participant_id.as_str();
    // The host offers focus. The viewer implements the catalog and uses the default panel.
    let host = UiRuntimeClient::connect(
        &url,
        host_id,
        agent_first_ui::UiParticipantRole::Host(
            agent_first_ui::UiHostOffer::default().with_focus(Default::default()),
        ),
    )
    .unwrap();
    let mut events = host.subscribe_events();
    let plain = UiRuntimeClient::connect(&url, "client-plain", default_viewer()).unwrap();
    for viewer in [host_id, "client-plain"] {
        let mut roster = runtime.subscribe_participants();
        tokio::time::timeout(Duration::from_secs(10), async {
            while !roster.borrow_and_update().contains_key(viewer) {
                roster.changed().await.unwrap();
            }
        })
        .await
        .expect("the connection is listed");
    }
    assert!(
        runtime.subscribe_participants().borrow()[host_id]
            .role
            .is_host()
    );
    // Provider updates reach the drawing viewer only.
    session
        .send(
            "inventory",
            &[json!({"update_data_model":{"path":"/note","value":"updated"}})],
        )
        .unwrap();
    let mut received = 0;
    let _ = tokio::time::timeout(Duration::from_millis(150), async {
        while let Ok(event) = events.recv().await {
            if matches!(event, ClientEvent::Message(_)) {
                received += 1;
            }
        }
    })
    .await;
    assert_eq!(received, fixture.host_only.view_message_count);
    // The Provider heard of no refusal.
    assert!(
        tokio::time::timeout(Duration::from_millis(300), async {
            loop {
                if let Some(ViewEvent::ParticipantRefused(_)) = session.recv().await.unwrap() {
                    return;
                }
            }
        })
        .await
        .is_err()
    );
    drop((host, plain));
}

#[tokio::test]
async fn sending_to_a_panel_the_session_does_not_declare_is_refused_by_its_own_code() {
    let (session, _url) = start_two_panels().await;
    let error = session.send("ghost", &surface("x")).unwrap_err();
    assert_eq!(view_refusal(&error), "ui_panel_undeclared");
    let options = ViewOptions {
        messages: BTreeMap::from([("ghost".to_owned(), surface("x"))]),
        ..ViewOptions::default()
    };
    let plan = UiDeliveryPlan::resolve(Some(UiDeliveryMode::Hosted)).unwrap();
    let error = begin_review(options, plan).await.err().unwrap();
    assert_eq!(view_refusal(&error), "ui_panel_undeclared");
}

#[tokio::test]
async fn an_action_names_the_panel_its_viewer_mounted() {
    let (session, url) = start_two_panels().await;
    let reviewer = mount(&url, "viewer-action", Some("reviewer"));
    started(&mut reviewer.subscribe_events()).await;
    let provider = tokio::spawn(async move {
        let action = next_action(&session).await;
        assert_eq!(action.panel(), "reviewer");
        action.accept().await.unwrap();
        session
    });
    reviewer
        .request_value(&action_message("save", json!({})))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    drop(provider.await.unwrap());
}

/// A view whose toolbar names a primary action and one more.
fn with_toolbar(mut messages: Vec<Value>) -> Vec<Value> {
    messages[0]["update_components"]["components"] = json!([
        {"id":"root","component":"Section","title":"Content","children":["body"]},
        {"id":"body","component":"Text","text":"Body"},
        {"id":"new","component":"Button","label":"New","variant":"primary","action":{"event":{"name":"new"}}},
        {"id":"more","component":"Button","label":"More","action":{"event":{"name":"more"}}}
    ]);
    messages.push(json!({"update_view":{"primary_action":"new","actions":["more"]}}));
    messages
}

#[tokio::test]
async fn the_slots_of_the_view_reach_a_viewer_that_joins_after_they_were_sent() {
    use agent_first_ui::view::{ViewState, apply_messages_v1};
    let (session, url) = start().await;
    let messages = with_toolbar(surface("unused"));
    session.send(PANEL, &messages).unwrap();
    let client = UiRuntimeClient::connect(&url, "viewer-toolbar", default_viewer()).unwrap();
    let frames = vec![handed_over(&mut client.subscribe_events()).await];
    let operations = started_operations(&frames[0]);
    assert_eq!(
        operations.last().unwrap(),
        &json!({"update_view":{"primary_action":"new","actions":["more"]}})
    );
    let rebuilt = apply_messages_v1(&ViewState::default(), &frames).unwrap();
    assert_eq!(rebuilt.primary_action.as_deref(), Some("new"));
    assert_eq!(rebuilt.actions, ["more"]);

    // A viewer already there hears the update itself, and a later one hears the state it left. A
    // slot the update does not name is left as it is; one it names in `remove` is emptied.
    let mut events = client.subscribe_events();
    session
        .send(PANEL, &[json!({"update_view":{"actions":[]}})])
        .unwrap();
    assert_eq!(
        next_message(&mut events).await,
        json!({"update_view":{"actions":[]}})
    );
    let late = UiRuntimeClient::connect(&url, "viewer-late", default_viewer()).unwrap();
    let frames = vec![handed_over(&mut late.subscribe_events()).await];
    let rebuilt = apply_messages_v1(&ViewState::default(), &frames).unwrap();
    assert_eq!(rebuilt.primary_action.as_deref(), Some("new"));
    assert!(rebuilt.actions.is_empty());
    session
        .send(
            PANEL,
            &[json!({"update_view":{"remove":["primary_action"],"actions":["more"]}})],
        )
        .unwrap();
    let later = UiRuntimeClient::connect(&url, "viewer-later", default_viewer()).unwrap();
    let frames = vec![handed_over(&mut later.subscribe_events()).await];
    let rebuilt = apply_messages_v1(&ViewState::default(), &frames).unwrap();
    assert!(rebuilt.primary_action.is_none());
    assert_eq!(rebuilt.actions, ["more"]);
}

#[tokio::test]
async fn a_write_that_breaks_a_structural_rule_is_refused_as_a_send_too() {
    let (session, _) = start().await;
    let cases = [
        (
            "component_mounted_twice",
            json!({"update_components":{"components":[
                {"id":"root","component":"Section","title":"Content","children":["go","entry"]},
                {"id":"go","component":"Button","label":"Go","action":{"event":{"name":"go"}}},
                {"id":"entry","component":"Item","title":"Entry","primary_action":"go"}
            ]}}),
            "/components/entry/primary_action",
        ),
        (
            "list_member_invalid",
            json!({"update_components":{"components":[
                {"id":"root","component":"List","children":["card"]},
                {"id":"card","component":"Section","title":"Details","children":["x"]},
                {"id":"x","component":"Text","text":"x"}
            ]}}),
            "/components/card/children/0",
        ),
    ];
    for (code, message, path) in cases {
        let error = session
            .send(
                PANEL,
                &[message, json!({"update_view":{"content":["root"]}})],
            )
            .unwrap_err();
        assert_eq!(view_refusal(&error), code);
        assert!(error.to_string().contains(path), "{error}");
    }
    // Nothing was kept of them.
    session.send(PANEL, &surface("Valid")).unwrap();
}

/// A session whose one panel may request the focus `inspector:item` and no other.
fn focus_session() -> UiSession<Value> {
    UiSession::<Value>::new("afui", "review")
        .unwrap()
        .with_subject("View")
        .with_declaration(ViewRenderer::declaration(
            PANEL,
            vec![UiPanelDeclaration {
                id: PANEL.into(),
                title: "View".into(),
                reads_focus: vec!["inspector:item".into()],
                requests_focus: vec!["inspector:item".into()],
            }],
        ))
        .unwrap()
}

fn focus_button(keys: Value) -> Vec<Value> {
    vec![json!({"update_components":{"components":[
        {"id":"root","component":"Section","title":"Content","children":["list"]},
        {"id":"list","component":"List","children":{"each":{"@path":"/items"},"component":"entry"}},
        {"id":"entry","component":"Item","title":{"@item":"/name"},"primary_action":"open"},
        {"id":"open","component":"Button","label":"Open","action":{"focus":{"values":keys}}}
    ]}})]
}

#[tokio::test]
async fn a_focus_action_may_only_ask_for_the_focus_its_panel_declares() {
    let options = ViewOptions {
        messages: opening(focus_button(json!({"inspector:item":{"@item":"/id"}}))),
        ..ViewOptions::default()
    };
    let (session, _runtime, _url) =
        start_with_runtime(focus_session(), SessionLimits::default(), options).await;
    // A key the panel declares is accepted, a template of Items included: the Button is checked
    // where it is defined, whatever number of rows instantiate it.
    session
        .send(PANEL, &focus_button(json!({"inspector:item":"a"})))
        .unwrap();
    for keys in [
        json!({"inspector:other":"a"}),
        json!({"inspector:item":"a","inspector:other":"b"}),
    ] {
        let error = session.send(PANEL, &focus_button(keys)).unwrap_err();
        assert_eq!(view_refusal(&error), "focus_key_undeclared");
        assert!(
            error
                .to_string()
                .contains("/components/open/action/focus/values/inspector:other"),
            "{error}"
        );
    }
    // The same rule holds for a view a session opens with, and for a panel that declares none.
    let options = ViewOptions {
        messages: opening(focus_button(json!({"inspector:other":"a"}))),
        ..ViewOptions::default()
    };
    let error = begin(
        focus_session(),
        SessionLimits::default(),
        options,
        UiDeliveryPlan::resolve(Some(UiDeliveryMode::Hosted)).unwrap(),
    )
    .await
    .err()
    .unwrap();
    assert_eq!(view_refusal(&error), "focus_key_undeclared");
    let (session, _) = start().await;
    let error = session
        .send(PANEL, &focus_button(json!({"inspector:item":"a"})))
        .unwrap_err();
    assert_eq!(view_refusal(&error), "focus_key_undeclared");
}

#[path = "support/provider.rs"]
mod test_support;
