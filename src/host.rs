use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use axum::Router;
use axum::body::{Body, Bytes, HttpBody};
use axum::extract::{Request, State};
use axum::http::{Method, Response, StatusCode};
use axum::response::IntoResponse;
use tokio::net::TcpListener;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tower::ServiceExt;

use crate::UiExpiry;
use crate::reserved::{
    APP_ICON_PATH, BASE_STYLE_PATH, RESERVED_PATH_PREFIX, SESSION_BLOB_PATH_PREFIX,
    SESSION_END_PATH, SESSION_RUNTIME_PATH,
};
use crate::runtime::{
    DEFAULT_UI_RUNTIME_CALL_CAPACITY, DEFAULT_UI_RUNTIME_EVENT_CAPACITY, UiSessionRuntime,
    UiSessionRuntimeCloser, UiSessionRuntimeMount,
};
use crate::{
    Error, OriginDecision, Result, UiAccessToken, UiAppIcon, UiBlobPolicy, UiSecurityPolicy,
};

/// Many UI sessions behind one entry point, with no listener of its own.
///
/// Sessions and ports are orthogonal. A person may have several interfaces open
/// at once — two reviews, a terminal and a monitor — and those are several
/// sessions, not several ports. Each session is reached by its own credential
/// as the first path segment; a mount routes on that and nothing else.
///
/// A Provider that already runs an Axum server does not need AFUI to bind
/// anything. It has the port; what it lacks is the routing, the expiry, the
/// revocation and the security policy that go with a session. That is this.
/// [`UiHost`] is a mount plus a listener, and both route through the same
/// dispatch — there is one implementation of credential routing in this crate,
/// not two.
///
/// The base URL is the one a browser can reach, prefix included, because that
/// is what every session URL is built from and what the cross-process registry
/// publishes. AFUI cannot guess it: only the caller knows which of its
/// interfaces it named and where in its own route table it put the mount.
///
/// ```no_run
/// use agent_first_ui::{UiExpiry, UiMount, UiSession};
/// use axum::Router;
///
/// # fn example(provider_routes: Router, session_routes: Router) -> agent_first_ui::Result<()> {
/// let mount = UiMount::new("http://127.0.0.1:8080/ui/")?;
/// // The Provider's own server, with AFUI sessions living under `/ui/`.
/// let app = provider_routes.nest_service("/ui", mount.router());
/// let session = UiSession::<()>::new("console", "terminal")?;
/// let active = mount.attach(session, session_routes, UiExpiry::Never)?;
/// assert!(active.access_url().starts_with("http://127.0.0.1:8080/ui/"));
/// # let _ = app;
/// # Ok(())
/// # }
/// ```
pub struct UiMount {
    /// Where a browser reaches this mount, prefix included. Always ends in `/`,
    /// because that is what makes a page's relative asset references resolve.
    base_url: String,
    /// The authority in `base_url`, which is also the `Host` a session accepts.
    authority: String,
    sessions: SessionRegistry,
}

/// One listener that hosts many UI sessions.
///
/// This is a [`UiMount`] with a port of its own: AFUI binds, AFUI serves, and
/// the caller does nothing but attach sessions. A Provider that already has a
/// listener and a router wants the mount by itself.
///
/// A single port survives the places a session actually has to live: a
/// container with one mapped port, a machine behind a firewall, a tunnel.
pub struct UiHost {
    mount: UiMount,
    local_addr: SocketAddr,
    shutdown_tx: watch::Sender<bool>,
    server_task: Mutex<Option<JoinHandle<Result<()>>>>,
}

/// Keep shutdown's task owned while its caller awaits graceful draining.
/// Dropping the wait must cancel the task rather than detach it.
struct ShutdownTask(JoinHandle<Result<()>>);

impl Drop for ShutdownTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

type SessionRegistry = Arc<Mutex<HashMap<String, MountedSession>>>;

/// What the host needs to serve one session. Deliberately not generic over the
/// session's result type: the host routes bytes, and only the waiting caller
/// cares what a completed session returns.
struct MountedSession {
    token: UiAccessToken,
    policy: UiSecurityPolicy,
    router: Router,
    /// The Provider frontend's resolved icon. AFUI serves the bytes but never
    /// substitutes its own identity for a Provider that did not supply one.
    app_icon: Option<UiAppIcon>,
    /// Notified by [`SESSION_END_PATH`]. `notify_one` rather than `notify_waiters`:
    /// there is exactly one waiter per session — whoever called
    /// [`crate::ActiveUiSession::wait`] or `open_window` — and `notify_one`
    /// stores a permit when nobody is listening yet, so an end request that
    /// arrives before that call is not lost, and a repeat while nobody has
    /// consumed the first one is not a second, redundant permit either.
    close: Arc<Notify>,
    runtime_endpoint: Option<crate::runtime::UiSessionRuntimeEndpoint>,
    runtime_closer: Option<UiSessionRuntimeCloser>,
    /// Set when this credential's lifetime belongs to the host process rather
    /// than to a session waiting on an outcome. `__afui/end` then means "this
    /// URL is finished with", so it revokes the credential instead of waking a
    /// waiter that does not exist.
    external: bool,
    launch: Option<(String, Arc<AtomicBool>)>,
    /// Set once the credential stops working, for whatever reason. A response
    /// the Provider is still streaming — an event stream, a long poll — ends
    /// on it, because removing the entry only stops *new* requests.
    ended: Arc<watch::Sender<bool>>,
}

