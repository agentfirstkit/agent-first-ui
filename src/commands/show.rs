use crate as agent_first_ui;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::{domain_stop, domain_stop_at};
use agent_first_data::{
    ArgSpec, CliStop, Combination, CommandSpec, ProcessEmitter, ResolvedInvocation,
};
use agent_first_ui::template::{ShowSnapshot, TemplateError, show_result};
use agent_first_ui::{
    Outcome, UiDeliveryMode,
    cli::{UiDeliveryOffer, delivery_of, ready_event_revealing_link},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Set on the background process `--detach` starts. It writes its terminal
/// result to the session's result file instead of stdout.
pub(super) const DETACHED_ARG: &str = "--afui-detached-worker";
const WAIT_POLL: Duration = Duration::from_millis(250);

pub(super) fn command(fixed_delivery: bool) -> CommandSpec {
    let data = crate::cli::content::data_argument();
    let mut command = CommandSpec::new(["show"])
        .about("Show a person a template rendered from your data, by window, link, or hosted delivery, and wait for the action that ends it.")
        .arg(
            ArgSpec::positional("template_slug", 0, "TEMPLATE_SLUG")
                .about("Template slug from `template list`."),
        )
        .sourced(&data)
        .arg(UiDeliveryOffer::WithLink.arg("--mode"))
        .arg(ArgSpec::flag("--detach").about(
            "Return once the page is ready; collect the result later with `session wait`",
        ))
        .arg(ArgSpec::flag("--render").about(
            "Print the rendered view request, which can be piped into `afui show view --data-file -`",
        ))
        .arg(ArgSpec::option("--template-dir", "PATH").about(
            "Use this directory as the template. No name lookup and no trust step: it is as much yours as the data you pass",
        ))
        .arg(ArgSpec::flag("--safe-mode").about("Use built-in presets for template name lookup and the built-in frontend"))
        .arg(ArgSpec::option("--expect-contract-name", "NAME").about(
            "Expected template contract name, paired with --expect-contract-version",
        ))
        .arg(ArgSpec::option("--expect-contract-version", "MAJOR.MINOR").about(
            "Expected template contract version, paired with --expect-contract-name",
        ))
        .combination(
            Combination::new("show")
                .action("show")
                .about("Open the page and wait for its result")
                .required(["template_slug"])
                .group(data.group().required())
                .optional(["mode", "detach", "safe_mode"])
                .output(super::output()),
        )
        .combination(
            Combination::new("show-render")
                .action("show")
                .about("Render the request without opening anything")
                .required(["template_slug", "render"])
                .group(data.group().required())
                .optional(["safe_mode"])
                .output(super::output()),
        );
    command = command
        .combination(
            Combination::new("show-directory")
                .action("show")
                .about("Open a template from an explicit directory and wait for its result")
                .required(["template_dir"])
                .group(data.group().required())
                .optional(["mode", "detach", "safe_mode"])
                .output(super::output()),
        )
        .combination(
            Combination::new("show-directory-render")
                .action("show")
                .about("Render a template from an explicit directory")
                .required(["template_dir", "render"])
                .group(data.group().required())
                .output(super::output()),
        );
    let with_contract = command
        .combinations
        .iter()
        .cloned()
        .map(|mut combination| {
            combination.combination_id.push_str("-with-contract");
            combination.required.extend([
                "expect_contract_name".into(),
                "expect_contract_version".into(),
            ]);
            combination
        })
        .collect::<Vec<_>>();
    command.combinations.extend(with_contract);
    if fixed_delivery {
        command = command.about("Show a person a template rendered from your data and wait for the action that ends it.");
        command
            .arguments
            .retain(|argument| argument.argument_id != "mode");
        for combination in &mut command.combinations {
            combination.optional.retain(|argument| argument != "mode");
        }
    }
    command
}

pub(super) fn wait_command() -> CommandSpec {
    CommandSpec::new(["session", "wait"])
        .about("Wait for the result of a page started with `show --detach`.")
        .arg(
            ArgSpec::positional("session_id", 0, "SESSION_ID")
                .about("Session identifier from the `show_started` result"),
        )
        .arg(ArgSpec::option_i64("--timeout-s", "SECONDS").range(0, i64::MAX).about(
            "Stop waiting after this long and report `show_pending`; the page stays open. Absent or `0` waits until it ends",
        ))
        .combination(
            Combination::new("session-wait")
                .action("session_wait")
                .required(["session_id"])
                .optional(["timeout_s"])
                .output(super::output()),
        )
}

#[derive(Serialize, Deserialize)]
struct WorkerInput {
    snapshot: ShowSnapshot,
    mode: String,
}

pub(super) fn run(
    invocation: &ResolvedInvocation,
    commands: &super::Commands,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    let fail = domain_stop;
    let detached = commands.detached_worker;
    let safe_mode = invocation.declares("safe_mode") && invocation.flag("safe_mode")?;
    let mut worker_mode = None;
    let restored = agent_first_ui::snapshot::restore_state();
    let snapshot = if let Some(state) = restored {
        match serde_json::from_value::<ShowSnapshot>(state) {
            Ok(snapshot) => snapshot,
            Err(_) => {
                return Err(fail(
                    "show_restore_invalid",
                    "the saved page state is invalid",
                ));
            }
        }
    } else {
        if detached {
            let text = invocation
                .source("data")?
                .read()
                .map_err(|_| fail("data_invalid", "the data could not be read"))?;
            let Ok(input) = serde_json::from_str::<WorkerInput>(&text) else {
                return Err(fail(
                    "data_invalid",
                    "the background page request is invalid",
                ));
            };
            worker_mode = match UiDeliveryMode::parse(&input.mode) {
                Ok(mode) => Some(mode),
                Err(error) => return Err(fail("show_delivery_invalid", &error.to_string())),
            };
            input.snapshot
        } else {
            if invocation.declares("render") {
                return crate::cli::content::render(invocation, emitter);
            }
            crate::cli::content::prepare_show(invocation)?
        }
    };
    let plan = commands
        .delivery
        .or(worker_mode)
        .map_or_else(|| delivery_of(invocation, "mode"), |mode| Ok(Some(mode)))
        .and_then(|mode| UiDeliveryOffer::WithLink.resolve(mode))
        .map_err(|error| fail("show_delivery_invalid", &error.to_string()))?;
    if invocation.flag("detach")? {
        return detach(
            invocation,
            commands,
            WorkerInput {
                snapshot,
                mode: plan.mode().as_str().to_owned(),
            },
            emitter,
        );
    }
    let relaunch = relaunch(invocation, commands, plan.mode())?;
    let contract = snapshot.rendered.contract().clone();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|_| fail("show_runtime_failed", "could not start the runtime"))?;
    let mut session_id = None;
    let mut pending_result = None;
    let result_recorded = std::cell::Cell::new(false);
    let outcome: Result<Value, (String, String, Option<String>)> = runtime.block_on(async {
        let failed = |error: TemplateError| (error.code, error.message, error.path);
        let active = snapshot
            .start(plan, relaunch, safe_mode, None)
            .await
            .map_err(failed)?;
        session_id = Some(active.facts().session_id);
        if detached {
            let path = results_directory()
                .map_err(|message| ("show_failed".to_owned(), message, None))?
                .join(format!("{}.pending", crate::registry::file_key(&active.facts().session_id)));
            pending_result = Some(
                PendingResult::new(path)
                    .map_err(|error| ("show_failed".to_owned(), error.to_string(), None))?,
            );
        }
        emitter
            .emit(
                agent_first_data::json_progress(ready_event_revealing_link(
                    &active.facts(),
                    json!({"phase": "show_ready", "contract": contract, "frontend_id": active.frontend_id()}),
                ))
                .build(),
            )
            .map_err(|error| ("show_failed".to_owned(), error.to_string(), None))?;
        let id = active.facts().session_id;
        active.wait_with(|done| {
            let id = id.clone();
            let record = detached.then(|| show_result(Outcome::Completed(done.clone())));
            let result_recorded = &result_recorded;
            async move {
                let failed = |message| agent_first_ui::UiFailure::new("result_not_recorded", message).with_retryable(true);
                if let Some(result) = record {
                    store_result(&id, &json!({"result": result})).map_err(failed)?;
                    result_recorded.set(true);
                }
                Ok(())
            }
        }).await.map(show_result).map_err(failed)
    });
    if detached && !result_recorded.get() {
        // Nobody reads this process's output any more; the result file is
        // the only place its ending can go.
        if let Some(id) = session_id {
            let record = match &outcome {
                Ok(result) => json!({"result": result}),
                Err((code, message, _)) => json!({"error": {"code": code, "message": message}}),
            };
            let _unrecorded_is_reported_by_wait = store_result(&id, &record);
        }
    }
    drop(pending_result);
    match outcome {
        Ok(result) => Ok(emitter.finish_result(result)),
        Err((code, message, path)) => Err(domain_stop_at(&code, &message, path.as_deref())),
    }
}

