//! What one script event, and the whole stream, may do to a served script.
//!
//! The same loop serves a script that draws a page and one that draws View, so
//! each rule is asserted under both renderers. Every `afui` here gets its
//! launch file through its own environment, never this process's.
#![cfg(all(feature = "web", feature = "template"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};

#[path = "support/script_host.rs"]
mod script_host;

use script_host::{Rig, fixtures};

/// The launch configuration for `renderer`, running the event fixture over `events`.
fn request(renderer: &str, events: &Value, extra: Value) -> Value {
    let python = std::process::Command::new("python3")
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .unwrap();
    assert!(
        python.status.success(),
        "Python fixture interpreter is required"
    );
    let python = String::from_utf8(python.stdout).unwrap().trim().to_owned();
    let mut request = Rig::request(
        renderer,
        Path::new(&python),
        json!([
            "-u",
            fixtures().join("script-events/provider.py"),
            events.to_string()
        ]),
    );
    for (key, value) in extra.as_object().unwrap() {
        request[key] = value.clone();
    }
    request
}

fn result() -> Value {
    json!({"kind": "result", "result": {"done": true}, "trace": {}})
}

/// The `code` of every refusal `afui` logged, in order.
fn refusals(events: &[Value]) -> Vec<String> {
    events
        .iter()
        .filter(|event| event["kind"] == "log")
        .filter_map(|event| event["log"]["code"].as_str().map(str::to_owned))
        .collect()
}

fn completed(events: &[Value]) -> bool {
    events
        .iter()
        .any(|event| event["kind"] == "result" && event["result"]["code"] == "script_completed")
}

fn error_of(events: &[Value]) -> Value {
    events
        .iter()
        .find(|event| event["kind"] == "error")
        .unwrap_or_else(|| panic!("an error event in {events:?}"))["error"]
        .clone()
}

#[tokio::test]
async fn a_mistake_in_one_event_refuses_that_event_and_the_session_goes_on_under_either_renderer() {
    for renderer in ["page", "view"] {
        let rig = Rig::new();
        let events = json!([
            {"event": "host_request", "request_id": 5, "method": {"focus": {"values": {"demo:item": "a"}}}},
            // The number does not go up.
            {"event": "host_request", "request_id": 5, "method": {"focus": {"values": {"demo:item": "b"}}}},
            {"event": "no_such_event"},
            // The script was never given request 99.
            {"event": "request_result", "request_id": 99, "payload": {}},
            {"event": "request_progress", "request_id": 99, "payload": {}},
            // Missing what the event needs.
            {"event": "host_request", "request_id": 6},
            // A method AFUI has no such host method for.
            {"event": "host_request", "request_id": 6, "method": {"no_such_method": {}}},
            // More than one method.
            {"event": "host_request", "request_id": 6, "method": {
                "focus": {"values": {}}, "open_external": {"url": "https://example.com/"}}},
            // A method without what its body needs.
            {"event": "host_request", "request_id": 6, "method": {"open_external": {}}},
            // Past the largest identity every JSON reader holds exactly.
            {"event": "host_request", "request_id": 9_007_199_254_740_992_u64, "method": {"focus": {"values": {"demo:item": "c"}}}},
            // The script never opened host request 7; withdrawing request 5 is its own business.
            {"event": "host_cancel", "request_id": 7},
            {"event": "host_cancel", "request_id": 5},
            // The other renderer's events are not this one's.
            {"event": if renderer == "page" { "view" } else { "value" }, "key": "k", "messages": []},
            {"kind": "log", "log": {"level": "info", "message": "still here"}, "trace": {}},
            result(),
        ]);
        let (status, events) = rig.run(&request(renderer, &events, json!({}))).await;
        assert!(status.success(), "{renderer}: {events:?}");
        assert!(
            completed(&events),
            "{renderer}: the session reached the script's result"
        );
        assert_eq!(
            refusals(&events),
            [
                "script_id_not_increasing",
                "script_event_unknown",
                "script_request_unknown",
                "script_request_unknown",
                "script_event_invalid",
                "script_event_invalid",
                "script_event_invalid",
                "script_event_invalid",
                "script_event_invalid",
                "script_request_unknown",
                "script_event_unknown",
            ],
            "{renderer}"
        );
        // The script's own log passes through untouched, after the refusals.
        assert!(
            events
                .iter()
                .any(|event| event["log"]["message"] == "still here"),
            "{renderer}"
        );
    }
}