/// Removes a session from its host when the session ends.
///
/// Held by `ActiveUiSession`, so a session that is dropped, completed, closed,
/// or expired stops being reachable without the host having to poll for it.
pub(crate) struct SessionRegistration {
    sessions: SessionRegistry,
    secret: String,
}

pub(crate) struct RegisteredSession {
    pub(crate) access_url: String,
    /// What AFUI opens its own local window on: the access URL plus, for a
    /// session with a runtime, the window key that marks it local.
    pub(crate) window_url: String,
    pub(crate) registration: SessionRegistration,
    pub(crate) close: Arc<Notify>,
    pub(crate) runtime_closer: Option<UiSessionRuntimeCloser>,
}

impl SessionRegistration {
    pub(crate) fn launch(&self, url: &str) -> Result<(String, Arc<AtomicBool>)> {
        let id = UiAccessToken::issue(UiExpiry::Never)?
            .secret()
            .expose_secret()
            .to_owned();
        let arrived = Arc::new(AtomicBool::new(false));
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| Error::SessionRuntimeBusy)?;
        let mounted = sessions
            .get_mut(&self.secret)
            .ok_or(Error::SessionRuntimeClosed)?;
        mounted.launch = Some((id.clone(), Arc::clone(&arrived)));
        let (base, fragment) = url
            .split_once('#')
            .map_or((url, None), |(a, b)| (a, Some(b)));
        let separator = if base.contains('?') { '&' } else { '?' };
        let mut url = format!("{base}{separator}afui_launch_id={id}");
        if let Some(fragment) = fragment {
            url.push('#');
            url.push_str(fragment);
        }
        Ok((url, arrived))
    }
}

impl Drop for SessionRegistration {
    fn drop(&mut self) {
        if let Ok(mut sessions) = self.sessions.lock()
            && let Some(mounted) = sessions.remove(&self.secret)
        {
            mounted.withdraw();
        }
    }
}

impl MountedSession {
    /// Called with the entry once it has left the registry: close the runtime
    /// and end every response still streaming under this credential.
    fn withdraw(&self) {
        if let Some(runtime) = &self.runtime_closer {
            runtime.close();
        }
        self.ended.send_replace(true);
    }
}

/// A Provider response body that stops when its credential does.
///
/// The same rule the remote proxy applies to what it relays: a revoked or
/// lapsed credential that kept an open event stream flowing would still be
/// handing the page's data to whoever holds it.
struct EndsWithMount {
    inner: Option<Body>,
    ended: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>,
}

impl EndsWithMount {
    fn new(inner: Body, ended: &watch::Sender<bool>) -> Self {
        let mut ended = ended.subscribe();
        Self {
            inner: Some(inner),
            ended: Box::pin(async move {
                while !*ended.borrow_and_update() {
                    if ended.changed().await.is_err() {
                        return;
                    }
                }
            }),
        }
    }
}

impl HttpBody for EndsWithMount {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        context: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<std::result::Result<hyper::body::Frame<Bytes>, axum::Error>>> {
        let body = self.get_mut();
        let Some(inner) = body.inner.as_mut() else {
            return std::task::Poll::Ready(None);
        };
        if body.ended.as_mut().poll(context).is_ready() {
            body.inner = None;
            return std::task::Poll::Ready(None);
        }
        std::pin::Pin::new(inner).poll_frame(context)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.as_ref().is_none_or(HttpBody::is_end_stream)
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.inner
            .as_ref()
            .map_or_else(|| hyper::body::SizeHint::with_exact(0), HttpBody::size_hint)
    }
}

