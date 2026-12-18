//! Host-facing session discovery, attention, and isolated reverse proxies.
//!
//! Window management belongs to the embedding host. Registry control roots
//! serve no page; direct links redirect to their sole provider page. Every
//! mount has an independent credential and the host selects path, hostname or
//! per-port isolation according to its renderer's storage boundary.

use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::transport::{Dialer, Listener, ListenerFactory, TcpListenerFactory, http_service};
use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{Response, StatusCode};
use axum::response::{Html, IntoResponse};

use crate::host::split_first_segment;
use crate::{Error, Result, UiAccessToken, UiExpiry, UiSecurityPolicy, UiSessionEntry};

mod addressing;
pub(crate) mod attention;
mod mounts;
mod ports;
mod proxy;
pub(crate) use proxy::AFUI_REMOTE_VIEW;
mod control;

use addressing::{
    ORIGIN_LABEL_PREFIX, PROXY_SEGMENT, advertised_authority, hostname_of, mount_secret_of,
    requested_authority, session_origin_base,
};
pub use attention::UiAttentionPolicy;
pub(crate) use attention::configured_browser_binary;
use attention::{AttentionClock, Phase};
use mounts::{MountedSession, Mounts};
use proxy::{Framing, Proxied};

use crate::{ResolveSession, SessionResolver};

/// What an address this listener does not recognise renders in a browser.
///
/// The body is deliberately identical for a malformed, unknown, expired, or
/// revoked credential: a 404 must not become an oracle for what is running.
/// Naming the response as HTML matters on mobile Safari, which otherwise
/// downloads Axum's empty, untyped 404 as `document.txt` on a top-level
/// navigation instead of showing an error page.
const NOT_FOUND_HTML: &str =
    "<!doctype html><meta charset=\"utf-8\"><title>Not Found</title><h1>Not Found</h1>";

/// A direct link is a single-use delivery. Shared pages retain their entry URL.
const GONE_HTML: &str = "<!doctype html><meta charset=\"utf-8\"><title>Link Expired</title>\
    <h1>This link expired</h1><p>This delivery ended after being unattended.</p>";

/// Serve the live sessions on this machine to a browser that is not on it.
pub struct SessionServer<A = SocketAddr> {
    listen: A,
    advertised_host: Option<String>,
    session_origin_host: Option<String>,
    session_origin_ports: bool,
    attention_policy: Option<UiAttentionPolicy>,
    source: SessionSource,
    allow: Arc<dyn Fn(&UiSessionEntry) -> bool + Send + Sync>,
    resolve: Arc<dyn ResolveSession>,
    listeners: Arc<dyn ListenerFactory>,
}

/// Which sessions this page is allowed to expose.
///
/// The long-running CLI page follows the cross-process registry. A direct link
/// is deliberately narrower: it receives exactly the one session the caller
/// just created, so handing out that link never reveals an unrelated session
/// running on the same machine.
enum SessionSource {
    Registry {
        context: Option<String>,
        directory: Option<PathBuf>,
    },
    Fixed(Vec<UiSessionEntry>),
}

/// Where a framed session is reached, which is the only thing that differs
/// between the shapes this listener can take.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Addressing {
    /// Every session is a path on the listener's own origin. One name, no DNS
    /// to arrange, and frames that are isolated by being given an opaque origin
    /// — which costs them browser storage.
    Path,
    /// Every session is `s-<credential>.<base_host>`, an origin of its own.
    /// Isolation is then the browser's origin boundary rather than an attribute
    /// on a frame, and a framed UI keeps its own storage.
    PerSession { base_host: String },
    /// Native hosts with one isolated ephemeral data store per session.
    PerPort,
}

/// A bound listener with its credential minted, not yet answering requests.
///
/// Binding and running are separate so the caller can tell the person where to
/// go before the call blocks.
pub struct ServedSessions<A = SocketAddr> {
    listener: Box<dyn Listener>,
    state: Arc<ServeState>,
    control_events: crate::session_protocol::ProviderEvents,
    access_url: String,
    local_addr: A,
}

/// A direct remote page that is already answering requests.
///
/// Kept crate-private because Providers interact with it through
/// [`crate::ActiveUiDelivery`]. That is where a lapsed page becomes the typed
/// terminal outcome for the one session it carries.
pub(crate) struct ActiveRemoteAccess {
    access_url: String,
    state: Arc<ServeState>,
    server_task: tokio::task::JoinHandle<Result<()>>,
}

impl SessionServer {
    #[must_use]
    pub fn new(listen: SocketAddr) -> Self {
        Self::configured(listen)
    }
}

/// A weak view of the dedicated entrances. Holding it never keeps a server alive.
#[derive(Clone)]
pub struct SessionEntrances(std::sync::Weak<ServeState>);

impl SessionEntrances {
    /// Get the stream endpoint for a current control snapshot credential.
    pub fn dialer(&self, secret: &str) -> Option<Arc<dyn Dialer>> {
        let state = self.0.upgrade()?;
        let mounts = state.mounts.lock().ok()?;
        if state.token.is_revoked() || state.attention.phase(&state.attention_policy) == Phase::Dead
        {
            return None;
        }
        mounts.lookup(secret, &state.attention_policy)?;
        state.ports.lock().ok()?.as_ref()?.dialer(secret)
    }

    /// Resolve one registration within this view, including before the first
    /// control client connects. A replacement must be authorized separately.
    pub async fn registration(
        &self,
        entry: &UiSessionEntry,
    ) -> Result<Option<(url::Url, Arc<dyn Dialer>)>> {
        let Some(state) = self.0.upgrade() else {
            return Ok(None);
        };
        let (sessions, _) = state.sessions(None).await?;
        let Some(address) = sessions
            .into_iter()
            .find(|s| {
                s.entry.session_id == entry.session_id
                    && s.entry.registration_id == entry.registration_id
                    && s.entry.endpoint == entry.endpoint
            })
            .and_then(|s| s.address)
        else {
            return Ok(None);
        };
        let Some(dialer) = self.dialer(&address.mount_secret) else {
            return Ok(None);
        };
        let url = url::Url::parse(&address.proxy_url_secret).map_err(|_| Error::EndpointInvalid)?;
        Ok(Some((url, dialer)))
    }
}

