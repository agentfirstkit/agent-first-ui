//! Contract checks shared by the script SDK conformance suite.
#![cfg(all(feature = "web", feature = "template"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use serde_json::{Value, json};

const LAUNCH: &str = include_str!("../spec/afui-script-v1/launch-configuration.schema.json");
const EVENTS: &str = include_str!("../spec/afui-script-v1/event.schema.json");
const CASES: &str = include_str!("../spec/afui-script-v1/conformance-cases.json");

#[test]
fn launch_schema_requires_the_protocol_and_selects_the_renderer() {
    let schema: Value = serde_json::from_str(LAUNCH).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let mut launch = json!({
        "event_protocol": {"version": "1.0"},
        "provider_slug": "inspector",
        "ui_kind_slug": "inventory",
        "context": "project-one",
        "program_path": "/usr/bin/python3",
        "page_directory_path": "/project/page",
        "declaration": {
            "contract": "inspector.inventory",
            "requires": {"version": "1.0"},
            "default_panel": "main",
            "panels": [{"id": "main", "title": "Inventory"}]
        }
    });
    validator.validate(&launch).unwrap();
    launch["gated"] = json!(true);
    launch["bytes_policy"] = json!({"max_bytes": 1024, "media_types": ["text/plain"]});
    validator.validate(&launch).unwrap();
    launch["event_protocol"] = json!({"version": "2.0"});
    assert!(!validator.is_valid(&launch));
    launch["event_protocol"] = json!({"version": "1.0"});
    launch["renderer"] = json!("view");
    assert!(!validator.is_valid(&launch));
    launch
        .as_object_mut()
        .unwrap()
        .remove("page_directory_path");
    assert!(!validator.is_valid(&launch));
    launch["declaration"]["contract"] = json!("afui.view");
    // A View renderer gates every viewer itself.
    assert!(!validator.is_valid(&launch));
    launch.as_object_mut().unwrap().remove("gated");
    validator.validate(&launch).unwrap();
}

#[test]
fn event_schema_compiles_for_each_renderer_and_direction() {
    let schema: Value = serde_json::from_str(EVENTS).unwrap();
    let cases: Value = serde_json::from_str(CASES).unwrap();
    assert_eq!(cases["event_protocol"], json!({"version": "1.0"}));
    let root = jsonschema::validator_for(&schema).unwrap();
    for case in cases["cases"].as_array().unwrap() {
        for event in case["events"].as_array().unwrap() {
            assert!(schema["$defs"][event.as_str().unwrap()].is_object());
        }
    }
    let request = json!({
        "kind": "progress",
        "trace": {},
        "progress": {
            "event": "request", "request_id": 1, "participant_id": "viewer",
            "payload": null, "future_field": {"enabled": true}
        }
    });
    root.validate(&request).unwrap();
    let refusal = json!({
        "kind": "progress",
        "trace": {},
        "progress": {
            "event": "participant_refused", "participant_id": "inspector",
            "error": {
                "code": "ui_panel_undeclared", "message": "unknown panel",
                "class": "not_found", "retryable": false,
                "details": {"panel": "other", "declared": ["main"]}
            }
        }
    });
    root.validate(&refusal).unwrap();
    let mut roster = json!({
        "kind": "progress", "trace": {}, "progress": {"event": "participants", "participants": [
            {"participant_id": "renderer", "role": {"viewer": {"panel": "main", "locale": "en-US",
              "implements": {"version": "1.0", "extensions": {"chart": "1.0"}}}},
              "remote": true, "connected": true, "visibility": "visible", "caller": "program", "content": null},
            {"participant_id": "host", "role": {"host": {"focus": {"dispositions": {"item": ["new"]}},
              "open_external": {}}}, "remote": true, "connected": true, "visibility": "unknown",
              "caller": "person", "content": "provider-owned"}
        ]}
    });
    root.validate(&roster).unwrap();
    roster["progress"]["participants"][0]["role"]["host"] = json!({});
    assert!(!root.is_valid(&roster));
    let mut flattened = refusal.clone();
    let body = flattened["progress"].as_object_mut().unwrap();
    let error = body.remove("error").unwrap();
    body.extend(error.as_object().unwrap().clone());
    assert!(!root.is_valid(&flattened));
    for group in [
        "pageToScript",
        "pageFromScript",
        "viewToScript",
        "viewFromScript",
    ] {
        let directional = json!({
            "$schema": schema["$schema"],
            "$defs": schema["$defs"],
            "$ref": format!("#/$defs/{group}"),
        });
        let validator = jsonschema::validator_for(&directional).unwrap();
        assert_eq!(validator.is_valid(&request), group == "pageToScript");
    }
}

