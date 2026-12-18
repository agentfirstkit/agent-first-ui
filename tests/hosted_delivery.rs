//! A template Provider inherits hosted delivery without a browser launch.
#![cfg(all(feature = "web", feature = "template", feature = "cli"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use agent_first_ui::{LAUNCH_FILE_ENV, UiLaunchFile};
use serde_json::Value;
use std::process::Stdio;
use std::time::Duration;
use test_support::{stub_browser, wait_for_no_session, wait_for_session};
use tokio::process::Command;

const DATA: &str = r#"{"messages":[{"update_components":{"components":[{"id":"ready","component":"Text","text":"Ready"}]}},{"update_view":{"content":["ready"]}}]}"#;

#[tokio::test]
async fn a_hosted_provider_is_registered_without_opening_a_window_and_invalid_context_fails() {
    let config = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let record = workspace.path().join("browser-opened.txt");
    let browser = stub_browser(workspace.path(), &record).unwrap();
    std::fs::write(
        config.path().join("config.json"),
        serde_json::json!({"browser_binary_path": browser}).to_string(),
    )
    .unwrap();
    #[cfg(unix)]
    let socket_dir = tempfile::Builder::new()
        .prefix("private-")
        .tempdir_in("/tmp")
        .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(socket_dir.path(), std::fs::Permissions::from_mode(0o700))
            .unwrap();
    }
    let settings = UiLaunchFile {
        #[cfg(unix)]
        hosted_transport: Some(agent_first_ui::UiHostedTransport::Unix {
            directory_path: socket_dir.path().to_owned(),
        }),
        config_directory_path: Some(config.path().to_owned()),
        sessions_directory_path: Some(config.path().join("sessions")),
        context: Some("host:task/42".into()),
        ..Default::default()
    };
    let launch = settings.write_temporary().unwrap();
    // SAFETY: the only test sets the environment before any background work.
    unsafe { std::env::set_var(LAUNCH_FILE_ENV, launch.path()) };
    a_failed_listing_does_not_leave_a_live_mount();
    let mut child = Command::new(env!("CARGO_BIN_EXE_afui"))
        .args(["show", "view", "--data", DATA])
        .env(LAUNCH_FILE_ENV, launch.path())
        .current_dir(workspace.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let entry =
        tokio::task::spawn_blocking(|| wait_for_session("afui", "view", Duration::from_secs(10)))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(entry.context.as_deref(), Some("host:task/42"));
    assert!(entry.waits_for_decision);
    #[cfg(unix)]
    {
        let child = UiLaunchFile::for_session_children().unwrap();
        assert_eq!(child.hosted_transport, settings.hosted_transport);
        assert_eq!(child.context, settings.context);
        assert!(child.restore_file_path.is_none());
        let serialized = serde_json::to_value(&entry).unwrap();
        assert_eq!(serialized["endpoint_kind"], "unix");
        assert!(serialized.get("access_url_secret").is_none());
        assert!(serialized.get("window_url_secret").is_none());
        assert!(
            socket_dir
                .path()
                .join(serialized["node_slug"].as_str().unwrap())
                .exists()
        );
        assert!(!format!("{entry:?}").contains(serialized["access_secret"].as_str().unwrap()));
    }
    assert!(
        !record.exists(),
        "hosted delivery must never launch the browser stub"
    );
    assert!(child.try_wait().unwrap().is_none());
    let closed = Command::new(env!("CARGO_BIN_EXE_afui"))
        .args(["session", "close", &entry.session_id])
        .env(LAUNCH_FILE_ENV, launch.path())
        .output()
        .await
        .unwrap();
    assert!(closed.status.success());
    let output = tokio::time::timeout(Duration::from_secs(10), child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["result"]["code"], "show_closed");
    assert!(!record.exists());
    assert!(
        tokio::task::spawn_blocking(|| wait_for_no_session("afui", "view", Duration::from_secs(3)))
            .await
            .unwrap()
    );

    #[cfg(unix)]
    assert_eq!(socket_dir.path().read_dir().unwrap().count(), 0);
    #[cfg(unix)]
    {
        use agent_first_ui::transport::PrivateUnixListener;
        let inherited = UiLaunchFile::for_session_children()
            .unwrap()
            .write_temporary()
            .unwrap();
        let mut shell = Command::new("/bin/sh")
            .args([
                "-c",
                r#""$@" & wait $!"#,
                "shell",
                env!("CARGO_BIN_EXE_afui"),
                "show",
                "view",
                "--data",
                DATA,
            ])
            .env(LAUNCH_FILE_ENV, inherited.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let grandchild = tokio::task::spawn_blocking(|| {
            wait_for_session("afui", "view", Duration::from_secs(10))
        })
        .await
        .unwrap()
        .unwrap();
        assert_ne!(Some(grandchild.owner_pid), shell.id());
        assert_eq!(grandchild.context, settings.context);
        assert_ne!(grandchild.registration_id, entry.registration_id);
        PrivateUnixListener::reclaim_abandoned(socket_dir.path()).unwrap();
        use agent_first_ui::ResolveSession;
        agent_first_ui::SessionResolver::default()
            .with_hosted(settings.hosted_transport.clone().unwrap())
            .resolve(&grandchild)
            .unwrap();
        // Stop only the process launched by this fixture.
        let pid = i32::try_from(grandchild.owner_pid).unwrap();
        assert!(pid > 1);
        // SAFETY: the child has announced and its shell is waiting for it.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
        tokio::time::timeout(Duration::from_secs(5), shell.wait())
            .await
            .unwrap()
            .unwrap();
        PrivateUnixListener::reclaim_abandoned(socket_dir.path()).unwrap();
        assert_eq!(socket_dir.path().read_dir().unwrap().count(), 0);
        assert!(
            tokio::task::spawn_blocking(|| wait_for_no_session(
                "afui",
                "view",
                Duration::from_secs(3)
            ))
            .await
            .unwrap()
        );
    }
    for invalid in ["", "a\nb", "\u{7f}", &"x".repeat(257)] {
        let invalid_launch = UiLaunchFile {
            context: Some(invalid.to_owned()),
            ..settings.clone()
        }
        .write_temporary()
        .unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_afui"))
            .args(["show", "view", "--data", DATA])
            .env(LAUNCH_FILE_ENV, invalid_launch.path())
            .current_dir(workspace.path())
            .output()
            .await
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let event: Value = serde_json::from_slice(&output.stderr).unwrap();
        agent_first_data::assert_strict_event(&event).unwrap();
        assert_eq!(event["error"]["code"], "show_session_context_invalid");
        assert!(!record.exists());
    }
}

fn a_failed_listing_does_not_leave_a_live_mount() {
    use agent_first_ui::{UiDeliveryPlan, UiMount, UiSession};
    let occupied = tempfile::NamedTempFile::new().unwrap();
    let mount = UiMount::new("http://inspector.invalid/").unwrap();
    let session = UiSession::<()>::new("inspector", "preview")
        .unwrap()
        .with_registry_directory(occupied.path());
    let result = UiDeliveryPlan::start_hosted(&mount, session, axum::Router::new());
    assert!(result.is_err());
    assert_eq!(mount.session_count(), 0);
}

#[path = "support/provider.rs"]
mod test_support;
