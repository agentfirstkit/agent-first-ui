use super::script_host::Rig;
use agent_first_ui::runtime_client::{ClientEvent, ConnectionState, UiRuntimeClient, json_value};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::broadcast;

/// The next View message for which `check` holds.
async fn message_where(
    events: &mut broadcast::Receiver<ClientEvent>,
    check: impl Fn(&Value) -> bool,
) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let ClientEvent::Message(payload) = events.recv().await.unwrap() {
                let value: Value = serde_json::from_slice(&payload.data).unwrap();
                if value.get("replace").is_some() && check(&value) {
                    return value;
                }
                // A viewer is started with a replacement; what it carries was shown all the same.
                let shown = match value["replace"]["messages"].as_array() {
                    Some(carried) => carried.clone(),
                    None => vec![value],
                };
                if let Some(message) = shown.into_iter().find(|message| check(message)) {
                    return message;
                }
            }
        }
    })
    .await
    .expect("the View message arrives")
}

fn note_is(message: &Value, note: &str) -> bool {
    message["update_data_model"]["path"] == "/note" && message["update_data_model"]["value"] == note
}

pub(super) async fn run(program: &Path, arguments: &Value) {
    run_scenario(program, arguments, false).await;
}

#[allow(dead_code)]
pub(super) async fn run_serial(program: &Path, arguments: &Value) {
    run_scenario(program, arguments, true).await;
}