/// Whom a value or a message is for is written one way, and what the runtime
/// will not do with an event refuses that event alone.
#[tokio::test]
async fn an_audience_is_one_choice_and_a_runtime_refusal_refuses_the_event_alone() {
    let rig = Rig::new();
    let events = json!([
        // An audience is an object with one key, not a word.
        {"event": "value", "key": "k", "payload": 1, "audience": "all"},
        {"event": "value", "key": "k", "payload": 1, "audience": {"watching": {}}},
        {"event": "value", "key": "k", "payload": 1, "audience": {"everyone": {}}},
        {"event": "message", "payload": 1, "audience": {"all": {}, "participant": {"participant_id": "v"}}},
        // A watched value's key is the watched key.
        {"event": "value", "key": "k", "payload": 1, "audience": {"watching": {"key": "other"}}},
        // Nobody of that name is looking.
        {"event": "message", "payload": 1, "audience": {"participant": {"participant_id": "nobody"}}},
        {"event": "start_participant", "participant_id": "nobody", "payload": {}},
        // These are fine: every viewer, and the watchers of a key nobody watches.
        {"event": "value", "key": "k", "payload": 1, "audience": {"all": {}}},
        {"event": "message", "payload": 1, "audience": {"watching": {"key": "k"}}},
        result(),
    ]);
    let (status, events) = rig.run(&request("page", &events, json!({}))).await;
    assert!(status.success() && completed(&events), "{events:?}");
    assert_eq!(
        refusals(&events),
        [
            "script_event_invalid",
            "script_event_invalid",
            "script_event_invalid",
            "script_event_invalid",
            "ui_key_audience",
            "runtime_participant_unknown",
            "runtime_participant_unknown",
        ]
    );
}

/// The script numbers its own requests to participants, reads and offers, each
/// kind rising on its own; naming one it never opened is refused, and one
/// that ended already is not spoken of again.
#[tokio::test]
async fn the_scripts_own_numbers_rise_per_kind_under_either_renderer() {
    for renderer in ["page", "view"] {
        let rig = Rig::new();
        let events = json!([
            {"event": "bytes_offer", "offer_id": 1, "media_type": "text/plain",
                "source": {"memory": {"data_base64": "aGk="}}},
            {"event": "bytes_offer", "offer_id": 1, "media_type": "text/plain",
                "source": {"memory": {"data_base64": "aGk="}}},
            {"event": "bytes_offer", "offer_id": 2, "media_type": "text/plain", "source": {"tape": {}}},
            {"event": "bytes_offer", "offer_id": 2, "media_type": "text/plain",
                "source": {"memory": {"data_base64": "not base64!"}}},
            {"event": "bytes_offer", "offer_id": 2, "media_type": "text/plain",
                "source": {"file": {"path": "relative.txt"}}},
            // Offer 1 was refused for want of a policy; adding to it changes nothing.
            {"event": "bytes_append", "offer_id": 1, "data_base64": "aGk="},
            {"event": "bytes_withdraw", "offer_id": 9},
            {"event": "bytes_read", "read_id": 1, "participant_id": "nobody", "ref_id": "r", "offset": 0, "max_len": 16},
            {"event": "bytes_read", "read_id": 1, "participant_id": "nobody", "ref_id": "r", "offset": 0, "max_len": 16},
            {"event": "bytes_read", "read_id": 2, "participant_id": "nobody", "ref_id": "r", "offset": 0, "max_len": 0},
            {"event": "bytes_read_cancel", "read_id": 3},
            {"event": "bytes_release", "participant_id": "nobody", "ref_id": "r"},
            // A page asks its participants; a View renderer's page answers nothing.
            {"event": "participant_request", "request_id": 1, "participant_id": "nobody", "payload": {}, "timeout_ms": 1000},
            {"event": "participant_request", "request_id": 1, "participant_id": "nobody", "payload": {}, "timeout_ms": 1000},
            {"event": "participant_cancel", "request_id": 5},
            result(),
        ]);
        let (status, events) = rig.run(&request(renderer, &events, json!({}))).await;
        assert!(
            status.success() && completed(&events),
            "{renderer}: {events:?}"
        );
        let bytes = [
            "script_id_not_increasing",
            "script_event_invalid",
            "script_event_invalid",
            "script_event_invalid",
            "script_request_unknown",
            "script_id_not_increasing",
            "script_event_invalid",
            "script_request_unknown",
        ];
        let participants: &[&str] = if renderer == "page" {
            &["script_id_not_increasing", "script_request_unknown"]
        } else {
            &[
                "script_event_unknown",
                "script_event_unknown",
                "script_event_unknown",
            ]
        };
        assert_eq!(
            refusals(&events),
            [&bytes[..], participants].concat(),
            "{renderer}"
        );
    }
}

