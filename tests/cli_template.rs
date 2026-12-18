//! `afui template`: listing, copying, checking and trusting templates.
#![cfg(all(feature = "web", feature = "template", feature = "cli"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "support/launch.rs"]
mod launch;

use std::process::Command;

use serde_json::Value;

struct Place {
    config: tempfile::TempDir,
    workspace: tempfile::TempDir,
}

impl Place {
    fn new() -> Self {
        Self {
            config: tempfile::tempdir().unwrap(),
            workspace: tempfile::tempdir().unwrap(),
        }
    }

    fn run(&self, args: &[&str]) -> (bool, Value) {
        let output = Command::new(env!("CARGO_BIN_EXE_afui"))
            .args(args)
            .env(
                "AFUI_LAUNCH_FILE",
                launch::configuration(self.config.path()),
            )
            .current_dir(self.workspace.path())
            .output()
            .unwrap();
        let text = if output.status.success() {
            output.stdout
        } else {
            output.stderr
        };
        (
            output.status.success(),
            serde_json::from_slice(&text)
                .unwrap_or_else(|_| panic!("not an event: {}", String::from_utf8_lossy(&text))),
        )
    }

    fn ok(&self, args: &[&str]) -> Value {
        let (success, event) = self.run(args);
        assert!(success, "{args:?}: {event}");
        event["result"].clone()
    }

    fn local(&self, name: &str) -> std::path::PathBuf {
        self.workspace
            .path()
            .join(".afui")
            .join("templates")
            .join(name)
    }

    fn global(&self, name: &str) -> std::path::PathBuf {
        self.config.path().join("templates").join(name)
    }
}

