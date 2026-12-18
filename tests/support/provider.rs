//! What a Provider's own tests need from AFUI in order to test *through* it.
//!
//! A Provider that tests its UI end to end has to arrange the world AFUI reads
//! from: a frontend on disk, trusted, under a config directory that is not the
//! developer's own; a browser that does not open; an attention policy; a
//! registry it can wait on; and a client for AFUI's real live runtime. Without
//! these, each Provider would reimplement them, including the WebSocket
//! framing and AFUI envelope a test should never need to know.
//!
//! A reimplemented fingerprint has a specific failure: it agrees with AFUI
//! today, so the test passes, and it goes on agreeing right up until AFUI's
//! own algorithm changes, at which point every Provider test suite holding such
//! a copy fails for a reason none of them is about. Keeping AFUI honest about *not* drifting is
//! AFUI's own job, pinned by its own tests; a consumer's job is to prove its
//! UI works, and it should be able to do that without knowing how a
//! fingerprint or AFUI request identity is computed.
//!
#![allow(dead_code)]
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use agent_first_ui::{Error, Result, UiSessionEntry};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// Assert the same data-model contracts checked when a view update is sent.
#[track_caller]
pub fn assert_clean_view_data_models(messages: &[serde_json::Value]) {
    let result = agent_first_ui::view::validate_messages_v1(messages);
    assert!(result.is_ok(), "{result:?}");
}

/// A failure while a Provider test drives AFUI's real browser protocol.
#[derive(Debug)]
pub struct RuntimeClientError {
    message: String,
    code: Option<String>,
}

impl RuntimeClientError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: None,
        }
    }

    /// The caller-safe failure code, when the transport itself succeeded and
    /// the request failed.
    #[must_use]
    pub fn code(&self) -> Option<&str> {
        self.code.as_deref()
    }
}

impl fmt::Display for RuntimeClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for RuntimeClientError {}

impl From<agent_first_ui::UiFailure> for RuntimeClientError {
    fn from(error: agent_first_ui::UiFailure) -> Self {
        Self {
            message: error.to_string(),
            code: Some(error.code().to_owned()),
        }
    }
}

fn decode<T: DeserializeOwned>(
    payload: &agent_first_ui::wire::Payload,
) -> std::result::Result<T, RuntimeClientError> {
    agent_first_ui::runtime_client::decode_json(payload)
        .map_err(|error| RuntimeClientError::new(error.message()))
}

/// AFUI's real session runtime, packaged for a Provider's integration tests.
///
/// The test supplies only its domain payloads. This client owns the reserved
/// endpoint, protocol hello, request ids, acknowledgements, WebSocket framing,
/// and decoding the retained values. It delegates to the production native
/// client; production pages use `afui.connect()`.
pub struct RuntimeClient {
    client: agent_first_ui::runtime_client::UiRuntimeClient,
    events: tokio::sync::broadcast::Receiver<agent_first_ui::runtime_client::ClientEvent>,
}

impl RuntimeClient {
    pub async fn connect(
        access_url: &str,
        client_id: &str,
    ) -> std::result::Result<Self, RuntimeClientError> {
        Self::connect_with_role(
            access_url,
            client_id,
            agent_first_ui::UiParticipantRole::viewer(),
        )
    }

    /// Connect a viewer that draws the built-in View catalog.
    pub async fn connect_view(
        access_url: &str,
        client_id: &str,
    ) -> std::result::Result<Self, RuntimeClientError> {
        let role = agent_first_ui::UiParticipantRole::Viewer {
            panel: None,
            locale: None,
            implements: Some(agent_first_ui::UiContract::new(
                agent_first_ui::view::catalog_version(),
            )),
        };
        Self::connect_with_role(access_url, client_id, role)
    }

    fn connect_with_role(
        access_url: &str,
        client_id: &str,
        role: agent_first_ui::UiParticipantRole,
    ) -> std::result::Result<Self, RuntimeClientError> {
        let client =
            agent_first_ui::runtime_client::UiRuntimeClient::connect(access_url, client_id, role)?;
        let events = client.subscribe_events();
        Ok(Self { client, events })
    }