impl ServedSessions<()> {
    #[must_use]
    pub fn entrances(&self) -> SessionEntrances {
        SessionEntrances(Arc::downgrade(&self.state))
    }
}

impl SessionServer<()> {
    /// Prepare a registry view without binding an IP listener. Providers
    /// are admitted only through the resolver configured on this view.
    #[must_use]
    pub fn unbound() -> Self {
        Self::configured(())
    }

    /// Serve the filtered view and its control channel on supplied streams.
    /// The authority is a logical HTTP host with an optional port.
    pub fn on_streams(
        self,
        authority: &str,
        listener: Box<dyn Listener>,
        channel: impl Fn(url::Origin) -> (Arc<dyn Dialer>, Box<dyn Listener>) + Send + Sync + 'static,
    ) -> Result<ServedSessions<()>> {
        let base = format!("http://{authority}/");
        let invalid = || Error::InvalidBaseUrl {
            value: base.clone(),
        };
        let url = url::Url::parse(&base).map_err(|_| invalid())?;
        let canonical = &url[url::Position::BeforeHost..url::Position::AfterPort];
        if !canonical.eq_ignore_ascii_case(authority) {
            return Err(invalid());
        }
        let policy = self.resolved_policy()?;
        self.prepare(
            listener,
            (),
            canonical.to_owned(),
            Addressing::PerPort,
            Some(ports::Source::Streams(Box::new(channel))),
            policy,
        )
    }
}

impl<A> SessionServer<A> {
    fn configured(listen: A) -> Self {
        Self {
            listen,
            advertised_host: None,
            session_origin_host: None,
            session_origin_ports: false,
            attention_policy: None,
            allow: Arc::new(|_| true),
            resolve: Arc::new(SessionResolver::default()),
            listeners: Arc::new(TcpListenerFactory),
            source: SessionSource::Registry {
                context: None,
                directory: None,
            },
        }
    }

    /// When an unattended page lapses, and how much warning it gets.
    ///
    /// Applies to the page and to every session it frames, from the one signal:
    /// the page saying somebody is looking at it, and traffic through a frame.
    /// One policy rather than two, because a person attending the page is
    /// attending what is on it, and splitting the two would ask them to keep a
    /// terminal alive twice.
    #[must_use]
    pub fn with_attention_policy(mut self, policy: UiAttentionPolicy) -> Self {
        self.attention_policy = Some(policy);
        self
    }

    /// Follow only registry sessions whose opaque launcher label equals `value`.
    /// This is exact matching, with no prefix parsing or authorization semantics.
    #[must_use]
    pub fn with_context_filter(mut self, value: impl Into<String>) -> Self {
        let directory = match self.source {
            SessionSource::Registry { directory, .. } => directory,
            SessionSource::Fixed(_) => None,
        };
        self.source = SessionSource::Registry {
            context: Some(value.into()),
            directory,
        };
        self
    }

    /// Further restrict the visible registrations before listing or forwarding
    /// control requests. The predicate is evaluated again on each registry read.
    #[must_use]
    pub fn with_session_filter(
        mut self,
        allow: impl Fn(&UiSessionEntry) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.allow = Arc::new(allow);
        self
    }

    /// Resolve each new registration separately. A rejected endpoint is never
    /// retried over a default transport.
    #[must_use]
    pub fn with_resolver(mut self, resolve: impl ResolveSession) -> Self {
        self.resolve = Arc::new(resolve);
        self
    }

    /// Follow the registry in `directory` instead of the one
    /// the launch file or the machine-wide default names.
    #[must_use]
    pub fn with_sessions_directory(mut self, directory: impl Into<PathBuf>) -> Self {
        let context = match self.source {
            SessionSource::Registry { context, .. } => context,
            SessionSource::Fixed(_) => None,
        };
        self.source = SessionSource::Registry {
            context,
            directory: Some(directory.into()),
        };
        self
    }

    /// Restrict this listener to sessions supplied by its owning delivery.
    pub(crate) fn with_fixed_sessions(mut self, sessions: Vec<UiSessionEntry>) -> Self {
        self.source = SessionSource::Fixed(sessions);
        self
    }
}

impl SessionServer {
    /// Advertise a different authority than the one bound.
    ///
    /// Binding `0.0.0.0` is how this becomes reachable from anywhere but here,
    /// and `0.0.0.0` is not an address anyone can open. A host without a port
    /// keeps the bound one.
    #[must_use]
    pub fn with_advertised_host(mut self, host: impl Into<String>) -> Self {
        self.advertised_host = Some(host.into());
        self
    }

    /// Give every session an origin of its own, under `host`.
    ///
    /// A session then answers at `s-<credential>.<host>` rather than at
    /// `<host>/s/<credential>/`, and the page frames it there. What that buys is
    /// browser storage: isolation stops being "the frame has no origin at all"
    /// and becomes "the frame has a different origin", which is a boundary the
    /// browser draws for free and which `localStorage` lives on the right side
    /// of.
    ///
    /// What it costs is names. `*.<host>` has to resolve to this listener, and
    /// behind TLS the certificate has to cover `*.<host>` too. `localhost` costs
    /// nothing — Chrome, Firefox and Safari all resolve `*.localhost` to the
    /// loopback address with no DNS at all — which is what makes this usable on
    /// the machine doing the work and worth arranging anywhere else.
    ///
    /// This is also the authority the page itself is advertised at, unless
    /// [`Self::with_advertised_host`] has already named one: the page and its
    /// frames have to agree on where the page is, or the frames refuse to load.
    #[must_use]
    pub fn with_session_origin_host(mut self, host: impl Into<String>) -> Self {
        let host = host.into();
        self.advertised_host.get_or_insert_with(|| host.clone());
        self.session_origin_host = Some(host);
        self
    }