fn template_args(invocation: &ResolvedInvocation) -> Result<Vec<&str>, CliStop> {
    if invocation.declares("template_dir") {
        Ok(vec!["--template-dir", invocation.text("template_dir")?])
    } else {
        Ok(vec![invocation.text("template_slug")?])
    }
}

fn relaunch(
    invocation: &ResolvedInvocation,
    commands: &super::Commands,
    mode: UiDeliveryMode,
) -> Result<Option<agent_first_ui::Relaunch>, CliStop> {
    let args = template_args(invocation)?;
    let safe_mode = invocation.flag("safe_mode")?;
    let Some(mut argv) = commands
        .prefix
        .iter()
        .map(|arg| arg.to_str().map(str::to_owned))
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(None);
    };
    if argv.is_empty() {
        return Ok(None);
    }
    argv.push("show".into());
    argv.extend(args.into_iter().map(str::to_owned));
    argv.extend(["--data-file".into(), "-".into()]);
    if safe_mode {
        argv.push("--safe-mode".into());
    }
    if commands.delivery.is_none() {
        argv.extend(["--mode".into(), mode.as_str().into()]);
    }
    let cwd = std::env::current_dir()
        .ok()
        .and_then(|cwd| cwd.into_os_string().into_string().ok());
    Ok(cwd.map(|cwd| agent_first_ui::Relaunch { argv, cwd }))
}

