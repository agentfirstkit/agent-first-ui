//! What `test-support` promises a consumer's test suite.
//!
//! The promise worth testing is not "these functions run" — it is that a
//! consumer can arrange the world AFUI reads from *without knowing how AFUI
//! reads it*. So every case here goes through the real resolver: a frontend
//! this module trusted actually serves, one it did not does not, and one
//! edited after trusting stops.

#![cfg(all(feature = "web", feature = "template", feature = "cli"))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "support/launch.rs"]
mod launch;

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use agent_first_ui::UiFrontend;
use test_support::{InstalledFrontend, stub_browser, write_attention_config};

/// `AFUI_LAUNCH_FILE` is process-wide, so these run one at a time.
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn temp_root(name: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or_default(|duration| duration.as_nanos());
    let root = std::env::temp_dir().join(format!("afui-test-support-{name}-{stamp}"));
    std::fs::create_dir_all(&root).unwrap();
    root
}

const PAGE: &str = "<main id=\"status\">mine</main>";

/// The whole point: a consumer arranges a trusted frontend and it serves,
/// through the same resolver a real run uses — no fingerprint reimplemented,
/// no algorithm restated.
#[test]
fn a_frontend_this_module_trusted_actually_serves() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let root = temp_root("serves");
    let workspace = root.join("workspace");
    // SAFETY: serialised by `ENV_LOCK`.
    unsafe {
        std::env::set_var(
            agent_first_ui::LAUNCH_FILE_ENV,
            launch::configuration(&root.join("config")),
        )
    };

    let installed = InstalledFrontend::new(
        &workspace,
        "reviewer",
        "console",
        agent_first_ui::UiVersion::new(1, 0),
    )
    .with_frontend_id("custom")
    .with_file("templates/page.html.j2", PAGE)
    .install()
    .unwrap();

    // Installed but not yet trusted: skipped in silence, which is the whole
    // reason trust exists.
    let untrusted = UiFrontend::resolve(
        &workspace,
        "reviewer",
        "console",
        agent_first_ui::UiVersion::new(1, 0),
    )
    .unwrap();
    assert_eq!(untrusted.frontend_id(), None);

    installed.trust().unwrap();
    let trusted = UiFrontend::resolve(
        &workspace,
        "reviewer",
        "console",
        agent_first_ui::UiVersion::new(1, 0),
    )
    .unwrap();
    assert_eq!(trusted.frontend_id(), Some("custom"));
    assert_eq!(
        trusted.text("templates/page.html.j2").unwrap().as_deref(),
        Some(PAGE)
    );

    // A byte changed after trusting revokes it. A consumer's test asserts this
    // without owning a hash function.
    installed
        .edit(
            "templates/page.html.j2",
            "<main id=\"status\">edited</main>",
        )
        .unwrap();
    let edited = UiFrontend::resolve(
        &workspace,
        "reviewer",
        "console",
        agent_first_ui::UiVersion::new(1, 0),
    )
    .unwrap();
    assert_eq!(edited.frontend_id(), None);

    // SAFETY: still under the lock.
    unsafe { std::env::remove_var(agent_first_ui::LAUNCH_FILE_ENV) };
    let _ = std::fs::remove_dir_all(root);
}

/// Two Providers' frontends coexist: trusting one must not overwrite the
/// other's entry, which a naive "write the file" helper does.
#[test]
fn trusting_one_frontend_leaves_another_alone() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let root = temp_root("two");
    let workspace = root.join("workspace");
    // SAFETY: serialised by `ENV_LOCK`.
    unsafe {
        std::env::set_var(
            agent_first_ui::LAUNCH_FILE_ENV,
            launch::configuration(&root.join("config")),
        )
    };

    for ui_kind_slug in ["console", "monitor"] {
        InstalledFrontend::new(
            &workspace,
            "reviewer",
            ui_kind_slug,
            agent_first_ui::UiVersion::new(1, 0),
        )
        .with_frontend_id("custom")
        .with_file("templates/page.html.j2", PAGE)
        .install()
        .unwrap()
        .trust()
        .unwrap();
    }
    for ui_kind_slug in ["console", "monitor"] {
        let resolved = UiFrontend::resolve(
            &workspace,
            "reviewer",
            ui_kind_slug,
            agent_first_ui::UiVersion::new(1, 0),
        )
        .unwrap();
        assert_eq!(resolved.frontend_id(), Some("custom"), "{ui_kind_slug}");
    }

    // SAFETY: still under the lock.
    unsafe { std::env::remove_var(agent_first_ui::LAUNCH_FILE_ENV) };
    let _ = std::fs::remove_dir_all(root);
}

/// A test that wants a Link to lapse in a second writes the policy rather than
/// waiting fifteen minutes for the default.
#[test]
fn the_attention_policy_lands_where_afui_reads_it() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let root = temp_root("attention");
    // SAFETY: serialised by `ENV_LOCK`.
    unsafe {
        std::env::set_var(
            agent_first_ui::LAUNCH_FILE_ENV,
            launch::configuration(&root),
        )
    };

    let path = write_attention_config(Duration::from_secs(1), Duration::from_secs(2)).unwrap();
    let written: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(written["attention"]["idle_timeout_s"], 1);
    assert_eq!(written["attention"]["grace_period_s"], 2);

    // SAFETY: still under the lock.
    unsafe { std::env::remove_var(agent_first_ui::LAUNCH_FILE_ENV) };
    let _ = std::fs::remove_dir_all(root);
}

/// A browser that records rather than opens, so window delivery is testable on
/// a machine with no screen — and so a test suite does not leave windows behind.
#[test]
fn the_stub_browser_records_the_url_instead_of_opening_it() {
    let root = temp_root("browser");
    let record = root.join("opened.txt");
    let binary = stub_browser(&root, &record).unwrap();
    assert!(binary.is_file());

    // AFUI launches the window on a private page that moves on to the session
    // URL; the stub records the session URL a test means.
    let page = root.join("launch.html");
    std::fs::write(
        &page,
        "<!doctype html>\n<script>location.replace(\"http://127.0.0.1:9/abc/#k\");</script>\n",
    )
    .unwrap();
    let launch = format!(
        "--app=file://{}",
        page.display().to_string().replace('\\', "/")
    );
    let launch = if launch.starts_with("--app=file:///") || cfg!(not(windows)) {
        launch
    } else {
        launch.replacen("file://", "file:///", 1)
    };
    let status = std::process::Command::new(&binary)
        .arg(&launch)
        .arg("--no-first-run")
        .status()
        .expect("the stub browser runs");
    assert!(status.success());
    let recorded = std::fs::read_to_string(&record).unwrap();
    assert!(
        recorded.contains("--app=http://127.0.0.1:9/abc/#k --no-first-run"),
        "{recorded}"
    );

    let _ = std::fs::remove_dir_all(root);
}

#[path = "support/provider.rs"]
mod test_support;
