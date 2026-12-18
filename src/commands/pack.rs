//! The verbs every pack kind shares: `list`, `check`, `enable`, `disable` and
//! `diff`, implemented once over [`crate::pack`].
//!
//! `afui frontend` and `afui template` are two spellings of this one
//! implementation. The noun names the kind, and the positional arguments name
//! the pack the way that kind is addressed — a Provider and a UI kind, or a
//! template name — so every flag a command takes applies to every pack it can
//! name, and nothing has to be said about which flags go with which kind.
//! Only `init` is a kind's own, because what a new pack starts as is.

use std::path::{Path, PathBuf};

use agent_first_data::{
    ArgSpec, CliStop, Combination, CommandSpec, ProcessEmitter, ResolvedInvocation,
};
use serde_json::{Map, Value, json};

use crate::pack::{
    PackAddress, PackFiles, PackInspection, PackKind, PackScope, diff_pack, disable_pack,
    enable_pack, inspect_pack, list_packs,
};

use super::{io_error, run_domain};

/// What one kind adds to the shared verbs: how a pack of it is addressed on a
/// command line, and what its files say it is.
pub(super) trait PackNoun {
    const KIND: PackKind;
    /// The error code the kind's verbs fail under.
    const ERROR: &'static str;
    /// The positional arguments that address one pack: id and value name.
    const ADDRESS: &'static [(&'static str, &'static str, &'static str)];

    fn address(names: &[&str]) -> crate::Result<PackAddress>;

    /// What the pack's files say it is, or why they say nothing usable.
    fn describe(address: &PackAddress, files: &PackFiles) -> Result<Map<String, Value>, String>;

    /// Entries for what the kind has built in, for `list`.
    fn built_ins() -> Vec<Value> {
        Vec::new()
    }
}

/// The address fields of a pack, as every result names them.
fn address_fields<N: PackNoun>(address: &PackAddress) -> Map<String, Value> {
    N::ADDRESS
        .iter()
        .zip(address.names())
        .map(|((id, _, _), name)| ((*id).to_owned(), json!(name)))
        .collect()
}

/// A command for one verb, with the kind's address arguments.
pub(super) fn command<N: PackNoun>(verb: &str, about: &str) -> CommandSpec {
    N::ADDRESS.iter().enumerate().fold(
        CommandSpec::new([N::KIND.as_str(), verb]).about(about),
        |command, (index, &(id, value_name, about))| {
            command.arg(ArgSpec::positional(id, index, value_name).about(about))
        },
    )
}

/// The `--scope` a verb that reads or writes one scope takes.
pub(super) fn scope_arg(about: &str) -> ArgSpec {
    ArgSpec::option_enum("--scope", ["workspace", "global"])
        .value_name("SCOPE")
        .default("workspace")
        .about(about)
}

fn combination<N: PackNoun>(verb: &str, optional: &[&str]) -> Combination {
    Combination::new(format!("{}-{verb}", N::KIND.as_str()))
        .action(format!("{}_{verb}", N::KIND.as_str()))
        .required(N::ADDRESS.iter().map(|(id, _, _)| *id))
        .optional(optional.iter().copied())
        .output(super::output())
}

/// Every verb but `init`, for this kind.
pub(super) fn commands<N: PackNoun>() -> Vec<CommandSpec> {
    let kind = N::KIND.as_str();
    vec![
        CommandSpec::new([kind, "list"])
            .about(format!(
                "List the {kind}s of the workspace and the global configuration, with their trust."
            ))
            .combination(
                Combination::new(format!("{kind}-list"))
                    .action(format!("{kind}_list"))
                    .output(super::output()),
            ),
        command::<N>(
            "check",
            &format!("Validate one {kind} and report its trust state."),
        )
        .arg(scope_arg("Which copy to check"))
        .arg(ArgSpec::flag("--safe-mode").about(format!(
            "Report what safe mode serves: the built-in, reading no {kind} file"
        )))
        .combination(combination::<N>("check", &["scope", "safe_mode"])),
        command::<N>(
            "enable",
            &format!("Trust the current contents of one workspace {kind}."),
        )
        .combination(combination::<N>("enable", &[])),
        command::<N>(
            "disable",
            &format!("Withdraw trust from one workspace {kind}."),
        )
        .combination(combination::<N>("disable", &[])),
        command::<N>(
            "diff",
            &format!("Compare the workspace's and the global copy of one {kind}."),
        )
        .combination(combination::<N>("diff", &[])),
    ]
}

