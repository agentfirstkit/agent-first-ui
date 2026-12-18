use super::script_host::{Rig, fixtures};
use agent_first_ui::UiFocusValues;
use agent_first_ui::runtime_client::{ClientEvent, ClientValues, ConnectionState, UiRuntimeClient};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};

async fn until<T: Clone>(
    receiver: &mut tokio::sync::watch::Receiver<T>,
    check: impl Fn(&T) -> bool,
) -> T {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let value = receiver.borrow_and_update().clone();
            if check(&value) {
                return value;
            }
            receiver.changed().await.unwrap();
        }
    })
    .await
    .expect("script provider update arrives")
}

/// The JSON the Provider published under `state` once `check` accepts it.
async fn state_where(client: &UiRuntimeClient, check: impl Fn(&Value) -> bool) -> Value {
    let mut values = client.subscribe_values();
    let held: ClientValues = until(&mut values, |values| {
        values
            .get("state")
            .and_then(|value| serde_json::from_slice::<Value>(&value.payload.data).ok())
            .is_some_and(|state| check(&state))
    })
    .await;
    serde_json::from_slice(&held["state"].payload.data).unwrap()
}

/// The JSON held under `key` in a table of values.
fn held(values: &ClientValues, key: &str) -> Option<Value> {
    values
        .get(key)
        .and_then(|value| serde_json::from_slice(&value.payload.data).ok())
}

/// A shared and a watched value of one key, published by the script: each
/// reaches only its own reader, revoking the watch takes only the watched one
/// away, and the shared one is there again after a reconnect.
async fn both_namespaces(client: &UiRuntimeClient) {
    let watching = client.watch_key("shelf").unwrap();
    assert_eq!(
        client
            .request_value(&json!({"operation":"shelf"}))
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        json!({"published":true})
    );
    let mut shared = client.subscribe_values();
    let mut watched = client.subscribe_watched_values();
    until(&mut shared, |values| {
        held(values, "shelf") == Some(json!({"shared":true}))
    })
    .await;
    until(&mut watched, |values| {
        held(values, "shelf") == Some(json!({"watched":true}))
    })
    .await;
    drop(watching);
    until(&mut watched, |values| !values.contains_key("shelf")).await;
    assert_eq!(
        held(&shared.borrow(), "shelf"),
        Some(json!({"shared":true}))
    );
    // A reconnect replaces every value with what the session's sync carries.
    shared.borrow_and_update();
    client.reconnect().unwrap();
    tokio::time::timeout(Duration::from_secs(10), shared.changed())
        .await
        .expect("the reconnect syncs the values")
        .unwrap();
    until(&mut client.subscribe_connection(), |state| {
        *state == ConnectionState::Live
    })
    .await;
    assert_eq!(
        held(&client.subscribe_values().borrow(), "shelf"),
        Some(json!({"shared":true}))
    );
    assert!(
        !client
            .subscribe_watched_values()
            .borrow()
            .contains_key("shelf")
    );
}

/// What the script heard from this viewer: the viewer list, the values the
/// viewer set for itself, and a message it sent.
async fn heard_from_the_viewer(client: &UiRuntimeClient) {
    use agent_first_ui::runtime_client::json_value;

    client
        .set_value("pointer", json_value(&json!({"x": 1})).unwrap())
        .unwrap();
    client
        .send_message(json_value(&json!({"note":"hello"})).unwrap())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let heard = client
                .request_value(&json!({"operation":"heard"}))
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap();
            let listed = heard["participants"] == json!([{
                "participant_id": "script-fixture-host", "role": {"host": {"focus": {"dispositions": {}}}},
                "remote": true, "connected": true, "visibility": "unknown",
                "caller": "person", "content": null,
            }]);
            let pointed = heard["participant_values"]
                .as_array()
                .is_some_and(|keys| keys.contains(&json!("pointer")));
            if listed && pointed && heard["message"] == json!({"note":"hello"}) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the script hears the viewer list, its values and its message");
}