    /// Give each mount a separate OS-assigned port on the bound IP.
    ///
    /// Only for native hosts that give every session a separate non-persistent
    /// data store, destroying it when its mount address changes or disappears.
    /// Ports isolate origins, but cookies in a shared browser profile ignore
    /// ports. Browser pages and shared profiles are unsupported in this shape.
    /// The shell does not frame these mounts. Mutually exclusive with
    /// [`Self::with_session_origin_host`]; `bind` rejects using both.
    #[must_use]
    pub fn with_session_origin_ports(mut self) -> Self {
        self.session_origin_ports = true;
        self
    }

    /// Set the factory for incoming IP listeners.
    #[must_use]
    pub fn with_transport(mut self, listeners: Arc<dyn ListenerFactory>) -> Self {
        self.listeners = listeners;
        self
    }

    /// Bind the listener and mint the credential the person will use.
    pub async fn bind(self) -> Result<ServedSessions> {
        if self.session_origin_ports && self.session_origin_host.is_some() {
            return Err(Error::ConflictingSessionOrigins);
        }
        let policy = self.resolved_policy()?;
        let addressing = match &self.session_origin_host {
            Some(host) => Addressing::PerSession {
                base_host: session_origin_base(host)?,
            },
            None if self.session_origin_ports => Addressing::PerPort,
            None => Addressing::Path,
        };
        let listener = self.listeners.bind(self.listen).map_err(Error::Io)?;
        let local_addr = listener.local_addr().map_err(Error::Io)?;
        let authority = match &self.advertised_host {
            Some(host) => crate::lan::authority_with_port(host, local_addr.port()),
            None => advertised_authority(local_addr),
        };
        let ports = self
            .session_origin_ports
            .then(|| ports::Source::Ip(local_addr.ip(), self.listeners.clone()));
        self.prepare(listener, local_addr, authority, addressing, ports, policy)
    }
}

impl<A> SessionServer<A> {
    fn resolved_policy(&self) -> Result<UiAttentionPolicy> {
        self.attention_policy
            .map_or_else(UiAttentionPolicy::load_global, Ok)
    }

    fn prepare(
        self,
        listener: Box<dyn Listener>,
        local_addr: A,
        authority: String,
        addressing: Addressing,
        ports: Option<ports::Source>,
        attention_policy: UiAttentionPolicy,
    ) -> Result<ServedSessions<A>> {
        // The page and its frames are one arrangement or they are nothing: a
        // frame at `s-….<base>` names `<base>` as the only page allowed to
        // embed it, so a page reached at any other name would be refused by the
        // browser with nothing on this side to explain it. Said here, once, and
        // out loud.
        if let Addressing::PerSession { base_host } = &addressing
            && hostname_of(&authority).to_ascii_lowercase() != *base_host
        {
            return Err(Error::InvalidSessionOriginHost {
                value: authority,
                reason: "the page is advertised at a host its sessions are not named under, so \
                         every frame it builds would be refused",
            });
        }
        // The credential itself never expires; what expires is the page's
        // attention (§`UiAttentionPolicy`), and that is a decision this listener
        // makes rather than one the token's own clock could make for it. A
        // token that slid forward on every authorized request would be renewed
        // by a host reading the session list — which is a host asking a
        // question, not a person being there.
        let token = UiAccessToken::issue(UiExpiry::Never)?;
        let access_url = format!("http://{authority}/{}/", token.secret().expose_secret());
        let (control, control_events) = control::ControlHub::new();
        Ok(ServedSessions {
            listener,
            control_events,
            state: Arc::new_cyclic(|weak| ServeState {
                authority: authority.to_ascii_lowercase(),
                token,
                allow: self.allow,
                resolve: self.resolve,
                attention_policy,
                attention: Arc::new(AttentionClock::new()),
                closing: tokio::sync::watch::channel(()).0,
                refresh: tokio::sync::Mutex::new(()),
                mounts: Mutex::new(Mounts::default()),
                ports: Mutex::new(
                    ports.map(|source| ports::PortListeners::new(weak.clone(), &authority, source)),
                ),
                control,
                addressing,
                source: self.source,
            }),
            access_url,
            local_addr,
        })
    }
}

impl ServedSessions {
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }
}