#[test]
fn host_requests_name_one_method_and_answer_in_its_shape() {
    let schema: Value = serde_json::from_str(EVENTS).unwrap();
    let directional = |group: &str| {
        jsonschema::validator_for(&json!({
            "$schema": schema["$schema"],
            "$defs": schema["$defs"],
            "$ref": format!("#/$defs/{group}"),
        }))
        .unwrap()
    };
    let frame = |progress: Value| json!({"kind": "progress", "trace": {}, "progress": progress});
    for group in ["pageFromScript", "viewFromScript"] {
        let from_script = directional(group);
        for valid in [
            json!({"event": "host_request", "request_id": 1,
                "method": {"focus": {"values": {"demo:item": "a"}, "panel": "inventory"}}}),
            json!({"event": "host_request", "request_id": 2,
                "method": {"open_external": {"url": "https://example.com/"}}}),
            json!({"event": "host_cancel", "request_id": 2}),
        ] {
            assert!(
                from_script.is_valid(&frame(valid.clone())),
                "{group}: {valid}"
            );
        }
        for invalid in [
            json!({"event": "host_request", "request_id": 1, "method": {}}),
            json!({"event": "host_request", "request_id": 1, "method": {"no_such_method": {}}}),
            json!({"event": "host_request", "request_id": 1, "method": {
                "focus": {"values": {}}, "open_external": {"url": "https://example.com/"}}}),
            json!({"event": "host_request", "request_id": 1, "method": {"focus": {}}}),
            json!({"event": "host_request", "request_id": 1, "method": {"open_external": {}}}),
        ] {
            assert!(
                !from_script.is_valid(&frame(invalid.clone())),
                "{group}: {invalid}"
            );
        }
    }
    for group in ["pageToScript", "viewToScript"] {
        let to_script = directional(group);
        for valid in [
            json!({"event": "host_result", "request_id": 1, "result": {"focus": {"accepted": true}}}),
            json!({"event": "host_result", "request_id": 2, "result": {"open_external": {}}}),
            json!({"event": "host_result", "request_id": 2, "error": {
                "code": "ui_request_unsupported", "message": "no host answers it",
                "retryable": false, "class": "unsupported"}}),
        ] {
            assert!(
                to_script.is_valid(&frame(valid.clone())),
                "{group}: {valid}"
            );
        }
        assert!(!to_script.is_valid(&frame(json!({"event": "host_result", "request_id": 1}))));
    }
}

