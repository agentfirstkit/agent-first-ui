//! `afui show ask` through the real CLI, its private registry and typed runtime, without opening a window.
#![cfg(all(feature = "web", feature = "template", feature = "cli"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "support/launch.rs"]
mod launch;

#[path = "support/owned_child.rs"]
mod owned_child;

use std::process::Stdio;
use std::time::Duration;

use agent_first_ui::UiSessionEntry;
use owned_child::SpawnOwned;
use serde_json::Value;
use test_support::RuntimeClient;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::time::timeout;

/// Session files use the BLAKE3 hash of the opaque ID as their filename stem.
fn file_key(session_id: &str) -> String {
    blake3::hash(session_id.as_bytes()).to_hex().to_string()
}

const OPTIONS: &str =
    r#"[{"id":"retry","label":"Retry","description":"Run again"},{"id":"stop","label":"Stop"}]"#;
const BUDGET: Duration = Duration::from_secs(10);

/// The `ask` template's input for one question, in the shape the old flags built.
fn ask_data(question: &str, options: &str, extra: &[&str]) -> String {
    let options: Value = serde_json::from_str(options).unwrap_or(Value::Null);
    let mut asked = serde_json::json!({"id":"question","question":question,"options":options});
    if extra.contains(&"--multiple") {
        asked["multiple"] = true.into();
    }
    if extra.contains(&"--no-custom") {
        asked["allow_custom"] = false.into();
    }
    serde_json::json!({"questions":[asked]}).to_string()
}

struct Question {
    child: Child,
    config: tempfile::TempDir,
    _workspace: tempfile::TempDir,
    entry: UiSessionEntry,
}