impl UiMount {
    /// A mount reachable at `base_url`.
    ///
    /// `base_url` is where the caller's own server answers for this mount —
    /// authority and path prefix, for example `http://127.0.0.1:8080/ui/`. A
    /// missing trailing slash is added; a query or fragment is refused, because
    /// a session URL is built by appending to this.
    ///
    /// Only `http://` is accepted. A session is reached over the loopback or
    /// LAN address of the machine that created it, and both the registry's
    /// liveness probe and `afui session serve` read that URL back on the
    /// assumption that it is plain HTTP. A TLS terminator belongs in front of
    /// the caller's listener, not in this string.
    pub fn new(base_url: impl AsRef<str>) -> Result<Self> {
        let supplied = base_url.as_ref();
        let invalid = || Error::InvalidBaseUrl {
            value: supplied.to_owned(),
        };
        let rest = supplied.strip_prefix("http://").ok_or_else(invalid)?;
        let (authority, path) = match rest.find('/') {
            Some(boundary) => (&rest[..boundary], &rest[boundary..]),
            None => (rest, "/"),
        };
        if authority.is_empty() || path.contains('?') || path.contains('#') {
            return Err(invalid());
        }
        // A browser sends the name in lowercase whatever the link said, and
        // the `Host` and `Origin` checks compare against this exact string.
        let authority = authority.to_ascii_lowercase();
        Ok(Self {
            base_url: format!("http://{authority}{}/", path.trim_end_matches('/')),
            authority,
            sessions: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    /// Serve one router under credentials this process issues and revokes
    /// itself, rather than one per session created here.
    ///
    /// Everything a session gets comes with it: the 404 for a credential that
    /// is not there, the `Host` and `Origin` checks, the response headers, the
    /// reserved `__afui/` prefix, the Provider icon route, and `__afui/end` —
    /// which for these credentials revokes the one it arrived on, since there
    /// is no session waiting on an outcome to wake.
    #[must_use]
    pub fn external_access(
        &self,
        router: Router,
        policy: UiSecurityPolicy,
        app_icon: Option<UiAppIcon>,
    ) -> UiMountAccess {
        UiMountAccess {
            base_url: self.base_url.clone(),
            authority: self.authority.clone(),
            sessions: Arc::clone(&self.sessions),
            policy,
            app_icon,
            router,
        }
    }

    /// The routes that serve every session on this mount.
    ///
    /// Nest it at the prefix `base_url` names — `nest_service` rather than
    /// `nest`, so the whole subtree reaches this mount's dispatch rather than
    /// the caller's own 404:
    ///
    /// ```no_run
    /// # fn example(mount: &agent_first_ui::UiMount) -> axum::Router {
    /// axum::Router::new().nest_service("/ui", mount.router())
    /// # }
    /// ```
    ///
    /// Nothing outside the mount's prefix is touched: the caller's own routes,
    /// its own middleware, and its own authentication are unaffected, because a
    /// session credential is checked here and never leaves.
    pub fn router(&self) -> Router {
        Router::new()
            .fallback(dispatch)
            .with_state(Arc::clone(&self.sessions))
    }

    /// The URL every session on this mount is built from. Always ends in `/`.
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// The authority sessions on this mount answer to, and refuse to answer
    /// under any other name.
    #[must_use]
    pub fn authority(&self) -> &str {
        &self.authority
    }

    /// How many sessions are currently reachable on this mount.
    #[must_use]
    pub fn session_count(&self) -> usize {
        self.sessions
            .lock()
            .map(|sessions| sessions.len())
            .unwrap_or(0)
    }

    pub(crate) fn register(
        &self,
        token: &UiAccessToken,
        policy: UiSecurityPolicy,
        app_icon: Option<UiAppIcon>,
        runtime: Option<UiSessionRuntimeMount>,
        router: Router,
    ) -> Result<RegisteredSession> {
        let secret = token.secret().expose_secret().to_owned();
        // Pin the authority the URL actually names, so a rebound DNS name
        // pointing at this socket is refused without the Provider opting in.
        let policy = policy.with_expected_host(self.authority.clone());
        let access_url = format!("{}{secret}/", self.base_url);
        let close = Arc::new(Notify::new());
        let (runtime_endpoint, runtime_closer) = match runtime {
            Some(runtime) => (Some(runtime.endpoint), Some(runtime.closer)),
            None => (None, None),
        };
        let window_url = runtime_endpoint.as_ref().map_or_else(
            || access_url.clone(),
            |endpoint| crate::runtime::window_url(&access_url, endpoint),
        );
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| Error::Io(std::io::Error::other("UI host registry is poisoned")))?;
        sessions.insert(
            secret.clone(),
            MountedSession {
                token: token.clone(),
                policy,
                router,
                app_icon,
                close: Arc::clone(&close),
                runtime_endpoint,
                runtime_closer: runtime_closer.clone(),
                external: false,
                launch: None,
                ended: Arc::new(watch::channel(false).0),
            },
        );
        drop(sessions);
        Ok(RegisteredSession {
            access_url,
            window_url,
            registration: SessionRegistration {
                sessions: Arc::clone(&self.sessions),
                secret,
            },
            close,
            runtime_closer,
        })
    }
}

/// One router reached through credentials the host process issues itself.
///
/// The usual shape is one credential per session, minted when a Provider hands
/// AFUI a session and dropped when that session ends. Some Providers have the
/// other shape: a long-lived listener with a domain API of its own that hands
/// out access to the same UI on request, and takes it away again. Reimplemented
/// on the Provider's side, that arrives at a second copy of credential routing
/// — and every such copy so far has lost something on the way: the `Host` and
/// `Origin` checks, the policy headers, `__afui/end`, and the reserved prefix
/// that stops a Provider route from colliding with a name AFUI adds later.
///
/// This is the same dispatch, driven from outside. What stays the Provider's is
/// the part that is genuinely its own: *which* request deserves a credential,
/// what its own endpoint for asking looks like, and what it does with the URL
/// afterwards.
///
/// The idle expiry here is crash cleanup, not a lifetime a person sees. A
/// process that revokes on its way out never reaches it; one that dies without
/// revoking leaves a credential that stops working on its own.
pub struct UiMountAccess {
    base_url: String,
    authority: String,
    sessions: SessionRegistry,
    policy: UiSecurityPolicy,
    app_icon: Option<UiAppIcon>,
    router: Router,
}

/// One credential this process issued, and the URL it reaches.
///
/// `Debug` prints neither: both are the credential, and a Provider that logs
/// its own state with `{:?}` would otherwise write it into its logs.
#[derive(Clone)]
pub struct UiMountCredential {
    secret: String,
    access_url: String,
}

impl std::fmt::Debug for UiMountCredential {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("UiMountCredential")
            .field("secret", &"***")
            .field("access_url", &"***")
            .finish()
    }
}

impl UiMountCredential {
    /// The credential itself. Treat it the way its name says: anyone holding
    /// it reaches the UI until it lapses or is revoked.
    #[must_use]
    pub fn secret(&self) -> &str {
        &self.secret
    }