/// Whom a value or a message is for is one choice, the same for both; the
/// script's requests to participants and its bytes travel only in their direction.
#[test]
fn audiences_requests_to_participants_and_bytes_validate_in_their_direction() {
    let schema: Value = serde_json::from_str(EVENTS).unwrap();
    let directional = |group: &str| {
        jsonschema::validator_for(&json!({
            "$schema": schema["$schema"],
            "$defs": schema["$defs"],
            "$ref": format!("#/$defs/{group}"),
        }))
        .unwrap()
    };
    let frame = |progress: Value| json!({"kind": "progress", "trace": {}, "progress": progress});
    let page_from = directional("pageFromScript");
    for valid in [
        json!({"event": "value", "key": "k", "payload": 1}),
        json!({"event": "value", "key": "k", "payload": 1, "audience": {"all": {}}}),
        json!({"event": "value", "key": "k", "payload": 1, "audience": {"watching": {"key": "k"}}}),
        json!({"event": "message", "payload": 1, "audience": {"watching": {"key": "k"}}}),
        json!({"event": "message", "payload": 1, "audience": {"participant": {"participant_id": "v"}}}),
        json!({"event": "start_participant", "participant_id": "v", "payload": {}}),
        json!({"event": "participant_request", "request_id": 1, "participant_id": "v", "payload": {}, "timeout_ms": 1000}),
        json!({"event": "participant_cancel", "request_id": 1}),
        json!({"event": "bytes_offer", "offer_id": 1, "media_type": "text/plain",
            "source": {"memory": {"data_base64": "aGk="}}, "revoke_on_release": true}),
        json!({"event": "bytes_offer", "offer_id": 2, "media_type": "text/plain",
            "source": {"file": {"path": "/srv/notes.txt"}}}),
        json!({"event": "bytes_offer", "offer_id": 3, "media_type": "text/plain",
            "source": {"growing": {"sequential": true}}}),
        json!({"event": "bytes_append", "offer_id": 3, "data_base64": "aGk="}),
        json!({"event": "bytes_finish", "offer_id": 3}),
        json!({"event": "bytes_withdraw", "offer_id": 3}),
        json!({"event": "bytes_read", "read_id": 1, "participant_id": "v", "ref_id": "r", "offset": 0, "max_len": 16}),
        json!({"event": "bytes_read_cancel", "read_id": 1}),
        json!({"event": "bytes_release", "participant_id": "v", "ref_id": "r"}),
    ] {
        assert!(page_from.is_valid(&frame(valid.clone())), "{valid}");
    }
    for invalid in [
        json!({"event": "value", "key": "k", "payload": 1, "audience": "watching"}),
        json!({"event": "value", "key": "k", "payload": 1, "audience": {"watching": {}}}),
        json!({"event": "message", "payload": 1, "audience": {"all": {}, "participant": {"participant_id": "v"}}}),
        json!({"event": "message", "payload": 1, "audience": {"everyone": {}}}),
        json!({"event": "participant_request", "request_id": 1, "participant_id": "v", "payload": {}}),
        json!({"event": "bytes_offer", "offer_id": 1, "media_type": "text/plain", "source": {"tape": {}}}),
    ] {
        assert!(!page_from.is_valid(&frame(invalid.clone())), "{invalid}");
    }
    let page_to = directional("pageToScript");
    for valid in [
        json!({"event": "watched", "keys": ["k"]}),
        json!({"event": "participant_progress", "request_id": 1, "payload": {}}),
        json!({"event": "participant_result", "request_id": 1, "payload": null}),
        json!({"event": "participant_result", "request_id": 1, "error": {
            "code": "ui_request_timeout", "message": "no answer in time", "retryable": false}}),
        json!({"event": "bytes_offered", "offer_id": 1, "reference": {
            "ref_id": "b1", "media_type": "text/plain", "size_bytes": 2}}),
        json!({"event": "bytes_revoked", "offer_id": 1}),
        json!({"event": "bytes_chunk", "read_id": 1, "data_base64": "aGk=", "end": true}),
    ] {
        assert!(page_to.is_valid(&frame(valid.clone())), "{valid}");
    }
    assert!(!page_to.is_valid(&frame(
        json!({"event": "participant_result", "request_id": 1})
    )));
    assert!(!page_to.is_valid(&frame(json!({"event": "bytes_chunk", "read_id": 1}))));
    // A View renderer draws its own participants: no watched keys, gate or requests to them.
    let view_from = directional("viewFromScript");
    let view_to = directional("viewToScript");
    assert!(
        view_from.is_valid(&frame(json!({"event": "bytes_read", "read_id": 1,
        "participant_id": "v", "ref_id": "r", "offset": 0, "max_len": 16})))
    );
    assert!(
        view_to.is_valid(&frame(json!({"event": "bytes_chunk", "read_id": 1,
        "data_base64": "", "end": true})))
    );
    assert!(!view_from.is_valid(&frame(
        json!({"event": "participant_request", "request_id": 1,
        "participant_id": "v", "payload": {}, "timeout_ms": 1000})
    )));
    assert!(!view_from.is_valid(&frame(
        json!({"event": "start_participant", "participant_id": "v", "payload": {}})
    )));
    assert!(!view_to.is_valid(&frame(json!({"event": "watched", "keys": []}))));
}

#[path = "support/script_host.rs"]
mod script_host;