    /// The View messages a page opening now would be shown first: what a
    /// Provider hands a viewer that starts from nothing, the messages of the
    /// one replacement it is started with.
    pub async fn opening_messages(
        &mut self,
    ) -> std::result::Result<Vec<serde_json::Value>, RuntimeClientError> {
        self.connected().await?;
        let mut messages = Vec::new();
        loop {
            let event =
                match tokio::time::timeout(Duration::from_secs(10), self.events.recv()).await {
                    Ok(Ok(event)) => event,
                    Ok(Err(_)) => {
                        return Err(RuntimeClientError::new("runtime closed before the opening"));
                    }
                    Err(_) => {
                        return Err(RuntimeClientError::new("no opening messages arrived"));
                    }
                };
            let agent_first_ui::runtime_client::ClientEvent::Message(payload) = event else {
                continue;
            };
            let Ok(value) = decode::<serde_json::Value>(&payload) else {
                continue;
            };
            let Some(replace) = value.get("replace") else {
                continue;
            };
            messages.extend(
                replace["messages"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .cloned(),
            );
            return Ok(messages);
        }
    }

    async fn connected(&self) -> std::result::Result<(), RuntimeClientError> {
        use agent_first_ui::runtime_client::ConnectionState;
        let mut connection = self.client.subscribe_connection();
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let state = connection.borrow_and_update().clone();
                match state {
                    ConnectionState::Live => break Ok(()),
                    ConnectionState::Closed(_) => {
                        break Err(RuntimeClientError::new(
                            "runtime closed before the opening state",
                        ));
                    }
                    _ => {}
                }
                connection
                    .changed()
                    .await
                    .map_err(|_| RuntimeClientError::new("runtime closed before becoming ready"))?;
            }
        })
        .await
        .map_err(|_| RuntimeClientError::new("runtime opening handshake timed out"))?
    }

    /// The value the Provider published under `state` to every viewer, as of
    /// the moment the connection is ready.
    pub async fn opening_state<SurfaceState: DeserializeOwned>(
        &mut self,
    ) -> std::result::Result<Option<SurfaceState>, RuntimeClientError> {
        self.connected().await?;
        self.client
            .subscribe_values()
            .borrow()
            .get("state")
            .map(|value| decode(&value.payload))
            .transpose()
    }

    /// The session's View assets, as its welcome named them: what each
    /// `asset:<name>` in its view resolves to.
    pub async fn view_assets(
        &mut self,
    ) -> std::result::Result<BTreeMap<String, agent_first_ui::UiBytesRef>, RuntimeClientError> {
        self.connected().await?;
        Ok(self
            .client
            .subscribe_metadata()
            .borrow()
            .as_ref()
            .and_then(|metadata| metadata.view.as_ref())
            .map_or_default(|view| view.assets.clone()))
    }

    /// Ask the Provider something and wait for its answer.
    pub async fn request<Request: Serialize, Reply: DeserializeOwned>(
        &mut self,
        request: &Request,
    ) -> std::result::Result<Reply, RuntimeClientError> {
        let payload = agent_first_ui::runtime_client::json_value(request)?;
        let answer = self.client.request(payload).await?.result().await?;
        decode(&answer)
    }

    /// Like [`Self::request`], handing each progress report to `observe`.
    pub async fn request_with_progress<Request, Reply, Progress, Observe>(
        &mut self,
        request: &Request,
        mut observe: Observe,
    ) -> std::result::Result<Reply, RuntimeClientError>
    where
        Request: Serialize,
        Reply: DeserializeOwned,
        Progress: DeserializeOwned,
        Observe: FnMut(Progress),
    {
        let payload = agent_first_ui::runtime_client::json_value(request)?;
        let mut open = self.client.request(payload).await?;
        while let Some(progress) = open.progress().await {
            observe(decode(&progress)?);
        }
        decode(&open.result().await?)
    }

    pub async fn close(&mut self) -> std::result::Result<(), RuntimeClientError> {
        self.client.close();
        Ok(())
    }
}