/// Where a verb runs: the workspace it is run in and the configuration it reads.
pub(super) struct Places {
    pub(super) workspace: PathBuf,
    pub(super) config: PathBuf,
}

impl Places {
    pub(super) fn here() -> Result<Self, String> {
        Ok(Self {
            workspace: std::env::current_dir().map_err(io_error)?,
            config: crate::global_afui_root().map_err(|error| error.to_string())?,
        })
    }

    pub(super) fn root(&self, address: &PackAddress, scope: PackScope) -> PathBuf {
        address.root(scope, &self.workspace, &self.config)
    }
}

pub(super) fn read_address<N: PackNoun>(
    invocation: &ResolvedInvocation,
) -> Result<Vec<String>, CliStop> {
    N::ADDRESS
        .iter()
        .map(|(id, _, _)| Ok(invocation.text(id)?.to_owned()))
        .collect()
}

pub(super) fn parse_address<N: PackNoun>(names: &[String]) -> Result<PackAddress, String> {
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    N::address(&names).map_err(|error| error.to_string())
}

pub(super) fn read_scope(invocation: &ResolvedInvocation) -> Result<PackScope, CliStop> {
    Ok(match invocation.optional_text("scope")? {
        Some("global") => PackScope::Global,
        _ => PackScope::Workspace,
    })
}

/// One pack as `check`, `list` and `enable` report it.
fn report<N: PackNoun>(inspection: &PackInspection, strict: bool) -> Result<Value, String> {
    let mut entry = address_fields::<N>(&inspection.address);
    entry.insert("scope".into(), json!(inspection.scope.as_str()));
    entry.insert("root".into(), json!(inspection.root));
    let Some(files) = &inspection.files else {
        return Err(format!(
            "there is no {} at {}",
            N::KIND.as_str(),
            inspection.root.display()
        ));
    };
    match N::describe(&inspection.address, files) {
        Ok(described) => {
            entry.extend(described);
            entry.insert("supported".into(), json!(true));
        }
        Err(problem) if !strict => {
            entry.insert("supported".into(), json!(false));
            entry.insert("problem".into(), json!(problem));
        }
        Err(problem) => return Err(problem),
    }
    entry.insert("fingerprint".into(), json!(files.fingerprint()));
    entry.insert("trusted".into(), json!(inspection.trusted));
    entry.insert(
        "status".into(),
        json!(if inspection.trusted {
            "ready"
        } else {
            "disabled"
        }),
    );
    Ok(Value::Object(entry))
}

pub(super) fn run_list<N: PackNoun>(
    _invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    run_domain(emitter, N::ERROR, || {
        let places = Places::here()?;
        let mut entries = Vec::new();
        for scope in [PackScope::Workspace, PackScope::Global] {
            for address in list_packs(N::KIND, scope, &places.workspace, &places.config) {
                let inspection = inspect_pack(&address, scope, &places.workspace, &places.config)
                    .map_err(|error| error.to_string());
                entries.push(match inspection {
                    Ok(inspection) => report::<N>(&inspection, false)?,
                    Err(problem) => {
                        let mut entry = address_fields::<N>(&address);
                        entry.insert("scope".into(), json!(scope.as_str()));
                        entry.insert("supported".into(), json!(false));
                        entry.insert("problem".into(), json!(problem));
                        Value::Object(entry)
                    }
                });
            }
        }
        entries.extend(N::built_ins());
        let kind = N::KIND.as_str();
        Ok(json!({"code": format!("{kind}_list"), format!("{kind}s"): entries}))
    })
}