#[tokio::test]
async fn host_handles_provider_eof_and_rejects_an_unsupported_protocol() {
    use std::path::Path;

    for renderer in ["page", "view"] {
        let rig = script_host::Rig::new();
        let mut request =
            script_host::Rig::request(renderer, Path::new("/bin/sh"), json!(["-c", "exit 0"]));
        let (status, events) = rig.run(&request).await;
        assert!(status.success(), "{events:?}");
        let session_id = events[0]["progress"]["session_id"].as_str().unwrap();
        assert_eq!(events.last().unwrap()["result"]["code"], "script_ended");
        assert!(
            agent_first_ui::find_session_in(&rig.sessions, session_id)
                .unwrap()
                .is_none()
        );

        request["arguments"] = json!(["-c", "exit 7"]);
        let (status, events) = rig.run(&request).await;
        assert!(!status.success(), "{events:?}");
        let session_id = events[0]["progress"]["session_id"].as_str().unwrap();
        assert_eq!(
            events.last().unwrap()["error"]["code"],
            "script_provider_failed"
        );
        assert!(
            agent_first_ui::find_session_in(&rig.sessions, session_id)
                .unwrap()
                .is_none()
        );

        request["event_protocol"] = json!({"version": "2.0"});
        let (status, events) = rig.run(&request).await;
        assert!(!status.success(), "{events:?}");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["error"]["code"], "script_protocol_unsupported");
    }
}

#[path = "support/script_page.rs"]
mod script_page;
#[path = "support/script_view.rs"]
mod script_view;

fn relayed(program: &std::path::Path, arguments: &[Value]) -> Vec<Value> {
    let relay = script_host::fixtures().join("script-sdk/relay.py");
    let mut command = vec![json!("-B"), json!(relay), json!(program)];
    command.extend_from_slice(arguments);
    command
}

#[tokio::test]
async fn reference_provider_runs_both_interactive_scenarios_through_the_relay() {
    let python = script_host::python_executable();
    for (renderer, fixture) in [("page", "script-provider"), ("view", "script-view")] {
        let provider = script_host::fixtures().join(fixture).join("provider.py");
        let arguments = json!(relayed(&python, &[json!("-B"), json!(provider)]));
        let scenario = async {
            if renderer == "page" {
                script_page::run(&python, &arguments).await;
            } else {
                script_view::run(&python, &arguments).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(30), scenario)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn relay_injects_future_events_and_checks_child_frames_through_the_real_host() {
    let python = script_host::python_executable();
    let probe = script_host::fixtures().join("script-sdk/probe.py");
    let request = script_host::Rig::request(
        "page",
        &python,
        json!(relayed(&python, &[json!("-B"), json!(probe)])),
    );
    let rig = script_host::Rig::new();
    let (status, events) = rig.run(&request).await;
    assert!(status.success(), "{events:?}");
    assert_eq!(events.len(), 3);
    assert_eq!(
        events[1]["log"]["message"],
        "oversized frame rejected locally"
    );
    assert_eq!(events[2]["result"]["response"]["probe"], "ok");
}

async fn run_full_sdk(program: &std::path::Path, prefix: &[Value]) {
    let python = script_host::python_executable();
    let arguments = |mode: &str| {
        let mut args = prefix.to_vec();
        args.push(json!(mode));
        args
    };
    let through_relay = |mode: &str| json!(relayed(program, &arguments(mode)));
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        script_page::run(&python, &through_relay("page")).await;
        script_view::run(&python, &through_relay("view")).await;
        script_page::close_reaps_provider(program, &json!(arguments("page"))).await;
    })
    .await
    .unwrap();

    let rig = script_host::Rig::new();
    let mut request = script_host::Rig::request("page", &python, through_relay("probe"));
    let (status, events) = rig.run(&request).await;
    assert!(status.success(), "{events:?}");
    assert_eq!(events.len(), 5);
    assert_eq!(
        events[1]["log"]["message"],
        "oversized frame rejected locally"
    );
    assert_eq!(events[2]["log"]["message"], "structured logger");
    assert_eq!(events[3]["log"]["credential_secret"], "***");
    assert!(
        !events
            .iter()
            .any(|event| event.to_string().contains("fixture-logging-canary"))
    );
    assert_eq!(events[4]["result"]["response"]["probe"], "ok");

    request["arguments"] = through_relay("fail");
    let (status, events) = rig.run(&request).await;
    assert!(!status.success(), "{events:?}");
    let id = events[0]["progress"]["session_id"].as_str().unwrap();
    assert_eq!(
        events.last().unwrap()["error"]["code"],
        "script_provider_failed"
    );
    assert!(
        agent_first_ui::find_session_in(&rig.sessions, id)
            .unwrap()
            .is_none()
    );

    request["event_protocol"] = json!({"version": "2.0"});
    let (status, events) = rig.run(&request).await;
    assert!(!status.success(), "{events:?}");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["error"]["code"], "script_protocol_unsupported");
}