/// Synchronous test driver using the same native client, not another protocol.
pub struct BlockingRuntimeClient {
    client: RuntimeClient,
    runtime: tokio::runtime::Runtime,
}
impl BlockingRuntimeClient {
    pub fn connect(
        access_url: &str,
        client_id: &str,
    ) -> std::result::Result<Self, RuntimeClientError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| RuntimeClientError::new(error.to_string()))?;
        let client = runtime.block_on(RuntimeClient::connect(access_url, client_id))?;
        Ok(Self { client, runtime })
    }
    pub fn opening_state<SurfaceState: DeserializeOwned>(
        &mut self,
    ) -> std::result::Result<Option<SurfaceState>, RuntimeClientError> {
        self.runtime.block_on(self.client.opening_state())
    }
    pub fn opening_messages(
        &mut self,
    ) -> std::result::Result<Vec<serde_json::Value>, RuntimeClientError> {
        self.runtime.block_on(self.client.opening_messages())
    }
    pub fn request<Request: Serialize, Reply: DeserializeOwned>(
        &mut self,
        request: &Request,
    ) -> std::result::Result<Reply, RuntimeClientError> {
        self.runtime.block_on(self.client.request(request))
    }
    pub fn request_with_progress<Request, Reply, Progress, Observe>(
        &mut self,
        request: &Request,
        observe: Observe,
    ) -> std::result::Result<Reply, RuntimeClientError>
    where
        Request: Serialize,
        Reply: DeserializeOwned,
        Progress: DeserializeOwned,
        Observe: FnMut(Progress),
    {
        self.runtime
            .block_on(self.client.request_with_progress(request, observe))
    }
    pub fn close(&mut self) -> std::result::Result<(), RuntimeClientError> {
        self.runtime.block_on(self.client.close())
    }
}

/// A frontend on disk, as `afui frontend init` would leave it.
///
/// The files are the caller's — this is not a template gallery. What it owns
/// is where they go and what `frontend.json` has to say, both of which are
/// AFUI's rules rather than the Provider's.
///
/// ```no_run
/// # use test_support::InstalledFrontend;
/// # fn example(workspace: &std::path::Path, config: &std::path::Path) -> agent_first_ui::Result<()> {
/// InstalledFrontend::new(workspace, "reviewer", "console", agent_first_ui::UiVersion::new(1, 0))
///     .with_frontend_id("custom")
///     .with_file("templates/page.html.j2", "<main><!-- marker --></main>")
///     .install()?
///     .trust_in(config)?;
/// # Ok(())
/// # }
/// ```
pub struct InstalledFrontend {
    workspace_root: PathBuf,
    address: agent_first_ui::pack::PackAddress,
    ui_api_version: agent_first_ui::UiVersion,
    frontend_id: String,
    files: BTreeMap<String, Vec<u8>>,
}

/// A workspace pack of any kind that is on disk, and knows where it went.
pub struct PackOnDisk {
    workspace_root: PathBuf,
    address: agent_first_ui::pack::PackAddress,
}

impl InstalledFrontend {
    /// A frontend for one `provider_slug` + `ui_kind_slug`, in this workspace.
    ///
    /// # Panics
    ///
    /// When either is not an identifier: a test names its own frontend.
    #[allow(clippy::expect_used)]
    pub fn new(
        workspace_root: impl Into<PathBuf>,
        provider_slug: &str,
        ui_kind_slug: &str,
        ui_api_version: agent_first_ui::UiVersion,
    ) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            address: agent_first_ui::pack::PackAddress::frontend(provider_slug, ui_kind_slug)
                .expect("a test frontend is addressed by identifiers"),
            ui_api_version,
            frontend_id: "test_frontend".to_owned(),
            files: BTreeMap::new(),
        }
    }

    /// The id this frontend reports as, which is what a Provider's readiness
    /// output names when an override is actually serving.
    #[must_use]
    pub fn with_frontend_id(mut self, frontend_id: impl Into<String>) -> Self {
        self.frontend_id = frontend_id.into();
        self
    }

    /// One file, at a path relative to the frontend's own root.
    #[must_use]
    pub fn with_file(mut self, path: impl Into<String>, contents: impl Into<Vec<u8>>) -> Self {
        self.files.insert(path.into(), contents.into());
        self
    }

    /// Write it, `frontend.json` included.
    pub fn install(self) -> Result<PackOnDisk> {
        let manifest = serde_json::json!({
            "frontend_id": self.frontend_id,
            "ui_api_version": self.ui_api_version,
        });
        let mut files = self.files;
        files.insert(
            agent_first_ui::pack::PackKind::Frontend
                .manifest_file()
                .to_owned(),
            serde_json::to_vec_pretty(&manifest).map_err(|error| Error::PackManifest {
                manifest: agent_first_ui::pack::PackKind::Frontend.manifest_file(),
                message: error.to_string(),
                findings: Vec::new(),
            })?,
        );
        PackOnDisk::write(self.workspace_root, self.address, &files)
    }
}