pub(super) fn run_check<N: PackNoun>(
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    let names = read_address::<N>(invocation)?;
    let scope = read_scope(invocation)?;
    let safe_mode = invocation.flag("safe_mode")?;
    run_domain(emitter, N::ERROR, || {
        let places = Places::here()?;
        let address = parse_address::<N>(&names)?;
        let code = format!("{}_check", N::KIND.as_str());
        if safe_mode {
            let mut entry = address_fields::<N>(&address);
            entry.insert("code".into(), json!(code));
            entry.insert("scope".into(), json!(scope.as_str()));
            entry.insert("root".into(), json!(places.root(&address, scope)));
            entry.insert("safe_mode".into(), json!(true));
            entry.insert("status".into(), json!("ignored"));
            entry.insert("trusted".into(), json!(false));
            return Ok(Value::Object(entry));
        }
        let inspection = inspect_pack(&address, scope, &places.workspace, &places.config)
            .map_err(|error| error.to_string())?;
        let mut entry = report::<N>(&inspection, true)?;
        entry["code"] = json!(code);
        entry["safe_mode"] = json!(false);
        Ok(entry)
    })
}

pub(super) fn run_enable<N: PackNoun>(
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    let names = read_address::<N>(invocation)?;
    run_domain(emitter, N::ERROR, || {
        let places = Places::here()?;
        let address = parse_address::<N>(&names)?;
        // What a person is asked to trust has to be something that would load.
        let before = inspect_pack(
            &address,
            PackScope::Workspace,
            &places.workspace,
            &places.config,
        )
        .map_err(|error| error.to_string())?;
        report::<N>(&before, true)?;
        let enabled = enable_pack(&address, &places.workspace, &places.config)
            .map_err(|error| error.to_string())?;
        let mut entry = report::<N>(&enabled, true)?;
        entry["code"] = json!(format!("{}_enable", N::KIND.as_str()));
        Ok(entry)
    })
}

pub(super) fn run_disable<N: PackNoun>(
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    let names = read_address::<N>(invocation)?;
    run_domain(emitter, N::ERROR, || {
        let places = Places::here()?;
        let address = parse_address::<N>(&names)?;
        let disabled = disable_pack(&address, &places.workspace, &places.config)
            .map_err(|error| error.to_string())?;
        let mut entry = address_fields::<N>(&address);
        entry.insert(
            "code".into(),
            json!(format!("{}_disable", N::KIND.as_str())),
        );
        entry.insert("scope".into(), json!(PackScope::Workspace.as_str()));
        entry.insert(
            "root".into(),
            json!(places.root(&address, PackScope::Workspace)),
        );
        entry.insert("disabled".into(), json!(disabled));
        entry.insert("trusted".into(), json!(false));
        Ok(Value::Object(entry))
    })
}

pub(super) fn run_diff<N: PackNoun>(
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    let names = read_address::<N>(invocation)?;
    run_domain(emitter, N::ERROR, || {
        let places = Places::here()?;
        let address = parse_address::<N>(&names)?;
        let diff = diff_pack(&address, &places.workspace, &places.config)
            .map_err(|error| error.to_string())?;
        let mut entry = address_fields::<N>(&address);
        entry.insert("code".into(), json!(format!("{}_diff", N::KIND.as_str())));
        entry.insert("different".into(), json!(!diff.is_empty()));
        entry.insert("changed_paths".into(), json!(diff.changed));
        entry.insert("only_global_paths".into(), json!(diff.only_global));
        entry.insert("only_workspace_paths".into(), json!(diff.only_workspace));
        entry.insert(
            "workspace_root".into(),
            json!(places.root(&address, PackScope::Workspace)),
        );
        entry.insert(
            "global_root".into(),
            json!(places.root(&address, PackScope::Global)),
        );
        Ok(Value::Object(entry))
    })
}

/// Create a new pack's directory, refusing one that is already there.
pub(super) fn create_root(root: &Path) -> Result<(), String> {
    if root.exists() {
        return Err(format!("directory already exists: {}", root.display()));
    }
    std::fs::create_dir_all(root).map_err(io_error)
}