fn names(listing: &Value) -> Vec<(String, String)> {
    listing["templates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            (
                entry["scope"].as_str().unwrap().to_owned(),
                entry["template_slug"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[test]
fn the_presets_are_listed_with_their_contracts() {
    let place = Place::new();
    let listing = place.ok(&["template", "list"]);
    assert_eq!(listing["code"], "template_list");
    let expected = agent_first_ui::template::COMMAND_TEMPLATES
        .presets()
        .map(|name| ("preset".to_owned(), (*name).to_owned()))
        .collect::<Vec<_>>();
    assert_eq!(names(&listing), expected);
    for item in listing["templates"].as_array().unwrap() {
        assert_eq!(item["contract"]["name"], item["template_slug"]);
        assert_eq!(item["contract"]["version"], "1.0");
        assert_eq!(item["view"], "1.0");
    }
}

#[test]
fn the_command_tree_reports_an_unavailable_preset() {
    let place = Place::new();
    for args in [
        ["show", "absent", "--data", "{}", "--render"],
        ["template", "init", "copy", "--from", "absent"],
    ] {
        let (success, event) = place.run(&args);
        assert!(!success, "{args:?}: {event}");
        assert_eq!(event["error"]["code"], "template_not_found");
    }
    assert!(!place.local("copy").exists());
}

#[test]
fn init_copies_a_whole_template_that_is_then_the_workspaces_own() {
    let place = Place::new();
    let made = place.ok(&["template", "init", "local-view", "--from", "view"]);
    assert_eq!(made["code"], "template_init");
    assert_eq!(
        made["contract"],
        serde_json::json!({"name":"view","version":"1.0"})
    );
    let files = made["files"].as_array().unwrap().len();
    assert_eq!(files, 3, "every file of the view preset");
    for file in ["template.json", "input.schema.json", "request.json.j2"] {
        assert!(place.local("local-view").join(file).is_file(), "{file}");
    }
    // It exists once; copying over it is refused, and so is a name that is not one.
    let (success, error) = place.run(&["template", "init", "local-view"]);
    assert!(!success);
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("already exists")
    );
    let (success, _) = place.run(&["template", "init", "Bad Name"]);
    assert!(!success);
    // Copied from a preset, not from a trusted place, the copy still waits to be enabled.
    let listing = place.ok(&["template", "list"]);
    let mine = listing["templates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["template_slug"] == "local-view")
        .unwrap();
    assert_eq!(mine["scope"], "workspace");
    assert_eq!(mine["trusted"], false);
}

#[test]
fn a_workspace_template_is_enabled_by_name_and_loses_it_when_changed() {
    let place = Place::new();
    place.ok(&["template", "init", "mine", "--from", "view"]);
    let before = place.ok(&["template", "check", "mine"]);
    assert_eq!(before["status"], "disabled");
    assert_eq!(before["scope"], "workspace");
    assert_eq!(before["supported"], true);

    let enabled = place.ok(&["template", "enable", "mine"]);
    assert_eq!(enabled["trusted"], true);
    assert_eq!(place.ok(&["template", "check", "mine"])["status"], "ready");
    // Enabled, `show` finds it by name.
    let data = r#"{"messages":[{"update_components":{"components":[{"id":"root","component":"Text","text":"x"}]}},{"update_view":{"content":["root"]}}]}"#;
    let rendered = place.run(&["show", "mine", "--data", data, "--render"]);
    assert!(rendered.0, "{:?}", rendered.1);

    std::fs::write(place.local("mine").join("note.txt"), "changed").unwrap();
    assert_eq!(
        place.ok(&["template", "check", "mine"])["status"],
        "disabled"
    );
    let (success, error) = place.run(&["show", "mine", "--data", data, "--render"]);
    assert!(!success);
    assert_eq!(error["error"]["code"], "template_untrusted");

    let disabled = place.ok(&["template", "disable", "mine"]);
    assert_eq!(disabled["trusted"], false);
    assert_eq!(disabled["disabled"], true);
    assert_eq!(
        place.ok(&["template", "disable", "mine"])["disabled"],
        false,
        "twice is not an error"
    );
}

#[test]
fn a_global_template_needs_no_enabling_and_diff_compares_the_two_places() {
    let place = Place::new();
    place.ok(&["template", "init", "shared", "--scope", "global"]);
    assert!(place.global("shared").join("template.json").is_file());
    assert_eq!(
        place.ok(&["template", "check", "shared", "--scope", "global"])["status"],
        "ready"
    );
    // Enabling is for a workspace's templates.
    let (success, error) = place.run(&["template", "enable", "shared"]);
    assert!(!success);
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("there is no template")
    );

    place.ok(&["template", "init", "shared", "--from", "shared"]);
    assert_eq!(
        place.ok(&["template", "diff", "shared"])["different"],
        false
    );
    std::fs::write(
        place.local("shared").join("request.json.j2"),
        "{\"messages\": {{ messages }} }",
    )
    .unwrap();
    let diff = place.ok(&["template", "diff", "shared"]);
    assert_eq!(diff["different"], true);
    assert_eq!(
        diff["changed_paths"],
        serde_json::json!(["request.json.j2"])
    );
}

#[test]
fn check_says_when_a_template_is_written_for_an_view_version_this_build_cannot_render() {
    let place = Place::new();
    place.ok(&["template", "init", "old", "--from", "view"]);
    std::fs::write(
        place.local("old").join("template.json"),
        r#"{"contract":{"name":"view","version":"1.0"},"view":"0.9"}"#,
    )
    .unwrap();
    let (success, error) = place.run(&["template", "check", "old"]);
    assert!(!success);
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("view_version_unsupported")
    );
    let listing = place.ok(&["template", "list"]);
    let old = listing["templates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["template_slug"] == "old")
        .unwrap();
    assert_eq!(old["supported"], false);
    assert!(
        old["problem"]
            .as_str()
            .unwrap()
            .contains("view_version_unsupported"),
        "{old}"
    );
}

#[test]
fn an_unknown_name_is_not_found() {
    let place = Place::new();
    let (success, error) = place.run(&["template", "check", "nowhere"]);
    assert!(!success);
    assert_eq!(error["error"]["code"], "template_error");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("there is no template")
    );
}
