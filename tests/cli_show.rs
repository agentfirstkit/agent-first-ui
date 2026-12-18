#![cfg(all(feature = "web", feature = "template", feature = "cli"))]
#![allow(clippy::expect_used, clippy::unwrap_used)]

#[path = "support/launch.rs"]
mod launch;

use std::process::Command;

fn help(args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_afui"))
        .args(args)
        .output()
        .expect("afui binary starts");
    assert!(
        output.status.success(),
        "status: {}; stdout: {}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("help is UTF-8")
}

#[test]
fn root_help_names_show_command() {
    let output = help(&["--help"]);
    assert!(output.contains("show"), "{output}");
}

#[test]
fn show_help_describes_template_data_and_delivery() {
    let output = help(&["show", "--help"]);
    for word in [
        "TEMPLATE",
        "--data",
        "--data-env",
        "--data-file",
        "--data-fd",
        "stdin",
        "--mode",
        "--detach",
        "--render",
        "--template-dir",
        "--expect-contract-name",
        "--expect-contract-version",
        "window, link, or hosted",
    ] {
        assert!(output.contains(word), "{word} is missing: {output}");
    }
    assert!(!output.contains("--request"), "{output}");
    assert!(!output.contains("--translate"), "{output}");
}

#[test]
fn the_old_ask_command_and_show_request_are_gone() {
    for args in [
        vec!["ask", "--question", "Q", "--options", "[]"],
        vec!["ask", "wait", "abc"],
        vec!["show", "--request", "{}"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_afui"))
            .args(&args)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?} still runs");
    }
}

#[test]
fn the_version_names_the_view_version_it_renders() {
    let output = help(&["--version"]);
    let event: serde_json::Value = serde_json::from_str(output.trim()).unwrap();
    assert_eq!(event["result"]["view"], "1.0");
}

#[test]
fn session_wait_is_where_a_detached_result_is_collected() {
    let output = help(&["session", "wait", "--help"]);
    assert!(output.contains("--timeout-s"), "{output}");
    assert!(output.contains("show_pending"), "{output}");
}

#[test]
fn invalid_request_fails_without_echoing_its_value() {
    let secret = "do-not-echo-this-value";
    let request = format!("{{\"secret\":\"{secret}\"}}");
    let output = Command::new(env!("CARGO_BIN_EXE_afui"))
        .args(["show", "view", "--data", &request])
        .output()
        .expect("afui binary starts");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("data_invalid"), "{stderr}");
    assert!(!stderr.contains(secret), "request value leaked: {stderr}");
    assert!(output.stdout.is_empty());
}

#[test]
fn missing_asset_fails_with_an_exact_code_without_echoing_the_path() {
    let directory = tempfile::tempdir().unwrap();
    let missing_path = directory.path().join("private-image-path.png");
    let request = serde_json::json!({
        "messages":[
            {"update_data_model":{"value":{}}},
            {"update_components":{"components":[{"id":"image","component":"Image","url":"asset:logo"}]}}
        ],
        "assets":{"logo":missing_path}
    });
    let source = request.to_string();
    let output = Command::new(env!("CARGO_BIN_EXE_afui"))
        .args(["show", "view", "--data", &source])
        .output()
        .expect("afui binary starts");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("view_asset_unreadable"), "{stderr}");
    assert!(
        !stderr.contains("private-image-path"),
        "path leaked: {stderr}"
    );
}

/// What a file holds is never sniffed: its extension names its media type,
/// and a file whose extension names no media a page draws is refused.
#[test]
fn an_asset_of_no_known_media_type_fails_with_an_exact_code() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("notes.txt");
    std::fs::write(&path, b"not an image").unwrap();
    let request = serde_json::json!({
        "messages":[
            {"update_data_model":{"value":{}}},
            {"update_components":{"components":[{"id":"image","component":"Image","url":"asset:logo"}]}}
        ],
        "assets":{"logo":path}
    });
    let source = request.to_string();
    let output = Command::new(env!("CARGO_BIN_EXE_afui"))
        .args(["show", "view", "--data", &source])
        .output()
        .expect("afui binary starts");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("view_asset_format_invalid"), "{stderr}");
}