    /// The URL a person opens, credential included.
    #[must_use]
    pub fn access_url_secret(&self) -> &str {
        &self.access_url
    }
}

impl UiMountAccess {
    /// Mint one credential for this router.
    ///
    /// `expiry` is the crash-cleanup bound; [`UiExpiry::Idle`] is what a
    /// long-lived listener wants, so a credential nobody is using stops
    /// working without anybody having to notice.
    pub fn issue(&self, expiry: UiExpiry) -> Result<UiMountCredential> {
        self.issue_mounted(expiry, None)
    }

    /// Mint one credential with its own typed AFUI session runtime.
    ///
    /// This is the long-lived-listener counterpart of
    /// [`crate::UiSession::with_runtime`]. The returned runtime belongs only
    /// to the returned credential: revoking, expiring, or ending that
    /// credential closes the runtime and wakes a Provider waiting in
    /// [`UiSessionRuntime::recv`]. Expiry does so on its own clock: a
    /// credential that lapses while the listener is otherwise quiet is reaped
    /// when it lapses, not when the next unrelated call happens to look.
    pub fn issue_with_runtime<Action, Reply, SurfaceState>(
        &self,
        expiry: UiExpiry,
    ) -> Result<(
        UiMountCredential,
        UiSessionRuntime<Action, Reply, SurfaceState>,
    )> {
        self.issue_with_runtime_capacities(
            expiry,
            DEFAULT_UI_RUNTIME_CALL_CAPACITY,
            DEFAULT_UI_RUNTIME_EVENT_CAPACITY,
        )
    }

    /// Mint a runtime-backed credential with explicit bounded capacities.
    pub fn issue_with_runtime_capacities<Action, Reply, SurfaceState>(
        &self,
        expiry: UiExpiry,
        call_capacity: usize,
        event_capacity: usize,
    ) -> Result<(
        UiMountCredential,
        UiSessionRuntime<Action, Reply, SurfaceState>,
    )> {
        self.issue_runtime(expiry, call_capacity, event_capacity, None)
    }

    /// Mint one runtime-backed credential with AFUI-managed byte bodies.
    pub fn issue_with_runtime_and_blobs<Action, Reply, SurfaceState>(
        &self,
        expiry: UiExpiry,
        blob_policy: UiBlobPolicy,
    ) -> Result<(
        UiMountCredential,
        UiSessionRuntime<Action, Reply, SurfaceState>,
    )> {
        self.issue_with_runtime_capacities_and_blobs(
            expiry,
            DEFAULT_UI_RUNTIME_CALL_CAPACITY,
            DEFAULT_UI_RUNTIME_EVENT_CAPACITY,
            blob_policy,
        )
    }

    /// Mint a blob-enabled runtime credential with explicit bounded capacities.
    pub fn issue_with_runtime_capacities_and_blobs<Action, Reply, SurfaceState>(
        &self,
        expiry: UiExpiry,
        call_capacity: usize,
        event_capacity: usize,
        blob_policy: UiBlobPolicy,
    ) -> Result<(
        UiMountCredential,
        UiSessionRuntime<Action, Reply, SurfaceState>,
    )> {
        self.issue_runtime(expiry, call_capacity, event_capacity, Some(blob_policy))
    }

    fn issue_runtime<Action, Reply, SurfaceState>(
        &self,
        expiry: UiExpiry,
        call_capacity: usize,
        event_capacity: usize,
        blob_policy: Option<UiBlobPolicy>,
    ) -> Result<(
        UiMountCredential,
        UiSessionRuntime<Action, Reply, SurfaceState>,
    )> {
        if self.policy.page_allows_runtime() == Some(false) {
            return Err(Error::SessionRuntimeUnreachable);
        }
        let (runtime, mounted) = match blob_policy {
            Some(policy) => {
                UiSessionRuntime::bounded_with_blob_policy(call_capacity, event_capacity, policy)?
            }
            None => UiSessionRuntime::bounded(call_capacity, event_capacity)?,
        };
        let credential = self.issue_mounted(expiry, Some(mounted))?;
        Ok((credential, runtime))
    }

    fn issue_mounted(
        &self,
        expiry: UiExpiry,
        runtime: Option<UiSessionRuntimeMount>,
    ) -> Result<UiMountCredential> {
        self.reap();
        let token = UiAccessToken::issue(expiry)?;
        let secret = token.secret().expose_secret().to_owned();
        let access_url = format!("{}{secret}/", self.base_url);
        let (runtime_endpoint, runtime_closer) = match runtime {
            Some(runtime) => (Some(runtime.endpoint), Some(runtime.closer)),
            None => (None, None),
        };
        let mut sessions = self
            .sessions
            .lock()
            .map_err(|_| Error::Io(std::io::Error::other("UI host registry is poisoned")))?;
        sessions.insert(
            secret.clone(),
            MountedSession {
                token,
                policy: self
                    .policy
                    .clone()
                    .with_expected_host(self.authority.clone()),
                router: self.router.clone(),
                app_icon: self.app_icon.clone(),
                close: Arc::new(Notify::new()),
                runtime_endpoint,
                runtime_closer,
                external: true,
                launch: None,
                ended: Arc::new(watch::channel(false).0),
            },
        );
        let watched = sessions.get(&secret).map(|mounted| mounted.token.clone());
        drop(sessions);
        if let Some(token) = watched {
            watch_expiry(Arc::clone(&self.sessions), token, secret.clone());
        }
        Ok(UiMountCredential { secret, access_url })
    }