impl Question {
    async fn start(extra: &[&str]) -> Self {
        let config = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_afui"))
            .args([
                "show",
                "ask",
                "--data",
                &ask_data("接下来？ <script>ignored</script>", OPTIONS, extra),
            ])
            .env(
                agent_first_ui::LAUNCH_FILE_ENV,
                launch::configuration(config.path()),
            )
            .args(["--mode", "hosted"])
            .current_dir(workspace.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut line = String::new();
        timeout(
            BUDGET,
            BufReader::new(child.stderr.take().unwrap()).read_line(&mut line),
        )
        .await
        .unwrap()
        .unwrap();
        let ready: Value = serde_json::from_str(&line).expect("ready progress event");
        assert_eq!(ready["kind"], "progress", "{ready}");
        assert_eq!(ready["progress"]["phase"], "show_ready");
        assert_eq!(ready["progress"]["mode"], "hosted");
        assert!(ready["progress"].get("link_url").is_none());
        assert!(!line.contains("<script>"));
        let id = ready["progress"]["session_id"].as_str().unwrap();
        let entry: UiSessionEntry = serde_json::from_slice(
            &std::fs::read(
                config
                    .path()
                    .join("sessions")
                    .join(format!("{}.json", file_key(id))),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(entry.waits_for_decision);
        Self {
            child,
            config,
            _workspace: workspace,
            entry,
        }
    }

    async fn client(&self) -> RuntimeClient {
        let mut client = RuntimeClient::connect_view(
            &self.entry.endpoint.logical_url_secret().unwrap(),
            "ask-test",
        )
        .await
        .unwrap();
        let messages = client.opening_messages().await.unwrap();
        let components = messages[1]["update_components"]["components"]
            .as_array()
            .unwrap();
        assert_eq!(
            components.iter().find(|c| c["id"] == "choices_0").unwrap()["options"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert!(
            components.iter().find(|c| c["id"] == "question_0").unwrap()["text"]
                .as_str()
                .unwrap()
                .contains("<script>")
        );
        client
    }

    async fn result(self) -> Value {
        let output = timeout(BUDGET, self.child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let result: Value = serde_json::from_slice(&output.stdout).expect("one result on stdout");
        assert_eq!(result["kind"], "result");
        assert_eq!(result["trace"], serde_json::json!({}));
        assert_eq!(
            std::fs::read_dir(self.config.path().join("sessions"))
                .unwrap()
                .filter(|item| item
                    .as_ref()
                    .unwrap()
                    .path()
                    .extension()
                    .is_none_or(|e| e != "ended"))
                .count(),
            0
        );
        result["result"].clone()
    }
}

fn submit(chosen: &[(&str, Option<&str>)], text: Option<&str>) -> Value {
    let choice = chosen.first().map(|(id, _)| *id);
    action(
        "submit",
        serde_json::json!({"answers":[{"choice":choice,"text":text.unwrap_or("")}]}),
    )
}

/// What the page reports when a button is pressed.
fn action(name: &str, context: Value) -> Value {
    serde_json::json!({"name":name,"source_component_id":name,"timestamp":"2026-01-01T00:00:00Z","context":context})
}

#[tokio::test]
async fn invalid_answer_can_be_corrected_and_option_is_resolved_on_server() {
    let question = Question::start(&[]).await;
    let mut client = question.client().await;
    let rejected = client
        .request::<_, ()>(&submit(&[("forged", None)], None))
        .await
        .unwrap_err();
    assert_eq!(rejected.code(), Some("submit_invalid"));
    assert!(rejected.to_string().contains("/context/answers/0/choice"));
    client
        .request::<_, ()>(&submit(&[("retry", Some("先看一下日志"))], None))
        .await
        .unwrap();
    let result = question.result().await;
    assert_eq!(result["code"], "show_completed");
    assert_eq!(
        result["contract"],
        serde_json::json!({"name":"ask","version":"1.0"})
    );
    assert_eq!(
        result["result"]["answers"],
        serde_json::json!([{
            "question_id": "question",
            "selected": [{"option_id": "retry", "label": "Retry"}],
            "text": null
        }])
    );
}

#[tokio::test]
async fn custom_answer_is_exact_and_empty_or_oversized_text_does_not_complete() {
    let question = Question::start(&[]).await;
    let mut client = question.client().await;
    for text in [" \n".to_owned(), "x".repeat(16385), " ".repeat(16385)] {
        let error = client
            .request::<_, ()>(&submit(&[], Some(&text)))
            .await
            .unwrap_err();
        // 6000 characters of three bytes are within the limit in characters, and
        // blank words are no answer either way.
        assert_eq!(error.code(), Some("submit_invalid"), "{}", text.len());
        assert!(error.to_string().contains("/context/answers/0"));
    }
    let text = "  我想试试另一种办法\n ";
    client
        .request::<_, ()>(&submit(&[], Some(text)))
        .await
        .unwrap();
    let result = question.result().await;
    assert_eq!(
        result["result"]["answers"][0]["selected"],
        serde_json::json!([])
    );
    assert_eq!(result["result"]["answers"][0]["text"], text);
}

#[tokio::test]
async fn disabled_custom_input_is_enforced_on_server_and_cancel_has_no_answer() {
    let question = Question::start(&["--no-custom"]).await;
    let mut client = question.client().await;
    let error = client
        .request::<_, ()>(&submit(&[("retry", None)], Some("own words")))
        .await
        .unwrap_err();
    assert_eq!(error.code(), Some("submit_invalid"));
    assert!(error.to_string().contains("/context/answers/0/text"));
    client
        .request::<_, ()>(&action("cancel", serde_json::json!({})))
        .await
        .unwrap();
    let result = question.result().await;
    assert_eq!(result["code"], "show_completed");
    assert_eq!(result["action"]["name"], "cancel");
    assert_eq!(
        result["result"],
        serde_json::json!({"cancelled": true, "answers": []})
    );
}

#[tokio::test]
async fn externally_ending_the_session_returns_closed_without_an_answer() {
    let question = Question::start(&[]).await;
    let output = Command::new(env!("CARGO_BIN_EXE_afui"))
        .args(["session", "close", &question.entry.session_id])
        .env(
            agent_first_ui::LAUNCH_FILE_ENV,
            launch::configuration(question.config.path()),
        )
        .output()
        .await
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let closed: Value = serde_json::from_slice(&output.stdout).unwrap();
    agent_first_data::assert_strict_event(&closed).unwrap();
    assert_eq!(closed["result"]["code"], "session_close_requested");
    assert_eq!(
        closed["result"]["session_id"],
        question.entry.session_id.as_str()
    );
    let result = question.result().await;
    assert_eq!(result["code"], "show_closed");
    assert!(result.get("result").is_none());
}

#[test]
fn malformed_requests_fail_before_creating_a_session_or_echoing_input() {
    for options in [
        "private-canary",
        r#"[{"id":"x","label":"X","extra":"private-canary"}]"#,
    ] {
        let config = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
            .args(["show", "ask", "--data", &ask_data("Question", options, &[])])
            .env(
                agent_first_ui::LAUNCH_FILE_ENV,
                launch::configuration(config.path()),
            )
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let event: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(event["error"]["code"], "data_invalid");
        assert!(!String::from_utf8_lossy(&output.stderr).contains("private-canary"));
        assert!(!config.path().join("sessions").exists());
    }
}

#[tokio::test]
async fn several_questions_answer_together_with_choices_and_notes() {
    let questions = r#"[
        {"id":"scope","question":"修哪些？","multiple":true,"options":[{"id":"readme","label":"README","recommended":true},{"id":"subject","label":"Subject"}]},
        {"id":"when","question":"什么时候发布？","allow_custom":false,"options":[{"id":"now","label":"Now"},{"id":"later","label":"Later"}]}
    ]"#;
    let context = r#"[{"type":"paragraph","text":"审查结果"},{"type":"list","items":["一","二"]},{"type":"code","text":"afui ask"}]"#;
    let config = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_afui"))
        .args([
            "show",
            "ask",
            "--data",
            &format!(r#"{{"context":{context},"questions":{questions}}}"#),
        ])
        .env(
            agent_first_ui::LAUNCH_FILE_ENV,
            launch::configuration(config.path()),
        )
        .args(["--mode", "hosted"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut line = String::new();
    timeout(
        BUDGET,
        BufReader::new(child.stderr.take().unwrap()).read_line(&mut line),
    )
    .await
    .unwrap()
    .unwrap();
    let ready: Value = serde_json::from_str(&line).unwrap();
    let id = ready["progress"]["session_id"].as_str().unwrap();
    let entry: UiSessionEntry = serde_json::from_slice(
        &std::fs::read(
            config
                .path()
                .join("sessions")
                .join(format!("{}.json", file_key(id))),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(entry.subject.as_deref(), Some("修哪些？"));
    let mut client =
        RuntimeClient::connect_view(&entry.endpoint.logical_url_secret().unwrap(), "ask-test")
            .await
            .unwrap();
    let messages = client.opening_messages().await.unwrap();
    let components = messages[1]["update_components"]["components"]
        .as_array()
        .unwrap();
    assert_eq!(
        components
            .iter()
            .filter(|c| c["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("question_")))
            .count(),
        2
    );
    assert_eq!(
        components
            .iter()
            .filter(|c| c["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("context_")))
            .count(),
        3
    );
    let error = client
        .request::<_, ()>(&action(
            "submit",
            serde_json::json!({"answers":[{"choice":"readme","text":""}]}),
        ))
        .await
        .unwrap_err();
    assert_eq!(error.code(), Some("submit_invalid"));
    assert!(
        error.to_string().contains("/context/answers"),
        "{}",
        error.to_string()
    );
    client.request::<_, ()>(&action("submit", serde_json::json!({"answers":[{"choice":["subject","readme"],"text":"还有 skill"},{"choice":"now","text":""}]}))).await.unwrap();
    let output = timeout(BUDGET, child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        result["result"]["result"]["answers"],
        serde_json::json!([
            {"question_id": "scope", "selected": [
                {"option_id": "subject", "label": "Subject"},
                {"option_id": "readme", "label": "README"}
            ], "text": "还有 skill"},
            {"question_id": "when", "selected": [{"option_id": "now", "label": "Now"}], "text": null}
        ])
    );
}

/// The background worker is handed the question on stdin, so its text never
/// sits in a process listing, and it leaves the caller's process group, so a
/// caller that kills its own group on a timeout does not take the question
/// with it.
#[cfg(unix)]
#[test]
fn a_detached_worker_keeps_the_question_out_of_argv_and_leaves_the_callers_group() {
    let config = tempfile::tempdir().unwrap();
    let started = std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
        .args([
            "show",
            "ask",
            "--data",
            &ask_data("canary-question-text", OPTIONS, &[]),
        ])
        .arg("--detach")
        .env(
            agent_first_ui::LAUNCH_FILE_ENV,
            launch::configuration(config.path()),
        )
        .args(["--mode", "hosted"])
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let started: Value = serde_json::from_slice(&started.stdout).unwrap();
    let id = started["result"]["session_id"].as_str().unwrap().to_owned();
    let owner = agent_first_ui_entry(config.path(), &id).owner_pid;
    let _background = BackgroundOwner(owner);

    let ps = |field: &str, pid: u32| {
        let output = std::process::Command::new("ps")
            .args(["-o", &format!("{field}="), "-p", &pid.to_string()])
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let arguments = ps("args", owner);
    assert!(!arguments.contains("--mode"), "{arguments}");
    assert!(!arguments.is_empty(), "the worker is running");
    assert!(
        !arguments.contains("canary-question-text"),
        "the question must not be in the worker's arguments: {arguments}"
    );
    assert_ne!(
        ps("pgid", owner),
        ps("pgid", std::process::id()),
        "the worker must not share the caller's process group"
    );
}

#[tokio::test]
async fn a_detached_question_is_collected_later_exactly_once() {
    let config = tempfile::tempdir().unwrap();
    let launch = agent_first_ui::UiLaunchFile {
        config_directory_path: Some(config.path().to_owned()),
        sessions_directory_path: Some(config.path().join("sessions")),
        ..Default::default()
    }
    .write_temporary()
    .unwrap();
    let afui = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
            .args(args)
            .env(agent_first_ui::LAUNCH_FILE_ENV, launch.path())
            .output()
            .unwrap()
    };
    let started = afui(&[
        "show",
        "ask",
        "--data",
        &ask_data("Next?", OPTIONS, &[]),
        "--detach",
    ]);
    assert!(started.status.success(), "{started:?}");
    let started: Value = serde_json::from_slice(&started.stdout).unwrap();
    assert_eq!(started["result"]["code"], "show_started");
    let id = started["result"]["session_id"].as_str().unwrap().to_owned();

    let pending = afui(&["session", "wait", &id, "--timeout-s", "1"]);
    let pending: Value = serde_json::from_slice(&pending.stdout).unwrap();
    assert_eq!(pending["result"]["code"], "show_pending");
    assert!(pending["result"]["waiting_s"].as_u64().is_some());

    let entry = agent_first_ui_entry(config.path(), &id);
    let mut background = BackgroundOwner(entry.owner_pid);
    let mut client =
        RuntimeClient::connect_view(&entry.endpoint.logical_url_secret().unwrap(), "ask-test")
            .await
            .unwrap();
    let _state: Option<Value> = client.opening_state().await.unwrap();
    client
        .request::<_, ()>(&submit(&[("stop", None)], None))
        .await
        .unwrap();

    let answered = timeout(BUDGET, async {
        loop {
            let output = afui(&["session", "wait", &id, "--timeout-s", "1"]);
            assert!(output.status.success(), "{output:?}");
            let value: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
            if value["result"]["code"] != "show_pending" {
                return value;
            }
        }
    })
    .await
    .unwrap();
    background.0 = 0;
    assert_eq!(answered["result"]["code"], "show_completed");
    assert_eq!(
        answered["result"]["result"]["answers"][0]["selected"][0]["option_id"],
        "stop"
    );
    let again = afui(&["session", "wait", &id]);
    assert_eq!(again.status.code(), Some(1));
    let again: Value = serde_json::from_slice(&again.stderr).unwrap();
    assert_eq!(again["error"]["code"], "show_not_found");
}

#[tokio::test]
async fn retired_registry_opt_out_cannot_hide_a_registered_question() {
    let config = tempfile::tempdir().unwrap();
    let launch = agent_first_ui::UiLaunchFile {
        config_directory_path: Some(config.path().to_owned()),
        sessions_directory_path: Some(config.path().join("sessions")),
        ..Default::default()
    }
    .write_temporary()
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_afui"));
    command
        .args(["show", "ask", "--data", &ask_data("Question", OPTIONS, &[])])
        .env("AFUI_NO_REGISTRY", "1");
    let (mut child, entry) = read_snapshot_fixture(command, launch.path(), config.path()).await;
    assert!(entry.waits_for_decision);
    child.kill().await.unwrap();
}

/// A `hosted` delivery is reachable only through its registry entry. When
/// that entry cannot be written the question fails at once, rather than
/// waiting for an answer nobody can find a way to give.
#[test]
fn a_session_delivery_whose_listing_cannot_be_written_fails_instead_of_waiting() {
    let config = tempfile::tempdir().unwrap();
    // A file where the config directory should be: nothing can be created
    // under it, on every platform.
    let not_a_directory = config.path().join("not-a-directory");
    std::fs::write(&not_a_directory, "").unwrap();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
        .args(["show", "ask", "--data", &ask_data("Question", OPTIONS, &[])])
        .args(["--mode", "hosted"])
        .env(
            agent_first_ui::LAUNCH_FILE_ENV,
            launch::configuration_in(config.path(), &not_a_directory),
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_owned()
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() > deadline {
            panic!("a session nobody can reach must fail, not wait");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty());
    let event: Value = serde_json::from_slice(&output.stderr).unwrap();
    agent_first_data::assert_strict_event(&event).unwrap();
    assert_eq!(event["error"]["code"], "show_io");
}

/// A detached question is collected through the registry, so without one
/// there is nothing `ask wait` could ever find. Refused before anything starts.
#[test]
fn detaching_without_a_registry_is_refused_before_anything_starts() {
    let config = tempfile::tempdir().unwrap();
    std::fs::write(config.path().join("sessions"), "blocked").unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
        .args(["show", "ask", "--data", &ask_data("Question", OPTIONS, &[])])
        .args(["--mode", "window", "--detach"])
        .env(
            agent_first_ui::LAUNCH_FILE_ENV,
            launch::configuration(config.path()),
        )
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty());
    let event: Value = serde_json::from_slice(&output.stderr).unwrap();
    agent_first_data::assert_strict_event(&event).unwrap();
    assert_eq!(event["error"]["code"], "show_detach_unavailable");
    assert!(!config.path().join("shows").exists());
    assert!(config.path().join("sessions").is_file());
}

#[test]
fn negative_wait_timeout_is_rejected_before_reading_or_collecting_an_answer() {
    let config = tempfile::tempdir().unwrap();
    let directory = config.path().join("shows");
    std::fs::create_dir(&directory).unwrap();
    let id = "abcdef0123456789";
    let result = directory.join(format!("{}.json", file_key(id)));
    std::fs::write(&result, r#"{"result":{"code":"show_closed"}}"#).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
        .args(["session", "wait", id, "--timeout-s", "-1"])
        .env(
            agent_first_ui::LAUNCH_FILE_ENV,
            launch::configuration(config.path()),
        )
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let event: Value = serde_json::from_slice(&output.stderr).unwrap();
    agent_first_data::assert_strict_event(&event).unwrap();
    assert!(event["error"]["code"].as_str().unwrap().starts_with("cli_"));
    assert!(
        result.exists(),
        "invalid invocations must not collect an answer"
    );
}

#[test]
fn a_detached_result_handoff_survives_the_session_leaving_the_registry() {
    let config = tempfile::tempdir().unwrap();
    let directory = config.path().join("shows");
    std::fs::create_dir(&directory).unwrap();
    let id = "reviewer/会话-7";
    let marker =
        std::fs::File::create_new(directory.join(format!("{}.pending", file_key(id)))).unwrap();
    marker.lock().unwrap();
    let wait = || {
        std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
            .args(["session", "wait", id, "--timeout-s", "1"])
            .env(
                agent_first_ui::LAUNCH_FILE_ENV,
                launch::configuration(config.path()),
            )
            .output()
            .unwrap()
    };
    let pending = wait();
    assert!(pending.status.success(), "{pending:?}");
    let pending: Value = serde_json::from_slice(&pending.stdout).unwrap();
    assert_eq!(pending["result"]["code"], "show_pending");
    std::fs::write(
        directory.join(format!("{}.json", file_key(id))),
        r#"{"result":{"code":"show_closed"}}"#,
    )
    .unwrap();
    drop(marker);
    let completed = wait();
    assert!(completed.status.success(), "{completed:?}");
    let completed: Value = serde_json::from_slice(&completed.stdout).unwrap();
    assert_eq!(completed["result"]["code"], "show_closed");
    let collected = wait();
    assert_eq!(collected.status.code(), Some(1));
    let collected: Value = serde_json::from_slice(&collected.stderr).unwrap();
    assert_eq!(collected["error"]["code"], "show_not_found");
}

/// `--timeout-s 0` is spelled the same as no timeout: wait until the
/// question ends, rather than return at once as a zero-second wait would.
#[test]
fn a_zero_wait_timeout_waits_until_the_question_ends() {
    let config = tempfile::tempdir().unwrap();
    let directory = config.path().join("shows");
    std::fs::create_dir(&directory).unwrap();
    let id = "abcdef0123456789";
    let marker =
        std::fs::File::create_new(directory.join(format!("{}.pending", file_key(id)))).unwrap();
    marker.lock().unwrap();
    let mut wait = std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
        .args(["session", "wait", id, "--timeout-s", "0"])
        .env(
            agent_first_ui::LAUNCH_FILE_ENV,
            launch::configuration(config.path()),
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_owned()
        .unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    assert!(
        wait.try_wait().unwrap().is_none(),
        "a zero timeout must keep waiting while the question is open"
    );
    std::fs::write(
        directory.join(format!("{}.json", file_key(id))),
        r#"{"result":{"code":"show_closed"}}"#,
    )
    .unwrap();
    drop(marker);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while wait.try_wait().unwrap().is_none() {
        if std::time::Instant::now() > deadline {
            panic!("the wait must end once the question has");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let output = wait.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let collected: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(collected["result"]["code"], "show_closed");
}

fn agent_first_ui_entry(config: &std::path::Path, id: &str) -> UiSessionEntry {
    serde_json::from_slice(
        &std::fs::read(
            config
                .join("sessions")
                .join(format!("{}.json", file_key(id))),
        )
        .unwrap(),
    )
    .unwrap()
}

/// Stop a detached fixture if an assertion fails before it submits an answer.
struct BackgroundOwner(u32);

impl Drop for BackgroundOwner {
    fn drop(&mut self) {
        if self.0 == 0 {
            return;
        }
        #[cfg(unix)]
        // SAFETY: the pid comes from the worker this fixture started.
        unsafe {
            libc::kill(self.0 as libc::pid_t, libc::SIGTERM);
        }
        #[cfg(windows)]
        {
            let _stopped = std::process::Command::new("taskkill")
                .args(["/PID", &self.0.to_string(), "/F"])
                .output();
        }
    }
}

async fn ask_resource(url: &str, relative: &str) -> (String, Vec<u8>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (authority, path) = url
        .strip_prefix("http://")
        .unwrap()
        .split_once('/')
        .unwrap();
    let mut socket = tokio::net::TcpStream::connect(authority).await.unwrap();
    socket
        .write_all(
            format!(
                "GET /{path}{relative} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    timeout(BUDGET, socket.read_to_end(&mut response))
        .await
        .unwrap()
        .unwrap();
    let boundary = response
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .unwrap();
    (
        String::from_utf8_lossy(&response[..boundary]).into_owned(),
        response[boundary + 4..].to_vec(),
    )
}

#[tokio::test]
async fn a_snapshot_restores_what_a_person_typed_without_the_original_data_source() {
    use agent_first_ui::runtime_client::{UiRuntimeClient, json_value};
    use agent_first_ui::{UiLaunchFile, UiRestoreFile};
    use serde_json::json;

    let config = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let launch_path = config.path().join("launch.json");
    let mut launch = UiLaunchFile {
        sessions_directory_path: Some(config.path().join("sessions")),
        config_directory_path: Some(config.path().to_owned()),
        ..UiLaunchFile::default()
    };
    std::fs::write(&launch_path, serde_json::to_vec(&launch).unwrap()).unwrap();
    let mut first = Command::new(env!("CARGO_BIN_EXE_afui"));
    first
        .args(["show", "ask", "--data-env", "AFUI_TEST_REQUEST"])
        .env(
            "AFUI_TEST_REQUEST",
            ask_data("Review the plan?", OPTIONS, &[]),
        )
        .current_dir(workspace.path());
    let (mut first, entry) = launch_for_snapshot(first, &launch_path).await;
    let mut viewer = RuntimeClient::connect_view(
        &entry.endpoint.logical_url_secret().unwrap(),
        "original-page",
    )
    .await
    .unwrap();
    let messages = viewer.opening_messages().await.unwrap();
    let components = messages[1]["update_components"].clone();
    let mut typed = messages[0]["update_data_model"]["value"].clone();
    typed["answers"][0]["text"] = json!("Unsubmitted text");
    let editor = UiRuntimeClient::connect(
        &entry.endpoint.logical_url_secret().unwrap(),
        "typist",
        agent_first_ui::UiParticipantRole::Viewer {
            panel: None,
            locale: None,
            implements: Some(agent_first_ui::UiContract::new(
                agent_first_ui::view::catalog_version(),
            )),
        },
    )
    .unwrap();
    let mut heard = editor.subscribe_events();
    // The edit is taken once the session has started this viewer.
    timeout(BUDGET, async {
        loop {
            if let agent_first_ui::runtime_client::ClientEvent::Message(_) =
                heard.recv().await.unwrap()
            {
                break;
            }
        }
    })
    .await
    .unwrap();
    editor
        .send_message(
            json_value(&json!({"edit": {
                "path": "/answers/0/text", "value": "Unsubmitted text", "revision": 0, "number": 1
            }}))
            .unwrap(),
        )
        .await
        .unwrap();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let saved = timeout(BUDGET, async {
        loop {
            let saved: agent_first_ui::UiSnapshot = http
                .post(format!(
                    "{}__afui/snapshot",
                    entry.endpoint.logical_url_secret().unwrap()
                ))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            if saved
                .restore
                .as_ref()
                .and_then(|restore| restore.state.as_ref())
                .and_then(|state| state["edits"].get("surface"))
                == Some(&json!([{"path": "/answers/0/text", "value": "Unsubmitted text"}]))
            {
                break saved.restore.unwrap();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the snapshot records what was typed");
    editor.close();
    first.kill().await.unwrap();
    first.wait().await.unwrap();

    let path = workspace.path().join("restore.json");
    let restore_file = UiRestoreFile {
        from_session_id: entry.session_id.clone(),
        state: saved.state,
    };
    std::fs::write(&path, serde_json::to_vec(&restore_file).unwrap()).unwrap();
    launch.restore_file_path = Some(path.clone());
    std::fs::write(&launch_path, serde_json::to_vec(&launch).unwrap()).unwrap();
    let relaunch = saved.relaunch.unwrap();
    assert_eq!(
        std::fs::canonicalize(&relaunch.cwd).unwrap(),
        workspace.path().canonicalize().unwrap()
    );
    assert!(
        relaunch
            .argv
            .windows(2)
            .any(|pair| pair == ["--data-file", "-"])
    );
    let mut inheritor = Command::new(&relaunch.argv[0]);
    let mut second = Command::new(&relaunch.argv[0]);
    second
        .args(&relaunch.argv[1..])
        .current_dir(relaunch.cwd)
        .env_remove("AFUI_TEST_REQUEST");
    let (second, restored) = launch_for_snapshot(second, &launch_path).await;
    assert_eq!(
        restored.restored_from.as_deref(),
        Some(entry.session_id.as_str())
    );
    assert!(
        !path.exists(),
        "the relaunched process consumes its restore file"
    );
    let mut viewer = RuntimeClient::connect_view(
        &restored.endpoint.logical_url_secret().unwrap(),
        "restored-page",
    )
    .await
    .unwrap();
    let messages = viewer.opening_messages().await.unwrap();
    assert_eq!(messages[1]["update_components"], components);
    assert_eq!(messages[0]["update_data_model"]["value"], typed);
    viewer
        .request::<_, ()>(&action(
            "submit",
            json!({"answers":[{"choice":null,"text":"Unsubmitted text"}]}),
        ))
        .await
        .unwrap();
    let output = timeout(BUDGET, second.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        result["result"]["contract"],
        serde_json::json!({"name":"ask","version":"1.0"})
    );
    assert_eq!(
        result["result"]["result"]["answers"][0]["text"],
        "Unsubmitted text"
    );

    // A newly started child inheriting the same launch file can register,
    // but the consumed restore identity does not follow it.
    inheritor.args([
        "show",
        "ask",
        "--data",
        &ask_data("Fresh question", OPTIONS, &[]),
    ]);
    let (mut child, entry) = launch_for_snapshot(inheritor, &launch_path).await;
    assert!(entry.restored_from.is_none());
    child.kill().await.unwrap();
}

async fn launch_for_snapshot(
    command: Command,
    launch_path: &std::path::Path,
) -> (Child, UiSessionEntry) {
    read_snapshot_fixture(command, launch_path, launch_path.parent().unwrap()).await
}

async fn read_snapshot_fixture(
    mut command: Command,
    launch_path: &std::path::Path,
    config_dir: &std::path::Path,
) -> (Child, UiSessionEntry) {
    let mut child = command
        .env(agent_first_ui::LAUNCH_FILE_ENV, launch_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut line = String::new();
    timeout(
        BUDGET,
        BufReader::new(child.stderr.take().unwrap()).read_line(&mut line),
    )
    .await
    .unwrap()
    .unwrap();
    let ready: Value =
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("No readiness event: {line}"));
    assert_eq!(ready["progress"]["phase"], "show_ready", "{line}");
    let entry = agent_first_ui_entry(
        config_dir,
        ready["progress"]["session_id"].as_str().unwrap(),
    );
    (child, entry)
}

/// Both source kinds cross the same parent/worker boundary. Readiness means
/// request and image files are no longer needed by either delivery path.
#[tokio::test]
async fn full_request_sources_survive_detach_and_deleted_inputs() {
    use tokio::io::AsyncWriteExt;
    for source_kind in ["stdin", "file"] {
        for detached in [false, true] {
            for large in [false, true] {
                let config = tempfile::tempdir().unwrap();
                let workspace = tempfile::tempdir().unwrap();
                let image = workspace.path().join("a.png");
                let bytes = hex::decode("89504e470d0a1a0a0000000d4948445200000001000000010804000000b51c0c020000000b4944415478da6364f80f00010501012718e3660000000049454e44ae426082").unwrap();
                std::fs::write(&image, &bytes).unwrap();
                let mut request = serde_json::json!({
                    "context": [
                        {"type": "image", "path": image, "title": "Image A"},
                        {"type": "table", "columns": ["Name", "Value"], "rows": [["A", "<b>plain</b>"]]},
                        {"type": "diff", "text": "@@ -1 +1 @@\n-before\n+after"}
                    ],
                    "questions": [{"id": "answer", "question": "Your assessment?", "options": []}]
                });
                if large {
                    request["questions"] = serde_json::json!((0..8).map(|question| serde_json::json!({
                    "id": format!("answer{question}"), "question": "Your assessment?",
                    "options": (0..32).map(|option| serde_json::json!({"id": format!("option{option}"), "label": "Option", "description": "x".repeat(4096)})).collect::<Vec<_>>()
                })).collect::<Vec<_>>());
                    assert!(
                        request.to_string().len() > agent_first_ui::MAX_UI_RUNTIME_MESSAGE_BYTES
                    );
                }
                let source = workspace.path().join("request.json");
                let text = request.to_string();
                std::fs::write(&source, &text).unwrap();
                let source_arg = if source_kind == "stdin" {
                    "-".to_owned()
                } else {
                    source.display().to_string()
                };
                let mut command = Command::new(env!("CARGO_BIN_EXE_afui"));
                command
                    .args([
                        "show",
                        "ask",
                        "--data-file",
                        &source_arg,
                        "--mode",
                        "hosted",
                    ])
                    .env(
                        agent_first_ui::LAUNCH_FILE_ENV,
                        launch::configuration(config.path()),
                    )
                    .current_dir(workspace.path())
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .kill_on_drop(true);
                if detached {
                    command.arg("--detach");
                }
                let mut child = command.spawn().unwrap();
                if source_kind == "stdin" {
                    child
                        .stdin
                        .take()
                        .unwrap()
                        .write_all(text.as_bytes())
                        .await
                        .unwrap();
                } else {
                    drop(child.stdin.take());
                }
                if large {
                    // A request is bounded as a whole, so one that is too large
                    // is refused, not trimmed.
                    let output = timeout(BUDGET, child.wait_with_output())
                        .await
                        .unwrap()
                        .unwrap();
                    assert!(!output.status.success(), "{output:?}");
                    let text = String::from_utf8_lossy(&output.stderr).into_owned()
                        + &String::from_utf8_lossy(&output.stdout);
                    assert!(text.contains("view_request_too_large"), "{text}");
                    continue;
                }
                let mut child = Some(child);
                let ready = if detached {
                    let output = timeout(BUDGET, child.take().unwrap().wait_with_output())
                        .await
                        .unwrap()
                        .unwrap();
                    assert!(output.status.success(), "{output:?}");
                    serde_json::from_slice::<Value>(&output.stdout).unwrap()["result"].clone()
                } else {
                    let mut line = String::new();
                    timeout(
                        BUDGET,
                        BufReader::new(child.as_mut().unwrap().stderr.take().unwrap())
                            .read_line(&mut line),
                    )
                    .await
                    .unwrap()
                    .unwrap();
                    serde_json::from_str::<Value>(&line).unwrap()["progress"].clone()
                };
                let id = ready["session_id"].as_str().expect("ready session");
                let entry = agent_first_ui_entry(config.path(), id);
                let mut background = BackgroundOwner(if detached { entry.owner_pid } else { 0 });
                std::fs::remove_file(source).unwrap();
                std::fs::remove_file(image).unwrap();
                let mut client = RuntimeClient::connect_view(
                    &entry.endpoint.logical_url_secret().unwrap(),
                    "request-test",
                )
                .await
                .unwrap();
                let messages = client.opening_messages().await.unwrap();
                let components = messages[1]["update_components"]["components"]
                    .as_array()
                    .unwrap();
                let image = components.iter().find(|c| c["id"] == "context_0").unwrap();
                assert_eq!(image["description"], "Image A");
                assert!(image.get("path").is_none());
                // The view names the asset; the session's metadata names the
                // byte offer it is, read after the files themselves are gone.
                assert_eq!(image["url"], "asset:image_0");
                let assets = client.view_assets().await.unwrap();
                let blob = assets["image_0"].url.as_deref().unwrap();
                let (headers, body) =
                    ask_resource(&entry.endpoint.logical_url_secret().unwrap(), blob).await;
                assert!(headers.starts_with("HTTP/1.1 200"), "{headers}");
                assert!(headers.contains("content-type: image/png"));
                assert_eq!(body, bytes);
                assert!(
                    components.iter().find(|c| c["id"] == "context_1").unwrap()["text"]
                        .as_str()
                        .unwrap()
                        .contains("<b>plain</b>")
                );
                assert_eq!(
                    components.iter().find(|c| c["id"] == "context_2").unwrap()["text"],
                    "@@ -1 +1 @@\n-before\n+after"
                );
                let count = if large { 8 } else { 1 };
                client.request::<_, ()>(&action("submit", serde_json::json!({"answers":vec![serde_json::json!({"choice":null,"text":"Looks good"});count]}))).await.unwrap();
                let result = if detached {
                    let output = Command::new(env!("CARGO_BIN_EXE_afui"))
                        .args(["session", "wait", id])
                        .env(
                            agent_first_ui::LAUNCH_FILE_ENV,
                            launch::configuration(config.path()),
                        )
                        .output()
                        .await
                        .unwrap();
                    assert!(output.status.success(), "{output:?}");
                    serde_json::from_slice::<Value>(&output.stdout).unwrap()
                } else {
                    let output = timeout(BUDGET, child.take().unwrap().wait_with_output())
                        .await
                        .unwrap()
                        .unwrap();
                    assert!(output.status.success(), "{output:?}");
                    serde_json::from_slice::<Value>(&output.stdout).unwrap()
                };
                background.0 = 0;
                agent_first_data::assert_strict_event(&result).unwrap();
                agent_first_data::assert_no_lint_findings(&result).unwrap();
                assert_eq!(result["result"]["code"], "show_completed");
                assert_eq!(
                    result["result"]["result"]["answers"][0]["text"],
                    "Looks good"
                );
            }
        }
    }
}

#[test]
fn a_question_that_cannot_be_answered_is_refused_with_the_input_schema() {
    // A question without options needs written words, or there is nothing to answer.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
        .args([
            "show",
            "ask",
            "--data",
            &ask_data("Write", "[]", &["--no-custom"]),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let event: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(event["error"]["code"], "data_invalid");
    assert_eq!(event["error"]["path"], "/questions/0");
    // The old ways of passing a question are not ways any more.
    for args in [
        vec!["show", "ask", "--question", "No"],
        vec!["show", "ask", "--questions", "[]"],
    ] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
    }
}

#[cfg(unix)]
#[test]
fn window_process_failures_are_errors_with_recoverable_codes() {
    for (binary, code) in [
        ("/usr/bin/false", "show_window_wait_failed"),
        ("/usr/bin/true", "show_window_unavailable"),
    ] {
        let config = tempfile::tempdir().unwrap();
        let launch_path = browser_launch_file(config.path(), std::path::Path::new(binary));
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
            .args([
                "show",
                "ask",
                "--data",
                &ask_data("Next?", OPTIONS, &[]),
                "--mode",
                "window",
            ])
            .env(agent_first_ui::LAUNCH_FILE_ENV, launch_path)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty());
        let event: Value = serde_json::from_str(
            String::from_utf8_lossy(&output.stderr)
                .lines()
                .last()
                .unwrap(),
        )
        .unwrap();
        agent_first_data::assert_strict_event(&event).unwrap();
        agent_first_data::assert_no_lint_findings(&event).unwrap();
        assert_eq!(event["kind"], "error");
        assert_eq!(event["error"]["code"], code);
    }
}

#[cfg(unix)]
#[test]
fn a_window_that_loaded_the_question_returns_show_closed() {
    use std::os::unix::fs::PermissionsExt;
    let config = tempfile::tempdir().unwrap();
    let browser = config.path().join("browser.sh");
    std::fs::write(
        &browser,
        r#"#!/bin/sh
for arg in "$@"; do
  case "$arg" in --app=file://*) curl -fsS "$(sed -n 's/.*location\.replace("\(.*\)");.*/\1/p' "${arg#--app=file://}")" >/dev/null || exit 1 ;; esac
done
"#,
    )
    .unwrap();
    std::fs::set_permissions(&browser, std::fs::Permissions::from_mode(0o755)).unwrap();
    let launch_path = browser_launch_file(config.path(), &browser);
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
        .args([
            "show",
            "ask",
            "--data",
            &ask_data("Next?", OPTIONS, &[]),
            "--mode",
            "window",
        ])
        .env(agent_first_ui::LAUNCH_FILE_ENV, launch_path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let event: Value = serde_json::from_slice(&output.stdout).unwrap();
    agent_first_data::assert_strict_event(&event).unwrap();
    assert_eq!(event["result"]["code"], "show_closed");
}

#[cfg(unix)]
fn browser_launch_file(root: &std::path::Path, binary: &std::path::Path) -> std::path::PathBuf {
    let config = serde_json::json!({"browser_binary_path": binary});
    std::fs::write(
        root.join("config.json"),
        serde_json::to_vec(&config).unwrap(),
    )
    .unwrap();
    let path = root.join("launch.json");
    let launch = agent_first_ui::UiLaunchFile {
        config_directory_path: Some(root.to_owned()),
        ..Default::default()
    };
    std::fs::write(&path, serde_json::to_vec(&launch).unwrap()).unwrap();
    path
}

#[path = "support/provider.rs"]
mod test_support;
