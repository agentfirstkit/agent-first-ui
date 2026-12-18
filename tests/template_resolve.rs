//! Resolving a template by name: where it is looked for, and when a workspace's is trusted.
//!
//! One test, because it changes the process environment and the steps depend on each other.
#![cfg(all(feature = "web", feature = "template", feature = "cli"))]
#![allow(clippy::unwrap_used)]

#[path = "support/launch.rs"]
mod launch;

use std::path::Path;

use agent_first_ui::pack::PackAddress;
use agent_first_ui::template::Template;
use test_support::PackOnDisk;

const REQUEST: &str = r#"{"messages":[
  {"update_data_model":{"value":{}}},
  {"update_components":{"components":[{"id":"root","component":"Text","text": {{ text }} }]}},{"update_view":{"content":["root"]}}
]}"#;

fn write_template(directory: &Path, contract: &str, with_schema: bool) {
    std::fs::create_dir_all(directory).unwrap();
    std::fs::write(
        directory.join("template.json"),
        serde_json::json!({"contract":{"name":contract,"version":"1.0"},"view":"1.0"}).to_string(),
    )
    .unwrap();
    std::fs::write(directory.join("request.json.j2"), REQUEST).unwrap();
    if with_schema {
        std::fs::write(
            directory.join("input.schema.json"),
            r#"{"type":"object","required":["title"]}"#,
        )
        .unwrap();
    }
}

/// What `afui template enable` records, through AFUI's own trust code.
fn enable(config: &Path, workspace: &Path, name: &str) {
    PackOnDisk::at(workspace, PackAddress::template(name).unwrap())
        .trust_in(config)
        .unwrap();
}

#[test]
fn a_name_resolves_workspace_then_global_then_preset_and_a_workspace_template_needs_trust() {
    let config = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    // Set before anything reads them, in the one test of this binary.
    unsafe {
        std::env::set_var(
            agent_first_ui::LAUNCH_FILE_ENV,
            launch::configuration(config.path()),
        );
    }
    let global = config.path().join("templates").join("Greet.审阅");
    let local = workspace
        .path()
        .join(".afui")
        .join("templates")
        .join("Greet.审阅");

    let missing = Template::resolve(workspace.path(), "Greet.审阅").unwrap_err();
    assert_eq!(missing.code, "template_not_found");
    for bad in ["", "a/b", "..", "a b"] {
        assert_eq!(
            Template::resolve(workspace.path(), bad).unwrap_err().code,
            "template_name_invalid",
            "{bad:?}"
        );
    }

    // The global configuration's template is used as it is.
    write_template(&global, "Inspect/报告:Card@Review", true);
    let found = Template::resolve(workspace.path(), "Greet.审阅").unwrap();
    assert_eq!(found.contract().name, "Inspect/报告:Card@Review");

    // A workspace template nobody trusts does nothing: the global one is used.
    write_template(&local, "from-workspace", false);
    let found = Template::resolve(workspace.path(), "Greet.审阅").unwrap();
    assert_eq!(found.contract().name, "Inspect/报告:Card@Review");

    // Enabled, it is the one used, and all of it: the global one's input schema does not apply.
    enable(config.path(), workspace.path(), "Greet.审阅");
    let found = Template::resolve(workspace.path(), "Greet.审阅").unwrap();
    assert_eq!(found.contract().name, "from-workspace");
    assert!(
        found
            .render(serde_json::json!({"text": "no title here"}))
            .is_ok(),
        "files are not mixed between places"
    );

    // One byte changed anywhere in it withdraws the trust.
    let resolved = || {
        Template::resolve(workspace.path(), "Greet.审阅").map(|found| found.contract().name.clone())
    };
    std::fs::write(local.join("note.txt"), "x").unwrap();
    assert_eq!(resolved().unwrap(), "Inspect/报告:Card@Review");
    std::fs::remove_file(local.join("note.txt")).unwrap();
    assert_eq!(resolved().unwrap(), "from-workspace");
    std::fs::write(local.join("request.json.j2"), format!("{REQUEST} ")).unwrap();
    assert_eq!(resolved().unwrap(), "Inspect/报告:Card@Review");

    // With nothing else to give way to, an untrusted workspace template says so.
    let only = workspace
        .path()
        .join(".afui")
        .join("templates")
        .join("only");
    write_template(&only, "only", false);
    assert_eq!(
        Template::resolve(workspace.path(), "only")
            .unwrap_err()
            .code,
        "template_untrusted"
    );

    // Safe mode looks past every directory.
    assert_eq!(
        Template::resolve_with_safe_mode(workspace.path(), "Greet.审阅", true)
            .unwrap_err()
            .code,
        "template_not_found"
    );

    // A preset's name in a directory of the workspace stands in for the preset once trusted,
    // file by file: what it leaves out is the preset's, and safe mode looks past it.
    let shadow = workspace
        .path()
        .join(".afui")
        .join("templates")
        .join("view");
    write_template(&shadow, "shadow", false);
    assert_eq!(
        Template::resolve(workspace.path(), "view")
            .unwrap()
            .contract()
            .name,
        "view",
        "an untrusted pack does nothing"
    );
    enable(config.path(), workspace.path(), "view");
    let shadowed = Template::resolve(workspace.path(), "view").unwrap();
    assert_eq!(shadowed.contract().name, "shadow");
    let files: Vec<&str> = shadowed.files().map(|(name, _)| name).collect();
    assert!(
        files.contains(&"input.schema.json"),
        "the preset's own file: {files:?}"
    );

    assert_eq!(
        Template::resolve_with_safe_mode(workspace.path(), "view", true)
            .unwrap()
            .contract()
            .name,
        "view"
    );

    // Withdrawing the workspace template lets the global one be found again.
    std::fs::remove_dir_all(&local).unwrap();
    assert_eq!(
        Template::resolve(workspace.path(), "Greet.审阅")
            .unwrap()
            .contract()
            .name,
        "Inspect/报告:Card@Review"
    );
}

#[path = "support/provider.rs"]
mod test_support;