    /// Stop this credential from working, now.
    ///
    /// `true` when it was one of this mount's and is now gone. `false` for one
    /// that was never issued here, or had already lapsed — the same answer
    /// either way, because there is nothing a caller does differently.
    pub fn revoke(&self, secret: &str) -> bool {
        let Ok(mut sessions) = self.sessions.lock() else {
            return false;
        };
        // Compared through the token rather than by key, so revoking is the
        // same constant-time check as authorizing.
        let Some(found) = sessions
            .iter()
            .find(|(_, mounted)| mounted.external && mounted.token.authorize(secret))
            .map(|(key, _)| key.clone())
        else {
            return false;
        };
        if let Some(mounted) = sessions.remove(&found) {
            mounted.withdraw();
            true
        } else {
            false
        }
    }

    /// Slide one credential's idle deadline forward without a request having
    /// arrived on it.
    ///
    /// A credential issued here idles out, and its holder is somewhere else —
    /// so the renewal arrives over the Provider's own API rather than on the
    /// credential itself. AFUI owns the check and the cadence
    /// ([`crate::UiCredentialLease`]); which endpoint carries the renewal, and
    /// what authorizes it, stays the Provider's.
    ///
    /// `true` when it was one of this mount's and is now good for another idle
    /// window. `false` for one that was never issued here, or had already
    /// lapsed — the same answer either way, as with [`Self::revoke`].
    pub fn renew(&self, secret: &str) -> bool {
        self.reap();
        let Ok(sessions) = self.sessions.lock() else {
            return false;
        };
        // `authorize` is the constant-time check and it slides the deadline, so
        // renewing is the same operation a request on the credential performs.
        sessions
            .values()
            .any(|mounted| mounted.external && mounted.token.authorize(secret))
    }

    /// How many of this mount's credentials are still usable.
    #[must_use]
    pub fn live_count(&self) -> usize {
        self.reap();
        self.sessions
            .lock()
            .map(|sessions| sessions.values().filter(|mounted| mounted.external).count())
            .unwrap_or(0)
    }

    /// Drop every credential that has lapsed or been revoked.
    ///
    /// Called before issuing and counting, so a process that never revokes
    /// still does not accumulate. Exposed because a listener that goes quiet
    /// for a long time may want to say so explicitly.
    pub fn reap(&self) {
        if let Ok(mut sessions) = self.sessions.lock() {
            sessions.retain(|_, mounted| {
                let retain = !mounted.external
                    || !(mounted.token.is_expired() || mounted.token.is_revoked());
                if !retain {
                    mounted.withdraw();
                }
                retain
            });
        }
    }
}

impl UiHost {
    /// Bind a host on `bind_ip`, letting the OS choose the port.
    pub async fn bind(bind_ip: IpAddr) -> Result<Self> {
        Self::bind_to(SocketAddr::new(bind_ip, 0)).await
    }

    /// Bind a host on loopback with an OS-chosen port.
    ///
    /// This is what a Provider opening a window wants: reachable from this
    /// machine and nowhere else.
    pub async fn bind_local() -> Result<Self> {
        Self::bind(IpAddr::V4(Ipv4Addr::LOCALHOST)).await
    }

    pub async fn bind_to(address: SocketAddr) -> Result<Self> {
        let listener = TcpListener::bind(address).await.map_err(Error::Io)?;
        let local_addr = listener.local_addr().map_err(Error::Io)?;
        let mount = UiMount::new(format!("http://{local_addr}/"))?;
        let app = mount.router();
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let server_task = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    while !*shutdown_rx.borrow() {
                        if shutdown_rx.changed().await.is_err() {
                            break;
                        }
                    }
                })
                .await
                .map_err(Error::Io)
        });
        Ok(Self {
            mount,
            local_addr,
            shutdown_tx,
            server_task: Mutex::new(Some(server_task)),
        })
    }

    /// Advertise a different authority than the one bound.
    ///
    /// Binding `0.0.0.0` is how a host becomes reachable from the LAN, but
    /// `0.0.0.0` is not an address anyone can open. The caller knows which of
    /// its interfaces to name; AFUI cannot guess. A host without a port keeps
    /// the bound one.
    #[must_use]
    pub fn with_advertised_host(mut self, host: impl Into<String>) -> Self {
        // Lowercase for the same reason `UiMount::new` does: it is what a
        // browser puts in `Host`.
        let host = host.into().to_ascii_lowercase();
        let authority = crate::lan::authority_with_port(&host, self.local_addr.port());
        self.mount.base_url = format!("http://{authority}/");
        self.mount.authority = authority;
        self
    }

    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// The authority that appears in every session URL this host hands out.
    #[must_use]
    pub fn authority(&self) -> &str {
        self.mount.authority()
    }

    /// How many sessions are currently reachable on this host.
    #[must_use]
    pub fn session_count(&self) -> usize {
        self.mount.session_count()
    }

    /// The mount this host serves. A host owns exactly one.
    pub(crate) fn mount(&self) -> &UiMount {
        &self.mount
    }

    /// Serve one router under credentials this process issues and revokes
    /// itself — see [`UiMount::external_access`].
    #[must_use]
    pub fn external_access(
        &self,
        router: Router,
        policy: UiSecurityPolicy,
        app_icon: Option<UiAppIcon>,
    ) -> UiMountAccess {
        self.mount.external_access(router, policy, app_icon)
    }

    /// Stop the listener. Mounted sessions stop being reachable.
    pub async fn shutdown(&self) -> Result<()> {
        let _ignored = self.shutdown_tx.send(true);
        let task = self
            .server_task
            .lock()
            .ok()
            .and_then(|mut task| task.take());
        let Some(task) = task else {
            return Ok(());
        };
        let mut task = ShutdownTask(task);
        match (&mut task.0).await {
            Ok(result) => result,
            Err(join_error) if join_error.is_cancelled() => Ok(()),
            Err(join_error) => Err(Error::Io(std::io::Error::other(join_error.to_string()))),
        }
    }
}