#[test]
fn invalid_components_are_rejected_before_a_link_is_published() {
    let request = serde_json::json!({"messages":[
        {"update_data_model":{"value":{}}},
        {"update_components":{"components":[{"id":"root","component":"Text","text":"PRIVATE_CANARY","extra":"PRIVATE_CANARY"}]}},{"update_view":{"content":["root"]}}
    ]});
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
        .args([
            "show",
            "view",
            "--data",
            &request.to_string(),
            "--mode",
            "link",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    let event: serde_json::Value = serde_json::from_str(stderr.trim()).unwrap();
    assert_eq!(event["error"]["code"], "view_property_unknown");
    assert_eq!(
        event["error"]["path"],
        "/messages/1/update_components/components/0/extra"
    );
    assert!(!stderr.contains("PRIVATE_CANARY"));
    assert!(!stderr.contains("http://"));
}

#[test]
fn invalid_message_cases_report_path_before_publishing_link() {
    use serde_json::json;
    let cases = [
        (
            json!({"update_components":{"components":[{"id":"root","component":"Unknown","private":"PRIVATE_VALUE"}]}}),
            "view_component_unknown",
            "/1/update_components/components/0/component",
        ),
        (
            json!({"update_components":{"components":[{"id":"root","component":"Text"}]}}),
            "view_property_missing",
            "/1/update_components/components/0/text",
        ),
        (
            json!({"update_components":{"components":[{"id":"root","component":"Text","text":"PRIVATE_VALUE","extra":"PRIVATE_VALUE"}]}}),
            "view_property_unknown",
            "/1/update_components/components/0/extra",
        ),
        (
            json!({"update_components":{"components":[{"id":"root","component":"Text","text":"PRIVATE_VALUE","variant":"PRIVATE_VALUE"}]}}),
            "view_value_invalid",
            "/1/update_components/components/0/variant",
        ),
        (
            json!({"update_components":{"components":[{"id":"root","component":"acme.Gauge"}]}}),
            "view_name_namespaced",
            "/1/update_components/components/0/component",
        ),
    ];
    for (message, expected_code, expected_path) in cases {
        let request = json!({"messages":[{"update_data_model":{"value":{}}}, message]});
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
            .args([
                "show",
                "view",
                "--data",
                &request.to_string(),
                "--mode",
                "link",
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8(output.stderr).unwrap();
        let event: serde_json::Value = serde_json::from_str(stderr.trim()).unwrap();
        assert_eq!(event["error"]["code"], expected_code);
        assert_eq!(event["error"]["path"], format!("/messages{expected_path}"));
        assert!(!stderr.contains("PRIVATE_VALUE"));
        assert!(!stderr.contains("http://"));
    }
}

#[test]
fn a_message_with_anything_beside_its_kind_is_refused_by_its_own_code() {
    let request = serde_json::json!({"messages":[
        {"update_data_model":{"value":{}},"version":"1.0"}
    ]});
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
        .args([
            "show",
            "view",
            "--data",
            &request.to_string(),
            "--mode",
            "link",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let event: serde_json::Value =
        serde_json::from_str(String::from_utf8(output.stderr).unwrap().trim()).unwrap();
    assert_eq!(event["error"]["code"], "view_message_kind_invalid");
}

const MESSAGES: &str = r#"[
  {"update_data_model":{"value":{}}},
  {"update_components":{"components":[{"id":"root","component":"Text","text":"Hello"}]}},{"update_view":{"content":["root"]}}
]"#;

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_afui"))
        .args(args)
        .output()
        .expect("afui binary starts")
}

#[test]
fn render_prints_the_request_and_it_can_be_shown_again() {
    let data = format!(r#"{{"messages":{MESSAGES},"title":"Mine"}}"#);
    let output = run(&["show", "view", "--data", &data.to_string(), "--render"]);
    assert!(output.status.success(), "{output:?}");
    let rendered: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(rendered["title"], "Mine");
    assert_eq!(
        rendered["messages"][1]["update_components"]["components"][0]["text"],
        "Hello"
    );
    // What it printed is what the view template takes.
    let again = run(&["show", "view", "--data", &rendered.to_string(), "--render"]);
    assert!(again.status.success(), "{again:?}");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&again.stdout).unwrap(),
        rendered
    );
}

#[test]
fn render_cannot_be_combined_with_delivery() {
    let data = format!(r#"{{"messages":{MESSAGES}}}"#);
    for extra in [vec!["--mode", "window"], vec!["--detach"]] {
        let mut args = vec!["show", "view", "--data", &data, "--render"];
        args.extend(extra.iter().copied());
        assert!(!run(&args).status.success(), "{extra:?}");
    }
}

#[test]
fn a_contract_the_caller_did_not_expect_is_refused_before_anything_opens() {
    let data = format!(r#"{{"messages":{MESSAGES}}}"#);
    for render in [true, false] {
        let mut args = vec![
            "show",
            "view",
            "--data",
            &data,
            "--expect-contract-name",
            "ask",
            "--expect-contract-version",
            "1.0",
        ];
        if render {
            args.push("--render");
        }
        let output = run(&args);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let event: serde_json::Value =
            serde_json::from_str(String::from_utf8(output.stderr).unwrap().trim()).unwrap();
        assert_eq!(event["error"]["code"], "template_contract_mismatch");
    }
    let matching = run(&[
        "show",
        "view",
        "--data",
        &data,
        "--expect-contract-name",
        "view",
        "--expect-contract-version",
        "1.0",
        "--render",
    ]);
    assert!(matching.status.success(), "{matching:?}");
    for (flag, value) in [
        ("--expect-contract-name", "view"),
        ("--expect-contract-version", "1.0"),
    ] {
        let output = run(&["show", "view", "--data", &data, "--render", flag, value]);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
    }
}

#[test]
fn template_dir_is_used_as_it_stands_and_every_error_class_has_its_code() {
    let config = tempfile::tempdir().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let error_of = |args: &[&str]| -> serde_json::Value {
        let output = Command::new(env!("CARGO_BIN_EXE_afui"))
            .args(args)
            .env("AFUI_LAUNCH_FILE", launch::configuration(config.path()))
            .current_dir(directory.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        serde_json::from_str(String::from_utf8(output.stderr).unwrap().trim()).unwrap()
    };
    let code = |args: &[&str]| error_of(args)["error"]["code"].as_str().unwrap().to_owned();

    // The template itself.
    assert_eq!(
        code(&["show", "nowhere", "--data", "{}", "--render"]),
        "template_not_found"
    );
    let local = directory
        .path()
        .join(".afui")
        .join("templates")
        .join("mine");
    std::fs::create_dir_all(&local).unwrap();
    std::fs::write(
        local.join("template.json"),
        r#"{"contract":{"name":"mine","version":"1.0"},"view":"1.0"}"#,
    )
    .unwrap();
    std::fs::write(
        local.join("request.json.j2"),
        r#"{"messages": {{ messages }}, "extra": {{ nope }}}"#,
    )
    .unwrap();
    assert_eq!(
        code(&["show", "mine", "--data", "{}", "--render"]),
        "template_untrusted"
    );
    let by_directory = local.display().to_string();
    let incompatible = run(&[
        "show",
        "mine",
        "--template-dir",
        &by_directory,
        "--data",
        "{}",
        "--render",
    ]);
    assert_eq!(incompatible.status.code(), Some(2));
    let error: serde_json::Value = serde_json::from_slice(&incompatible.stderr).unwrap();
    assert_eq!(error["error"]["code"], "cli_unregistered_combination");
    // The data.
    assert_eq!(
        code(&[
            "show",
            "--template-dir",
            &by_directory,
            "--data",
            "{not json",
            "--render"
        ]),
        "data_invalid"
    );
    // Rendering: an undefined name.
    assert_eq!(
        code(&[
            "show",
            "--template-dir",
            &by_directory,
            "--data",
            &format!("{{\"messages\":{MESSAGES}}}"),
            "--render"
        ]),
        "template_render_failed"
    );
    // What a template rendered, once the template is mended.
    std::fs::write(
        local.join("request.json.j2"),
        r#"{"messages": {{ messages }}}"#,
    )
    .unwrap();
    let rendered = run(&[
        "show",
        "--template-dir",
        &by_directory,
        "--data",
        &format!("{{\"messages\":{MESSAGES}}}"),
        "--render",
    ]);
    assert!(rendered.status.success(), "{rendered:?}");
    std::fs::write(
        local.join("template.json"),
        r#"{"contract":{"name":"mine","version":"1.0"},"view":"0.9"}"#,
    )
    .unwrap();
    let unsupported = error_of(&[
        "show",
        "--template-dir",
        &by_directory,
        "--data",
        "{}",
        "--render",
    ]);
    assert_eq!(unsupported["error"]["code"], "view_version_unsupported");
}

/// How the one stream under test cannot be written.
#[cfg(unix)]
#[derive(Clone, Copy)]
enum Broken {
    /// The reader has already gone away.
    ClosedReader,
    /// The write itself fails: a zero file-size limit makes the first write to
    /// a file fail with `EFBIG`, on every Unix, where `/dev/full` is Linux's.
    WriteFails,
}

/// Run afui with `stream` (`stdout` or `stderr`) broken as asked and the other
/// stream captured. Returns the exit code and what the other stream held.
#[cfg(unix)]
fn run_with_broken_stream(args: &[&str], stream: &str, how: Broken) -> (Option<i32>, String) {
    let config = tempfile::tempdir().unwrap();
    let launch_file = launch::configuration(config.path());
    let out = config.path().join("unwritten.txt");
    let (broken_fd, other_fd) = if stream == "stdout" { (1, 2) } else { (2, 1) };
    let mut command = match how {
        Broken::WriteFails => {
            let mut command = Command::new("sh");
            command
                .arg("-c")
                .arg(format!(
                    r#"trap '' XFSZ; ulimit -f 0; exec "$0" "$@" {broken_fd}> "$OUT""#
                ))
                .arg(env!("CARGO_BIN_EXE_afui"))
                .env("OUT", &out);
            command
        }
        Broken::ClosedReader => Command::new(env!("CARGO_BIN_EXE_afui")),
    };
    command.args(args).env("AFUI_LAUNCH_FILE", launch_file);
    if matches!(how, Broken::ClosedReader) {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        if broken_fd == 1 {
            command.stdout(writer);
        } else {
            command.stderr(writer);
        }
    }
    // The stream under test is already redirected by the shell when its write
    // fails; the other one is read by this test.
    if other_fd == 2 {
        command.stderr(std::process::Stdio::piped());
    } else {
        command.stdout(std::process::Stdio::piped());
    }
    let output = command.spawn().unwrap().wait_with_output().unwrap();
    let captured = if other_fd == 2 {
        output.stderr
    } else {
        output.stdout
    };
    (
        output.status.code(),
        String::from_utf8_lossy(&captured).into_owned(),
    )
}

/// Each way afui answers — a result, help in both forms, the version, the
/// reference, and a domain error — reports a failed write the same way: a
/// closed reader is not a failure, anything else is exit 4 and, where the
/// other stream can still be written, one `output_write_failed`.
#[cfg(unix)]
#[test]
fn every_answer_settles_a_failed_write_the_same_way() {
    // (arguments, the stream that answer is written to, its normal exit code)
    let answers: &[(&[&str], &str, i32)] = &[
        (&["host", "list"], "stdout", 0),
        (&["--version"], "stdout", 0),
        (&["--help"], "stdout", 0),
        (&["--help", "--output", "plain"], "stdout", 0),
        (&["--docs"], "stdout", 0),
        (&["session", "wait", "zz"], "stderr", 1),
    ];
    for (args, stream, normal) in answers {
        let config = tempfile::tempdir().unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_afui"))
            .args(*args)
            .env("AFUI_LAUNCH_FILE", launch::configuration(config.path()))
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(*normal), "{args:?} normally");

        let (code, _) = run_with_broken_stream(args, stream, Broken::ClosedReader);
        assert_eq!(code, Some(0), "{args:?}: a closed reader on {stream}");
        let (code, other) = run_with_broken_stream(args, stream, Broken::WriteFails);
        assert_eq!(code, Some(4), "{args:?}: a failing write to {stream}");
        if *stream == "stdout" {
            assert!(
                other.contains("output_write_failed"),
                "{args:?}: stderr should say the write failed: {other}"
            );
        }
    }
}

/// A fixed-range integer outside its range is refused by the registry: exit 2,
/// nothing on stdout, one strict-JSON `cli_invalid_argument_value` on stderr,
/// whatever output the caller asked for. The flag's own bounds are accepted.
#[test]
fn integer_arguments_are_range_checked_before_any_output() {
    let refused: &[&[&str]] = &[
        &["host", "list", "--follow", "--interval-ms", "0"],
        &["host", "list", "--follow", "--interval-ms", "-1"],
        &["host", "serve", "--idle-minutes", "-1"],
        &["host", "serve", "--grace-minutes", "-1"],
        &["session", "wait", "zz", "--timeout-s", "-1"],
    ];
    for args in refused {
        for output in [
            &[][..],
            &["--output", "yaml", "--output-to", "stdout"][..],
            &["--output", "plain", "--output-to", "stderr"][..],
        ] {
            let result = Command::new(env!("CARGO_BIN_EXE_afui"))
                .args(*args)
                .args(output)
                .output()
                .unwrap();
            assert_eq!(result.status.code(), Some(2), "{args:?} {output:?}");
            assert!(result.stdout.is_empty(), "{args:?} {output:?}");
            let event: serde_json::Value = serde_json::from_slice(&result.stderr)
                .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&result.stderr)));
            assert_eq!(event["error"]["code"], "cli_invalid_argument_value");
        }
    }
    // The bounds themselves are values: both reach the verb, which then
    // refuses the made-up session ID for its own reason.
    for seconds in ["0", &i64::MAX.to_string()] {
        let result = Command::new(env!("CARGO_BIN_EXE_afui"))
            .args(["session", "wait", "invalid id", "--timeout-s", seconds])
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1), "--timeout-s {seconds}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("show_not_found"));
    }
}
