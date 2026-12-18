use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use crate::transport::{ListenerFactory, TcpListenerFactory, http_service};
use axum::Router;
use axum::body::{Body, Bytes, HttpBody};
use axum::extract::{Request, State};
use axum::http::{Method, Response, StatusCode};
use axum::response::IntoResponse;
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tower::ServiceExt;

use crate::UiExpiry;
use crate::reserved::{
    APP_ICON_PATH, BASE_STYLE_PATH, RESERVED_PATH_PREFIX, SESSION_BYTES_PATH_PREFIX,
    SESSION_BYTES_SOCKET_PATH, SESSION_END_PATH, SESSION_RUNTIME_PATH, SESSION_SNAPSHOT_PATH,
};
use crate::runtime::{UiSessionRuntime, UiSessionRuntimeCloser, UiSessionRuntimeMount};
use crate::{
    Error, OriginDecision, Result, UiAccessToken, UiAppIcon, UiRuntimeOptions, UiSecurityPolicy,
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
    private: Option<Carrier>,
    /// Where a browser reaches this mount, prefix included. Always ends in `/`,
    /// because that is what makes a page's relative asset references resolve.
    base_url: String,
    /// The authority in `base_url`, which is also the `Host` a session accepts.
    authority: String,
    sessions: SessionRegistry,
}

/// One listener that hosts many UI sessions.
///
/// This owns the listener for a [`UiMount`] on IP, Unix or memory streams, and
/// the caller does nothing but attach sessions. A Provider that already has a
/// listener and a router wants the mount by itself.
///
/// A single port survives the places a session actually has to live: a
/// container with one mapped port, a machine behind a firewall, a tunnel.
pub struct UiHost {
    mount: UiMount,
    local_addr: Option<SocketAddr>,
    shutdown_tx: watch::Sender<bool>,
    server_task: Mutex<Option<JoinHandle<Result<()>>>>,
}

/// Keep shutdown's task owned while its caller awaits graceful draining.
/// Dropping the wait must cancel the task rather than detach it.
struct ShutdownTask(JoinHandle<Result<()>>);

enum Carrier {
    Memory(Arc<dyn crate::transport::Dialer>),
    Unix {
        identity: (u64, u64),
        node_slug: String,
    },
}

/// Logical HTTP origin shared by private carriers. Never resolved through DNS.
pub const PRIVATE_PROVIDER_ORIGIN: &str = "http://provider.invalid/";

fn runtime() -> Result<tokio::runtime::Handle> {
    tokio::runtime::Handle::try_current().map_err(|_| Error::RuntimeUnavailable)
}

impl Drop for ShutdownTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Default)]
struct Routes {
    closed: bool,
    entries: HashMap<String, MountedSession>,
}
impl std::ops::Deref for Routes {
    type Target = HashMap<String, MountedSession>;
    fn deref(&self) -> &Self::Target {
        &self.entries
    }
}
impl std::ops::DerefMut for Routes {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.entries
    }
}
type SessionRegistry = Arc<Mutex<Routes>>;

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
    subject: Option<String>,
    declaration: Option<crate::UiSurfaceDeclaration>,
    snapshot_fn: Option<crate::snapshot::SnapshotFn>,
}

/// Everything a session brings to a mount besides its credential.
pub(crate) struct SessionMount {
    pub(crate) policy: UiSecurityPolicy,
    pub(crate) app_icon: Option<UiAppIcon>,
    pub(crate) runtime: Option<UiSessionRuntimeMount>,
    pub(crate) router: Router,
    pub(crate) subject: Option<String>,
    pub(crate) declaration: Option<crate::UiSurfaceDeclaration>,
    pub(crate) snapshot_fn: Option<crate::snapshot::SnapshotFn>,
}