/// Send the data to a worker that outlives this process, and wait for its readiness event.
fn detach(
    invocation: &ResolvedInvocation,
    commands: &super::Commands,
    input: WorkerInput,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    let fail = domain_stop;
    let args = template_args(invocation)?;
    let safe_mode = invocation.flag("safe_mode")?;
    let registry_ready = agent_first_ui::sessions_directory()
        .and_then(|path| crate::private_file::ensure_private_directory(&path));
    if let Err(error) = registry_ready {
        return Err(fail("show_detach_unavailable", &error.to_string()));
    }
    let Some((program, prefix)) = commands.prefix.split_first() else {
        return Err(fail(
            "show_detach_failed",
            "could not locate the executable",
        ));
    };
    let Ok(data) = serde_json::to_vec(&input) else {
        return Err(fail(
            "show_detach_failed",
            "could not encode the background page request",
        ));
    };
    let mut command = Command::new(program);
    command
        .args(prefix)
        .args(["show", DETACHED_ARG])
        .args(args)
        .args(["--data-file", "-"])
        .args(["--output", "json", "--output-to", "split"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    if safe_mode {
        command.arg("--safe-mode");
    }
    // Out of the caller's process group, so a caller that kills its command's
    // group on timeout or interrupt does not take the page with it.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    let Ok(mut child) = command.spawn() else {
        return Err(fail(
            "show_detach_failed",
            "could not start the background page",
        ));
    };
    let sent = child
        .stdin
        .take()
        .ok_or(())
        .and_then(|mut stdin| stdin.write_all(&data).map_err(|_| ()));
    if sent.is_err() {
        let _stopped = child.kill();
        let _reaped = child.wait();
        return Err(fail(
            "show_detach_failed",
            "could not send the data to the background page",
        ));
    }
    let mut line = String::new();
    let read = child
        .stderr
        .take()
        .map(|stderr| BufReader::new(stderr).read_line(&mut line));
    let event: Option<Value> = match read {
        Some(Ok(n)) if n > 0 => serde_json::from_str(&line).ok(),
        _ => None,
    };
    match event {
        Some(event) if event["kind"] == "progress" => {
            let mut started = event["progress"].clone();
            if let Some(fields) = started.as_object_mut() {
                fields.remove("phase");
                fields.insert("code".into(), json!("show_started"));
            }
            Ok(emitter.finish_result(started))
        }
        Some(event) if event["kind"] == "error" => Err(fail(
            event["error"]["code"].as_str().unwrap_or("show_failed"),
            event["error"]["message"].as_str().unwrap_or_default(),
        )),
        _ => {
            let _already_gone = child.kill();
            Err(fail(
                "show_detach_failed",
                "the background page ended before it was ready",
            ))
        }
    }
}

fn results_directory() -> Result<PathBuf, String> {
    let directory = agent_first_ui::global_afui_root()
        .map_err(|error| error.to_string())?
        .join("shows");
    crate::private_file::ensure_private_directory(&directory).map_err(|error| error.to_string())?;
    Ok(directory)
}

fn store_result(session_id: &str, record: &Value) -> Result<(), String> {
    let directory = results_directory()?;
    // Owner-only and complete-or-absent: a reader never sees half a result.
    crate::private_file::write_private(
        &directory.join(format!("{}.json", crate::registry::file_key(session_id))),
        record.to_string().as_bytes(),
    )
    .map_err(|error| error.to_string())
}

/// Keep the detached owner observable until its ending is atomically handed off.
/// The OS releases the lock on a crash, so an abandoned marker never waits forever.
struct PendingResult {
    file: std::fs::File,
    path: PathBuf,
}

impl PendingResult {
    fn new(path: PathBuf) -> std::io::Result<Self> {
        let pending = Self {
            file: std::fs::File::create_new(&path)?,
            path,
        };
        pending.file.lock()?;
        Ok(pending)
    }
}

impl Drop for PendingResult {
    fn drop(&mut self) {
        let _removed = std::fs::remove_file(&self.path);
    }
}

fn result_is_pending(path: &std::path::Path) -> std::io::Result<bool> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    match file.try_lock_shared() {
        Ok(()) => Ok(false),
        Err(std::fs::TryLockError::WouldBlock) => Ok(true),
        Err(std::fs::TryLockError::Error(error)) => Err(error),
    }
}