#[tokio::test]
#[ignore = "requires the Python AFDATA SDK"]
async fn python_provider_sdk() {
    let python = script_host::python_executable();
    let provider = script_host::fixtures().join("script-sdk/python_provider.py");
    run_full_sdk(&python, &[json!("-B"), json!(provider)]).await;
}

#[tokio::test]
#[ignore = "requires the Python AFDATA SDK"]
async fn python_provider_sdk_example() {
    use agent_first_ui::runtime_client::{ConnectionState, UiRuntimeClient};
    use tokio::io::{AsyncBufReadExt, BufReader};

    let python = script_host::python_executable();
    let fixture_root = script_host::fixtures().join("../..");
    let sdk = fixture_root.join("python");
    let data = fixture_root.join("../agent-first-data/python");
    let request = script_host::Rig::request(
        "view",
        &python,
        json!([
            "-B",
            "-c",
            "import runpy, sys; sys.path[:0] = sys.argv[1:3]; runpy.run_path(sys.argv[3], run_name='__main__')",
            sdk,
            data,
            sdk.join("examples/background_task.py"),
        ]),
    );
    let rig = script_host::Rig::new();
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let mut child = rig.start(&request);
        let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
        let ready: Value =
            serde_json::from_str(&stdout.next_line().await.unwrap().unwrap()).unwrap();
        let session_id = ready["progress"]["session_id"].as_str().unwrap();
        let session = agent_first_ui::find_session_in(&rig.sessions, session_id)
            .unwrap()
            .unwrap();
        let client = UiRuntimeClient::connect(
            &session.endpoint.logical_url_secret().unwrap(),
            "observer",
            agent_first_ui::UiParticipantRole::Viewer {
            panel: None,
            locale: None,
            implements: Some(agent_first_ui::UiContract::new(agent_first_ui::view::catalog_version())),
        },
        )
        .unwrap();
        client
            .subscribe_connection()
            .wait_for(|state| *state == ConnectionState::Live)
            .await
            .unwrap();
        let action = |name: &str| {
            json!({
                "name":name,"source_component_id":name,"timestamp":"2026-01-01T00:00:00Z","context":{}
            })
        };
        let mut task = client.request_value(&action("submit")).await.unwrap();
        assert_eq!(
            task.progress_json::<Value>().await.unwrap().unwrap()["code"],
            "working"
        );
        assert_eq!(task.json::<Value>().await.unwrap()["code"], "completed");
        assert!(
            agent_first_ui::find_session_in(&rig.sessions, session_id)
                .unwrap()
                .unwrap()
                .waits_for_decision
        );
        let confirmed = client.request_value(&action("confirm")).await.unwrap();
        assert_eq!(
            confirmed.json::<Value>().await.unwrap()["code"],
            "confirmed"
        );
        assert!(
            !agent_first_ui::find_session_in(&rig.sessions, session_id)
                .unwrap()
                .unwrap()
                .waits_for_decision
        );
        assert!(
            rig.command()
                .args(["session", "close", session_id])
                .output()
                .await
                .unwrap()
                .status
                .success()
        );
        assert!(child.wait().await.unwrap().success());
    })
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "requires Go"]
async fn go_provider_sdk() {
    let temporary = tempfile::tempdir().unwrap();
    let binary = temporary.path().join("provider");
    let build = std::process::Command::new("go")
        .args(["build", "-o"])
        .arg(&binary)
        .arg("./internal/conformance")
        .current_dir(script_host::fixtures().join("../../go"))
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );

    run_full_sdk(&binary, &[]).await;
}