impl MountedSession {
    /// `external` marks a credential whose lifetime belongs to the host
    /// process rather than to a session waiting on an outcome.
    fn new(token: UiAccessToken, parts: SessionMount, external: bool) -> Self {
        let (runtime_endpoint, runtime_closer) = match parts.runtime {
            Some(runtime) => (Some(runtime.endpoint), Some(runtime.closer)),
            None => (None, None),
        };
        Self {
            token,
            policy: parts.policy,
            router: parts.router,
            app_icon: parts.app_icon,
            close: Arc::new(Notify::new()),
            runtime_endpoint,
            runtime_closer,
            external,
            launch: None,
            ended: Arc::new(watch::channel(false).0),
            subject: parts.subject,
            declaration: parts.declaration,
            snapshot_fn: parts.snapshot_fn,
        }
    }
}

/// Make `mounted` reachable under `secret`.
fn insert_mounted(
    sessions: &SessionRegistry,
    secret: String,
    mounted: MountedSession,
) -> Result<()> {
    let mut routes = sessions.lock().map_err(|_| Error::SessionRuntimeBusy)?;
    if routes.closed {
        return Err(Error::SessionRuntimeClosed);
    }
    routes.insert(secret, mounted);
    Ok(())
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

pub(crate) fn revoked_body() -> axum::Error {
    axum::Error::new(std::io::Error::from(std::io::ErrorKind::ConnectionAborted))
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
            return std::task::Poll::Ready(Some(Err(revoked_body())));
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

impl UiHost {
    /// Select the launcher-required carrier or bind a loopback listener.
    pub async fn from_env() -> Result<Self> {
        let file = crate::UiLaunchFile::from_env()?;
        Self::for_transport(file.as_ref().and_then(|f| f.hosted_transport.as_ref())).await
    }

    pub(crate) async fn for_transport(
        transport: Option<&crate::UiHostedTransport>,
    ) -> Result<Self> {
        match transport {
            Some(required) => Self::hosted(required),
            None => Self::bind_local().await,
        }
    }

    /// Own one private listener shared by all sessions attached to this host.
    pub fn hosted(transport: &crate::UiHostedTransport) -> Result<Self> {
        runtime()?;
        transport.check()?;
        #[cfg(unix)]
        match transport {
            crate::UiHostedTransport::Unix { directory_path } => {
                let listener = crate::transport::PrivateUnixListener::bind(directory_path)?;
                let mut mount = UiMount::new(PRIVATE_PROVIDER_ORIGIN)?;
                mount.private = Some(Carrier::Unix {
                    identity: listener.identity(),
                    node_slug: listener.node_slug().to_owned(),
                });
                Self::serve(mount, None, Box::new(listener))
            }
        }
        #[cfg(not(unix))]
        Err(Error::TransportUnsupported)
    }

    /// Serve on in-process streams without a filesystem or IP listener.
    pub fn in_process() -> Result<Self> {
        let mut mount = UiMount::new(PRIVATE_PROVIDER_ORIGIN)?;
        let origin = url::Url::parse(PRIVATE_PROVIDER_ORIGIN)
            .map_err(|_| Error::EndpointInvalid)?
            .origin();
        let (dialer, listener) = crate::transport::memory_channel(origin);
        mount.private = Some(Carrier::Memory(dialer));
        Self::serve(mount, None, listener)
    }
}

impl UiMount {
    /// Resolve only a live credential on this particular in-process mount.
    pub(crate) fn local_dialer(
        &self,
        endpoint: &crate::UiSessionEndpoint,
    ) -> Result<Arc<dyn crate::transport::Dialer>> {
        if let crate::UiSessionEndpoint::Memory {
            base_url,
            access_secret,
        } = endpoint
            && *base_url == self.base_url
            && let Some(Carrier::Memory(dialer)) = self.private.as_ref()
            && lookup(&self.sessions, access_secret).is_some_and(|m| m.token.accepts(access_secret))
        {
            return Ok(dialer.clone());
        }
        Err(Error::EndpointMismatch)
    }

    pub(crate) fn private_endpoint(
        &self,
        token: &UiAccessToken,
    ) -> Option<crate::UiSessionEndpoint> {
        let carrier = self.private.as_ref()?;
        let base_url = self.base_url.clone();
        let access_secret = token.secret().expose_secret().to_owned();
        Some(match carrier {
            Carrier::Memory(_) => crate::UiSessionEndpoint::Memory {
                base_url,
                access_secret,
            },
            Carrier::Unix {
                identity,
                node_slug,
            } => crate::UiSessionEndpoint::Unix {
                node_slug: node_slug.clone(),
                device: identity.0,
                inode: identity.1,
                base_url,
                access_secret,
            },
        })
    }

    /// A mount reachable at `base_url`.
    ///
    /// `base_url` is where the caller's own server answers for this mount —
    /// authority and path prefix, for example `http://127.0.0.1:8080/ui/`. A
    /// missing trailing slash is added; a query or fragment is refused, because
    /// a session URL is built by appending to this.
    ///
    /// Only `http://` is accepted. The authority identifies the logical HTTP
    /// origin. On private transports the matching dialer supplies the stream,
    /// so the name need not resolve in DNS.
    pub fn new(base_url: impl AsRef<str>) -> Result<Self> {
        let supplied = base_url.as_ref();
        let invalid = || Error::InvalidBaseUrl {
            value: supplied.to_owned(),
        };
        let supplied = format!("{}/", supplied.trim_end_matches('/'));
        let url = crate::registry::endpoint_url(&supplied, true).map_err(|_| invalid())?;
        Ok(Self {
            private: None,
            authority: url.authority().to_owned(),
            base_url: url.into(),
            sessions: Default::default(),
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
        self.router_at("")
    }

    fn router_at(&self, prefix: &str) -> Router {
        Router::new().fallback(dispatch).with_state(DispatchState {
            prefix: Arc::from(prefix),
            sessions: Arc::clone(&self.sessions),
        })
    }

    /// Drive the mount on caller-supplied streams, including its path prefix.
    /// Resolving `shutdown` stops accepting streams and drains HTTP requests.
    pub fn serve_on<F: std::future::Future<Output = ()> + Send + 'static>(
        &self,
        listener: Box<dyn crate::transport::Listener>,
        shutdown: F,
    ) -> impl std::future::Future<Output = Result<()>> + Send + 'static + use<F> {
        let prefix = self.base_url["http://".len() + self.authority.len()..].trim_end_matches('/');
        let router = self.router_at(prefix);
        async move {
            let (listener, app) = http_service(listener, router);
            axum::serve(listener, app)
                .with_graceful_shutdown(shutdown)
                .await
                .map_err(Error::Io)
        }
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

    /// How many credentials are currently reachable on this mount: every
    /// attached session, and every credential issued through a
    /// [`UiMountAccess`] from it, since both are served by the same dispatch.
    #[must_use]
    pub fn session_count(&self) -> usize {
        self.sessions.lock().map_or(0, |sessions| sessions.len())
    }

    pub(crate) fn register(
        &self,
        token: &UiAccessToken,
        mut parts: SessionMount,
    ) -> Result<RegisteredSession> {
        let secret = token.secret().expose_secret().to_owned();
        // Pin the authority the URL actually names, so a rebound DNS name
        // pointing at this socket is refused without the Provider opting in.
        parts.policy = parts.policy.with_expected_host(self.authority.clone());
        let access_url = format!("{}{secret}/", self.base_url);
        let window_url = parts.runtime.as_ref().map_or_else(
            || access_url.clone(),
            |runtime| runtime.endpoint.window_url(&access_url),
        );
        let mounted = MountedSession::new(token.clone(), parts, false);
        let close = Arc::clone(&mounted.close);
        let runtime_closer = mounted.runtime_closer.clone();
        insert_mounted(&self.sessions, secret.clone(), mounted)?;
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

    /// Mint one credential with its own AFUI session runtime.
    ///
    /// This is the long-lived-listener counterpart of
    /// [`crate::UiSession::with_runtime`]. The returned runtime belongs only
    /// to the returned credential: revoking, expiring, or ending that
    /// credential closes the runtime and wakes a Provider waiting in
    /// [`UiSessionRuntime::recv`]. Expiry does so on its own clock: a
    /// credential that lapses while the listener is otherwise quiet is reaped
    /// when it lapses, not when the next unrelated call happens to look.
    pub fn issue_with_runtime(
        &self,
        expiry: UiExpiry,
    ) -> Result<(UiMountCredential, UiSessionRuntime)> {
        self.issue_with_runtime_options(expiry, UiRuntimeOptions::default())
    }

    /// Mint a runtime-backed credential with explicit runtime options.
    pub fn issue_with_runtime_options(
        &self,
        expiry: UiExpiry,
        options: UiRuntimeOptions,
    ) -> Result<(UiMountCredential, UiSessionRuntime)> {
        if self.policy.page_allows_runtime() == Some(false) {
            return Err(Error::SessionRuntimeUnreachable);
        }
        let (runtime, mounted) = UiSessionRuntime::new(options)?;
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
        let parts = SessionMount {
            policy: self
                .policy
                .clone()
                .with_expected_host(self.authority.clone()),
            app_icon: self.app_icon.clone(),
            runtime,
            router: self.router.clone(),
            subject: None,
            declaration: None,
            snapshot_fn: None,
        };
        insert_mounted(
            &self.sessions,
            secret.clone(),
            MountedSession::new(token.clone(), parts, true),
        )?;
        watch_expiry(Arc::clone(&self.sessions), token, secret.clone());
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
        self.sessions.lock().map_or(0, |sessions| {
            sessions.values().filter(|mounted| mounted.external).count()
        })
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

impl std::ops::Deref for UiHost {
    type Target = UiMount;

    fn deref(&self) -> &UiMount {
        &self.mount
    }
}

impl UiHost {
    /// Bind a host on `bind_ip`, letting the OS choose the port.
    pub async fn bind(bind_ip: IpAddr) -> Result<Self> {
        Self::bind_with_listener(bind_ip, &TcpListenerFactory).await
    }

    /// Bind a host through the application's listener factory.
    pub async fn bind_with_listener(
        bind_ip: IpAddr,
        factory: &dyn ListenerFactory,
    ) -> Result<Self> {
        let listener = factory
            .bind(SocketAddr::new(bind_ip, 0))
            .map_err(Error::Io)?;
        Self::from_listener(listener)
    }

    /// Serve sessions on an already reserved listener in the current Tokio runtime.
    /// The listener must report the address to advertise to local clients.
    pub fn from_listener(listener: Box<dyn crate::transport::IpListener>) -> Result<Self> {
        let local_addr = listener.local_addr().map_err(Error::Io)?;
        let mount = UiMount::new(format!("http://{local_addr}/"))?;
        Self::serve(mount, Some(local_addr), listener)
    }

    fn serve(
        mount: UiMount,
        local_addr: Option<SocketAddr>,
        listener: Box<dyn crate::transport::Listener>,
    ) -> Result<Self> {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let server_task = runtime()?.spawn(mount.serve_on(listener, async move {
            let mut shutdown_rx = shutdown_rx;
            let _ = shutdown_rx.wait_for(|stop| *stop).await;
        }));
        Ok(Self {
            mount,
            local_addr,
            shutdown_tx,
            server_task: Mutex::new(Some(server_task)),
        })
    }

    /// Bind a host on loopback with an OS-chosen port.
    ///
    /// This is what a Provider opening a window wants: reachable from this
    /// machine and nowhere else.
    pub async fn bind_local() -> Result<Self> {
        Self::bind(IpAddr::V4(Ipv4Addr::LOCALHOST)).await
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
        let Some(addr) = self.local_addr else {
            return self;
        };
        let authority = crate::lan::authority_with_port(&host, addr.port());
        self.mount.base_url = format!("http://{authority}/");
        self.mount.authority = authority;
        self
    }

    #[must_use]
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.local_addr
    }

    fn withdraw(&self) {
        let mut routes = crate::lock(&self.mount.sessions);
        routes.closed = true;
        let entries = std::mem::take(&mut routes.entries);
        drop(routes);
        for mounted in entries.into_values() {
            mounted.token.revoke();
            mounted.close.notify_one();
            mounted.withdraw();
        }
    }

    /// Stop the listener. Mounted sessions stop being reachable.
    pub async fn shutdown(&self) -> Result<()> {
        self.withdraw();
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
        self.withdraw();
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
#[derive(Clone)]
struct DispatchState {
    prefix: Arc<str>,
    sessions: SessionRegistry,
}

async fn dispatch(State(state): State<DispatchState>, mut request: Request) -> Response<Body> {
    let Some((secret, remainder)) = request
        .uri()
        .path()
        .strip_prefix(state.prefix.as_ref())
        .filter(|path| path.starts_with('/'))
        .and_then(split_first_segment)
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let sessions = state.sessions;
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
            && let Some(bytes_id) = reserved.strip_prefix(SESSION_BYTES_PATH_PREFIX)
        {
            let range = request
                .headers()
                .get(axum::http::header::RANGE)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            let response = match &mounted.runtime_endpoint {
                Some(runtime) => runtime.bytes_response(bytes_id, range.as_deref()).await,
                None => StatusCode::NOT_FOUND.into_response(),
            };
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
            (&Method::POST, SESSION_SNAPSHOT_PATH) => {
                let subject = mounted.subject.as_deref().unwrap_or("Session");
                let endpoint = mounted.runtime_endpoint.as_ref();
                let provider = mounted
                    .snapshot_fn
                    .as_ref()
                    .map_or_default(|callback| callback());
                let declaration = mounted.declaration;
                let data = provider
                    .data
                    .or_else(|| endpoint.map(|endpoint| endpoint.retained_snapshot()));
                let view = provider
                    .body_html
                    .map(|body| crate::snapshot::UiSnapshotDocument {
                        media_type: "text/html".into(),
                        content: crate::snapshot::wrap_html_document(subject, &body),
                    });
                let state = provider.state;
                let relaunch = provider.relaunch;
                let snapshot = crate::snapshot::UiSnapshot {
                    taken_epoch_ms: crate::clock::epoch_millis(),
                    declaration,
                    data,
                    view,
                    restore: if state.is_some() || relaunch.is_some() {
                        Some(crate::snapshot::RestoreConfig { state, relaunch })
                    } else {
                        None
                    },
                };
                let json = serde_json::to_string(&snapshot).unwrap_or_default();
                (
                    [(
                        axum::http::header::CONTENT_TYPE,
                        axum::http::HeaderValue::from_static("application/json"),
                    )],
                    json,
                )
                    .into_response()
            }
            (&Method::GET, SESSION_RUNTIME_PATH | SESSION_BYTES_SOCKET_PATH) => {
                match mounted.runtime_endpoint {
                    Some(endpoint) => {
                        let inner = if reserved == SESSION_BYTES_SOCKET_PATH {
                            "/bytes"
                        } else {
                            "/"
                        };
                        rewrite_path(&mut request, inner);
                        match endpoint.router().oneshot(request).await {
                            Ok(response) => response,
                            Err(infallible) => match infallible {},
                        }
                    }
                    None => StatusCode::NOT_FOUND.into_response(),
                }
            }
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
                .is_ok_and(|sessions| sessions.contains_key(&secret));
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
        subject: mounted.subject.clone(),
        declaration: mounted.declaration.clone(),
        snapshot_fn: mounted.snapshot_fn.clone(),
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
            local_addr: Some("127.0.0.1:1".parse().unwrap()),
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
            format!("192.168.1.4:{}", host.local_addr().unwrap().port())
        );
        assert_eq!(
            host.mount.base_url(),
            format!("http://192.168.1.4:{}/", host.local_addr().unwrap().port())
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
            format!("reviewer-box.local:{}", host.local_addr().unwrap().port())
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
            "http://reviewer.invalid:80/",
            "http://user@reviewer.invalid/",
            "127.0.0.1:8080/ui/",
            "http://127.0.0.1:8080/ui/?tenant=1",
            "http://127.0.0.1:8080/ui/#top",
        ] {
            assert!(UiMount::new(supplied).is_err(), "{supplied}");
        }
    }
}