/// Host requests the script makes and ends itself. No host of this session
/// opens external links, so that request comes back unsupported; a focus
/// request the script withdraws reaches the host, leaves it unanswered, and
/// the script's own call ends as withdrawn.
async fn host_requests_end_without_an_answer(client: &UiRuntimeClient) {
    assert_eq!(
        client
            .request_value(&json!({"operation":"link"}))
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        json!({"code":"ui_request_unsupported", "class":"unsupported"})
    );
    let mut requests = client.subscribe_host_requests();
    let asked = client
        .request_value(&json!({"operation":"withdraw"}))
        .await
        .unwrap();
    let open = until(&mut requests, |requests| !requests.is_empty()).await;
    assert_eq!(open.len(), 1);
    let agent_first_ui::wire::host_method::Method::Focus(focus) = &open[0].method else {
        panic!("a focus request");
    };
    assert_eq!(focus.focus_values().unwrap()["inspector:item"], "item-0");
    until(&mut requests, Vec::is_empty).await;
    assert_eq!(
        asked.json::<Value>().await.unwrap(),
        json!({"withdrawn": true})
    );
}

/// The viewer's next ordered message, skipping what else it hears.
async fn next_message(events: &mut tokio::sync::broadcast::Receiver<ClientEvent>) -> Value {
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

/// The next request the Provider opened to this viewer: its id and payload.
async fn next_request(
    events: &mut tokio::sync::broadcast::Receiver<ClientEvent>,
) -> (String, Value) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let ClientEvent::Request {
                request_id,
                payload,
            } = events.recv().await.unwrap()
            {
                return (request_id, serde_json::from_slice(&payload.data).unwrap());
            }
        }
    })
    .await
    .expect("the Provider asks this viewer")
}

async fn ask(client: &UiRuntimeClient, operation: Value) -> Value {
    client
        .request_value(&operation)
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()
}

/// The keys the participants watch reach the script: a watched value it publishes
/// when its key enters the union reaches a viewer that started watching
/// later, and a message to the watchers of a key reaches the viewer watching
/// it.
async fn watched_keys_and_their_watchers(client: &UiRuntimeClient) {
    let ticket = client.watch_key("ticket").unwrap();
    until(&mut client.subscribe_watched_values(), |values| {
        held(values, "ticket") == Some(json!({"watched":"ticket"}))
    })
    .await;
    let mut events = client.subscribe_events();
    assert_eq!(
        ask(client, json!({"operation":"notify"})).await,
        json!({"notified":true})
    );
    assert_eq!(next_message(&mut events).await, json!({"to":"ticket"}));
    drop(ticket);
}

/// The script asks this viewer: the progress the viewer reports and its
/// answer reach the script, and a request the script withdraws reaches the
/// viewer as cancelled.
async fn the_script_asks_a_viewer(client: &UiRuntimeClient) {
    use agent_first_ui::runtime_client::json_value;

    let mut events = client.subscribe_events();
    let asked = client
        .request_value(&json!({"operation":"ask"}))
        .await
        .unwrap();
    let (request_id, question) = next_request(&mut events).await;
    assert_eq!(question, json!({"question":"answer"}));
    client
        .progress_request(&request_id, json_value(&json!({"thinking":true})).unwrap())
        .unwrap();
    client
        .finish_request(
            &request_id,
            Ok(json_value(&json!({"answer":"console"})).unwrap()),
        )
        .unwrap();
    assert_eq!(
        asked.json::<Value>().await.unwrap(),
        json!({"answer":"console", "progress":[{"thinking":true}]})
    );

    let asked = client
        .request_value(&json!({"operation":"ask_withdraw"}))
        .await
        .unwrap();
    let (request_id, question) = next_request(&mut events).await;
    assert_eq!(question, json!({"question":"withdraw"}));
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let ClientEvent::RequestCancelled {
                request_id: cancelled,
            } = events.recv().await.unwrap()
                && cancelled == request_id
            {
                return;
            }
        }
    })
    .await
    .expect("the withdrawn request is cancelled at the viewer");
    assert_eq!(
        asked.json::<Value>().await.unwrap(),
        json!({"withdrawn":true})
    );
}

