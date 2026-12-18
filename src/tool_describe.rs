//! Finding the AFUI tools installed on a machine.
//! Asking a tool executable what AFUI surfaces it offers.
//!
//! A host does not search the machine for tools: a person adds a tool, or a
//! workspace names one it needs. Once the host has a command, [`describe_tool`]
//! runs its `ui describe` and returns the [`ToolManifest`] it answers with.
//! An executable that does not answer with a valid manifest is a CLI-only tool.

use crate::ToolManifest;
use std::{
    io::{Read, Seek},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// How long a host should usually wait for `ui describe`.
pub const DESCRIBE_TIMEOUT: Duration = Duration::from_secs(3);
/// The largest `ui describe` output a host reads.
pub const DESCRIBE_OUTPUT_LIMIT: u64 = 1024 * 1024;

/// Runs `command` with `ui describe` appended and returns its valid manifest.
///
/// The probe gets no stdin, no launch file and its own process group, which is
/// killed whole when it outlives `timeout` or writes more than
/// [`DESCRIBE_OUTPUT_LIMIT`]. A failed exit, a timeout or invalid output all
/// return `None`: the executable is a CLI-only tool.
pub fn describe_tool(mut command: Command, timeout: Duration) -> Option<ToolManifest> {
    // A file avoids blocking on a pipe inherited by a descendant.
    let mut output = tempfile::tempfile().ok()?;
    command
        .args(["ui", "describe"])
        .env_remove(crate::LAUNCH_FILE_ENV)
        .stdin(Stdio::null())
        .stdout(output.try_clone().ok()?)
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn().ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        let oversized = output
            .metadata()
            .map_or(true, |metadata| metadata.len() > DESCRIBE_OUTPUT_LIMIT);
        if oversized || Instant::now() >= deadline {
            #[cfg(unix)]
            if let Ok(group) = libc::pid_t::try_from(child.id()) {
                // The probe leads its own process group and has not been reaped yet.
                unsafe {
                    libc::kill(-group, libc::SIGKILL);
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    output.rewind().ok()?;
    let mut bytes = Vec::new();
    output
        .take(DESCRIBE_OUTPUT_LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > DESCRIBE_OUTPUT_LIMIT {
        return None;
    }
    let manifest: ToolManifest = serde_json::from_slice(&bytes).ok()?;
    manifest.validate().ok()?;
    Some(manifest)
}

#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    fn script(directory: &Path, name: &str, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let path = directory.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path.to_string_lossy().into_owned()
    }

    const AFUI: &str = r#"test "$*" = 'ui describe' && test -z "$AFUI_LAUNCH_FILE" &&
printf '%s' '{"schema_version":"1.0","provider_slug":"inspector","available":false,"unavailable_reason":"Initialize here","future":true}'"#;

    #[test]
    fn describe_accepts_only_a_prompt_valid_manifest() {
        let bin = tempfile::tempdir().unwrap();
        let run = |body: &str, name: &str| {
            describe_tool(
                Command::new(script(bin.path(), name, body)),
                Duration::from_millis(500),
            )
        };
        let manifest = run(AFUI, "afui-tool").unwrap();
        assert!(!manifest.available);
        assert_eq!(
            manifest.unavailable_reason.as_deref(),
            Some("Initialize here")
        );
        assert!(run("echo CLI", "plain").is_none());
        assert!(run("exit 1", "failing").is_none());
        assert!(
            run(
                r#"printf '%s' '{"schema_version":"1.0","provider_slug":"inspector","surfaces":[{"ui_kind_slug":"","title":"x"}]}'"#,
                "bad"
            )
            .is_none()
        );
        assert!(
            run(
                r#"printf '%s' '{"schema_version":"2.0","provider_slug":"inspector"}'"#,
                "newer"
            )
            .is_none()
        );
        let started = Instant::now();
        assert!(run("sleep 10", "slow").is_none());
        assert!(started.elapsed() < Duration::from_secs(5));
        let oversized = format!("head -c {} /dev/zero", DESCRIBE_OUTPUT_LIMIT + 1);
        assert!(run(&oversized, "oversized").is_none());
    }
}