/// Read a stored ending once. Collecting it removes it.
fn take_result(path: &std::path::Path) -> std::io::Result<Option<Value>> {
    if !path.try_exists()? {
        return Ok(None);
    }
    // Only one collector may take the result, even if several waiters read it
    // at once. The claim is the creation of a marker beside it: `create_new`
    // has exactly one winner on every platform. A rename is not enough — on
    // Windows it renames through an open handle, so a second collector that
    // opened the result before the first renamed it moves the claimed file
    // out from under the first.
    let mut marker = path.as_os_str().to_owned();
    marker.push(".claim");
    let marker = std::path::PathBuf::from(marker);
    //
    // The claimant holds a lock on its marker for as long as it works. A
    // collector killed mid-claim — a caller's timeout is the usual way — leaves
    // its marker behind but not its lock, and a marker nobody holds is taken
    // over rather than read as "someone else has this" forever. Whoever holds
    // the lock re-reads the result, so a claimant that finished first leaves
    // nothing to take twice.
    let _claim = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&marker)
    {
        Ok(claim) => {
            claim.lock()?;
            claim
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let claim = match std::fs::OpenOptions::new().write(true).open(&marker) {
                Ok(claim) => claim,
                // Released between the two opens: the claimant finished.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error),
            };
            match claim.try_lock() {
                Ok(()) => claim,
                Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
                Err(std::fs::TryLockError::Error(error)) => return Err(error),
            }
        }
        Err(error) => return Err(error),
    };
    let taken = (|| {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            // Collected by a claimant that finished before this one began.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        std::fs::remove_file(path)?;
        serde_json::from_slice(&bytes).map(Some).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "the stored show result is unreadable",
            )
        })
    })();
    let _released = std::fs::remove_file(&marker);
    taken
}

fn emit_record(record: &Value, emitter: &mut ProcessEmitter) -> Result<u8, CliStop> {
    match (record.get("result"), record.get("error")) {
        (Some(result), _) => Ok(emitter.finish_result(result.clone())),
        (None, Some(error)) => Err(domain_stop(
            error["code"].as_str().unwrap_or("show_failed"),
            error["message"].as_str().unwrap_or_default(),
        )),
        (None, None) => Err(domain_stop(
            "show_failed",
            "the stored show result is unreadable",
        )),
    }
}