async fn run_scenario(program: &Path, arguments: &Value, serial: bool) {
    let rig = Rig::new();
    // Several panels, each with the focus keys it reads and may request: the
    // provider declares them exactly as a page script does.
    let declaration = json!({"contract":"afui.view", "requires": {"version": "1.0"}, "default_panel":"inventory",
        "panels":[
            {"id":"inventory", "title":"Demo", "reads_focus":["demo:item"], "requests_focus":["demo:item"]},
            {"id":"detail", "title":"Detail", "reads_focus":["demo:item"]}]});
    let request = json!({
        "event_protocol": {"version": "1.0"}, "provider_slug":"demo", "ui_kind_slug":"demo", "renderer":"view", "context":"script-work",
        "program_path":program, "arguments":arguments,
        "declaration":declaration
    });
    let mut child = rig.start(&request);
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let ready = tokio::time::timeout(Duration::from_secs(10), output.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ready: Value = serde_json::from_str(&ready).unwrap();
    assert_eq!(ready["progress"]["phase"], "serving");
    assert_eq!(ready["progress"]["renderer"], "view");
    if serial {
        let log: Value = serde_json::from_str(&output.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(log["log"]["message"], "serial Provider ready");
    }
    let declared: agent_first_ui::UiSurfaceDeclaration =
        serde_json::from_value(declaration).unwrap();
    assert_eq!(
        serde_json::from_value::<agent_first_ui::UiSurfaceDeclaration>(
            ready["progress"]["declaration"].clone()
        )
        .unwrap(),
        declared
    );
    let id = ready["progress"]["session_id"].as_str().unwrap();
    let entry = agent_first_ui::find_session_in(&rig.sessions, id)
        .unwrap()
        .unwrap();
    // The host finds it under its context, announcing exactly the declared surface.
    assert_eq!(entry.context.as_deref(), Some("script-work"));
    assert!(!entry.waits_for_decision);
    assert_eq!(entry.declaration.as_ref(), Some(&declared));

    let host = UiRuntimeClient::connect(
        &entry.endpoint.logical_url_secret().unwrap(),
        "native-host",
        agent_first_ui::UiParticipantRole::Host(
            agent_first_ui::UiHostOffer::default().with_focus(Default::default()),
        ),
    )
    .unwrap();
    let client = UiRuntimeClient::connect(
        &entry.endpoint.logical_url_secret().unwrap(),
        "native-viewer",
        agent_first_ui::UiParticipantRole::Viewer {
            panel: None,
            locale: None,
            implements: Some(agent_first_ui::UiContract::new(
                agent_first_ui::view::catalog_version(),
            )),
        },
    )
    .unwrap();
    let mut events = client.subscribe_events();
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut connection = client.subscribe_connection();
        while *connection.borrow_and_update() != ConnectionState::Live {
            connection.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    let initial = message_where(&mut events, |message| {
        message["update_data_model"]["value"]["note"] == "ready"
            && message["update_data_model"]["revision"].is_number()
            || message["replace"]["messages"]
                .as_array()
                .is_some_and(|messages| {
                    messages
                        .iter()
                        .any(|message| message["update_data_model"]["value"]["note"] == "ready")
                })
    })
    .await;
    let declined = UiRuntimeClient::connect(
        &entry.endpoint.logical_url_secret().unwrap(),
        "undeclared-panel",
        agent_first_ui::UiParticipantRole::Viewer {
            panel: Some("undeclared".to_owned()),
            locale: None,
            implements: Some(agent_first_ui::UiContract::new(
                agent_first_ui::UiVersion::new(1, 0),
            )),
        },
    )
    .unwrap();
    let mut state = declined.subscribe_connection();
    let closed = tokio::time::timeout(
        Duration::from_secs(10),
        state.wait_for(|state| matches!(state, ConnectionState::Closed(_))),
    )
    .await
    .unwrap()
    .unwrap();
    let ConnectionState::Closed(error) = &*closed else {
        panic!("the undeclared panel must be refused");
    };
    assert_eq!(error.code(), "ui_panel_undeclared");
    assert_eq!(error.class(), agent_first_ui::UiFailureClass::NotFound);
    assert_eq!(error.details().unwrap()["panel"], "undeclared");

    let revision = initial["replace"]["revision"]
        .as_u64()
        .or_else(|| initial["update_data_model"]["revision"].as_u64())
        .unwrap();
    client
        .send_message(
            json_value(&json!({"edit":{
                "path":"/field","value":"typed","revision":revision,"number":1
            }}))
            .unwrap(),
        )
        .await
        .unwrap();
    message_where(&mut events, |message| {
        note_is(message, "edited /field to typed")
    })
    .await;

    // An action carries what its button names to the script; its reply and its update come back.
    let action = json!({
        "name":"go","source_component_id":"go","timestamp":"2026-01-01T00:00:00Z","context":{"field":"typed"}});
    if serial {
        let mut unknown = action.clone();
        unknown["name"] = json!("refuse");
        let error = client
            .request_value(&unknown)
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap_err();
        assert_eq!(error.code(), "fixture_refused");
        assert!(error.is_retryable());
        // Every field the script answered with crosses to the page, whichever SDK wrote it.
        assert_eq!(error.class(), agent_first_ui::UiFailureClass::Conflict);
        assert_eq!(error.hint(), Some("Try again"));
        assert_eq!(error.details(), Some(&json!({"holder": "console"})));
        assert_eq!(error.retry_after_ms(), Some(1500));
    }
    let mut request = client.request_value(&action).await.unwrap();
    if serial {
        let progress = request.progress_json::<Value>().await.unwrap().unwrap();
        assert_eq!(progress["code"], "working");
    }
    let reply = request.json::<Value>().await.unwrap();
    assert_eq!(reply["code"], "heard");
    assert_eq!(reply["detail"]["field"], "typed");
    assert!(
        agent_first_ui::find_session_in(&rig.sessions, id)
            .unwrap()
            .unwrap()
            .waits_for_decision
    );
    message_where(&mut events, |message| note_is(message, "heard typed")).await;
    // The script's next batch names a panel the session never declared: AFUI refuses it,
    // tells the script, and the session goes on.
    message_where(&mut events, |message| note_is(message, "rejected")).await;

    // The script asked the host, from the panel that may, to focus an item; the
    // host's answer comes back to it. The host's own focus reaches the script.
    let mut requests = host.subscribe_host_requests();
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
    assert_eq!(focus.focus_values().unwrap()["demo:item"], "item-1");
    host.answer_host_request(
        &request.request_id,
        Ok(agent_first_ui::wire::HostResult::focus(true)),
    )
    .unwrap();
    message_where(&mut events, |message| note_is(message, "focus True")).await;
    host.push_focus([("demo:item".to_owned(), json!("item-9"))].into())
        .unwrap();
    message_where(&mut events, |message| {
        note_is(message, "host focused item-9")
    })
    .await;
    assert!(
        !agent_first_ui::find_session_in(&rig.sessions, id)
            .unwrap()
            .unwrap()
            .waits_for_decision
    );
    // A fault the renderer reports reaches the script as an event of its own, typed as fatal or not.
    client
        .send_message(
            json_value(&json!({"fault":{
                "fatal":false,"code":"view_expression_error","path":"","message":"failed"
            }}))
            .unwrap(),
        )
        .await
        .unwrap();
    message_where(&mut events, |message| {
        note_is(
            message,
            "fault view_expression_error not fatal at '' of inventory",
        )
    })
    .await;
    client
        .send_message(
            json_value(&json!({"fault":{
                "fatal":true,"code":"view_validation_failed","path":"/messages/0","message":"failed"
            }}))
            .unwrap(),
        )
        .await
        .unwrap();
    message_where(&mut events, |message| {
        note_is(
            message,
            "fault view_validation_failed fatal at '/messages/0' of inventory",
        )
    })
    .await;
    assert!(
        child.try_wait().unwrap().is_none(),
        "the session is still up"
    );
    assert!(
        rig.command()
            .args(["session", "close", id])
            .output()
            .await
            .unwrap()
            .status
            .success()
    );
    assert!(child.wait().await.unwrap().success());
    assert!(
        agent_first_ui::find_session_in(&rig.sessions, id)
            .unwrap()
            .is_none()
    );
}