/// Bytes both ways: the script offers bytes this viewer reads and releases,
/// which revokes the offer, and reads the bytes this viewer offers, as it
/// would the files a FileInput holds.
async fn bytes_both_ways(client: &UiRuntimeClient) {
    let offered = ask(client, json!({"operation":"offer"})).await;
    let reference: agent_first_ui::UiBytesRef =
        serde_json::from_value(offered["reference"].clone()).unwrap();
    assert_eq!(reference.media_type, "text/plain");
    assert_eq!(reference.size_bytes, Some(11));
    assert_eq!(
        client.read_all(&reference, 1024).await.unwrap().as_ref(),
        b"hello bytes"
    );
    client.release(&reference);
    until(&mut client.subscribe_values(), |values| {
        held(values, "revoked") == Some(json!(true))
    })
    .await;

    let offer = client
        .offer_bytes(
            agent_first_ui::UiBytesSource::Memory(bytes::Bytes::from_static(b"from the viewer")),
            "text/plain",
        )
        .unwrap();
    assert_eq!(
        ask(
            client,
            json!({"operation":"read", "ref_id":offer.reference().ref_id})
        )
        .await,
        json!({"text":"from the viewer"})
    );
}

fn launch_request(program: &Path, arguments: &Value) -> Value {
    let fixture = fixtures().join("script-provider");
    json!({
        "event_protocol": {"version": "1.0"}, "provider_slug":"inspector", "ui_kind_slug":"inventory", "context":"script-work",
        "page_directory_path":fixture.join("page"), "program_path":program,
        "arguments":arguments,
        "environment_secret":{"EXPLICIT_CREDENTIAL_SECRET":"fixture-explicit-credential"},
        "gated":true, "bytes_policy":{"max_bytes":1024, "media_types":["text/plain"]},
        "declaration":{"contract":"inspector.inventory", "requires": {"version": "1.0"}, "schemas":{"state":"schemas/state.json", "action":"schemas/action.json", "reply":"schemas/reply.json"}, "default_panel":"inventory", "panels":[{"id":"inventory","title":"Inventory","reads_focus":["inspector:item"], "requests_focus":["inspector:item"]}]}
    })
}