impl Drop for UiHost {
    fn drop(&mut self) {
        let _ignored = self.shutdown_tx.send(true);
        if let Ok(mut task) = self.server_task.lock()
            && let Some(task) = task.take()
        {
            task.abort();
        }
    }
}

/// Route one request to the session named by its first path segment.
///
/// A wrong, revoked, or expired credential is a 404 rather than a 401: there is
/// no session there to authenticate against, and saying otherwise would confirm
/// that this port hosts one.
async fn dispatch(State(sessions): State<SessionRegistry>, mut request: Request) -> Response<Body> {
    let Some((secret, remainder)) = split_first_segment(request.uri().path()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(mounted) = lookup(&sessions, &secret) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // The real authorization check: constant time, and honouring expiry and
    // revocation. It also slides an idle expiry forward.
    if !mounted.token.authorize(&secret) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if mounted.policy.check_origin(&request) == OriginDecision::Rejected {
        return with_headers(StatusCode::FORBIDDEN.into_response(), &mounted.policy);
    }
    // Everything under `RESERVED_PATH_PREFIX` is this dispatch's own, ahead of
    // the Provider's router: reached here, a Provider's own route at the same
    // name is never even tried, so there is nothing to shadow. Ending and
    // Provider identity use this path under every delivery, window included,
    // rather than being shapes only some of them can produce. The whole
    // prefix is refused rather than only today's paths, so a name AFUI
    // reserves later cannot already belong to a Provider that happened to
    // route there first.
    if let Some(reserved) = reserved_route(&remainder) {
        if request.method() == Method::GET
            && let Some(blob_id) = reserved.strip_prefix(SESSION_BLOB_PATH_PREFIX)
        {
            let response = mounted.runtime_endpoint.as_ref().map_or_else(
                || StatusCode::NOT_FOUND.into_response(),
                |runtime| runtime.blob_response(blob_id),
            );
            return with_headers(response, &mounted.policy);
        }
        let response = match (request.method(), reserved) {
            // Answered for every session on every delivery, and identical for
            // all of them: a page links it, an override that supplied no
            // stylesheet at all still gets it, and neither has to be served by
            // whatever router the Provider brought.
            (&Method::GET, BASE_STYLE_PATH) => (
                [(
                    axum::http::header::CONTENT_TYPE,
                    axum::http::HeaderValue::from_static("text/css; charset=utf-8"),
                )],
                crate::page_style::BASE_STYLE,
            )
                .into_response(),
            (&Method::GET, APP_ICON_PATH) => match mounted.app_icon {
                Some(icon) => (
                    [(
                        axum::http::header::CONTENT_TYPE,
                        axum::http::HeaderValue::from_static("image/svg+xml"),
                    )],
                    icon.as_svg().to_owned(),
                )
                    .into_response(),
                None => StatusCode::NOT_FOUND.into_response(),
            },
            (&Method::POST, SESSION_END_PATH) => {
                if mounted.external {
                    // Nobody is waiting on an outcome here — the credential's
                    // lifetime belongs to the host process. "Finished with
                    // this" therefore means the URL stops working, which is
                    // the same thing ending means everywhere else: the way in
                    // closes.
                    if let Ok(mut sessions) = sessions.lock()
                        && let Some(mounted) = sessions.remove(&secret)
                    {
                        mounted.withdraw();
                    }
                    return with_headers(StatusCode::NO_CONTENT.into_response(), &mounted.policy);
                }
                // `ActiveUiSession::wait` and `open_window` are the only
                // readers of `close`, so this never manufactures an outcome
                // on its own — it only wakes whichever of them is waiting.
                if let Some(runtime) = &mounted.runtime_closer {
                    runtime.close();
                }
                mounted.close.notify_one();
                StatusCode::NO_CONTENT.into_response()
            }
            (&Method::GET, SESSION_RUNTIME_PATH) => match mounted.runtime_endpoint {
                Some(endpoint) => {
                    rewrite_path(&mut request, "/");
                    match endpoint.router().oneshot(request).await {
                        Ok(response) => response,
                        Err(infallible) => match infallible {},
                    }
                }
                None => StatusCode::NOT_FOUND.into_response(),
            },
            _ => StatusCode::NOT_FOUND.into_response(),
        };
        return with_headers(response, &mounted.policy);
    }
    let arrival = mounted
        .launch
        .as_ref()
        .filter(|(id, _)| {
            request.method() == Method::GET
                && remainder == "/"
                && request.uri().query().is_some_and(|query| {
                    query
                        .split('&')
                        .any(|pair| pair.strip_prefix("afui_launch_id=") == Some(id.as_str()))
                })
        })
        .map(|(_, arrived)| Arc::clone(arrived));
    rewrite_path(&mut request, &remainder);
    let response = match mounted.router.oneshot(request).await {
        Ok(response) => response.map(|body| Body::new(EndsWithMount::new(body, &mounted.ended))),
        Err(infallible) => match infallible {},
    };
    if response.status().is_success()
        && let Some(arrived) = arrival
    {
        arrived.store(true, Ordering::Release);
    }
    with_headers(response, &mounted.policy)
}

/// A path already stripped of its session credential, as the reserved route
/// name it names — `SESSION_END_PATH` included, its prefix — or `None` when
/// this request is not this dispatch's to answer.
fn reserved_route(remainder: &str) -> Option<&str> {
    let rest = remainder.strip_prefix('/')?;
    rest.starts_with(RESERVED_PATH_PREFIX).then_some(rest)
}

/// Reap one credential the moment it lapses.
///
/// The lazy reap in [`UiMountAccess::reap`] runs only when the mount is asked
/// for something, and a listener that has gone quiet is asked for nothing: its
/// expired credentials would otherwise keep their runtimes, and every task a
/// Provider spun up per credential, until the next issue. An idle deadline
/// slides on every authorized request, so the watcher sleeps to the deadline
/// it last saw and looks again, and stops as soon as the entry is gone for any
/// other reason. Without a runtime to spawn on (a mount used from plain
/// synchronous code) the lazy reap remains the only one.
fn watch_expiry(sessions: SessionRegistry, token: UiAccessToken, secret: String) {
    if token.remaining_ttl().is_none() {
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    handle.spawn(async move {
        loop {
            let present = sessions
                .lock()
                .map(|sessions| sessions.contains_key(&secret))
                .unwrap_or(false);
            if !present {
                return;
            }
            match token.remaining_ttl() {
                Some(remaining) if !remaining.is_zero() && !token.is_revoked() => {
                    tokio::time::sleep(remaining).await;
                }
                _ => break,
            }
        }
        let Ok(mut sessions) = sessions.lock() else {
            return;
        };
        let lapsed = sessions
            .get(&secret)
            .is_some_and(|mounted| mounted.token.is_expired() || mounted.token.is_revoked());
        if lapsed && let Some(mounted) = sessions.remove(&secret) {
            mounted.withdraw();
        }
    });
}

/// Clone what serving one request needs, so the registry lock is not held
/// across the Provider's handler.
fn lookup(sessions: &SessionRegistry, secret: &str) -> Option<MountedSession> {
    let sessions = sessions.lock().ok()?;
    let mounted = sessions.get(secret)?;
    Some(MountedSession {
        token: mounted.token.clone(),
        policy: mounted.policy.clone(),
        router: mounted.router.clone(),
        app_icon: mounted.app_icon.clone(),
        close: Arc::clone(&mounted.close),
        runtime_endpoint: mounted.runtime_endpoint.clone(),
        runtime_closer: mounted.runtime_closer.clone(),
        external: mounted.external,
        launch: mounted.launch.clone(),
        ended: Arc::clone(&mounted.ended),
    })
}

/// Split the leading segment off a request path.
///
/// Here that segment is a session credential. Returns the path the Provider's
/// router should see, so that `/{secret}`, `/{secret}/`, and
/// `/{secret}/style.css` all resolve the way the person's browser expects — the
/// trailing slash is what makes a page's relative asset references resolve
/// inside the session.
pub(crate) fn split_first_segment(path: &str) -> Option<(String, String)> {
    let rest = path.strip_prefix('/')?;
    let (candidate, remainder) = match rest.find('/') {
        Some(boundary) => (&rest[..boundary], &rest[boundary..]),
        None => (rest, ""),
    };
    if candidate.is_empty() {
        return None;
    }
    Some((
        candidate.to_owned(),
        if remainder.is_empty() {
            "/".to_owned()
        } else {
            remainder.to_owned()
        },
    ))
}

fn rewrite_path(request: &mut Request, path: &str) {
    let mut parts = request.uri().clone().into_parts();
    let path_and_query = match request.uri().query() {
        Some(query) => format!("{path}?{query}"),
        None => path.to_owned(),
    };
    if let Ok(value) = path_and_query.parse()
        && let Ok(uri) = {
            parts.path_and_query = Some(value);
            axum::http::Uri::from_parts(parts)
        }
    {
        *request.uri_mut() = uri;
    }
}

fn with_headers(mut response: Response<Body>, policy: &UiSecurityPolicy) -> Response<Body> {
    policy.apply_headers(response.headers_mut());
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both fields are the credential, so `{:?}` prints neither.
    #[test]
    fn debug_output_withholds_a_mount_credential() {
        let credential = UiMountCredential {
            secret: "canary-credential".to_owned(),
            access_url: "http://127.0.0.1:8080/canary-credential/".to_owned(),
        };
        let printed = format!("{credential:?}");
        assert!(!printed.contains("canary-credential"), "{printed}");
        assert!(printed.contains("***"), "{printed}");
    }

    #[tokio::test]
    async fn cancelling_shutdown_does_not_detach_the_server_task() {
        let host = Arc::new(UiHost {
            mount: UiMount::new("http://127.0.0.1:1/").unwrap(),
            local_addr: "127.0.0.1:1".parse().unwrap(),
            shutdown_tx: watch::channel(false).0,
            server_task: Mutex::new(None),
        });
        let (stopped, mut observed) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let _stopped = stopped;
            std::future::pending::<Result<()>>().await
        });
        *host.server_task.lock().unwrap() = Some(server);
        let shutting_down = {
            let host = Arc::clone(&host);
            tokio::spawn(async move { host.shutdown().await })
        };
        while host.server_task.lock().unwrap().is_some() {
            tokio::task::yield_now().await;
        }
        shutting_down.abort();
        let _cancelled = shutting_down.await;
        tokio::time::timeout(std::time::Duration::from_secs(1), &mut observed)
            .await
            .expect("cancelling shutdown must abort its owned server task")
            .expect_err("aborting the task drops its notification sender");
    }

    #[test]
    fn the_whole_reserved_prefix_is_taken_not_only_the_one_route_defined_today() {
        assert_eq!(reserved_route("/__afui/end"), Some("__afui/end"));
        assert_eq!(
            reserved_route("/__afui/app-icon.svg"),
            Some("__afui/app-icon.svg")
        );
        // A name under the prefix this dispatch does not yet recognise is
        // still this dispatch's to answer — 404, not the Provider's router —
        // which is what lets AFUI add another reserved route later without
        // it silently already belonging to a Provider that routed there.
        assert_eq!(reserved_route("/__afui/watch"), Some("__afui/watch"));
        assert_eq!(reserved_route("/__afui/"), Some("__afui/"));
        assert_eq!(
            reserved_route("__afui/end"),
            None,
            "must still carry the leading slash"
        );
        assert_eq!(reserved_route("/__afuistuff"), None, "no prefix matching");
        assert_eq!(reserved_route("/style.css"), None);
        assert_eq!(reserved_route("/"), None);
    }

    #[test]
    fn a_credential_segment_splits_off_whatever_follows_it() {
        assert_eq!(
            split_first_segment("/abc"),
            Some(("abc".to_owned(), "/".to_owned()))
        );
        assert_eq!(
            split_first_segment("/abc/"),
            Some(("abc".to_owned(), "/".to_owned()))
        );
        assert_eq!(
            split_first_segment("/abc/style.css"),
            Some(("abc".to_owned(), "/style.css".to_owned()))
        );
        assert_eq!(split_first_segment("/"), None);
        assert_eq!(split_first_segment(""), None);
    }

    #[tokio::test]
    async fn an_advertised_host_without_a_port_keeps_the_bound_one() {
        let host = UiHost::bind_local()
            .await
            .unwrap()
            .with_advertised_host("192.168.1.4");
        assert_eq!(
            host.authority(),
            format!("192.168.1.4:{}", host.local_addr().port())
        );
        assert_eq!(
            host.mount.base_url(),
            format!("http://192.168.1.4:{}/", host.local_addr().port())
        );
    }

    #[tokio::test]
    async fn an_advertised_host_is_the_spelling_a_browser_sends() {
        // A browser lowercases the name in `Host` and `Origin`, so a host
        // advertised with capitals would refuse every request made to it.
        let host = UiHost::bind_local()
            .await
            .unwrap()
            .with_advertised_host("Reviewer-Box.local");
        assert_eq!(
            host.authority(),
            format!("reviewer-box.local:{}", host.local_addr().port())
        );
        let mount = UiMount::new("http://Reviewer-Box.local:8080/UI").unwrap();
        assert_eq!(mount.authority(), "reviewer-box.local:8080");
        // Only the authority: the path is case-sensitive and stays as given.
        assert_eq!(mount.base_url(), "http://reviewer-box.local:8080/UI/");
    }

    #[test]
    fn a_mount_url_is_normalised_to_the_prefix_sessions_are_appended_to() {
        for supplied in [
            "http://127.0.0.1:8080/ui",
            "http://127.0.0.1:8080/ui/",
            "http://127.0.0.1:8080/ui///",
        ] {
            let mount = UiMount::new(supplied).unwrap();
            assert_eq!(mount.base_url(), "http://127.0.0.1:8080/ui/", "{supplied}");
            assert_eq!(mount.authority(), "127.0.0.1:8080", "{supplied}");
        }
        let root = UiMount::new("http://127.0.0.1:8080").unwrap();
        assert_eq!(root.base_url(), "http://127.0.0.1:8080/");
    }

    #[test]
    fn a_mount_url_that_could_not_carry_a_session_is_refused() {
        // Every one of these would silently produce a session URL that either
        // does not resolve or is not the one the caller thinks it published.
        for supplied in [
            "https://example.com/ui/",
            "http:///ui/",
            "127.0.0.1:8080/ui/",
            "http://127.0.0.1:8080/ui/?tenant=1",
            "http://127.0.0.1:8080/ui/#top",
        ] {
            assert!(UiMount::new(supplied).is_err(), "{supplied}");
        }
    }
}
