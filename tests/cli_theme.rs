//! `afui theme css` and `afui theme resolve` over the conformance themes.
#![cfg(all(feature = "web", feature = "template", feature = "cli"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

fn themes() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("spec/afui-view-v1/conformance/theme/themes")
}

fn run(args: &[&str]) -> (bool, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_afui"))
        .args(args)
        .args(["--output", "json"])
        .output()
        .unwrap();
    let text = if output.status.success() {
        output.stdout
    } else {
        output.stderr
    };
    let event = String::from_utf8_lossy(&text)
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str::<Value>(line).ok())
        .unwrap_or_else(|| panic!("no event: {}", String::from_utf8_lossy(&text)));
    (output.status.success(), event)
}

fn theme(name: &str) -> String {
    themes().join(name).to_string_lossy().into_owned()
}

#[test]
fn css_carries_every_resolved_group_and_nothing_of_a_platform_one() {
    let (ok, empty) = run(&["theme", "css", &theme("empty.json")]);
    assert!(ok, "{empty}");
    let css = empty["result"]["css"].as_str().unwrap();
    assert!(css.contains("--afui-accent:"));
    assert!(!css.contains("--afui-control-"), "{css}");
    assert!(!css.contains("--afui-font-ui"), "{css}");
    assert_eq!(
        empty["result"]["diagnostics"]["light"],
        serde_json::json!([])
    );

    let (ok, compact) = run(&["theme", "css", &theme("compact.json")]);
    assert!(ok, "{compact}");
    let css = compact["result"]["css"].as_str().unwrap();
    assert!(
        css.contains("  --afui-control-regular-height: 2.3438rem;"),
        "{css}"
    );
    assert!(css.contains("  --afui-space-page: 0.8438rem;"), "{css}");
    assert!(!css.contains("--afui-text-body-size:"), "{css}");

    let (ok, comfortable) = run(&["theme", "css", &theme("comfortable.json")]);
    assert!(ok, "{comfortable}");
    assert!(
        comfortable["result"]["css"]
            .as_str()
            .unwrap()
            .contains("  --afui-control-regular-height: 3.1562rem;")
    );

    let (ok, full) = run(&["theme", "css", &theme("full.json")]);
    assert!(ok, "{full}");
    let css = full["result"]["css"].as_str().unwrap();
    assert!(css.contains("  --afui-font-ui: Georgia, serif;"), "{css}");
    assert!(
        css.contains("  --afui-control-regular-height: 3.5rem;"),
        "{css}"
    );
    assert!(
        css.contains("  --afui-shape-control: var(--afui-radius-control);"),
        "{css}"
    );
    assert!(css.contains("    --afui-elevation-1-opacity: 0%;"), "{css}");
}

#[test]
fn resolve_gives_the_canonical_json() {
    let (ok, empty) = run(&["theme", "resolve", &theme("empty.json")]);
    assert!(ok, "{empty}");
    let resolved = &empty["result"]["theme"];
    assert_eq!(resolved["scheme"], "light");
    for group in ["text", "space", "shape", "control", "collection", "form"] {
        assert_eq!(resolved["groups"][group]["state"], "platform", "{group}");
    }
    let (ok, compact) = run(&[
        "theme",
        "resolve",
        &theme("compact.json"),
        "--scheme",
        "dark",
    ]);
    assert!(ok, "{compact}");
    let resolved = &compact["result"]["theme"];
    assert_eq!(resolved["scheme"], "dark");
    assert_eq!(resolved["groups"]["space"]["state"], "resolved");
    assert_eq!(resolved["groups"]["text"]["state"], "platform");
    let (ok, full) = run(&["theme", "resolve", &theme("full.json")]);
    assert!(ok, "{full}");
    let values = &full["result"]["theme"]["groups"]["control"]["values"];
    assert_eq!(values["regular"]["height_pt"], 56.0);
    assert_eq!(values["regular"]["text"], "body");
    assert_eq!(full["result"]["theme"]["font"]["ui"], "Georgia, serif");
    let (ok, comfortable) = run(&["theme", "resolve", &theme("comfortable.json")]);
    assert!(ok, "{comfortable}");
}

#[test]
fn a_structure_error_fails_with_its_exact_code() {
    let directory = tempfile::tempdir().unwrap();
    let wrong_type = directory.path().join("wrong.json");
    std::fs::write(
        &wrong_type,
        r#"{"control": {"regular": {"height_pt": "tall"}}}"#,
    )
    .unwrap();
    let (ok, event) = run(&["theme", "css", wrong_type.to_str().unwrap()]);
    assert!(!ok);
    assert_eq!(event["error"]["code"], "theme_invalid", "{event}");
    assert!(
        event["error"]["path"]
            .as_str()
            .unwrap()
            .starts_with("/control"),
        "{event}"
    );

    let not_json = directory.path().join("broken.json");
    std::fs::write(&not_json, "{").unwrap();
    let (ok, event) = run(&["theme", "resolve", not_json.to_str().unwrap()]);
    assert!(!ok);
    assert_eq!(event["error"]["code"], "theme_invalid_json", "{event}");

    let missing = directory.path().join("missing.json");
    let (ok, event) = run(&["theme", "resolve", missing.to_str().unwrap()]);
    assert!(!ok);
    assert_eq!(event["error"]["code"], "theme_unreadable", "{event}");

    let (ok, event) = run(&["theme", "css", "--accent", "#123456"]);
    assert!(!ok, "the per-color shape is gone: {event}");
}

#[test]
fn a_diagnostic_is_not_a_failure() {
    let directory = tempfile::tempdir().unwrap();
    let theme = directory.path().join("negative.json");
    std::fs::write(&theme, r#"{"shape": {"radius": {"tile_pt": -2}}}"#).unwrap();
    let (ok, event) = run(&["theme", "css", theme.to_str().unwrap()]);
    assert!(ok, "{event}");
    assert_eq!(
        event["result"]["diagnostics"]["light"][0]["negative_length"]["param"],
        "radius.tile_pt"
    );
}
