//! Scope declarations must match the frontend trust gate they control.
#![cfg(all(feature = "web", feature = "template", feature = "cli"))]
#![allow(clippy::unwrap_used)]

#[path = "support/launch.rs"]
mod launch;

/// Trust is a workspace pack's alone, so `enable` and `disable` take no scope
/// for any kind.
#[test]
fn enable_and_disable_take_no_scope_for_any_kind() {
    let config = tempfile::tempdir().unwrap();
    for (noun, address) in [
        ("frontend", &["reviewer", "case_review"][..]),
        ("template", &["mine"][..]),
    ]
    .into_iter()
    .flat_map(|kind| ["enable", "disable"].map(|verb| (kind, verb)))
    .map(|((noun, address), verb)| ([noun, verb], address))
    {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
            .args(noun)
            .args(address)
            .args(["--scope", "global"])
            .env("AFUI_LAUNCH_FILE", launch::configuration(config.path()))
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty());
        let event: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
        agent_first_data::assert_strict_event(&event).unwrap();
        assert_eq!(event["error"]["code"], "cli_unknown_argument");
    }
    assert!(!config.path().join("trust.json").exists());
}

#[test]
fn global_frontend_check_reports_the_trust_used_by_resolution() {
    let config = tempfile::tempdir().unwrap();
    for verb in ["init", "check"] {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_afui"));
        command.args([
            "frontend",
            verb,
            "reviewer",
            "case_review",
            "--scope",
            "global",
        ]);
        if verb == "init" {
            command.args(["--frontend-id", "custom"]);
        }
        let output = command
            .env("AFUI_LAUNCH_FILE", launch::configuration(config.path()))
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        if verb == "check" {
            let event: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(event["result"]["trusted"], true);
            assert_eq!(event["result"]["status"], "ready");
        }
    }
    assert!(!config.path().join("trust.json").exists());
}

/// `check` and `enable` read a frontend the same way a render does, so a
/// symlink the loader refuses is refused here too rather than trusted.
#[cfg(unix)]
#[test]
fn a_frontend_with_a_symlink_is_never_reported_ready_or_trusted() {
    let config = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let afui = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
            .args(args)
            .current_dir(workspace.path())
            .env("AFUI_LAUNCH_FILE", launch::configuration(config.path()))
            .output()
            .unwrap()
    };
    let init = afui(&[
        "frontend",
        "init",
        "reviewer",
        "case_review",
        "--frontend-id",
        "custom",
    ]);
    assert!(init.status.success(), "{init:?}");
    let root = workspace
        .path()
        .join(".afui/frontends/reviewer/case_review");
    std::fs::write(workspace.path().join("shared.svg"), "<svg/>").unwrap();
    std::os::unix::fs::symlink(workspace.path().join("shared.svg"), root.join("logo.svg")).unwrap();
    for verb in ["enable", "check"] {
        let output = afui(&["frontend", verb, "reviewer", "case_review"]);
        assert_eq!(output.status.code(), Some(1), "{verb}: {output:?}");
        let event: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(event["error"]["code"], "frontend_error", "{verb}");
        assert!(
            event["error"]["message"]
                .as_str()
                .unwrap()
                .contains("`logo.svg`: it is a symlink"),
            "{verb}: {event}"
        );
    }
    assert!(!config.path().join("trust.json").exists());
}

/// Trust belongs to one workspace's frontend. The same provider and UI kind
/// checked out twice with different files are two frontends, and enabling or
/// disabling one must leave the other as it was.
#[test]
fn trusting_a_frontend_in_one_workspace_leaves_another_workspace_alone() {
    let config = tempfile::tempdir().unwrap();
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let afui = |workspace: &std::path::Path, args: &[&str]| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
            .args(args)
            .current_dir(workspace)
            .env("AFUI_LAUNCH_FILE", launch::configuration(config.path()))
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    for (workspace, style) in [(first.path(), "first"), (second.path(), "second")] {
        afui(
            workspace,
            &[
                "frontend",
                "init",
                "reviewer",
                "case_review",
                "--frontend-id",
                "custom",
            ],
        );
        std::fs::write(
            workspace.join(".afui/frontends/reviewer/case_review/style.css"),
            style,
        )
        .unwrap();
        afui(
            workspace,
            &["frontend", "enable", "reviewer", "case_review"],
        );
    }
    let check = |workspace| afui(workspace, &["frontend", "check", "reviewer", "case_review"]);
    assert_eq!(check(first.path())["result"]["trusted"], true);
    assert_eq!(check(second.path())["result"]["trusted"], true);

    afui(
        second.path(),
        &["frontend", "disable", "reviewer", "case_review"],
    );
    assert_eq!(check(first.path())["result"]["trusted"], true);
    assert_eq!(check(second.path())["result"]["trusted"], false);
}

/// `diff` always compares the workspace scope with the global one, so it does
/// not take a scope it would ignore.
#[test]
fn frontend_diff_does_not_accept_a_scope() {
    let config = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
        .args([
            "frontend",
            "diff",
            "reviewer",
            "case_review",
            "--scope",
            "global",
        ])
        .env("AFUI_LAUNCH_FILE", launch::configuration(config.path()))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
}

/// Each `enable` reads, changes and replaces one shared store. Run side by
/// side, every one of them has to survive, not just whichever wrote last.
#[test]
fn concurrent_enables_keep_every_entry() {
    let config = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let kinds: Vec<String> = (0..8).map(|index| format!("kind_{index}")).collect();
    let afui = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
            .args(args)
            .current_dir(workspace.path())
            .env("AFUI_LAUNCH_FILE", launch::configuration(config.path()))
            .output()
            .unwrap()
    };
    for kind in &kinds {
        let init = afui(&[
            "frontend",
            "init",
            "reviewer",
            kind,
            "--frontend-id",
            "custom",
        ]);
        assert!(init.status.success(), "{init:?}");
    }
    let enables: Vec<_> = kinds
        .iter()
        .map(|kind| {
            std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
                .args(["frontend", "enable", "reviewer", kind])
                .current_dir(workspace.path())
                .env("AFUI_LAUNCH_FILE", launch::configuration(config.path()))
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    for mut enable in enables {
        assert!(enable.wait().unwrap().success());
    }
    for kind in &kinds {
        let check = afui(&["frontend", "check", "reviewer", kind]);
        let event: serde_json::Value = serde_json::from_slice(&check.stdout).unwrap();
        assert_eq!(event["result"]["trusted"], true, "{kind} lost its trust");
    }
}

/// Deleting a frontend does not withdraw its trust; `disable` does, and it
/// has to keep working once the files are gone. Otherwise the same files put
/// back at that path later would be trusted again without anyone looking.
#[test]
fn trust_for_a_deleted_frontend_can_still_be_withdrawn() {
    let config = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let afui = |args: &[&str]| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_afui"))
            .args(args)
            .current_dir(workspace.path())
            .env("AFUI_LAUNCH_FILE", launch::configuration(config.path()))
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let init = [
        "frontend",
        "init",
        "reviewer",
        "case_review",
        "--frontend-id",
        "custom",
    ];
    afui(&init);
    afui(&["frontend", "enable", "reviewer", "case_review"]);
    std::fs::remove_dir_all(workspace.path().join(".afui")).unwrap();

    let disabled = afui(&["frontend", "disable", "reviewer", "case_review"]);
    assert_eq!(disabled["result"]["disabled"], true, "{disabled}");

    afui(&init);
    let check = afui(&["frontend", "check", "reviewer", "case_review"]);
    assert_eq!(check["result"]["trusted"], false, "{check}");
}
