//! What a person types reaches the Provider by one road: edits, in order, before the action that
//! follows them. What a renderer says of itself goes by the same road, in its place among them.
//! Driven through a live session with real connections, one viewer or several.
#![cfg(all(feature = "web", feature = "template"))]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use agent_first_ui::runtime_client::{ClientEvent, UiRuntimeClient, json_value};
use agent_first_ui::view::{ViewAction, ViewEvent, ViewOptions, ViewRenderer, ViewSession};
use agent_first_ui::{
    SessionLimits, UiDeliveryMode, UiDeliveryPlan, UiPanelDeclaration, UiRuntimeOptions, UiSession,
    UiSessionRuntime,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::broadcast;

const PANEL: &str = "surface";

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

/// A session with a form on its one panel.
async fn start() -> (ViewSession<Value>, Arc<UiSessionRuntime>, String) {
    start_with(vec![
        json!({"update_data_model":{"value":{"form":{"name":"","note":""},"other":"o"}}}),
        json!({"update_components":{"components":[
            {"id":"root","component":"Section","title":"Content","children":["name","note"]},
            {"id":"name","component":"TextInput","label":"Name","value":{"@path":"/form/name"}},
            {"id":"note","component":"TextInput","label":"Note","value":{"@path":"/form/note"}}]}}),
    ])
    .await
}

/// A session whose one panel opens with `opening`.
async fn start_with(opening: Vec<Value>) -> (ViewSession<Value>, Arc<UiSessionRuntime>, String) {
    let registry = registry();
    let session = UiSession::<Value>::new("inspector", "form")
        .unwrap()
        .with_subject("Form")
        .with_declaration(ViewRenderer::declaration(
            PANEL,
            vec![UiPanelDeclaration {
                id: PANEL.into(),
                title: "Form".into(),
                reads_focus: Vec::new(),
                requests_focus: Vec::new(),
            }],
        ))
        .unwrap();
    let (session, runtime) = session
        .with_runtime_options(UiRuntimeOptions {
            limits: SessionLimits::default(),
            ..ViewRenderer::runtime_options()
        })
        .unwrap();
    let runtime = Arc::new(runtime);
    let options = ViewOptions {
        messages: [(PANEL.to_owned(), opening)].into(),
        ..ViewOptions::default()
    };
    let renderer = ViewRenderer::new(&session, Arc::clone(&runtime), options).unwrap();
    let plan = UiDeliveryPlan::resolve(Some(UiDeliveryMode::Hosted)).unwrap();
    let delivery = plan.start(session, renderer.clone()).await.unwrap();
    let session = ViewSession::new(renderer, delivery);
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

/// The next ordered message of the viewer, as the Provider's side sent it.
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

/// The replacement a viewer is started with.
async fn started(events: &mut broadcast::Receiver<ClientEvent>) -> Value {
    let first = next_message(events).await;
    assert!(first.get("replace").is_some(), "{first}");
    first
}

/// The data model a replacement carries: its `update_data_model` operation.
fn model_of(replacement: &Value) -> Value {
    replacement["replace"]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|operation| operation.pointer("/update_data_model/value"))
        .cloned()
        .unwrap_or(json!({}))
}

/// What a page reports when a person changes a value.
async fn edit(client: &UiRuntimeClient, path: &str, value: Value, revision: u64, number: u64) {
    report(
        client,
        &json!({"edit":{"path":path,"value":value,"revision":revision,"number":number}}),
    )
    .await;
}

/// What a page reports of itself.
async fn fault(client: &UiRuntimeClient, fatal: bool, code: &str, path: &str) {
    report(
        client,
        &json!({"fault":{"fatal":fatal,"code":code,"path":path,"message":"it failed"}}),
    )
    .await;
}

/// One ordered message of the page to the Provider.
async fn report(client: &UiRuntimeClient, message: &Value) {
    // The client holds only so many unacknowledged messages; a full buffer is retryable.
    for _ in 0..200 {
        match client.send_message(json_value(message).unwrap()).await {
            Ok(()) => return,
            Err(error) if error.is_retryable() => {
                tokio::time::sleep(Duration::from_millis(20)).await
            }
            Err(error) => panic!("{error}"),
        }
    }
    panic!("the report never went out");
}

fn action_message(name: &str) -> Value {
    json!({"name":name,"source_component_id":"button","timestamp":"2026-01-01T00:00:00Z","context":{}})
}

/// What the Provider hears until the next action, and that action.
async fn hear_action(session: &ViewSession<Value>) -> (Vec<(String, String, Value)>, ViewAction) {
    let mut edits = Vec::new();
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), session.recv())
            .await
            .expect("the Provider hears something")
            .unwrap();
        match event {
            Some(ViewEvent::Edit {
                participant_id,
                path,
                value,
                ..
            }) => edits.push((participant_id, path, value)),
            Some(ViewEvent::Action(action)) => return (edits, action),
            _ => panic!("expected edits and an action"),
        }
    }
}