impl PackOnDisk {
    /// Write a workspace pack's files as they are given, for a pack of any kind.
    pub fn write(
        workspace_root: impl Into<PathBuf>,
        address: agent_first_ui::pack::PackAddress,
        files: &BTreeMap<String, Vec<u8>>,
    ) -> Result<Self> {
        let on_disk = Self::at(workspace_root, address);
        let root = on_disk.root();
        std::fs::create_dir_all(&root).map_err(Error::Io)?;
        for (path, contents) in files {
            let file = root.join(path);
            if let Some(parent) = file.parent() {
                std::fs::create_dir_all(parent).map_err(Error::Io)?;
            }
            std::fs::write(file, contents).map_err(Error::Io)?;
        }
        Ok(on_disk)
    }

    /// A workspace pack already on disk, for a test that wrote the files itself.
    pub fn at(
        workspace_root: impl Into<PathBuf>,
        address: agent_first_ui::pack::PackAddress,
    ) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            address,
        }
    }

    /// Where the files are, for a test that wants to edit one afterwards.
    #[must_use]
    pub fn root(&self) -> PathBuf {
        self.address.workspace_root(&self.workspace_root)
    }

    /// Trust exactly these bytes, as `afui frontend enable` or `afui template
    /// enable` would, in the config directory this test is using — through
    /// AFUI's own trust code, so a test proves its pack serves rather than
    /// that its copy of a hash function still matches.
    ///
    /// Naming the directory rather than resolving the AFUI configuration: a test
    /// binary runs its tests on several threads, so pointing a process-wide
    /// variable at one test's tree points it at every concurrent test's tree
    /// too.
    pub fn trust_in(&self, config_dir: impl AsRef<Path>) -> Result<&Self> {
        agent_first_ui::pack::enable_pack(
            &self.address,
            &self.workspace_root,
            config_dir.as_ref(),
        )?;
        Ok(self)
    }

    /// The same, in the configured AFUI directory — for a test that has
    /// only one config directory and never runs beside another.
    pub fn trust(&self) -> Result<&Self> {
        self.trust_in(agent_first_ui::global_afui_root()?)
    }

    /// Revoke trust by editing a file, which is what a person does by accident
    /// and what the whole trust model is about noticing.
    pub fn edit(&self, path: &str, contents: impl AsRef<[u8]>) -> Result<()> {
        std::fs::write(self.root().join(path), contents).map_err(Error::Io)
    }
}

/// Write an isolated launch file that lasts as long as the fixture directory.
pub fn configuration_launch_file(directory: &Path) -> Result<PathBuf> {
    let directory = std::path::absolute(directory).map_err(agent_first_ui::Error::Io)?;
    std::fs::create_dir_all(&directory).map_err(agent_first_ui::Error::Io)?;
    let path = directory.join("afui-test-launch.json");
    let staging = tempfile::NamedTempFile::new_in(&directory).map_err(agent_first_ui::Error::Io)?;
    serde_json::to_writer(
        staging.as_file(),
        &agent_first_ui::UiLaunchFile {
            config_directory_path: Some(directory),
            ..Default::default()
        },
    )
    .map_err(|error| agent_first_ui::Error::Io(std::io::Error::other(error)))?;
    staging
        .persist(&path)
        .map_err(|error| agent_first_ui::Error::Io(error.error))?;
    Ok(path)
}