impl<A: Send + 'static> ServedSessions<A> {
    /// Credential-bearing logical URL. It is directly browsable only when the
    /// browser can reach the configured listener at this authority.
    #[must_use]
    pub fn access_url(&self) -> &str {
        &self.access_url
    }

    /// The attention policy this listener loaded or was explicitly given.
    #[must_use]
    pub fn attention_policy(&self) -> UiAttentionPolicy {
        self.state.attention_policy
    }

    /// Answer requests until `shutdown` resolves.
    ///
    /// Deliberately not a graceful drain: a terminal's event stream has no end
    /// of its own, so waiting for in-flight requests to finish would be waiting
    /// for the person to close the page they are no longer looking at.
    pub async fn run(self, shutdown: impl Future<Output = ()> + Send) -> Result<()> {
        let _ports = ports::Shutdown(Arc::clone(&self.state));
        let app = Router::new()
            .fallback(dispatch)
            .with_state(Arc::clone(&self.state));
        let (listener, app) = http_service(self.listener, app);
        let served = axum::serve(listener, app);
        tokio::select! {
            result = served => result.map_err(Error::Io),
            () = shutdown => Ok(()),
            () = control::serve_events(Arc::clone(&self.state), self.control_events) => Ok(()),
            result = async {
                // Mounts follow the registry while somebody is reading them: a
                // host on the control connection, or a native host whose
                // per-port listeners exist only through this loop.
                let per_port = self.state.addressing == Addressing::PerPort;
                loop {
                    if per_port || self.state.control.connected() {
                        match self.state.publish_control().await {
                            Err(error) if per_port => return Err(error),
                            Ok(_) | Err(_) => {}
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
            } => result,
            () = async {
                loop {
                    self.state.attention.wait_until_dead(&self.state.attention_policy).await;
                    self.state.shell_phase();
                    self.state.attention.wait_until_resumed(&self.state.attention_policy).await;
                }
            } => Ok(()),
        }
    }

    /// Start answering in the background for one direct delivery.
    pub(crate) fn start(self) -> ActiveRemoteAccess {
        let access_url = self.access_url.clone();
        let state = Arc::clone(&self.state);
        let server_task = tokio::spawn(self.run(std::future::pending::<()>()));
        ActiveRemoteAccess {
            access_url,
            state,
            server_task,
        }
    }
}

impl ActiveRemoteAccess {
    pub(crate) fn access_url(&self) -> &str {
        &self.access_url
    }

    pub(crate) fn attention_policy(&self) -> UiAttentionPolicy {
        self.state.attention_policy
    }

    /// The provider can signal Closed before hyper receives its 204.
    /// Let only those end requests finish before revoking the link.
    pub(crate) async fn finish_close(&self) {
        let _ = tokio::time::timeout(control::FORWARD_BUDGET, self.state.closing.closed()).await;
    }

    /// Wait until the shared attention clock lapses or the listener fails.
    pub(crate) async fn wait_until_expired(&mut self) -> Result<()> {
        tokio::select! {
            () = self.state.attention.wait_until_dead(&self.state.attention_policy) => Ok(()),
            result = &mut self.server_task => match result {
                Ok(result) => result,
                Err(error) => Err(Error::Io(std::io::Error::other(format!(
                    "remote UI listener task failed: {error}"
                )))),
            },
        }
    }
}

impl Drop for ActiveRemoteAccess {
    fn drop(&mut self) {
        self.server_task.abort();
    }
}

/// Everything one running listener holds.
struct ServeState {
    authority: String,
    /// What the person proves to reach the page and its data. Never forwarded,
    /// never rendered, never in a URL a Provider UI can see.
    token: UiAccessToken,
    allow: Arc<dyn Fn(&UiSessionEntry) -> bool + Send + Sync>,
    resolve: Arc<dyn ResolveSession>,
    attention_policy: UiAttentionPolicy,
    /// The view's clock. Registry pages may resume attendance with fresh mounts;
    /// fixed-session links retain their terminal expiry.
    attention: Arc<AttentionClock>,
    /// The page this listener serves, resolved once before the port was bound.
    /// A replacement AFUI cannot use is an error at `bind`, never a listener
    /// quietly serving the built-in page to somebody expecting theirs.
    closing: tokio::sync::watch::Sender<()>,
    refresh: tokio::sync::Mutex<()>,
    mounts: Mutex<Mounts>,
    ports: Mutex<Option<ports::PortListeners>>,
    /// The hosts connected to this listener's control address.
    control: control::ControlHub,
    /// Fixed when the listener was bound, because it decides what the page's
    /// own address means: in one shape everything answers on it, in the other
    /// it answers for the page and nothing else.
    addressing: Addressing,
    source: SessionSource,
}

impl ServeState {
    fn closing_request(
        &self,
        method: &axum::http::Method,
        route: &str,
    ) -> Option<tokio::sync::watch::Receiver<()>> {
        (*method == axum::http::Method::POST
            && route.trim_start_matches('/') == crate::SESSION_END_PATH)
            .then(|| self.closing.subscribe())
    }

    /// The live sessions, each mounted and described for the page.
    ///
    /// Reading the registry probes each session's host over TCP, so it goes to
    /// a blocking thread rather than stalling the runtime that is serving a
    /// terminal stream.
    ///
    /// `shell_authority` is the authority a host reached this listener at, and
    /// it is `Some` exactly when every session has an origin of its own: the
    /// frame addresses are built as names *under* it, so they have to be built
    /// from the authority the host really used — port, or a TLS terminator's
    /// lack of one, included. The control connection passes `None`: it
    /// publishes the credential and lets the host spell the address.
    async fn sessions(
        &self,
        shell_authority: Option<&str>,
    ) -> Result<(Vec<MountedSession>, Phase)> {
        // A concurrent grant must not commit an older registry read after
        // the control loop has already retired that registration.
        let _refresh = self.refresh.lock().await;
        let entries = self.entries().await?;
        self.snapshot(&entries, shell_authority)
    }

    /// The sessions this listener is allowed to show, as the registry lists
    /// them now.
    async fn entries(&self) -> Result<Vec<UiSessionEntry>> {
        let mut visible = match &self.source {
            SessionSource::Registry { context, directory } => {
                let directory = match directory {
                    Some(directory) => directory.clone(),
                    None => crate::sessions_directory()?,
                };
                let mut entries =
                    tokio::task::spawn_blocking(move || crate::list_sessions_in(&directory))
                        .await
                        .map_err(|error| Error::Io(std::io::Error::other(error.to_string())))??;
                if let Some(context) = context {
                    entries.retain(|entry| entry.context.as_ref() == Some(context));
                }
                entries
            }
            SessionSource::Fixed(entries) => entries.clone(),
        };
        visible.retain(|entry| (self.allow)(entry));
        Ok(visible)
    }

    /// Bring the mount table in line with what is actually running, and
    /// describe the result for the hosts on the control connection.
    ///
    /// Reading this list is deliberately **not** attending to anything. The
    /// serve loop republishes it several times a second whether or not a
    /// person is in front of any host, so a read that renewed what it reported
    /// would be a clock that never ran down. Attention arrives as an `attend`
    /// message from a host, and as traffic through a frame.
    fn snapshot(
        &self,
        entries: &[UiSessionEntry],
        shell_authority: Option<&str>,
    ) -> Result<(Vec<MountedSession>, Phase)> {
        let mut mounts = self.mounts.lock().map_err(|_| poisoned())?;
        if self.token.is_revoked() {
            return Ok((Vec::new(), Phase::Dead));
        }
        let phase = self.attention.phase(&self.attention_policy);
        let mut sessions = mounts.reconcile(
            &*self.resolve,
            entries,
            &self.attention_policy,
            shell_authority,
            phase == Phase::Dead,
        )?;
        if let Some(ports) = self.ports.lock().map_err(|_| poisoned())?.as_mut() {
            ports.reconcile(&mut sessions)?;
        }
        Ok((sessions, phase))
    }

    #[cfg(test)]
    fn mount_live_sessions(
        &self,
        entries: &[UiSessionEntry],
        shell_authority: Option<&str>,
    ) -> Result<Vec<MountedSession>> {
        self.snapshot(entries, shell_authority)
            .map(|(sessions, _)| sessions)
    }

    /// The page's own clock, advanced.
    fn shell_phase(&self) -> Phase {
        let Ok(mut mounts) = self.mounts.lock() else {
            return Phase::Dead;
        };
        let phase = self.attention.phase(&self.attention_policy);
        if phase == Phase::Dead {
            mounts.lapse_all();
        }
        phase
    }

    fn is_link(&self) -> bool {
        matches!(self.source, SessionSource::Fixed(_))
    }

    /// Somebody is at the page, and looking at these sessions.
    ///
    /// The page is renewed whatever it names, because saying this at all is
    /// evidence somebody is there. A session already lapsed is skipped rather
    /// than revived — coming back is [`Self::reopen`], an act a person performs
    /// on one card, not something a heartbeat does to everything it can reach.
    fn attend(&self, session_ids: &[String]) {
        if let Ok(mut mounts) = self.mounts.lock() {
            if self.attention.phase(&self.attention_policy) == Phase::Dead {
                mounts.lapse_all();
                if !self.is_link() {
                    self.attention.resume();
                }
            } else {
                self.attention.attend();
            }
            mounts.attend(session_ids, &self.attention_policy);
        }
    }

    /// Put a lapsed session back on the page, with a credential of its own.
    ///
    /// The old one is not resurrected — it was revoked when the view lapsed and
    /// stays revoked. Returns whether there was a lapse to end, so the page can
    /// tell "done" from "there was nothing there".
    fn reopen(&self, session_id: &str) -> bool {
        // Mounting is `mount_live_sessions`' job — it is the only place that
        // knows the session is still running and where it answers. This only
        // takes the refusal away, and the next publish does the rest.
        let Ok(mut mounts) = self.mounts.lock() else {
            return false;
        };
        if self.attention.phase(&self.attention_policy) == Phase::Dead {
            mounts.lapse_all();
            if self.is_link() {
                return false;
            }
        }
        let removed = mounts.revive(session_id);
        if removed {
            if self.is_link() {
                self.attention.attend();
            } else {
                self.attention.resume();
            }
        }
        removed
    }

    fn mount_session(&self, session_id: &str) -> Option<Arc<Proxied>> {
        let mounts = self.mounts.lock().ok()?;
        if self.attention.phase(&self.attention_policy) == Phase::Dead {
            return None;
        }
        mounts.lookup_session(session_id, &self.attention_policy)
    }

    /// Only traffic through a live frame renews both clocks.
    fn mount(&self, secret: &str) -> Option<Arc<Proxied>> {
        let mut mounts = self.mounts.lock().ok()?;
        if self.attention.phase(&self.attention_policy) == Phase::Dead {
            mounts.lapse_all();
            return None;
        }
        let proxied = mounts.authorize(secret, &self.attention_policy)?;
        self.attention.attend();
        Some(proxied)
    }
}

/// Route one request to the page, or to a proxied Provider UI.
///
/// A wrong credential is a 404 in every direction, for the same reason the
/// session host answers that way: there is nothing there to authenticate
/// against, and saying otherwise would confirm that this port hosts something.
///
/// Shared-page attendance revokes mounts while retaining the entry credential.
async fn dispatch(State(state): State<Arc<ServeState>>, request: Request) -> Response<Body> {
    let lapsed = state.shell_phase() == Phase::Dead && state.is_link();
    match &state.addressing {
        Addressing::Path => on_one_origin(&state, lapsed, request).await,
        Addressing::PerPort => {
            if requested_authority(&request).as_deref() != Some(&state.authority) {
                return not_found();
            }
            let path = request.uri().path().to_owned();
            let Some((head, remainder)) = split_first_segment(&path) else {
                return not_found();
            };
            if !state.token.authorize(&head) {
                return not_found();
            }
            control::respond(&state, &remainder, None, request).await
        }
        Addressing::PerSession { base_host } => {
            across_origins(&state, base_host, lapsed, request).await
        }
    }
}

/// The page and every session it frames, on the one authority this listener
/// answers for. What tells them apart is the first path segment.
async fn on_one_origin(state: &Arc<ServeState>, lapsed: bool, request: Request) -> Response<Body> {
    let path = request.uri().path().to_owned();
    let Some((head, remainder)) = split_first_segment(&path) else {
        return not_found();
    };
    if head == PROXY_SEGMENT {
        // A frame is not where a person is told anything. It holds a Provider's
        // UI, on an origin the page cannot read, and explaining AFUI's lifetime
        // inside one would put this listener's words where a Provider's belong.
        // The page around it says what happened.
        if lapsed {
            return not_found();
        }
        let Some((secret, rest)) = split_first_segment(&remainder) else {
            return not_found();
        };
        let Some(proxied) = state.mount(&secret) else {
            return not_found();
        };
        let mounted_at = format!("/{PROXY_SEGMENT}/{secret}/");
        let authority = requested_authority(&request);
        let _closing = state.closing_request(request.method(), &rest);
        return proxy::forward(
            proxied,
            Arc::clone(&state.attention),
            state.attention_policy,
            Framing::Path {
                mounted_at: &mounted_at,
                authority: authority.as_deref(),
            },
            &rest,
            request,
        )
        .await;
    }
    if !state.token.authorize(&head) {
        return not_found();
    }
    if lapsed {
        return gone();
    }
    control::respond(state, &remainder, None, request).await
}

/// One origin per session, and one more for the page. What tells them apart is
/// the name the browser asked for.
///
/// Nothing else is answered. A request that arrives under any other name is a
/// 404 whatever its path says — including the path a session would have had in
/// the other shape, because two addresses for one session would put a Provider
/// UI back on the page's own origin, which is the thing this shape exists to
/// stop.
async fn across_origins(
    state: &Arc<ServeState>,
    base_host: &str,
    lapsed: bool,
    request: Request,
) -> Response<Body> {
    let Some(authority) = requested_authority(&request) else {
        return not_found();
    };
    // A session's name is one label under the page's: everything after the
    // first dot is the page's own authority, as the browser wrote it.
    if let Some((label, shell_authority)) = authority.split_once('.')
        && let Some(label) = label.strip_prefix(ORIGIN_LABEL_PREFIX)
        && hostname_of(shell_authority) == base_host
    {
        // As on the one-origin shape: a frame goes quiet, the page explains.
        if lapsed {
            return not_found();
        }
        let Some(secret) = mount_secret_of(label) else {
            return not_found();
        };
        let Some(proxied) = state.mount(&secret) else {
            return not_found();
        };
        let path = request.uri().path().to_owned();
        let _closing = state.closing_request(request.method(), &path);
        return proxy::forward(
            proxied,
            Arc::clone(&state.attention),
            state.attention_policy,
            Framing::Origin { shell_authority },
            &path,
            request,
        )
        .await;
    }
    if hostname_of(&authority) != base_host {
        return not_found();
    }
    let path = request.uri().path().to_owned();
    let Some((head, remainder)) = split_first_segment(&path) else {
        return not_found();
    };
    if !state.token.authorize(&head) {
        return not_found();
    }
    if lapsed {
        return gone();
    }
    control::respond(state, &remainder, Some(&authority), request).await
}

fn not_found() -> Response<Body> {
    let mut response = (StatusCode::NOT_FOUND, Html(NOT_FOUND_HTML)).into_response();
    UiSecurityPolicy::isolated().apply_headers(response.headers_mut());
    response
}

/// A terminal direct-link delivery, while its owner is closing the listener.
fn gone() -> Response<Body> {
    let mut response = (StatusCode::GONE, Html(GONE_HTML)).into_response();
    UiSecurityPolicy::isolated().apply_headers(response.headers_mut());
    response
}

fn poisoned() -> Error {
    Error::Io(std::io::Error::other("served session registry is poisoned"))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::addressing::LABEL_LENGTH;
    use super::*;

    pub(super) fn entry(session_id: &str, url: &str) -> UiSessionEntry {
        UiSessionEntry {
            session_id: session_id.to_owned(),
            provider_slug: "console".to_owned(),
            ui_kind_slug: "terminal".to_owned(),
            declaration: None,
            subject: None,
            context: None,
            waits_for_decision: false,
            registration_id: "fixture".into(),
            endpoint: crate::UiSessionEndpoint::External {
                access_url_secret: url.to_owned(),
                window_url_secret: None,
            },
            announced_at_epoch_ms: 0,
            owner_pid: 1,
            last_input_epoch_ms: None,
            restored_from: None,
        }
    }

    fn state() -> Result<ServeState> {
        state_with(UiAttentionPolicy::never())
    }

    fn state_with(attention_policy: UiAttentionPolicy) -> Result<ServeState> {
        Ok(ServeState {
            authority: String::new(),
            token: UiAccessToken::issue(UiExpiry::Never)?,
            allow: Arc::new(|_| true),
            resolve: Arc::new(
                SessionResolver::default().with_external(Arc::new(crate::transport::TcpDialer)),
            ),
            attention_policy,
            attention: Arc::new(AttentionClock::new()),
            closing: tokio::sync::watch::channel(()).0,
            refresh: tokio::sync::Mutex::new(()),
            mounts: Mutex::new(Mounts::default()),
            ports: Mutex::new(None),
            control: control::ControlHub::new().0,
            addressing: Addressing::Path,
            source: SessionSource::Registry {
                context: None,
                directory: None,
            },
        })
    }

    fn proxy_url(session: &MountedSession) -> &str {
        &session.address.as_ref().unwrap().proxy_url_secret
    }

    /// The proxy credential inside a framed address, which is what the mount
    /// table keys on and what a leaked frame URL would carry.
    fn proxy_secret(session: &MountedSession) -> String {
        proxy_url(session)
            .trim_matches('/')
            .split('/')
            .nth(1)
            .unwrap()
            .to_owned()
    }

    #[test]
    fn a_sessions_own_credential_never_reaches_the_page() {
        let state = state().unwrap();
        for authority in [None, Some("phone.example:8787")] {
            let sessions = state
                .mount_live_sessions(&[entry("one", "http://127.0.0.1:9/aabbccdd/")], authority)
                .unwrap();
            assert_eq!(sessions.len(), 1);
            for session in sessions {
                let address = session.address.unwrap();
                for credential in [&address.mount_secret, &address.proxy_url_secret] {
                    assert!(!credential.contains("aabbccdd"));
                    assert!(!credential.contains("access_url"));
                }
            }
        }
    }

    #[test]
    fn a_session_keeps_its_path_across_refreshes_and_loses_it_when_it_ends() {
        let state = state().unwrap();
        let live = [entry("one", "http://127.0.0.1:9/aabbccdd/")];
        let first = state.mount_live_sessions(&live, None).unwrap();
        let second = state.mount_live_sessions(&live, None).unwrap();
        // A path that changed on every refresh would reload the host's frame
        // each time, which for a terminal means losing the terminal.
        assert!(first == second);

        let secret = proxy_secret(&first[0]);
        assert!(state.mount(&secret).is_some());

        assert!(state.mount_live_sessions(&[], None).unwrap().is_empty());
        assert!(
            state.mount(&secret).is_none(),
            "a proxy credential must stop working when its session ends"
        );
    }

    /// Short enough to run, long enough that a loaded machine cannot cross it
    /// between two statements.
    const IDLE: Duration = Duration::from_millis(300);
    const GRACE: Duration = Duration::from_millis(300);

    fn lapsing() -> Result<ServeState> {
        state_with(
            UiAttentionPolicy::default()
                .with_idle_timeout(IDLE)
                .with_grace_period(GRACE),
        )
    }

    #[test]
    fn control_lookups_do_not_slide_either_deadline() {
        let state = lapsing().unwrap();
        let entries = [entry("one", "http://127.0.0.1:9/panel/")];
        state.mount_live_sessions(&entries, None).unwrap();
        let mount = state.mount_session("one").unwrap();
        for _ in 0..3 {
            std::thread::sleep(IDLE / 2);
            assert!(state.mount_session("one").is_some());
        }
        std::thread::sleep(GRACE);
        assert_eq!(mount.attention.phase(&state.attention_policy), Phase::Dead);
        assert_eq!(state.shell_phase(), Phase::Dead);
    }

    #[test]
    fn a_warning_is_a_warning_and_not_the_outage_arriving_early() {
        let state = lapsing().unwrap();
        let live = [entry("one", "http://127.0.0.1:9/aabbccdd/")];
        let session = state.mount_live_sessions(&live, None).unwrap().remove(0);
        assert_eq!(session.phase, Phase::Live);
        let secret = proxy_secret(&session);

        std::thread::sleep(IDLE);
        let warned = state.mount_live_sessions(&live, None).unwrap().remove(0);
        assert!(
            matches!(warned.phase, Phase::Expiring { remaining } if remaining > Duration::ZERO)
        );
        // The address is the same one, so the page has no reason to rebuild the
        // frame — losing a half-filled form is what the warning exists to
        // prevent, not something it does on the way.
        assert_eq!(proxy_url(&warned), proxy_url(&session));
        // And it still works, which is the whole difference between a warning
        // and an outage.
        assert!(state.mount(&secret).is_some());
    }

    #[test]
    fn nobody_attending_ends_the_view_and_revokes_the_address_it_was_reached_at() {
        let state = lapsing().unwrap();
        let live = [entry("one", "http://127.0.0.1:9/aabbccdd/")];
        let secret = proxy_secret(&state.mount_live_sessions(&live, None).unwrap()[0]);

        std::thread::sleep(IDLE);
        // Enters the warning, which is what starts the grace clock.
        let _warned = state.mount_live_sessions(&live, None).unwrap();
        std::thread::sleep(GRACE);
        let lapsed = state.mount_live_sessions(&live, None).unwrap().remove(0);
        assert_eq!(lapsed.phase, Phase::Dead);
        // No address at all: the page has nothing to frame, rather than an
        // iframe left holding the last thing it painted.
        assert!(lapsed.address.is_none());
        assert!(
            state.mount(&secret).is_none(),
            "a frame address that leaked has to stop working, which is the only \
             thing this expiry can actually promise"
        );

        // And the next refresh must not quietly undo it.
        let still = state.mount_live_sessions(&live, None).unwrap().remove(0);
        assert_eq!(still.phase, Phase::Dead);
        assert!(still.address.is_none());
    }

    #[test]
    fn attending_during_the_warning_keeps_the_very_same_address() {
        let state = lapsing().unwrap();
        let live = [entry("one", "http://127.0.0.1:9/aabbccdd/")];
        let session = state.mount_live_sessions(&live, None).unwrap().remove(0);

        std::thread::sleep(IDLE);
        assert!(matches!(
            state.mount_live_sessions(&live, None).unwrap()[0].phase,
            Phase::Expiring { .. }
        ));
        state.attend(&["one".to_owned()]);
        let kept = state.mount_live_sessions(&live, None).unwrap().remove(0);
        assert_eq!(kept.phase, Phase::Live);
        assert_eq!(proxy_url(&kept), proxy_url(&session));
        assert!(state.mount(&proxy_secret(&kept)).is_some());
    }

    #[test]
    fn a_lapsed_view_comes_back_only_when_asked_and_never_at_its_old_address() {
        let state = lapsing().unwrap();
        let live = [entry("one", "http://127.0.0.1:9/aabbccdd/")];
        let was = proxy_secret(&state.mount_live_sessions(&live, None).unwrap()[0]);
        std::thread::sleep(IDLE + GRACE);
        assert_eq!(
            state.mount_live_sessions(&live, None).unwrap()[0].phase,
            Phase::Dead
        );

        // Attending is not reviving: a heartbeat that brought back everything it
        // could name would undo the lapse on the next tick.
        state.attend(&["one".to_owned()]);
        assert_eq!(
            state.mount_live_sessions(&live, None).unwrap()[0].phase,
            Phase::Dead
        );

        assert!(state.reopen("one"));
        let back = state.mount_live_sessions(&live, None).unwrap().remove(0);
        assert_eq!(back.phase, Phase::Live);
        // Reopen lands back on the very same session — the frame just inside
        // it rebuilds from scratch, which is why `docs/providers.md` asks a
        // Provider's page to be able to reconstruct itself from its own URL
        // alone — at a new address, never the revoked one.
        assert_eq!(back.entry.session_id, "one");
        let now = proxy_secret(&back);
        assert_ne!(now, was);
        assert!(state.mount(&now).is_some());
        assert!(
            state.mount(&was).is_none(),
            "reopening mints a credential; it does not resurrect the revoked one"
        );
    }

    #[test]
    fn traffic_through_a_frame_is_attention_and_the_page_polling_is_not() {
        let state = lapsing().unwrap();
        let live = [entry("one", "http://127.0.0.1:9/aabbccdd/")];
        let secret = proxy_secret(&state.mount_live_sessions(&live, None).unwrap()[0]);

        // Half an idle window of nothing but polls, then a request through the
        // frame: the polls must not have renewed anything and the request must.
        std::thread::sleep(IDLE / 2);
        assert_eq!(state.shell_phase(), Phase::Live);
        assert!(state.mount(&secret).is_some());
        std::thread::sleep(IDLE / 2 + IDLE / 4);
        assert_eq!(
            state.mount_live_sessions(&live, None).unwrap()[0].phase,
            Phase::Live,
            "a request through the frame is the only evidence there is that a \
             person is using a Provider UI, and it has to count"
        );
        // The page's own clock was renewed by that same request, for the same
        // reason: something is talking to a frame this page is holding.
        assert_eq!(state.shell_phase(), Phase::Live);
    }

    /// Names the trade-off `attention.rs` documents for a desktop with
    /// several cards open: a self-refreshing panel's own traffic keeps the
    /// *page* alive, not only the card it came through — even for a
    /// neighbour whose own view lapses right on schedule because nothing
    /// ever touched it.
    #[test]
    fn traffic_through_one_session_renews_the_whole_page() {
        let state = lapsing().unwrap();
        let live = [
            entry("chatty", "http://127.0.0.1:9/aaaaaaaa/"),
            entry("quiet", "http://127.0.0.1:9/bbbbbbbb/"),
        ];
        let sessions = state.mount_live_sessions(&live, None).unwrap();
        let chatty_secret = proxy_secret(&sessions[0]);

        // "chatty" keeps generating frame traffic on its own; "quiet" is
        // never proxied to and never named to `attend`. Five touches well
        // under `IDLE` apart, spanning past `IDLE + GRACE` in total, so
        // "chatty" itself never comes close to lapsing while "quiet" ages
        // the whole time untouched.
        for _ in 0..5 {
            std::thread::sleep(IDLE / 2);
            assert!(state.mount(&chatty_secret).is_some());
        }

        let sessions = state.mount_live_sessions(&live, None).unwrap();
        assert_eq!(
            sessions[1].phase,
            Phase::Dead,
            "an untouched session's own view lapses on its own schedule"
        );
        // But the page around it did not: "chatty"'s traffic alone kept the
        // shared clock renewed the whole time.
        assert_eq!(state.shell_phase(), Phase::Live);
    }

    #[test]
    fn the_page_itself_lapses_and_a_policy_of_never_does_not() {
        let lapsing = lapsing().unwrap();
        assert_eq!(lapsing.shell_phase(), Phase::Live);
        std::thread::sleep(IDLE);
        assert!(matches!(
            lapsing.shell_phase(),
            Phase::Expiring { remaining } if remaining > Duration::ZERO
        ));
        lapsing.attend(&[]);
        assert_eq!(lapsing.shell_phase(), Phase::Live);
        std::thread::sleep(IDLE + GRACE);
        assert_eq!(lapsing.shell_phase(), Phase::Dead);
        // The entry remains usable; only individual mounts need Reopen.
        lapsing.attend(&[]);
        assert_eq!(lapsing.shell_phase(), Phase::Live);

        let forever = state_with(UiAttentionPolicy::never()).unwrap();
        let live = [entry("one", "http://127.0.0.1:9/aabbccdd/")];
        let secret = proxy_secret(&forever.mount_live_sessions(&live, None).unwrap()[0]);
        std::thread::sleep(IDLE + GRACE);
        assert_eq!(forever.shell_phase(), Phase::Live);
        assert_eq!(
            forever.mount_live_sessions(&live, None).unwrap()[0].phase,
            Phase::Live
        );
        assert!(forever.mount(&secret).is_some());
    }

    #[test]
    fn a_grace_of_nothing_lapses_without_a_warning() {
        let state = state_with(
            UiAttentionPolicy::default()
                .with_idle_timeout(IDLE)
                .with_grace_period(Duration::ZERO),
        )
        .unwrap();
        std::thread::sleep(IDLE);
        assert_eq!(state.shell_phase(), Phase::Dead);
    }

    #[test]
    fn a_credential_that_names_no_mount_is_refused() {
        let state = state().unwrap();
        state
            .mount_live_sessions(&[entry("one", "http://127.0.0.1:9/aabbccdd/")], None)
            .unwrap();
        assert!(state.mount("deadbeef").is_none());
        assert!(state.mount("").is_none());
    }

    #[test]
    fn a_session_given_its_own_origin_is_one_label_under_the_pages() {
        let state = state().unwrap();
        let sessions = state
            .mount_live_sessions(
                &[entry("one", "http://127.0.0.1:9/aabbccdd/")],
                Some("phone.example:8787"),
            )
            .unwrap();
        let address = proxy_url(&sessions[0]);
        // Scheme-relative, so a TLS terminator in front is not mixed content.
        let label = address
            .strip_prefix("//s-")
            .and_then(|rest| rest.split_once('.'))
            .map(|(label, rest)| {
                assert_eq!(rest, "phone.example:8787/");
                label.to_owned()
            })
            .unwrap();
        // A DNS label may have 63 characters, and the credential is 32 bytes.
        // Hex would spell it in 64 — which is why it is spelled in base32.
        assert_eq!(label.len(), LABEL_LENGTH);
        assert!(label.len() <= 63, "{label}");
        // And the name round-trips to the credential the mount table keys on.
        let secret = mount_secret_of(&label).unwrap();
        assert!(state.mount(&secret).is_some());
    }
}
