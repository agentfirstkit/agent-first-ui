use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

#[allow(dead_code)]
pub(super) fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

#[allow(dead_code)]
pub(super) fn python_executable() -> PathBuf {
    let output = std::process::Command::new("python3")
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "Python fixture interpreter is required"
    );
    PathBuf::from(String::from_utf8(output.stdout).unwrap().trim())
}

/// One served script: where it runs, and what it wrote back.
pub(super) struct Rig {
    root: tempfile::TempDir,
    pub(super) sessions: PathBuf,
    launch: agent_first_ui::UiLaunchFileHandle,
}

impl Rig {
    pub(super) fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let sessions = root.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let launch = agent_first_ui::UiLaunchFile {
            sessions_directory_path: Some(sessions.clone()),
            config_directory_path: Some(root.path().join("config")),
            ..Default::default()
        }
        .write_temporary()
        .unwrap();
        Self {
            root,
            sessions,
            launch,
        }
    }

    /// Build a launch request for an executable and its arguments.
    #[allow(dead_code)]
    pub(super) fn request(renderer: &str, program: &Path, arguments: Value) -> Value {
        let mut request = json!({
            "event_protocol": {"version": "1.0"},
            "provider_slug": "demo", "ui_kind_slug": "demo", "context": "script-events",
            "program_path": program,
            "arguments": arguments,
            "declaration": {"contract": if renderer == "view" { "afui.view" } else { "demo.page" },
                "requires": {"version": "1.0"}, "default_panel": "main",
                "panels": [{"id": "main", "title": "Demo", "requests_focus": ["demo:item"]}]},
        });
        if renderer == "view" {
            request["renderer"] = json!("view");
        } else {
            request["page_directory_path"] = json!(fixtures().join("script-provider/page"));
        }
        request
    }

    pub(super) fn command(&self) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_afui"));
        command
            .env(agent_first_ui::LAUNCH_FILE_ENV, self.launch.path())
            .current_dir(self.root.path())
            .kill_on_drop(true);
        command
    }

    pub(super) fn provider_command(&self, request: &Value) -> tokio::process::Command {
        let path = self.root.path().join("request.json");
        std::fs::write(&path, serde_json::to_vec(request).unwrap()).unwrap();
        let mut command = self.command();
        command
            .args([
                "session",
                "serve-script",
                "--request-file",
                &path.display().to_string(),
            ])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        command
    }

    pub(super) fn start(&self, request: &Value) -> tokio::process::Child {
        self.provider_command(request).spawn().unwrap()
    }

    /// Run to the end and read every event `afui` wrote.
    #[allow(dead_code)]
    pub(super) async fn run(&self, request: &Value) -> (std::process::ExitStatus, Vec<Value>) {
        let child = self.start(request);
        let output = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output())
            .await
            .expect("the script ends")
            .unwrap();
        let text =
            String::from_utf8(output.stdout).unwrap() + &String::from_utf8(output.stderr).unwrap();
        let events = text
            .lines()
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        (output.status, events)
    }
}
