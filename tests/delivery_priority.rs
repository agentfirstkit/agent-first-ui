//! `UiDeliveryPlan::resolve` priority: an explicit mode beats `AFUI_LAUNCH_FILE`.
//!
//! In its own test binary because it sets `AFUI_LAUNCH_FILE` and
//! the browser config, selected by the process-wide launch file — sharing a binary with
//! other tests would let them race over it.

#![cfg(feature = "web")]

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use agent_first_ui::{
    LAUNCH_FILE_ENV, Outcome, UiDeliveryMode, UiDeliveryPlan, UiLaunchFile, UiSession,
};
use axum::Router;

fn write_script(path: &Path, body: &str) -> io::Result<PathBuf> {
    let mut file = std::fs::File::create(path)?;
    write!(file, "{body}")?;
    drop(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(path.to_path_buf())
}

/// A browser that reaches its page and then closes without an answer.
fn stub_browser(script_dir: &Path) -> io::Result<PathBuf> {
    write_script(
        &script_dir.join("stub-browser.sh"),
        // AFUI launches on a private page that holds the session URL.
        "#!/bin/sh\nfor arg in \"$@\"; do case \"$arg\" in --app=file://*) curl -fsS \"$(sed -n 's/.*location\\.replace(\"\\(.*\\)\");.*/\\1/p' \"${arg#--app=file://}\")\" >/dev/null || exit 1 ;; esac; done\n",
    )
}

#[tokio::test]
async fn an_explicit_mode_wins_over_a_conflicting_environment_default() {
    let workdir = tempfile::tempdir().unwrap();
    let browser = stub_browser(workdir.path()).unwrap();

    std::fs::write(
        workdir.path().join("config.json"),
        serde_json::json!({"browser_binary_path": browser}).to_string(),
    )
    .unwrap();
    let launch = UiLaunchFile {
        sessions_directory_path: Some(workdir.path().join("sessions")),
        config_directory_path: Some(workdir.path().to_owned()),
        ..Default::default()
    }
    .write_temporary()
    .unwrap();
    // SAFETY: this binary contains exactly one test.
    unsafe { std::env::set_var(LAUNCH_FILE_ENV, launch.path()) };
    let session = UiSession::<()>::new("console", "terminal").unwrap();
    // Implicit delivery would register the session and wait
    // — nothing would ever launch the stub browser, and this call would hang
    // until the test times out. Only the explicit `Window` mode reaches
    // `UiSession::window`, which is what proves the priority actually held.
    let outcome = UiDeliveryPlan::resolve(Some(UiDeliveryMode::Window))
        .unwrap()
        .deliver(
            session,
            Router::new().route("/", axum::routing::get(|| async { "panel" })),
        )
        .await
        .unwrap();

    assert_eq!(outcome, Outcome::Closed);
}