pub(super) async fn run(program: &Path, arguments: &Value) {
    let rig = Rig::new();
    let request = launch_request(program, arguments);
    let mut child = rig
        .provider_command(&request)
        .env("AFUI_PARENT_CANARY_SECRET", "must-not-reach-script")
        .spawn()
        .unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let ready = tokio::time::timeout(Duration::from_secs(10), output.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ready: Value = serde_json::from_str(&ready).unwrap();
    assert_eq!(ready["progress"]["phase"], "serving");
    assert!(!ready.to_string().contains("fixture-explicit-credential"));
    let id = ready["progress"]["session_id"].as_str().unwrap();
    let entry = agent_first_ui::find_session_in(&rig.sessions, id)
        .unwrap()
        .unwrap();
    let listed = rig
        .command()
        .args(["host", "list", "--context", "script-work"])
        .output()
        .await
        .unwrap();
    assert!(listed.status.success());
    let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(
        listed["result"]["sessions"][0]["declaration"]["contract"],
        "inspector.inventory"
    );
    let client = UiRuntimeClient::connect(
        &entry.endpoint.logical_url_secret().unwrap(),
        "script-fixture-host",
        agent_first_ui::UiParticipantRole::Host(
            agent_first_ui::UiHostOffer::default().with_focus(Default::default()),
        ),
    )
    .unwrap();
    // The session is gated: the first message a viewer that starts from
    // nothing hears is the full state the script handed it.
    let mut started = client.subscribe_events();
    until(&mut client.subscribe_connection(), |state| {
        *state == ConnectionState::Live
    })
    .await;
    assert_eq!(
        next_message(&mut started).await,
        json!({"started":"script-fixture-host"})
    );
    let state = state_where(&client, |state| state["credential_received"] == true).await;
    assert_eq!(state["ambient_present"], false);
    let html = reqwest::get(&entry.endpoint.logical_url_secret().unwrap())
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(html.contains("runtime.js"));
    assert_eq!(
        reqwest::get(format!(
            "{}runtime.js",
            entry.endpoint.logical_url_secret().unwrap()
        ))
        .await
        .unwrap()
        .status(),
        200
    );
    assert_eq!(
        reqwest::get(format!(
            "{}../provider.py",
            entry.endpoint.logical_url_secret().unwrap()
        ))
        .await
        .unwrap()
        .status(),
        404
    );
    let mut earlier = client
        .request_value(&json!({"operation":"defer", "payload":{"text":"first"}}))
        .await
        .unwrap();
    assert_eq!(
        earlier.progress_json::<Value>().await.unwrap().unwrap(),
        json!({"waiting":true})
    );
    let reply = client
        .request_value(&json!({"operation":"echo", "payload":{"text":"你好"}}))
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(reply, json!({"text":"你好"}));
    assert_eq!(
        earlier.json::<Value>().await.unwrap(),
        json!({"text":"first"})
    );
    let error = client
        .request_value(&json!({"operation":"refuse"}))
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
    let selection: UiFocusValues = [("inspector:item".into(), json!("item-1"))].into();
    client.push_focus(selection).unwrap();
    state_where(&client, |state| {
        state["selection"]["inspector:item"] == "item-1"
    })
    .await;
    let mut events = client.subscribe_events();
    let mut cancellation = client
        .request_value(&json!({"operation":"wait_cancel"}))
        .await
        .unwrap();
    assert_eq!(
        cancellation
            .progress_json::<Value>()
            .await
            .unwrap()
            .unwrap(),
        json!({"waiting": true})
    );
    cancellation.cancel();
    assert_eq!(
        cancellation.json::<Value>().await.unwrap_err().code(),
        "ui_request_cancelled"
    );
    loop {
        if let ClientEvent::Message(payload) = events.recv().await.unwrap() {
            let payload: Value = serde_json::from_slice(&payload.data).unwrap();
            assert!(payload["cancelled"].is_number());
            break;
        }
    }
    both_namespaces(&client).await;
    heard_from_the_viewer(&client).await;
    host_requests_end_without_an_answer(&client).await;
    watched_keys_and_their_watchers(&client).await;
    the_script_asks_a_viewer(&client).await;
    bytes_both_ways(&client).await;
    let mut requests = client.subscribe_host_requests();
    assert_eq!(
        client
            .request_value(&json!({"operation":"navigate"}))
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap(),
        json!({"requested":true})
    );
    // Hold the first window open, then acknowledge each request once.
    until(&mut requests, |requests| requests.len() == 32).await;
    let mut answered = std::collections::BTreeSet::new();
    while answered.len() < 40 {
        let pending = until(&mut requests, |requests| {
            requests
                .iter()
                .any(|request| !answered.contains(&request.request_id))
        })
        .await;
        for request in pending {
            if answered.insert(request.request_id.clone()) {
                client
                    .answer_host_request(
                        &request.request_id,
                        Ok(agent_first_ui::wire::HostResult::focus(true)),
                    )
                    .unwrap();
            }
        }
    }
    let result: Value = serde_json::from_str(&output.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(result["result"]["code"], "script_ended");
    assert!(child.wait().await.unwrap().success());
    assert!(
        agent_first_ui::find_session_in(&rig.sessions, id)
            .unwrap()
            .is_none()
    );
    client.close();
}

#[allow(dead_code)]
pub(super) async fn close_reaps_provider(program: &Path, arguments: &Value) {
    let rig = Rig::new();
    let request = launch_request(program, arguments);
    // Closing a surface also stops and reaps a script that has not exited.
    let mut another = rig.start(&request);
    let mut another_output = BufReader::new(another.stdout.take().unwrap()).lines();
    let ready: Value =
        serde_json::from_str(&another_output.next_line().await.unwrap().unwrap()).unwrap();
    let another_id = ready["progress"]["session_id"].as_str().unwrap();
    let entry = agent_first_ui::find_session_in(&rig.sessions, another_id)
        .unwrap()
        .unwrap();
    let observer = UiRuntimeClient::connect(
        &entry.endpoint.logical_url_secret().unwrap(),
        "close-script-fixture",
        agent_first_ui::UiParticipantRole::host(),
    )
    .unwrap();
    let state = state_where(&observer, |state| state["process_id"].is_number()).await;
    let closed = rig
        .command()
        .args(["session", "close", another_id])
        .output()
        .await
        .unwrap();
    assert!(closed.status.success());
    assert!(another.wait().await.unwrap().success());
    assert!(
        agent_first_ui::find_session_in(&rig.sessions, another_id)
            .unwrap()
            .is_none()
    );
    #[cfg(unix)]
    {
        let process_id = i32::try_from(state["process_id"].as_i64().unwrap()).unwrap();
        // SAFETY: signal 0 only checks that the reaped fixture child is gone.
        assert_eq!(unsafe { libc::kill(process_id, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }
    #[cfg(not(unix))]
    let _state = state;
    observer.close();
}