pub(super) fn run_wait(
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    let session_id = invocation.text("session_id")?;
    let timeout = invocation
        .optional_integer::<u64>("timeout_s")?
        .filter(|seconds| *seconds > 0)
        .map(Duration::from_secs);
    let fail = |code: &str, message: String| domain_stop(code, &message);
    if !crate::identifier::is_key(session_id) {
        return Err(fail(
            "show_not_found",
            "a session ID is the `session_id` from `show_started`".to_owned(),
        ));
    }
    let directory = results_directory().map_err(|message| fail("show_wait_failed", message))?;
    let key = crate::registry::file_key(session_id);
    let path = directory.join(format!("{key}.json"));
    let pending_path = directory.join(format!("{key}.pending"));
    let started = Instant::now();
    loop {
        let pending = result_is_pending(&pending_path)
            .map_err(|error| fail("show_wait_failed", error.to_string()))?;
        if !pending {
            match take_result(&path) {
                Ok(Some(record)) => return emit_record(&record, emitter),
                Ok(None) => {}
                Err(error) => return Err(fail("show_wait_failed", error.to_string())),
            }
        }
        let entry = match agent_first_ui::find_session(session_id) {
            Ok(entry) => entry.filter(|entry| entry.provider_slug == "afui"),
            Err(error) => return Err(fail("show_wait_failed", error.to_string())),
        };
        if entry.is_none() && !pending {
            // The session may have ended between the two reads.
            match take_result(&path) {
                Ok(Some(record)) => return emit_record(&record, emitter),
                Ok(None) => {}
                Err(error) => return Err(fail("show_wait_failed", error.to_string())),
            }
            return Err(fail(
                "show_not_found",
                format!(
                    "no open show `{session_id}` and no stored result; it was already collected, or its process ended"
                ),
            ));
        }
        if timeout.is_some_and(|limit| started.elapsed() >= limit) {
            let now_ms = crate::clock::epoch_millis();
            let waiting_s = entry.map_or_else(
                || started.elapsed().as_secs(),
                |entry| now_ms.saturating_sub(entry.announced_at_epoch_ms) / 1000,
            );
            return Ok(emitter.finish_result(
                json!({"code": "show_pending", "session_id": session_id, "waiting_s": waiting_s}),
            ));
        }
        std::thread::sleep(WAIT_POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_results_require_a_live_lock_owner() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("show.pending");
        assert!(!result_is_pending(&path).unwrap());
        let pending = PendingResult::new(path.clone()).unwrap();
        assert!(result_is_pending(&path).unwrap());
        drop(pending);
        assert!(!result_is_pending(&path).unwrap());
        let _abandoned = std::fs::File::create_new(&path).unwrap();
        assert!(!result_is_pending(&path).unwrap());
    }

    #[test]
    fn a_corrupt_result_is_an_error_without_echoing_its_contents() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("show.json");
        std::fs::write(&path, "TOPSECRET-invalid-json").unwrap();
        let error = take_result(&path).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(!error.to_string().contains("TOPSECRET"));
    }

    #[test]
    fn simultaneous_collectors_claim_a_result_only_once() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("show.json");
        std::fs::write(&path, r#"{"result":{"code":"show_completed"}}"#).unwrap();
        let ready = std::sync::Barrier::new(3);
        std::thread::scope(|scope| {
            let collectors: Vec<_> = (0..2)
                .map(|_| {
                    scope.spawn(|| {
                        ready.wait();
                        take_result(&path)
                    })
                })
                .collect();
            ready.wait();
            let collected = collectors
                .into_iter()
                .filter_map(|thread| thread.join().unwrap().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(collected, [json!({"result": {"code": "show_completed"}})]);
        });
    }

    #[test]
    fn a_claim_left_by_a_killed_collector_does_not_strand_the_result() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("show.json");
        let marker = directory.path().join("show.json.claim");
        std::fs::write(&path, r#"{"result":{"code":"show_completed"}}"#).unwrap();

        // A claimant still working holds its marker, and keeps the result.
        let held = std::fs::File::create_new(&marker).unwrap();
        held.lock().unwrap();
        assert_eq!(take_result(&path).unwrap(), None);
        assert!(path.exists());

        // One that was killed left the marker but not the lock.
        drop(held);
        assert_eq!(
            take_result(&path).unwrap(),
            Some(json!({"result": {"code": "show_completed"}}))
        );
        assert!(!path.exists());
        assert!(!marker.exists());
    }
}