/// Write the global attention policy in the configured AFUI directory.
/// A test that wants a Link to lapse in a second
/// writes it here rather than waiting fifteen minutes for the default.
pub fn write_attention_config(idle_timeout: Duration, grace_period: Duration) -> Result<PathBuf> {
    let root = agent_first_ui::global_afui_root()?;
    std::fs::create_dir_all(&root).map_err(Error::Io)?;
    let path = root.join("config.json");
    let config = serde_json::json!({
        "attention": {
            "idle_timeout_s": idle_timeout.as_secs(),
            "grace_period_s": grace_period.as_secs(),
        }
    });
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(&config).map_err(|error| Error::PackManifest {
            manifest: "config.json",
            message: error.to_string(),
            findings: Vec::new(),
        })?,
    )
    .map_err(Error::Io)?;
    Ok(path)
}

/// A browser that records the session URL it was told to open and does not
/// open it.
///
/// Any test of window delivery needs one, and the script is easy to get
/// subtly wrong per platform. Returns the path to point `browser_binary_path`
/// at; the arguments land in `record_at`, one line per launch.
///
/// AFUI launches a window on a private page that moves on to the session URL,
/// so the credential is never in the browser's arguments. The stub reads that
/// page and records `--app=<the session URL>` in its place, which is what a
/// test asserting on the URL means.
///
/// On Unix this is a shell script; on Windows a batch file that runs a
/// PowerShell script beside it. A test asserting on the recorded URL does not
/// have to know which.
pub fn stub_browser(directory: &Path, record_at: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(directory).map_err(Error::Io)?;
    let record = record_at.display().to_string();
    #[cfg(windows)]
    let (name, script) = {
        let resolver = directory.join("stub-browser.ps1");
        std::fs::write(
            &resolver,
            format!(
                "$out = foreach ($arg in $args) {{\r\n\
                 if ($arg -like '--app=file:*') {{\r\n\
                 $page = [Uri]::new($arg.Substring(6)).LocalPath\r\n\
                 $match = [regex]::Match((Get-Content -Raw $page), 'location\\.replace\\(\"(.*)\"\\);')\r\n\
                 '--app=' + ($match.Groups[1].Value -replace '\\\\u003c', '<')\r\n\
                 }} else {{ $arg }}\r\n\
                 }}\r\n\
                 Add-Content -LiteralPath '{record}' -Value ($out -join ' ')\r\n"
            ),
        )
        .map_err(Error::Io)?;
        (
            "stub-browser.bat",
            "@powershell -NoProfile -ExecutionPolicy Bypass -File \"%~dp0stub-browser.ps1\" %*\r\n"
                .to_owned(),
        )
    };
    #[cfg(not(windows))]
    let (name, script) = (
        "stub-browser.sh",
        format!(
            "#!/bin/sh\n\
             line=''\n\
             for arg in \"$@\"; do\n\
             case \"$arg\" in\n\
             --app=file://*) arg=\"--app=$(sed -n 's/.*location\\.replace(\"\\(.*\\)\");.*/\\1/p' \"${{arg#--app=file://}}\" | sed 's/\\\\u003c/</g')\" ;;\n\
             esac\n\
             line=\"$line${{line:+ }}$arg\"\n\
             done\n\
             printf '%s\\n' \"$line\" >> '{record}'\n"
        ),
    );
    let path = directory.join(name);
    std::fs::write(&path, script).map_err(Error::Io)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .map_err(Error::Io)?;
    }
    Ok(path)
}