#[tokio::test]
#[ignore = "requires the built TypeScript SDK"]
async fn typescript_provider_sdk() {
    let output = std::process::Command::new("node")
        .args(["-p", "process.execPath"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let node = std::path::PathBuf::from(String::from_utf8(output.stdout).unwrap().trim());
    let provider = script_host::fixtures().join("../../typescript/tests/provider.mjs");
    run_full_sdk(&node, &[json!(provider)]).await;
}

fn executable_on_path(name: &str) -> String {
    let output = std::process::Command::new("/bin/sh")
        .args(["-c", "command -v \"$1\"", "sh", name])
        .output()
        .unwrap();
    assert!(output.status.success(), "{name} is required");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[tokio::test]
#[ignore = "requires the Bash AFDATA toolkit"]
async fn bash_provider_sdk() {
    let python = script_host::python_executable();
    let fixture = script_host::fixtures().join("script-sdk/bash_provider.sh");
    let command = relayed(
        std::path::Path::new("/bin/bash"),
        &[json!(fixture), json!(executable_on_path("afdata"))],
    );
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        script_view::run_serial(&python, &json!(command)),
    )
    .await
    .unwrap();
}

/// The Bash helper drawing a gated page: the full state it hands a viewer that
/// starts from nothing, a shared value it publishes, the viewer list, the
/// values a viewer sets and the messages it sends, a request it answers, host
/// requests, values and messages for one viewer, every viewer or a key's
/// watchers, its requests to a viewer, and bytes both ways.
#[tokio::test]
#[ignore = "requires the Bash AFDATA toolkit"]
async fn bash_provider_sdk_page() {
    use agent_first_ui::runtime_client::{
        ClientEvent, ClientValues, ConnectionState, UiRuntimeClient, json_value,
    };
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::sync::broadcast::Receiver;

    fn held(values: &ClientValues, key: &str) -> Option<Value> {
        values
            .get(key)
            .and_then(|value| serde_json::from_slice(&value.payload.data).ok())
    }

    /// The next event `pick` accepts, skipping the rest.
    async fn next<T>(
        events: &mut Receiver<ClientEvent>,
        pick: impl Fn(ClientEvent) -> Option<T>,
    ) -> T {
        loop {
            if let Some(picked) = pick(events.recv().await.unwrap()) {
                return picked;
            }
        }
    }

    fn message(event: ClientEvent) -> Option<Value> {
        match event {
            ClientEvent::Message(payload) => Some(serde_json::from_slice(&payload.data).unwrap()),
            _ => None,
        }
    }

    let mut request = script_host::Rig::request(
        "page",
        std::path::Path::new("/bin/bash"),
        json!([
            script_host::fixtures().join("script-sdk/bash_page_provider.sh"),
            executable_on_path("afdata"),
        ]),
    );
    request["gated"] = json!(true);
    request["bytes_policy"] = json!({"max_bytes": 1024, "media_types": ["text/plain"]});
    let rig = script_host::Rig::new();
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let mut child = rig.start(&request);
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        let ready: Value =
            serde_json::from_str(&output.next_line().await.unwrap().unwrap()).unwrap();
        let id = ready["progress"]["session_id"].as_str().unwrap();
        let entry = agent_first_ui::find_session_in(&rig.sessions, id)
            .unwrap()
            .unwrap();
        let client = UiRuntimeClient::connect(
            &entry.endpoint.logical_url_secret().unwrap(),
            "bash-viewer",
            agent_first_ui::UiParticipantRole::viewer(),
        )
        .unwrap();
        // The session is gated: the first message a viewer that starts from
        // nothing hears is the full state the script handed it.
        let mut events = client.subscribe_events();
        assert_eq!(
            next(&mut events, message).await,
            json!({"started": "bash-viewer"})
        );
        let mut values = client.subscribe_values();
        let wait_for = |values: &mut tokio::sync::watch::Receiver<ClientValues>,
                        key: &'static str,
                        expected: Value| {
            let mut values = values.clone();
            async move {
                values
                    .wait_for(|values| held(values, key).as_ref() == Some(&expected))
                    .await
                    .unwrap();
            }
        };
        wait_for(
            &mut values,
            "shelf",
            json!({"shared": true, "handoff_secret": "canary"}),
        )
        .await;
        wait_for(
            &mut values,
            "roster",
            json!([{
                "participant_id":"bash-viewer", "role": {"viewer": {}}, "remote": true,
                "connected": true, "visibility": "unknown", "caller": "person", "content": null,
            }]),
        )
        .await;
        client
            .set_value("pointer", json_value(&json!({"x": 1})).unwrap())
            .unwrap();
        wait_for(&mut values, "pointers", json!(["pointer"])).await;
        client
            .send_message(json_value(&json!({"note": "hello"})).unwrap())
            .await
            .unwrap();
        wait_for(&mut values, "heard", json!({"note": "hello"})).await;
        assert_eq!(
            client
                .request_value(&json!({"echo": 1, "handoff_secret": "canary"}))
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap(),
            json!({"echo": 1, "handoff_secret": "canary"})
        );
        // Host requests: a link no host of the session opens comes back
        // unsupported; a focus request the script withdraws reaches the host
        // and leaves it unanswered.
        let host = UiRuntimeClient::connect(
            &entry.endpoint.logical_url_secret().unwrap(),
            "bash-host",
            agent_first_ui::UiParticipantRole::Host(
                agent_first_ui::UiHostOffer::default().with_focus(Default::default()),
            ),
        )
        .unwrap();
        host.subscribe_connection()
            .wait_for(|state| *state == ConnectionState::Live)
            .await
            .unwrap();
        let ask = |payload: Value| {
            let client = &client;
            async move {
                client
                    .request_value(&payload)
                    .await
                    .unwrap()
                    .json::<Value>()
                    .await
                    .unwrap()
            }
        };
        assert_eq!(
            ask(json!({"host": "link"})).await,
            json!({"code": "ui_request_unsupported", "class": "unsupported"})
        );
        let mut requests = host.subscribe_host_requests();
        assert_eq!(ask(json!({"host": "hold"})).await, json!({"held": true}));
        let open = requests
            .wait_for(|requests| !requests.is_empty())
            .await
            .unwrap()
            .clone();
        let agent_first_ui::wire::host_method::Method::Focus(focus) = &open[0].method else {
            panic!("a focus request");
        };
        assert_eq!(focus.focus_values().unwrap()["demo:item"], "item-0");
        assert_eq!(
            ask(json!({"host": "release"})).await,
            json!({"released": true})
        );
        requests.wait_for(Vec::is_empty).await.unwrap();
        assert!(held(&values.borrow(), "answered").is_none());

        // A value for one viewer reaches only that viewer: the host hears the
        // message to every viewer sent after it, and no such value.
        let mut host_events = host.subscribe_events();
        assert_eq!(
            ask(json!({"operation": "mine"})).await,
            json!({"published": true})
        );
        wait_for(&mut values, "mine", json!({"for": "bash-viewer"})).await;
        assert_eq!(
            ask(json!({"operation": "announce"})).await,
            json!({"announced": true})
        );
        assert_eq!(next(&mut events, message).await, json!({"to": "all"}));
        assert_eq!(next(&mut host_events, message).await, json!({"to": "all"}));
        assert!(held(&host.subscribe_values().borrow(), "mine").is_none());

        // The keys the participants watch reach the script, which publishes a
        // watched value when its key enters them; a message to the watchers
        // of a key reaches the viewer watching it.
        let ticket = client.watch_key("ticket").unwrap();
        client
            .subscribe_watched_values()
            .wait_for(|values| held(values, "ticket") == Some(json!({"watched": "ticket"})))
            .await
            .unwrap();
        assert_eq!(
            ask(json!({"operation": "notify"})).await,
            json!({"notified": true})
        );
        assert_eq!(next(&mut events, message).await, json!({"to": "ticket"}));
        drop(ticket);

        // The script asks this viewer: its progress and answer reach the
        // script, and a request the script withdraws reaches it as cancelled.
        let asked = client
            .request_value(&json!({"operation": "ask"}))
            .await
            .unwrap();
        let pick_request = |event| match event {
            ClientEvent::Request {
                request_id,
                payload,
            } => Some((
                request_id,
                serde_json::from_slice::<Value>(&payload.data).unwrap(),
            )),
            _ => None,
        };
        let (request_id, question) = next(&mut events, pick_request).await;
        assert_eq!(question, json!({"question": "answer"}));
        client
            .progress_request(&request_id, json_value(&json!({"thinking": true})).unwrap())
            .unwrap();
        client
            .finish_request(
                &request_id,
                Ok(json_value(&json!({"answer": "console"})).unwrap()),
            )
            .unwrap();
        assert_eq!(
            asked.json::<Value>().await.unwrap(),
            json!({"answer": "console", "progress": [{"thinking": true}]})
        );
        let asked = client
            .request_value(&json!({"operation": "ask_withdraw"}))
            .await
            .unwrap();
        let (request_id, question) = next(&mut events, pick_request).await;
        assert_eq!(question, json!({"question": "withdraw"}));
        next(&mut events, |event| match event {
            ClientEvent::RequestCancelled {
                request_id: cancelled,
            } if cancelled == request_id => Some(()),
            _ => None,
        })
        .await;
        assert_eq!(
            asked.json::<Value>().await.unwrap(),
            json!({"withdrawn": true})
        );

        // Bytes both ways: the script offers bytes this viewer reads and
        // releases, which revokes the offer, and reads, over several chunks,
        // the bytes this viewer offers.
        let offered = ask(json!({"operation": "offer"})).await;
        let reference: agent_first_ui::UiBytesRef =
            serde_json::from_value(offered["reference"].clone()).unwrap();
        assert_eq!(reference.media_type, "text/plain");
        assert_eq!(reference.size_bytes, Some(11));
        assert_eq!(
            client.read_all(&reference, 1024).await.unwrap().as_ref(),
            b"hello bytes"
        );
        client.release(&reference);
        wait_for(&mut values, "revoked", json!(true)).await;
        let offer = client
            .offer_bytes(
                agent_first_ui::UiBytesSource::Memory(bytes::Bytes::from_static(
                    b"from the viewer",
                )),
                "text/plain",
            )
            .unwrap();
        assert_eq!(
            ask(json!({"operation": "read", "ref_id": offer.reference().ref_id})).await,
            json!({"text": "from the viewer"})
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
    })
    .await
    .unwrap();
}

#[tokio::test]
#[ignore = "requires the Bash AFDATA toolkit"]
async fn bash_provider_sdk_example() {
    use agent_first_ui::runtime_client::{ClientEvent, UiRuntimeClient};
    use tokio::io::{AsyncBufReadExt, BufReader};

    let request = script_host::Rig::request(
        "view",
        std::path::Path::new("/bin/bash"),
        json!([
            script_host::fixtures().join("../../bash/examples/approval.sh"),
            executable_on_path("afdata"),
        ]),
    );
    let rig = script_host::Rig::new();
    tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let mut child = rig.start(&request);
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        let ready: Value = serde_json::from_str(&output.next_line().await.unwrap().unwrap()).unwrap();
        let id = ready["progress"]["session_id"].as_str().unwrap();
        let entry = agent_first_ui::find_session_in(&rig.sessions, id).unwrap().unwrap();
        let client = UiRuntimeClient::connect(&entry.endpoint.logical_url_secret().unwrap(), "approver", agent_first_ui::UiParticipantRole::Viewer {
            panel: None,
            locale: None,
            implements: Some(agent_first_ui::UiContract::new(agent_first_ui::view::catalog_version())),
        }).unwrap();
        let mut events = client.subscribe_events();
        loop {
            if let ClientEvent::Message(payload) = events.recv().await.unwrap() {
                let view: Value = serde_json::from_slice(&payload.data).unwrap();
                if view.to_string().contains("Approve this item?") {
                    break;
                }
            }
        }
        loop {
            let entry = agent_first_ui::find_session_in(&rig.sessions, id).unwrap().unwrap();
            if entry.waits_for_decision {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let mut approval = client.request_value(&json!({
            "name": "approve", "source_component_id": "approve", "timestamp": "2026-01-01T00:00:00Z", "context": {}
        })).await.unwrap();
        assert_eq!(approval.progress_json::<Value>().await.unwrap().unwrap()["code"], "acknowledging");
        assert_eq!(approval.json::<Value>().await.unwrap()["code"], "approved");
        assert!(child.wait().await.unwrap().success());
        let ended: Value = serde_json::from_str(&output.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(ended["result"]["code"], "script_ended");
        assert!(agent_first_ui::find_session_in(&rig.sessions, id).unwrap().is_none());
    }).await.unwrap();
}