/// A page chooses its gate; a View renderer gates every viewer itself, so a
/// View launch that names one is refused at the start.
#[tokio::test]
async fn only_a_page_launch_chooses_its_gate() {
    let rig = Rig::new();
    let (status, events) = rig
        .run(&request("page", &json!([result()]), json!({"gated": true})))
        .await;
    assert!(status.success() && completed(&events), "{events:?}");
    let (status, events) = rig
        .run(&request("view", &json!([result()]), json!({"gated": true})))
        .await;
    assert!(!status.success(), "{events:?}");
    assert_eq!(error_of(&events)["code"], "script_provider_failed");
}

#[tokio::test]
async fn a_page_value_without_a_key_is_refused_alone() {
    let rig = Rig::new();
    let events = json!([{"event": "value", "payload": 1}, result()]);
    let (status, events) = rig.run(&request("page", &events, json!({}))).await;
    assert!(status.success() && completed(&events), "{events:?}");
    assert_eq!(refusals(&events), ["script_event_invalid"]);
}

#[cfg(feature = "web")]
#[tokio::test]
async fn a_page_script_publishes_null_and_clears_a_key_as_separate_operations() {
    use agent_first_ui::UiParticipantRole;
    use agent_first_ui::runtime_client::{ConnectionState, UiRuntimeClient};

    let rig = Rig::new();
    let events = json!([
        {"event": "value", "key": "selection", "payload": "ready"},
        {"event": "value", "key": "watched", "payload": "ready", "audience": {"watching": {"key": "watched"}}},
        {"on_request": [
            {"event": "value", "key": "selection", "payload": null},
            {"event": "value", "key": "watched", "payload": null, "audience": {"watching": {"key": "watched"}}}
        ]},
        {"on_request": [
            {"event": "value_clear", "key": "selection"},
            {"event": "value_clear", "key": "watched", "audience": {"watching": {"key": "watched"}}},
            {"event": "value", "key": "retained", "payload": null}
        ]}
    ]);
    let mut child = rig.start(&request("page", &events, json!({})));
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    tokio::time::timeout(Duration::from_secs(10), async {
        let ready: Value =
            serde_json::from_str(&output.next_line().await.unwrap().unwrap()).unwrap();
        let id = ready["progress"]["session_id"].as_str().unwrap();
        let entry = agent_first_ui::find_session_in(&rig.sessions, id)
            .unwrap()
            .unwrap();
        let connect = || {
            UiRuntimeClient::connect(
                &entry.endpoint.logical_url_secret().unwrap(),
                "reviewer",
                UiParticipantRole::viewer(),
            )
            .unwrap()
        };
        let client = connect();
        let mut values = client.subscribe_values();
        client.watch(["watched"]).await.unwrap();
        let mut watched = client.subscribe_watched_values();
        let payload = |value: &agent_first_ui::runtime_client::ClientValue| {
            serde_json::from_slice::<Value>(&value.payload.data).unwrap()
        };
        values
            .wait_for(|table| {
                table
                    .get("selection")
                    .is_some_and(|v| payload(v) == "ready")
            })
            .await
            .unwrap();

        watched
            .wait_for(|table| table.get("watched").is_some_and(|v| payload(v) == "ready"))
            .await
            .unwrap();

        client
            .request_value(&())
            .await
            .unwrap()
            .result()
            .await
            .unwrap();
        values
            .wait_for(|table| table.get("selection").is_some_and(|v| payload(v).is_null()))
            .await
            .unwrap();

        watched
            .wait_for(|table| table.get("watched").is_some_and(|v| payload(v).is_null()))
            .await
            .unwrap();

        client
            .request_value(&())
            .await
            .unwrap()
            .result()
            .await
            .unwrap();
        let before = values
            .wait_for(|table| !table.contains_key("selection") && table.contains_key("retained"))
            .await
            .unwrap()
            .clone();
        assert!(payload(&before["retained"]).is_null());
        watched
            .wait_for(|table| !table.contains_key("watched"))
            .await
            .unwrap();
        client.close();

        let resumed = connect();
        resumed
            .subscribe_connection()
            .wait_for(|state| *state == ConnectionState::Live)
            .await
            .unwrap();
        assert_eq!(*resumed.subscribe_values().borrow(), before);
        resumed.close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn text_that_is_not_json_ends_the_session_under_either_renderer() {
    for renderer in ["page", "view"] {
        let rig = Rig::new();
        let (status, events) = rig
            .run(&request(renderer, &json!(["this is not json"]), json!({})))
            .await;
        assert!(!status.success(), "{renderer}");
        let error = error_of(&events);
        assert_eq!(error["code"], "script_provider_failed", "{renderer}");
        assert_eq!(
            error["message"], "script emitted invalid JSON",
            "{renderer}"
        );
    }
}

#[tokio::test]
async fn a_line_over_the_limit_ends_the_session_under_either_renderer() {
    for renderer in ["page", "view"] {
        let rig = Rig::new();
        let events = json!([{"line_of_bytes": 1024 * 1024 + 1}]);
        let (status, events) = rig.run(&request(renderer, &events, json!({}))).await;
        assert!(!status.success(), "{renderer}");
        let error = error_of(&events);
        assert_eq!(error["code"], "script_provider_failed", "{renderer}");
        assert_eq!(
            error["message"], "script JSONL line exceeds its bound or is not UTF-8",
            "{renderer}"
        );
    }
}

#[tokio::test]
async fn waiting_on_a_person_is_the_sessions_and_holds_under_either_renderer() {
    for renderer in ["page", "view"] {
        for waits in [true, false] {
            let rig = Rig::new();
            let request = request(renderer, &json!([]), json!({"waits_for_decision": waits}));
            let mut child = rig.start(&request);
            let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
            let ready = tokio::time::timeout(Duration::from_secs(10), output.next_line())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let ready: Value = serde_json::from_str(&ready).unwrap();
            assert_eq!(ready["progress"]["phase"], "serving", "{renderer}");
            assert_eq!(ready["progress"]["renderer"], renderer);
            assert_eq!(
                ready["progress"]["event_protocol"],
                json!({"version": "1.0"})
            );
            let id = ready["progress"]["session_id"].as_str().unwrap();
            let entry = agent_first_ui::find_session_in(&rig.sessions, id)
                .unwrap()
                .expect("the session announces itself");
            assert_eq!(entry.waits_for_decision, waits, "{renderer} {waits}");
        }
    }
}

#[tokio::test]
async fn a_script_for_another_event_protocol_is_refused_at_the_start_with_both_versions() {
    let rig = Rig::new();
    for (offered, wording, missing) in [
        (
            Some(json!({"version": "1.1"})),
            "the script is written for script protocol 1.1; afui implements 1.0",
            json!([{"kind": "version", "requires": "1.1", "offered": "1.0"}]),
        ),
        (
            Some(json!({"version": "0.9"})),
            "the script is written for script protocol 0.9; afui implements 1.0",
            json!([{"kind": "version", "requires": "0.9", "offered": "1.0"}]),
        ),
        (
            Some(json!("afui-script-v1")),
            "the launch configuration declares no event_protocol contract; afui implements script protocol 1.0",
            json!([]),
        ),
        (
            None,
            "the launch configuration declares no event_protocol contract; afui implements script protocol 1.0",
            json!([]),
        ),
    ] {
        let mut request = request("page", &json!([]), json!({}));
        match &offered {
            Some(offered) => request["event_protocol"] = offered.clone(),
            None => {
                request.as_object_mut().unwrap().remove("event_protocol");
            }
        }
        let (status, events) = rig.run(&request).await;
        assert!(!status.success());
        // Refused before anything was served: the error is the only event.
        assert_eq!(events.len(), 1, "{events:?}");
        let error = error_of(&events);
        assert_eq!(error["code"], "script_protocol_unsupported");
        assert_eq!(error["message"], wording);
        assert_eq!(error["offered"], json!({"version": "1.0"}));
        assert_eq!(error["missing"], missing);
        let readable = offered.filter(|offered| offered.is_object());
        assert_eq!(error["requires"], readable.unwrap_or(Value::Null));
    }
}

#[tokio::test]
async fn script_roster_matches_runtime_participants_and_visibility() {
    use agent_first_ui::operations::UiCallerKind;
    use agent_first_ui::runtime_client::{ClientHello, UiRuntimeClient, json_value};
    use agent_first_ui::{
        UiContract, UiExpiry, UiFocusDisposition, UiFocusDispositions, UiHostOffer,
        UiParticipantRole, UiParticipantVisibility, UiSession, UiUrlDelivery, UiVersion,
    };

    let rig = Rig::new();
    let launch = request("page", &json!([{"mirror_participants": true}]), json!({}));
    let mut child = rig.start(&launch);
    let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
    let ready = tokio::time::timeout(Duration::from_secs(10), stdout.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ready: Value = serde_json::from_str(&ready).unwrap();
    let entry = agent_first_ui::find_session_in(
        &rig.sessions,
        ready["progress"]["session_id"].as_str().unwrap(),
    )
    .unwrap()
    .unwrap();

    // Connect the same participants to a Rust Provider and a script Provider.
    let (session, runtime) = UiSession::<()>::new("demo", "demo")
        .unwrap()
        .with_declaration(serde_json::from_value(launch["declaration"].clone()).unwrap())
        .unwrap()
        .with_runtime()
        .unwrap();
    let active = session
        .serve(axum::Router::new(), UiUrlDelivery::new(UiExpiry::Never))
        .await
        .unwrap();
    let connect = |url| {
        let viewer = UiRuntimeClient::connect_with_options(
            url,
            "viewer",
            UiParticipantRole::Viewer {
                panel: Some("main".into()),
                locale: Some("en-US".into()),
                implements: Some(
                    UiContract::new(UiVersion::new(1, 1))
                        .with_extension("inspector:chart", UiVersion::new(1, 0)),
                ),
            },
            agent_first_ui::runtime_client::UiRuntimeConnectOptions {
                hello: ClientHello {
                    caller: UiCallerKind::Program,
                    content: Some(
                        json_value(&json!({"visibility": "provider-owned", "id": 17})).unwrap(),
                    ),
                },
            },
        )
        .unwrap();
        let host = UiRuntimeClient::connect_with_options(
            url,
            "host",
            UiParticipantRole::Host(UiHostOffer::default().with_open_external().with_focus(
                UiFocusDispositions::default().with("demo:item", [UiFocusDisposition::Background]),
            )),
            agent_first_ui::runtime_client::UiRuntimeConnectOptions {
                hello: ClientHello {
                    content: Some(json_value(&json!("host content")).unwrap()),
                    ..Default::default()
                },
            },
        )
        .unwrap();
        (viewer, host)
    };
    let (rust_viewer, _rust_host) = connect(active.access_url());
    let (script_viewer, _script_host) = connect(&entry.endpoint.logical_url_secret().unwrap());
    let mut runtime_roster = runtime.subscribe_participants();
    let mut script_values = script_viewer.subscribe_values();

    for visibility in [
        UiParticipantVisibility::Visible,
        UiParticipantVisibility::Hidden,
    ] {
        rust_viewer.set_visibility(visibility).unwrap();
        script_viewer.set_visibility(visibility).unwrap();
        let runtime_roster = tokio::time::timeout(
            Duration::from_secs(10),
            runtime_roster.wait_for(|all| all.len() == 2 && all["viewer"].visibility == visibility),
        )
        .await
        .unwrap()
        .unwrap()
        .clone();
        let expected = runtime_roster.values().map(|viewer| {
            let role = match &viewer.role {
                UiParticipantRole::Viewer { panel, locale, implements } => json!({"viewer": {
                    "panel": panel, "locale": locale, "implements": implements,
                }}),
                UiParticipantRole::Host(offer) => {
                    assert!(offer.open_external);
                    assert!(offer.opens(UiFocusDisposition::Background, ["demo:item"]));
                    json!({"host": {"focus": {"dispositions": {"demo:item": ["background"]}}, "open_external": {}}})
                }
            };
            json!({
                "participant_id": viewer.id, "role": role, "remote": viewer.remote,
                "connected": viewer.connected, "visibility": viewer.visibility,
                "caller": if viewer.caller == UiCallerKind::Program {"program"} else {"person"},
                "content": viewer.content,
            })
        }).collect::<Vec<_>>();
        tokio::time::timeout(
            Duration::from_secs(10),
            script_values.wait_for(|values| {
                values.get("roster").is_some_and(|slot| {
                    let received: Value = serde_json::from_slice(&slot.payload.data).unwrap();
                    received == json!(expected)
                })
            }),
        )
        .await
        .expect("the script sees the complete runtime roster")
        .unwrap();
    }
}
