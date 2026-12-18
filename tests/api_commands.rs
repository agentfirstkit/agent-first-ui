#![cfg(all(feature = "web", feature = "cli"))]
#![allow(clippy::unwrap_used)]

use std::{fs, path::Path, process::ExitCode};

use agent_first_data::{
    BuiltCliSpec, CliOutcome, CliSpec, CommandSpec, ResolvedInvocation, run_with_plan,
};
use agent_first_ui::api::{API_EXPORT_ACTION, api_commands, run_api_export};
use serde_json::{Value, json};

fn cli() -> BuiltCliSpec {
    let mut spec = CliSpec::new("inspector", "1").command(CommandSpec::root());
    for command in api_commands(8080) {
        spec = spec.command(command);
    }
    spec.build().unwrap()
}

/// `api export` through the same output half a program's entry runs.
fn run_export(invocation: &ResolvedInvocation, document: &Value) -> ExitCode {
    run_with_plan(invocation.output_plan(), |emitter| {
        run_api_export(invocation, emitter, document)
    })
}

fn export_invocation(directory: &Path, force: bool) -> ResolvedInvocation {
    let args = [
        "inspector",
        "api",
        "export",
        "--directory",
        directory.to_str().unwrap(),
    ];
    let outcome = cli()
        .resolve_from(args.into_iter().chain(force.then_some("--force")))
        .unwrap();
    let CliOutcome::Run(invocation) = outcome else {
        unreachable!("expected api export invocation");
    };
    assert_eq!(invocation.action_id(), API_EXPORT_ACTION);
    invocation
}

#[test]
fn help_includes_every_api_argument() {
    for (command, flags) in [
        (
            "serve",
            &[
                "--port",
                "--listen",
                "--advertise",
                "--access-token-secret",
                "--access-token-secret-env",
                "--access-token-secret-file",
            ][..],
        ),
        ("export", &["--directory", "--force"][..]),
    ] {
        let CliOutcome::Help(help) = cli()
            .resolve_from(["inspector", "api", command, "--help"])
            .unwrap()
        else {
            unreachable!("expected help");
        };
        let plain = help.plain();
        for flag in flags {
            assert!(plain.contains(flag), "{flag} missing from {command} help");
        }
    }
}

#[test]
fn writes_pretty_json_and_overwrites_only_with_force() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("new");
    let path = directory.join("openapi.json");
    let document = json!({"openapi":"3.2.0"});
    let changed = json!({"openapi":"3.2.0","info":{"title":"Inspector"}});
    let export = export_invocation(&directory, false);
    assert_eq!(run_export(&export, &document), ExitCode::SUCCESS);
    let expected = format!("{}\n", serde_json::to_string_pretty(&document).unwrap());
    assert_eq!(fs::read_to_string(&path).unwrap(), expected);
    assert_eq!(run_export(&export, &changed), ExitCode::FAILURE);
    assert_eq!(fs::read_to_string(&path).unwrap(), expected);
    let force = export_invocation(&directory, true);
    assert_eq!(run_export(&force, &changed), ExitCode::SUCCESS);
    let value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(value, changed);
    assert_eq!(fs::read_dir(directory).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn refuses_symbolic_links_even_with_force() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("target.json");
    fs::write(&target, "original").unwrap();
    let path = root.path().join("openapi.json");
    std::os::unix::fs::symlink(&target, &path).unwrap();
    for force in [false, true] {
        let invocation = export_invocation(root.path(), force);
        assert_eq!(run_export(&invocation, &json!({})), ExitCode::FAILURE);
        assert_eq!(fs::read_link(&path).unwrap(), target);
        assert_eq!(fs::read_to_string(&target).unwrap(), "original");
    }
}