/// Hear `count` edits, whatever they are.
async fn hear_edits(session: &ViewSession<Value>, count: usize) -> Vec<(String, String, Value)> {
    let mut edits = Vec::new();
    while edits.len() < count {
        let event = tokio::time::timeout(Duration::from_secs(10), session.recv())
            .await
            .expect("the Provider hears an edit")
            .unwrap();
        let Some(ViewEvent::Edit {
            participant_id,
            path,
            value,
            ..
        }) = event
        else {
            panic!("expected an edit");
        };
        edits.push((participant_id, path, value));
    }
    edits
}

/// Act as the viewer does: the action goes out, the Provider answers, and what the Provider saw
/// of the data model comes back.
async fn act(session: &ViewSession<Value>, client: &UiRuntimeClient) -> Value {
    let request = client.request_value(&action_message("save")).await.unwrap();
    let (_, action) = hear_action(session).await;
    let model = action.data_model().clone();
    action.accept().await.unwrap();
    request.json::<Value>().await.unwrap();
    model
}

#[derive(Deserialize)]
struct ProtocolCase {
    name: String,
    /// What the panel opens with, when not the form every other test starts from.
    opening: Option<Vec<Value>>,
    steps: Vec<ProtocolStep>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum ProtocolStep {
    /// The viewer connects, or connects again and so starts over, and is handed a replacement:
    /// `frame` when given is exactly that replacement, `model` the data model it carries.
    Connect {
        viewer: String,
        model: Option<Value>,
        frame: Option<Value>,
    },
    /// The next messages the viewer receives are exactly these.
    Receive {
        viewer: String,
        frames: Vec<Value>,
    },
    /// The Provider sends these messages.
    Send {
        messages: Vec<Value>,
    },
    /// The viewer's page sends this ordered message as it is.
    Report {
        viewer: String,
        message: Value,
    },
    Edit {
        viewer: String,
        path: String,
        value: Value,
        revision: u64,
        number: u64,
    },
    HearEdits {
        count: usize,
        edits: Option<Vec<(String, String, Value)>>,
    },
    Write {
        path: String,
        value: Value,
    },
    Remove {
        paths: Vec<String>,
    },
    Action {
        viewer: String,
        edits: Option<Vec<(String, String, Value)>>,
        model: Value,
    },
}

fn view_viewer() -> agent_first_ui::UiParticipantRole {
    agent_first_ui::UiParticipantRole::Viewer {
        panel: None,
        locale: None,
        implements: Some(agent_first_ui::UiContract::new(
            agent_first_ui::view::catalog_version(),
        )),
    }
}

#[tokio::test]
async fn protocol_edit_cases_through_live_viewers() {
    let cases: Vec<ProtocolCase> = serde_json::from_str(include_str!(
        "../spec/afui-view-v1/conformance/protocol/edits.json"
    ))
    .unwrap();
    run_protocol_cases(cases).await;
}

/// The frames the message samples say a viewer is handed and receives are the ones a live session
/// sends: handovers, and the refusals of edits and their lifting.
#[tokio::test]
async fn protocol_message_cases_through_live_viewers() {
    let samples: Value = serde_json::from_str(include_str!(
        "../spec/afui-view-v1/conformance/protocol/messages.json"
    ))
    .unwrap();
    for group in ["handover", "edits_refused"] {
        let cases: Vec<ProtocolCase> = serde_json::from_value(samples[group].clone()).unwrap();
        run_protocol_cases(cases).await;
    }
}

async fn run_protocol_cases(cases: Vec<ProtocolCase>) {
    assert!(!cases.is_empty());
    for case in cases {
        let (session, _runtime, url) = match case.opening {
            Some(opening) => start_with(opening).await,
            None => start().await,
        };
        let mut viewers = BTreeMap::new();
        for step in case.steps {
            match step {
                ProtocolStep::Connect {
                    viewer,
                    model,
                    frame,
                } => {
                    let client = UiRuntimeClient::connect(&url, &viewer, view_viewer()).unwrap();
                    let mut events = client.subscribe_events();
                    let replacement = started(&mut events).await;
                    if let Some(expected) = model {
                        assert_eq!(model_of(&replacement), expected, "{}", case.name);
                    }
                    if let Some(expected) = frame {
                        assert_eq!(replacement, expected, "{}", case.name);
                    }
                    // The same identity again is the viewer starting over, from a new page.
                    viewers.insert(viewer, (client, events));
                }
                ProtocolStep::Receive { viewer, frames } => {
                    let events = &mut viewers.get_mut(&viewer).unwrap().1;
                    for expected in frames {
                        assert_eq!(next_message(events).await, expected, "{}", case.name);
                    }
                }
                ProtocolStep::Send { messages } => {
                    session.send(PANEL, &messages).unwrap();
                }
                ProtocolStep::Report { viewer, message } => {
                    report(&viewers[&viewer].0, &message).await;
                }
                ProtocolStep::Edit {
                    viewer,
                    path,
                    value,
                    revision,
                    number,
                } => {
                    edit(&viewers[&viewer].0, &path, value, revision, number).await;
                }
                ProtocolStep::HearEdits { count, edits } => {
                    let heard = hear_edits(&session, count).await;
                    if let Some(expected) = edits {
                        assert_eq!(heard, expected, "{}", case.name);
                    }
                }
                ProtocolStep::Remove { paths } => {
                    session
                        .send(PANEL, &[json!({"update_data_model":{"remove":paths}})])
                        .unwrap();
                }
                ProtocolStep::Write { path, value } => {
                    session
                        .send(
                            PANEL,
                            &[json!({"update_data_model":{"path":path,"value":value}})],
                        )
                        .unwrap();
                }
                ProtocolStep::Action {
                    viewer,
                    edits,
                    model,
                } => {
                    let request = viewers[&viewer]
                        .0
                        .request_value(&action_message("save"))
                        .await
                        .unwrap();
                    let (heard, action) = hear_action(&session).await;
                    assert_eq!(action.participant_id(), viewer, "{}", case.name);
                    assert_eq!(action.data_model(), &model, "{}", case.name);
                    assert_eq!(
                        session.viewer_model(&viewer).as_ref(),
                        Some(&model),
                        "{}",
                        case.name
                    );
                    if let Some(expected) = edits {
                        assert_eq!(heard, expected, "{}", case.name);
                    }
                    action.accept().await.unwrap();
                    request.json::<Value>().await.unwrap();
                }
            }
        }
    }
}

#[tokio::test]
async fn an_action_arrives_with_every_edit_the_person_made_before_it() {
    let (session, _runtime, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "person-one", view_viewer()).unwrap();
    let mut events = client.subscribe_events();
    started(&mut events).await;
    edit(&client, "/form/name", json!("A"), 0, 1).await;
    edit(&client, "/form/name", json!("Ada"), 0, 2).await;
    edit(&client, "/form/note", json!("hello"), 0, 3).await;
    // The action is sent at once, behind the edits, with nothing waited for in between.
    let request = client.request_value(&action_message("save")).await.unwrap();
    // Leave the edit queue unread until the runtime has applied the whole burst.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if session
                .viewer_model("person-one")
                .is_some_and(|model| model["form"]["note"] == "hello")
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let (heard, action) = hear_action(&session).await;
    assert_eq!(action.participant_id(), "person-one");
    assert_eq!(
        action.data_model(),
        &json!({"form": {"name": "Ada", "note": "hello"}, "other": "o"})
    );
    // The Provider is told of the changes, the latest of each place in the order the person made
    // them; one it had not yet heard when the next at the same place came is not told twice.
    assert_eq!(
        heard,
        vec![
            (
                "person-one".to_owned(),
                "/form/name".to_owned(),
                json!("Ada")
            ),
            (
                "person-one".to_owned(),
                "/form/note".to_owned(),
                json!("hello")
            ),
        ]
    );
    action.accept().await.unwrap();
    request.json::<Value>().await.unwrap();
}

#[tokio::test]
async fn the_action_waits_for_edits_that_were_sent_before_it_even_when_the_edits_were_slow() {
    let (session, _runtime, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "person-slow", view_viewer()).unwrap();
    started(&mut client.subscribe_events()).await;
    // A burst: the edits and the action share one ordered road, so the action never overtakes one.
    for number in 1..=60 {
        edit(
            &client,
            "/form/note",
            json!(format!("n{number}")),
            0,
            number,
        )
        .await;
    }
    let request = client.request_value(&action_message("save")).await.unwrap();
    let (_, action) = hear_action(&session).await;
    assert_eq!(action.data_model()["form"]["note"], "n60");
    action.accept().await.unwrap();
    request.json::<Value>().await.unwrap();
}

#[tokio::test]
async fn an_edit_that_waits_in_the_debounce_and_goes_out_with_the_action_comes_first() {
    // The page sends what it has waited on, newest value for each path, and then the action:
    // the causal order of the person's own doing is the order of the road.
    let (session, _runtime, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "person-debounce", view_viewer()).unwrap();
    started(&mut client.subscribe_events()).await;
    let message = json!({"edit":{"path":"/form/name","value":"Lin","revision":0,"number":1}});
    client
        .send_message(json_value(&message).unwrap())
        .await
        .unwrap();
    let model = act(&session, &client).await;
    assert_eq!(model["form"]["name"], "Lin");
}

#[tokio::test]
async fn a_write_at_the_same_path_takes_the_edit_and_a_write_elsewhere_leaves_it() {
    let (session, _runtime, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "person-write", view_viewer()).unwrap();
    let mut events = client.subscribe_events();
    started(&mut events).await;
    edit(&client, "/form/name", json!("typed"), 0, 1).await;
    edit(&client, "/form/note", json!("kept"), 0, 2).await;
    hear_edits(&session, 2).await;
    session
        .send(
            PANEL,
            &[json!({"update_data_model":{"path":"/form/name","value":"provider"}})],
        )
        .unwrap();
    session
        .send(
            PANEL,
            &[json!({"update_data_model":{"path":"/other","value":"changed"}})],
        )
        .unwrap();
    let written = next_message(&mut events).await;
    assert_eq!(written["update_data_model"]["revision"], 1);
    let model = act(&session, &client).await;
    assert_eq!(model["form"]["name"], "provider");
    assert_eq!(model["form"]["note"], "kept");
    assert_eq!(model["other"], "changed");
}

#[tokio::test]
async fn a_write_above_the_path_takes_the_edit_and_a_write_below_it_takes_that_part() {
    let (session, _runtime, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "person-above", view_viewer()).unwrap();
    started(&mut client.subscribe_events()).await;
    // An edit that replaces a whole object, then a write beneath it.
    edit(
        &client,
        "/form",
        json!({"name": "typed", "note": "typed note"}),
        0,
        1,
    )
    .await;
    hear_edits(&session, 1).await;
    session
        .send(
            PANEL,
            &[json!({"update_data_model":{"path":"/form/name","value":"provider"}})],
        )
        .unwrap();
    let model = act(&session, &client).await;
    // The part the Provider wrote is the Provider's; the rest of what the person put there stays.
    assert_eq!(
        model["form"],
        json!({"name": "provider", "note": "typed note"})
    );
    // A write above takes what is left.
    session
        .send(
            PANEL,
            &[json!({"update_data_model":{"path":"/form","value":{"name":"x","note":"y"}}})],
        )
        .unwrap();
    let model = act(&session, &client).await;
    assert_eq!(model["form"], json!({"name": "x", "note": "y"}));
}

#[tokio::test]
async fn an_edit_made_before_a_write_that_arrives_after_it_does_not_come_back() {
    let (session, _runtime, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "person-late", view_viewer()).unwrap();
    started(&mut client.subscribe_events()).await;
    // The Provider writes the path, revision 1, before the person's edit reaches the session;
    // the edit says it was made at revision 0, so the write overtakes it.
    session
        .send(
            PANEL,
            &[json!({"update_data_model":{"path":"/form/name","value":"provider"}})],
        )
        .unwrap();
    edit(&client, "/form/name", json!("in flight"), 0, 1).await;
    edit(&client, "/form/note", json!("also in flight"), 0, 2).await;
    // The person's note is not at the written path, so it stands; the name is the Provider's.
    let heard = hear_edits(&session, 1).await;
    assert_eq!(heard[0].1, "/form/note");
    let model = act(&session, &client).await;
    assert_eq!(model["form"]["name"], "provider");
    assert_eq!(model["form"]["note"], "also in flight");
    // Made after the write, the same edit stands.
    edit(&client, "/form/name", json!("after"), 1, 3).await;
    hear_edits(&session, 1).await;
    let model = act(&session, &client).await;
    assert_eq!(model["form"]["name"], "after");
}

#[tokio::test]
async fn each_viewer_has_its_own_edits_and_the_shared_view_is_the_providers() {
    let (session, _runtime, url) = start().await;
    let first = UiRuntimeClient::connect(&url, "person-a", view_viewer()).unwrap();
    let mut first_events = first.subscribe_events();
    let second = UiRuntimeClient::connect(&url, "person-b", view_viewer()).unwrap();
    let mut second_events = second.subscribe_events();
    started(&mut first_events).await;
    started(&mut second_events).await;
    edit(&first, "/form/name", json!("from a"), 0, 1).await;
    edit(&second, "/form/name", json!("from b"), 0, 1).await;
    edit(&second, "/form/note", json!("only b"), 0, 2).await;
    hear_edits(&session, 3).await;
    let a = act(&session, &first).await;
    let b = act(&session, &second).await;
    assert_eq!(a["form"], json!({"name": "from a", "note": ""}));
    assert_eq!(b["form"], json!({"name": "from b", "note": "only b"}));
    // A viewer that arrives now is handed the Provider's view, with nobody's typing in it.
    let third = UiRuntimeClient::connect(&url, "person-c", view_viewer()).unwrap();
    let handed = started(&mut third.subscribe_events()).await;
    assert_eq!(model_of(&handed)["form"], json!({"name": "", "note": ""}));
}

#[tokio::test]
async fn what_the_provider_writes_back_is_no_longer_held_for_the_viewer() {
    let (session, _runtime, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "person-back", view_viewer()).unwrap();
    started(&mut client.subscribe_events()).await;
    edit(&client, "/form/name", json!("typed"), 0, 1).await;
    hear_edits(&session, 1).await;
    // The Provider carries what was typed into the shared view, as the one who decides.
    session
        .send(
            PANEL,
            &[json!({"update_data_model":{"path":"/form/name","value":"typed"}})],
        )
        .unwrap();
    // A viewer that starts over is handed the shared view, which now holds it.
    let again = UiRuntimeClient::connect(&url, "person-back", view_viewer()).unwrap();
    let handed = started(&mut again.subscribe_events()).await;
    assert_eq!(model_of(&handed)["form"]["name"], "typed");
    // A replacement clears every edit of the panel.
    edit(&again, "/form/note", json!("typed note"), 1, 1).await;
    hear_edits(&session, 1).await;
    session
        .send(
            PANEL,
            &[json!({"replace":{"messages":[
                {"update_data_model":{"value":{"form":{"name":"new","note":"fresh"}}}},
                {"update_components":{"components":[{"id":"root","component":"Text","text":"x"}]}}]}})],
        )
        .unwrap();
    let model = act(&session, &again).await;
    assert_eq!(model["form"], json!({"name": "new", "note": "fresh"}));
}

#[tokio::test]
async fn a_viewer_that_starts_over_is_handed_the_view_with_its_own_edits_laid_over() {
    let (session, _runtime, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "person-return", view_viewer()).unwrap();
    started(&mut client.subscribe_events()).await;
    edit(&client, "/form/name", json!("kept across"), 0, 1).await;
    edit(&client, "/form/note", json!("this too"), 0, 2).await;
    hear_edits(&session, 2).await;
    // The same person, from a new page.
    let returned = UiRuntimeClient::connect(&url, "person-return", view_viewer()).unwrap();
    let handed = started(&mut returned.subscribe_events()).await;
    assert_eq!(
        model_of(&handed)["form"],
        json!({"name": "kept across", "note": "this too"})
    );
    // It says which of the viewer's edits it holds, so the page knows which it must give back.
    assert_eq!(handed["replace"]["edits"], 2);
    assert_eq!(handed["replace"]["revision"], 0);
    // Someone else is not handed it.
    let other = UiRuntimeClient::connect(&url, "person-other", view_viewer()).unwrap();
    let handed = started(&mut other.subscribe_events()).await;
    assert_eq!(model_of(&handed)["form"]["name"], "");
}

#[tokio::test]
async fn a_viewer_that_has_gone_leaves_nothing_behind() {
    let (session, runtime, url) = start().await;
    runtime.set_participant_grace(Duration::from_millis(50));
    let client = UiRuntimeClient::connect(&url, "person-leaves", view_viewer()).unwrap();
    started(&mut client.subscribe_events()).await;
    edit(&client, "/form/name", json!("gone"), 0, 1).await;
    hear_edits(&session, 1).await;
    client.close();
    drop(client);
    let mut roster = runtime.subscribe_participants();
    tokio::time::timeout(Duration::from_secs(10), async {
        while roster.borrow().contains_key("person-leaves") {
            roster.changed().await.unwrap();
        }
    })
    .await
    .expect("the viewer leaves the roster");
    tokio::time::sleep(Duration::from_millis(100)).await;
    // The same identity again is a new viewer: nothing of the old one's typing is held.
    let back = UiRuntimeClient::connect(&url, "person-leaves", view_viewer()).unwrap();
    let handed = started(&mut back.subscribe_events()).await;
    assert_eq!(model_of(&handed)["form"]["name"], "");
    assert_eq!(handed["replace"]["edits"], 0);
}

/// Fill a viewer's overlay to its bound, with paths of its own.
async fn fill(client: &UiRuntimeClient, session: &ViewSession<Value>) {
    for number in 1..=1024_u64 {
        edit(
            client,
            &format!("/rows/r{number}"),
            json!(number),
            0,
            number,
        )
        .await;
    }
    hear_edits(session, 1024).await;
}

#[tokio::test]
async fn an_edit_that_does_not_fit_is_seen_by_the_person_and_blocks_the_actions_after_it() {
    let (session, _runtime, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "person-full", view_viewer()).unwrap();
    let mut events = client.subscribe_events();
    started(&mut events).await;
    fill(&client, &session).await;
    // One more than the session keeps for one viewer.
    edit(&client, "/form/name", json!("too many"), 0, 1025).await;
    let refused = next_message(&mut events).await;
    assert_eq!(
        refused,
        json!({"edits_refused":{"refused":[{
            "path":"/form/name",
            "code":"view_overlay_full",
            "message":"The viewer already has as many edits waiting as the session keeps"
        }]}})
    );
    // The action is refused, and says so with its own code.
    let request = client.request_value(&action_message("save")).await.unwrap();
    let error = request.json::<Value>().await.unwrap_err();
    assert_eq!(error.code(), "view_edits_unsynced");
    assert!(
        error.message().contains("/form/name"),
        "{}",
        error.message()
    );
    // Nothing reached the Provider.
    assert!(
        tokio::time::timeout(Duration::from_millis(200), session.recv())
            .await
            .is_err()
    );
    // The Provider writes that path: the refusal is lifted, and the person is told so.
    session
        .send(
            PANEL,
            &[json!({"update_data_model":{"path":"/form/name","value":"provider"}})],
        )
        .unwrap();
    let mut told = None;
    for _ in 0..2 {
        let message = next_message(&mut events).await;
        if message.get("edits_refused").is_some() {
            told = Some(message);
        }
    }
    assert_eq!(told.unwrap(), json!({"edits_refused":{"refused":[]}}));
    let model = act(&session, &client).await;
    assert_eq!(model["form"]["name"], "provider");
    assert_eq!(model["rows"]["r1024"], 1024);
}

#[tokio::test]
async fn a_refused_edit_is_lifted_when_the_person_makes_it_again_and_it_fits() {
    let (session, _runtime, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "person-again", view_viewer()).unwrap();
    let mut events = client.subscribe_events();
    started(&mut events).await;
    fill(&client, &session).await;
    edit(&client, "/form/name", json!("no room"), 0, 1025).await;
    let refused = next_message(&mut events).await;
    assert_eq!(
        refused["edits_refused"]["refused"][0]["code"],
        "view_overlay_full"
    );
    // The Provider writes one of the held places, which frees one; the person tries again.
    session
        .send(
            PANEL,
            &[json!({"update_data_model":{"path":"/rows/r1","value":0}})],
        )
        .unwrap();
    assert_eq!(
        next_message(&mut events).await["update_data_model"]["revision"],
        1
    );
    edit(&client, "/form/name", json!("room now"), 1, 1026).await;
    assert_eq!(
        next_message(&mut events).await,
        json!({"edits_refused":{"refused":[]}})
    );
    let model = act(&session, &client).await;
    assert_eq!(model["form"]["name"], "room now");
}

#[tokio::test]
async fn an_edit_that_cannot_be_put_in_the_view_is_refused_with_its_own_code() {
    let (session, _runtime, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "person-bad", view_viewer()).unwrap();
    let mut events = client.subscribe_events();
    started(&mut events).await;
    // `/other` holds a string, so nothing can be put beneath it.
    edit(&client, "/other/deeper", json!(1), 0, 1).await;
    let refused = next_message(&mut events).await;
    assert_eq!(
        refused["edits_refused"]["refused"][0],
        json!({
            "path":"/other/deeper",
            "code":"view_edit_invalid",
            "message":"The edit does not fit the view's data model"
        })
    );
    // An edit that claims to have been made on a view the session has not written.
    edit(&client, "/form/name", json!("x"), 9, 2).await;
    let refused = next_message(&mut events).await;
    let codes: Vec<&str> = refused["edits_refused"]["refused"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["code"].as_str().unwrap())
        .collect();
    assert_eq!(codes, vec!["view_edit_invalid", "view_edit_invalid"]);
    // A report with a path and nothing else usable is refused at that path.
    client
        .send_message(json_value(&json!({"edit":{"path":"/form/note"}})).unwrap())
        .await
        .unwrap();
    let refused = next_message(&mut events).await;
    assert!(
        refused["edits_refused"]["refused"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["path"] == "/form/note" && entry["code"] == "view_edit_invalid")
    );
    let request = client.request_value(&action_message("save")).await.unwrap();
    assert_eq!(
        request.json::<Value>().await.unwrap_err().code(),
        "view_edits_unsynced"
    );
    drop(session);
}

#[tokio::test]
async fn an_edit_made_long_before_the_writes_that_followed_it_cannot_be_judged() {
    let (session, _runtime, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "person-stale", view_viewer()).unwrap();
    let mut events = client.subscribe_events();
    started(&mut events).await;
    // The viewer keeps up with every one of them, so it never has to start over.
    for count in 0..1100 {
        session
            .send(
                PANEL,
                &[json!({"update_data_model":{"path":"/counter","value":count}})],
            )
            .unwrap();
        if count % 20 == 19 {
            while !events.is_empty() {
                next_message(&mut events).await;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    edit(&client, "/form/name", json!("old news"), 3, 1).await;
    let mut refused = None;
    while refused.is_none() {
        let message = next_message(&mut events).await;
        if message.get("edits_refused").is_some() {
            refused = Some(message);
        }
    }
    assert_eq!(
        refused.unwrap()["edits_refused"]["refused"][0]["code"],
        "view_edit_stale"
    );
}

#[tokio::test]
async fn a_provider_that_does_not_listen_holds_no_more_than_the_places_edited() {
    let (session, _runtime, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "person-quiet", view_viewer()).unwrap();
    started(&mut client.subscribe_events()).await;
    for number in 1..=200 {
        edit(
            &client,
            "/form/name",
            json!(format!("v{number}")),
            0,
            number,
        )
        .await;
    }
    let request = client.request_value(&action_message("save")).await.unwrap();
    let (heard, action) = hear_action(&session).await;
    // The Provider was not listening while they came; it hears the latest of each place, and then
    // the action, which is never overtaken by an edit.
    assert!(heard.len() < 200, "{}", heard.len());
    assert_eq!(heard.last().unwrap().2, json!("v200"));
    assert_eq!(action.data_model()["form"]["name"], "v200");
    action.accept().await.unwrap();
    request.json::<Value>().await.unwrap();
}

/// What the Provider hears next, which is a fault: viewer, fatal or not, code, path and message.
async fn hear_fault(session: &ViewSession<Value>) -> agent_first_ui::view::ViewFault {
    match tokio::time::timeout(Duration::from_secs(10), session.recv())
        .await
        .expect("the Provider hears something")
        .unwrap()
    {
        Some(ViewEvent::Fault(fault)) => fault,
        _ => panic!("expected a fault"),
    }
}

#[tokio::test]
async fn a_fatal_fault_reaches_the_provider_typed_as_fatal() {
    let (session, _runtime, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "person-fatal", view_viewer()).unwrap();
    started(&mut client.subscribe_events()).await;
    fault(
        &client,
        true,
        "view_validation_failed",
        "/messages/0/update_components",
    )
    .await;
    let heard = hear_fault(&session).await;
    assert_eq!(
        heard,
        agent_first_ui::view::ViewFault {
            participant_id: "person-fatal".to_owned(),
            panel: PANEL.to_owned(),
            fatal: true,
            code: "view_validation_failed".to_owned(),
            path: "/messages/0/update_components".to_owned(),
            message: "it failed".to_owned(),
        }
    );
}

#[tokio::test]
async fn a_fault_that_is_not_fatal_reaches_the_provider_typed_as_not_fatal() {
    let (session, _runtime, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "person-mild", view_viewer()).unwrap();
    started(&mut client.subscribe_events()).await;
    fault(&client, false, "view_expression_error", "").await;
    let heard = hear_fault(&session).await;
    assert!(!heard.fatal);
    assert_eq!(
        (heard.code.as_str(), heard.path.as_str()),
        ("view_expression_error", "")
    );
    assert_eq!(heard.participant_id, "person-mild");
}

#[tokio::test]
async fn a_fault_comes_after_the_edits_before_it_and_before_the_action_after_it() {
    let (session, _runtime, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "person-order", view_viewer()).unwrap();
    started(&mut client.subscribe_events()).await;
    edit(&client, "/form/name", json!("Ada"), 0, 1).await;
    fault(&client, false, "view_expression_error", "").await;
    edit(&client, "/form/note", json!("hi"), 0, 2).await;
    let request = client.request_value(&action_message("save")).await.unwrap();
    let mut order = Vec::new();
    let action = loop {
        match tokio::time::timeout(Duration::from_secs(10), session.recv())
            .await
            .expect("the Provider hears something")
            .unwrap()
        {
            Some(ViewEvent::Edit { path, .. }) => order.push(format!("edit {path}")),
            Some(ViewEvent::Fault(fault)) => order.push(format!("fault {}", fault.code)),
            Some(ViewEvent::Action(action)) => break action,
            _ => panic!("expected edits, a fault and an action"),
        }
    };
    assert_eq!(
        order,
        [
            "edit /form/name",
            "fault view_expression_error",
            "edit /form/note"
        ]
    );
    // The action came after all of them, with what the person had entered by then.
    assert_eq!(action.data_model()["form"]["name"], "Ada");
    assert_eq!(action.data_model()["form"]["note"], "hi");
    action.accept().await.unwrap();
    request.json::<Value>().await.unwrap();
}

#[tokio::test]
async fn a_fault_that_does_not_follow_the_protocol_is_heard_under_the_sessions_own_code() {
    let (session, _runtime, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "person-garbled", view_viewer()).unwrap();
    started(&mut client.subscribe_events()).await;
    // It names no code, and says it was fatal: that much is kept.
    report(
        &client,
        &json!({"fault":{"fatal":true,"path":"","message":"m"}}),
    )
    .await;
    let heard = hear_fault(&session).await;
    assert!(heard.fatal);
    assert_eq!(heard.code, "view_fault_invalid");
    assert_eq!(heard.path, "/fault/code");
    // A fault that does not say how bad it is is not taken for a fatal one.
    report(
        &client,
        &json!({"fault":{"code":"X","path":"","message":"m"}}),
    )
    .await;
    let heard = hear_fault(&session).await;
    assert!(!heard.fatal);
    assert_eq!(heard.code, "view_fault_invalid");
    assert_eq!(heard.path, "/fault/fatal");
}

#[tokio::test]
async fn a_renderer_can_no_longer_report_a_fault_as_a_request() {
    let (session, _runtime, url) = start().await;
    // A request that is not the protocol's is turned away when the Provider takes its turn.
    let listening = tokio::spawn(async move { session.recv().await });
    let client = UiRuntimeClient::connect(&url, "person-old", view_viewer()).unwrap();
    started(&mut client.subscribe_events()).await;
    let answer = client
        .request_value(&json!({"error":{"code":"view_renderer_failure","message":"m"}}))
        .await
        .unwrap();
    assert_eq!(
        answer.json::<Value>().await.unwrap_err().code(),
        "view_renderer_message_invalid"
    );
    // Nor does a fault ride a request.
    let answer = client
        .request_value(&json!({"fault":{"fatal":true,"code":"X","path":"","message":"m"}}))
        .await
        .unwrap();
    assert_eq!(
        answer.json::<Value>().await.unwrap_err().code(),
        "view_renderer_message_invalid"
    );
    listening.abort();
}

#[tokio::test]
async fn a_provider_that_does_not_listen_holds_the_latest_mild_faults_and_every_fatal_one() {
    let (session, _runtime, url) = start().await;
    let client = UiRuntimeClient::connect(&url, "person-noisy", view_viewer()).unwrap();
    started(&mut client.subscribe_events()).await;
    for number in 0..300 {
        fault(
            &client,
            false,
            "view_expression_error",
            &format!("/n{number}"),
        )
        .await;
    }
    fault(&client, true, "view_renderer_failure", "").await;
    // This edit reaches the same ordered pump after every fault. Wait for it
    // without reading the queue, so the provider has missed all 300 mild faults.
    edit(&client, "/form/name", json!("received all faults"), 0, 1).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if session
                .viewer_model("person-noisy")
                .is_some_and(|model| model["form"]["name"] == "received all faults")
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let request = client.request_value(&action_message("save")).await.unwrap();
    let mut mild = Vec::new();
    let mut fatal = Vec::new();
    let mut barrier = false;
    let action = loop {
        match tokio::time::timeout(Duration::from_secs(10), session.recv())
            .await
            .expect("the Provider hears something")
            .unwrap()
        {
            Some(ViewEvent::Fault(fault)) if fault.fatal => fatal.push(fault.code),
            Some(ViewEvent::Fault(fault)) => mild.push(fault.path),
            Some(ViewEvent::Edit { path, value, .. }) => {
                assert_eq!(path, "/form/name");
                assert_eq!(value, "received all faults");
                assert!(!barrier);
                barrier = true;
            }
            Some(ViewEvent::Action(action)) => break action,
            _ => panic!("expected faults and an action"),
        }
    };
    assert!(barrier);
    assert_eq!(mild.len(), 256);
    assert_eq!(mild.first().unwrap(), "/n44");
    assert_eq!(mild.last().unwrap(), "/n299");
    assert_eq!(fatal, ["view_renderer_failure"]);
    action.accept().await.unwrap();
    request.json::<Value>().await.unwrap();
}

/// A viewer's identity belongs to the renderer that made it. When a session is handed to
/// another renderer (a native view that cannot draw it, the session's web page instead), that
/// renderer is a new viewer: it starts from the Provider's own view, and what the first one had
/// typed is dropped with the first when it leaves.
#[tokio::test]
async fn a_viewer_under_a_new_identity_starts_from_the_providers_view_and_the_old_overlay_leaves_with_its_viewer()
 {
    let (session, runtime, url) = start().await;
    runtime.set_participant_grace(Duration::from_millis(150));
    let first = UiRuntimeClient::connect(&url, "renderer-native", view_viewer()).unwrap();
    let mut events = first.subscribe_events();
    started(&mut events).await;
    edit(&first, "/form/name", json!("typed by the first"), 0, 1).await;
    let heard = tokio::time::timeout(Duration::from_secs(10), session.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(heard, ViewEvent::Edit { .. }));
    // The page that replaces it is another viewer.
    let second = UiRuntimeClient::connect(&url, "renderer-page", view_viewer()).unwrap();
    let start = started(&mut second.subscribe_events()).await;
    assert_eq!(model_of(&start)["form"]["name"], "");
    // The first leaves; once its grace has run out nothing of its overlay is kept for its
    // identity either, so it too starts from the Provider's view.
    first.close();
    let mut roster = runtime.subscribe_participants();
    tokio::time::timeout(Duration::from_secs(10), async {
        while roster.borrow_and_update().contains_key("renderer-native") {
            roster.changed().await.unwrap();
        }
    })
    .await
    .expect("the first viewer leaves");
    let again = UiRuntimeClient::connect(&url, "renderer-native", view_viewer()).unwrap();
    let start = started(&mut again.subscribe_events()).await;
    assert_eq!(model_of(&start)["form"]["name"], "");
}