/// Wait for a session another process announced to appear in the registry.
///
/// For a test that drives a Provider as a child process, where nothing on this
/// side knows how far along that process is. A test that holds the session
/// itself does not need this: announcing happens inside `attach`, before the
/// active session is handed back. `None` when nothing matched within
/// `timeout`.
///
/// Blocks the calling thread. From an async test that is `spawn_blocking`, not
/// a direct call — a single-threaded runtime blocked here cannot also run the
/// task that would satisfy the wait.
///
/// Reads the session registry selected by the launch configuration.
#[must_use]
pub fn wait_for_session(
    provider_slug: &str,
    ui_kind_slug: &str,
    timeout: Duration,
) -> Option<UiSessionEntry> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(sessions) = agent_first_ui::list_sessions()
            && let Some(found) = sessions.into_iter().find(|entry| {
                entry.provider_slug == provider_slug && entry.ui_kind_slug == ui_kind_slug
            })
        {
            return Some(found);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Wait for the registry to hold no session for this Provider.
///
/// The direction that is genuinely late even in-process: a session is
/// withdrawn when its handle drops, which a test observes some moments later.
/// Blocks the calling thread, on the same terms as [`wait_for_session`].
#[must_use]
pub fn wait_for_no_session(provider_slug: &str, ui_kind_slug: &str, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let gone = agent_first_ui::list_sessions().is_ok_and(|sessions| {
            !sessions.iter().any(|entry| {
                entry.provider_slug == provider_slug && entry.ui_kind_slug == ui_kind_slug
            })
        });
        if gone {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Launch one declared surface in an isolated registry. Verify its private
/// HTTP route while checking the owning process for TCP listeners with lsof.
/// The caller supplies the command including any required fixture arguments.
#[cfg(unix)]
pub async fn assert_hosted_unix(
    command: &mut tokio::process::Command,
    provider_slug: &str,
    ui_kind_slug: &str,
) -> Result<()> {
    use agent_first_ui::{
        ResolveSession, SessionResolver, UiHostedTransport, UiLaunchFile, UiSessionEndpoint,
    };
    use std::{os::unix::fs::PermissionsExt, process::Stdio};
    let root = tempfile::Builder::new()
        .prefix("afui-")
        .tempdir_in("/tmp")?;
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))?;
    let registry = root.path().join("sessions");
    let transport = UiHostedTransport::Unix {
        directory_path: root.path().into(),
    };
    let launch = UiLaunchFile {
        hosted_transport: Some(transport.clone()),
        config_directory_path: Some(root.path().join("config")),
        sessions_directory_path: Some(registry.clone()),
        ..Default::default()
    }
    .write_temporary()?;
    let mut child = command
        .env(agent_first_ui::LAUNCH_FILE_ENV, launch.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let check = async {
        let pid = child.id().ok_or(Error::SessionRuntimeClosed)?;
        let entry = loop {
            if child.try_wait()?.is_some() {
                return Err(Error::SessionRuntimeClosed);
            }
            if let Some(entry) = agent_first_ui::list_sessions_in(&registry)?
                .into_iter()
                .find(|e| e.provider_slug == provider_slug && e.ui_kind_slug == ui_kind_slug)
            {
                break entry;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        };
        if !matches!(entry.endpoint, UiSessionEndpoint::Unix { .. }) {
            return Err(Error::EndpointMismatch);
        }
        let dialer = SessionResolver::default()
            .with_hosted(transport)
            .resolve(&entry)?;
        let url = url::Url::parse(&entry.endpoint.logical_url_secret()?)
            .map_err(|_| Error::EndpointInvalid)?;
        let (status, _) = agent_first_ui::transport::session_request(
            &*dialer,
            &url,
            hyper::Method::GET,
            16 * 1024 * 1024,
        )
        .await?;
        if !status.is_success() {
            return Err(Error::TransportUnavailable);
        }
        let sockets = tokio::process::Command::new("lsof")
            .args([
                "-nP",
                "-a",
                "-p",
                &pid.to_string(),
                "-iTCP",
                "-sTCP:LISTEN",
                "-Fp",
            ])
            .kill_on_drop(true)
            .output()
            .await?;
        if sockets.status.code() != Some(1)
            || !sockets.stdout.is_empty()
            || !sockets.stderr.is_empty()
        {
            return Err(Error::Io(std::io::Error::other(
                "expected a live provider with no TCP listener",
            )));
        }
        if child.try_wait()?.is_some() {
            return Err(Error::SessionRuntimeClosed);
        }
        Ok(())
    };
    let result = tokio::time::timeout(Duration::from_secs(20), check).await;
    if child.try_wait()?.is_none() {
        child.kill().await?;
    }
    child.wait().await?;
    result.map_err(|_| Error::TransportUnavailable)?
}
