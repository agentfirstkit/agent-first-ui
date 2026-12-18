//! Serving live sessions to a browser that is not on this machine.
//!
//! Every test here drives real sockets, because every claim here is about what
//! actually crosses one: what the person's browser is refused, what a Provider
//! is told, and when bytes arrive rather than merely whether they do.
//!
//! Most of them run twice, once for each shape the listener can take: every
//! session on a path under the one origin this listener owns, or every session
//! on an origin of its own. The two differ in where isolation comes from — an
//! opaque origin the sandbox imposes, or the browser's own origin boundary —
//! and in nothing else, so an invariant that held in only one of them would be
//! an invariant this listener does not have.

#![cfg(feature = "web")]

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[path = "support/control.rs"]
mod control;
#[path = "support/ws.rs"]
mod ws;

use agent_first_ui::runtime_client::{
    UiControlClient, UiControlMount, UiControlServer, UiControlServerState, UiControlSession,
    UiControlState,
};
use agent_first_ui::{
    ActiveUiSession, Outcome, SessionServer, UiAttentionPolicy, UiExpiry, UiSecurityPolicy,
    UiSession, UiSessionIsolation, UiUrlDelivery, UiWindowConfig, session_mount_url,
};
use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{any, get};
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_stream::wrappers::ReceiverStream;

/// Which boundary keeps two framed sessions apart.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Shape {
    /// Every session is a path on the listener's own origin, and the frame is
    /// sandboxed into an opaque origin. The default, and the shape for someone
    /// who has no wildcard DNS.
    OneOrigin,
    /// Every session is `s-<credential>.localhost`, an origin of its own.
    /// `*.localhost` is loopback in every browser without any DNS at all, which
    /// is what makes this shape testable here and usable on a laptop.
    OriginPerSession,
    OriginPerPort,
}

/// One test body, run against both shapes with a fresh registry per run.
///
/// The body is a plain `async fn` rather than a `#[test]`, so the clippy
/// allowances a test gets for free have to be written out — which is why they
/// are here rather than on each body.
macro_rules! in_both_shapes {
    ($(#[doc = $doc:expr])* async fn $name:ident($shape:ident: Shape, $registry:ident: &Path $(,)?) $body:block $(; $ports:ident)?) => {
        $(#[doc = $doc])*
        mod $name {
            use super::*;

            #[allow(clippy::expect_used, clippy::unwrap_used)]
            async fn run($shape: Shape, $registry: &Path) $body

            #[tokio::test]
            async fn on_one_origin() {
                let registry = tempfile::tempdir().unwrap();
                run(Shape::OneOrigin, registry.path()).await;
            }

            #[tokio::test]
            async fn with_an_origin_per_session() {
                let registry = tempfile::tempdir().unwrap();
                run(Shape::OriginPerSession, registry.path()).await;
            }
            $(#[tokio::test]
            async fn $ports() {
                let registry = tempfile::tempdir().unwrap();
                run(Shape::OriginPerPort, registry.path()).await;
            })?
        }
    };
}

/// A running session, as a Provider would have created it.
async fn provider_session(registry: &Path, router: Router) -> ActiveUiSession<()> {
    provider_session_with(registry, router, UiSecurityPolicy::isolated()).await
}

#[allow(clippy::expect_used)]
async fn provider_session_with(
    registry: &Path,
    router: Router,
    policy: UiSecurityPolicy,
) -> ActiveUiSession<()> {
    UiSession::<()>::new("inspector", "table_inspect")
        .expect("session")
        .with_registry_directory(registry)
        .with_subject("public.orders")
        .with_security_policy(policy)
        .serve(router, UiUrlDelivery::new(UiExpiry::Never))
        .await
        .expect("serve the provider session")
}

/// A bound listener, and everything a test needs to put a request on its wire.
struct Shell {
    /// Where every request actually connects. Always loopback: nothing in these
    /// tests resolves a name, because `*.localhost` is a rule browsers apply
    /// and not one this process has.
    wire: String,
    /// The authority the page answers to, which is what a request claims in its
    /// `Host` header.
    host: String,
    /// The page's own path, credential and trailing slash included.
    page_path: String,
    shape: Shape,
    handle: tokio::task::JoinHandle<()>,
    /// The host on this listener's control connection, connected the first
    /// time something needs it: a connected host is what makes the listener
    /// follow the registry, and tests about what happens without one must not
    /// have it.
    control: tokio::sync::OnceCell<UiControlClient>,
}

/// One session as the browser reaches it: an address to connect to, a name to
/// claim, and the path that session is rooted at.
struct Framed {
    wire: String,
    host: String,
    path: String,
}

#[allow(clippy::expect_used)]
async fn serving(registry: &Path, shape: Shape) -> Shell {
    serving_with(registry, shape, UiAttentionPolicy::never()).await
}

#[allow(clippy::expect_used)]
async fn serving_with(registry: &Path, shape: Shape, attention_policy: UiAttentionPolicy) -> Shell {
    let mut server = SessionServer::new("127.0.0.1:0".parse().expect("address"))
        .with_resolver(
            agent_first_ui::SessionResolver::default()
                .with_external(std::sync::Arc::new(agent_first_ui::transport::TcpDialer)),
        )
        .with_sessions_directory(registry)
        .with_attention_policy(attention_policy);
    if shape == Shape::OriginPerSession {
        server = server.with_session_origin_host("localhost");
    }
    if shape == Shape::OriginPerPort {
        server = server.with_session_origin_ports();
    }
    let served = server.bind().await.expect("bind");
    let wire = served.local_addr().to_string();
    let access_url = served.access_url().to_owned();
    let handle = tokio::spawn(async move {
        let _ignored = served.run(std::future::pending::<()>()).await;
    });
    let (host, page_path) = access_url
        .strip_prefix("http://")
        .and_then(|rest| rest.split_once('/'))
        .expect("an access URL with an authority and a path");
    Shell {
        wire,
        host: host.to_owned(),
        page_path: format!("/{page_path}"),
        shape,
        handle,
        control: tokio::sync::OnceCell::new(),
    }
}

impl Shell {
    /// What the person proves to reach the page, as it appears in their URL.
    fn credential(&self) -> String {
        self.page_path.trim_matches('/').to_owned()
    }

    /// The same listener, reached by somebody who has no credential for it.
    ///
    /// Same wire and same claimed name as the page, so the only thing that
    /// differs is the one thing being tested.
    async fn wrong_credential(&self) -> Reply {
        request(
            &self.wire,
            &self.host,
            "/0000000000000000000000000000000000000000000000000000000000000000/",
            &[],
            None,
        )
        .await
    }

    /// One request to the page itself.
    async fn page(&self, suffix: &str, headers: &[(&str, &str)], body: Option<&str>) -> Reply {
        request(
            &self.wire,
            &self.host,
            &format!("{}{suffix}", self.page_path),
            headers,
            body,
        )
        .await
    }

    /// The host on this listener's control connection.
    async fn control(&self) -> &UiControlClient {
        self.control
            .get_or_init(|| async {
                control::connect(&format!("http://{}{}", self.host, self.page_path), "host").await
            })
            .await
    }

    fn isolation(&self) -> UiSessionIsolation {
        match self.shape {
            Shape::OneOrigin => UiSessionIsolation::Opaque,
            Shape::OriginPerSession => UiSessionIsolation::Host,
            Shape::OriginPerPort => UiSessionIsolation::Port,
        }
    }

    /// What the server shows now, after it looked at the registry again.
    async fn fresh(&self) -> (Vec<UiControlSession>, Option<UiControlServer>) {
        let (sessions, view) = control::fresh(self.control().await).await;
        let view = view.expect("the server's own state arrives with the sync");
        assert_eq!(
            view.isolation,
            self.isolation(),
            "the host is told which boundary it is building frames against"
        );
        (sessions, Some(view))
    }

    /// Where a mount is reached, built the way a host builds it.
    #[allow(clippy::expect_used)]
    fn mount_address(&self, mount: &UiControlMount) -> String {
        let base = url::Url::parse(&format!("http://{}{}", self.host, self.page_path))
            .expect("the page address");
        session_mount_url(
            &base,
            self.isolation(),
            &mount.mount_secret,
            mount.mount_port,
        )
        .expect("a mount address inside the declared boundary")
        .to_string()
    }

    /// One session as the old page described it: its state, its countdown and
    /// the address it is framed at. The address is absent once it lapsed.
    #[allow(clippy::expect_used)]
    fn described(&self, session: &UiControlSession) -> serde_json::Value {
        let mut card = serde_json::json!({
            "session_id": session.session_id,
            "provider_slug": session.provider_slug,
            "ui_kind_slug": session.ui_kind_slug,
            "subject": session.subject,
            "context": session.context,
            "waits_for_decision": session.waits_for_decision,
            "state": match session.state {
                UiControlState::Live => "live",
                UiControlState::Expiring { .. } => "expiring",
                UiControlState::Dead => "dead",
            },
        });
        if let UiControlState::Expiring {
            expires_at_epoch_ms: at,
        } = session.state
        {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("the clock")
                .as_millis();
            card["expires_in_ms"] = serde_json::json!(u128::from(at).saturating_sub(now) as u64);
        }
        if let Some(mount) = &session.mount {
            card["proxy_url_secret"] = serde_json::json!(self.mount_address(mount));
        }
        card
    }

    /// The session the host is shown.
    async fn listed(&self, session_id: &str) -> Option<serde_json::Value> {
        let (sessions, _) = self.fresh().await;
        sessions
            .iter()
            .find(|session| session.session_id == session_id)
            .map(|session| self.described(session))
    }

    /// The same card, insisted upon: a session the host is shown.
    #[allow(clippy::expect_used)]
    async fn card(&self, session_id: &str) -> serde_json::Value {
        self.listed(session_id)
            .await
            .expect("the session is listed")
    }

    /// The host saying somebody is in front of it, and what they can see.
    #[allow(clippy::expect_used)]
    async fn attend(&self, session_ids: &[&str]) {
        let ids: Vec<String> = session_ids.iter().map(|id| (*id).to_owned()).collect();
        self.control()
            .await
            .attend(&ids)
            .await
            .expect("attendance is sent");
    }

    /// Put one lapsed session back, as a person pressing its button would.
    #[allow(clippy::expect_used)]
    async fn reopen(&self, session_id: &str) -> UiControlMount {
        self.control()
            .await
            .reopen(session_id)
            .await
            .expect("the lapsed session is reopened")
    }

    /// Where one live session is framed, as the page was told it.
    #[allow(clippy::expect_used)]
    async fn framed(&self, session: &ActiveUiSession<()>) -> Framed {
        self.framed_id(session.metadata().session_id.as_str()).await
    }

    /// The same, for a session this process announced rather than served. That
    /// the two share one lookup is the point: the page cannot tell them apart.
    #[allow(clippy::expect_used)]
    async fn framed_id(&self, session_id: &str) -> Framed {
        let card = self
            .listed(session_id)
            .await
            .expect("the session is listed");
        self.frame_of(card["proxy_url_secret"].as_str().expect("a framed address"))
    }

    /// Take apart the one address a mount is given.
    ///
    /// A path on the page's own origin in one shape, an authority of its own in
    /// the other two, which is the whole of the difference a host sees.
    #[allow(clippy::expect_used)]
    fn frame_of(&self, framed_at: &str) -> Framed {
        let url = url::Url::parse(framed_at).expect("a mount address");
        let authority = match url.port() {
            Some(port) => format!("{}:{port}", url.host_str().expect("a mount host")),
            None => url.host_str().expect("a mount host").to_owned(),
        };
        match self.shape {
            Shape::OriginPerPort => Framed {
                wire: authority.clone(),
                host: authority,
                path: url.path().to_owned(),
            },
            Shape::OriginPerSession => {
                assert!(
                    authority.starts_with("s-") && authority.ends_with(&self.host),
                    "a session is one label under the page's own authority: {framed_at}"
                );
                Framed {
                    wire: self.wire.clone(),
                    host: authority,
                    path: url.path().to_owned(),
                }
            }
            Shape::OneOrigin => {
                assert_eq!(
                    authority, self.host,
                    "a session without an origin of its own is a path on the page's: {framed_at}"
                );
                Framed {
                    wire: self.wire.clone(),
                    host: self.host.clone(),
                    path: url.path().to_owned(),
                }
            }
        }
    }
}

impl Framed {
    async fn request(&self, suffix: &str, headers: &[(&str, &str)], body: Option<&str>) -> Reply {
        request(
            &self.wire,
            &self.host,
            &format!("{}{suffix}", self.path),
            headers,
            body,
        )
        .await
    }
}

struct Reply {
    status: u16,
    headers: HashMap<String, String>,
    body: String,
}

impl Reply {
    fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", String::as_str)
    }
}

/// One request, read to the end of the connection.
///
/// Hand-written so the test can put headers on the wire that no client library
/// would let it send — a cookie that is not for this origin, an `Authorization`
/// nobody asked for — which is exactly what has to be proven not to cross. It
/// also separates where the request goes from what name it claims, because a
/// session with an origin of its own is reached by claiming that name and
/// nothing here resolves one.
#[allow(clippy::expect_used)]
async fn request(
    wire: &str,
    host: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> Reply {
    let mut stream = TcpStream::connect(wire).await.expect("connect");
    let method = if body.is_some() { "POST" } else { "GET" };
    let mut request = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\n");
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = body {
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    request.push_str("Connection: close\r\n\r\n");
    if let Some(body) = body {
        request.push_str(body);
    }
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read response");
    parse(&String::from_utf8_lossy(&raw))
}

fn parse(raw: &str) -> Reply {
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((raw, ""));
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            // A repeated header is one list, as HTTP reads it: AFUI sends its
            // sandbox as a policy of its own beside the Provider's.
            headers
                .entry(name.trim().to_ascii_lowercase())
                .and_modify(|joined: &mut String| {
                    joined.push_str(", ");
                    joined.push_str(value.trim());
                })
                .or_insert_with(|| value.trim().to_owned());
        }
    }
    Reply {
        status,
        headers,
        body: body.to_owned(),
    }
}

// ── The proxy streams ───────────────────────────────────────────────

in_both_shapes! {
    async fn the_proxy_hands_on_each_frame_instead_of_waiting_for_the_last_one(shape: Shape, registry: &Path) {
        let (sender, receiver) = tokio::sync::mpsc::channel::<Result<Vec<u8>, std::io::Error>>(4);
        let receiver = Arc::new(Mutex::new(Some(receiver)));
        let session = provider_session(registry, Router::new().route(
            "/stream",
            get(move || {
                let receiver = Arc::clone(&receiver);
                async move {
                    let receiver = receiver.lock().ok().and_then(|mut slot| slot.take());
                    match receiver {
                        Some(receiver) => (
                            [(header::CONTENT_TYPE, "text/event-stream")],
                            Body::from_stream(ReceiverStream::new(receiver)),
                        )
                            .into_response(),
                        None => StatusCode::CONFLICT.into_response(),
                    }
                }
            }),
        ))
        .await;
        let shell = serving(registry, shape).await;
        let framed = shell.framed(&session).await;

        let mut stream = TcpStream::connect(&framed.wire).await.expect("connect");
        stream
            .write_all(
                format!(
                    "GET {}stream HTTP/1.1\r\nHost: {}\r\nAccept: text/event-stream\r\n\r\n",
                    framed.path, framed.host
                )
                .as_bytes(),
            )
            .await
            .expect("write");
        let mut reader = BufReader::new(&mut stream);

        // The upstream response is open and will stay open: nothing has been sent
        // and the sender is still alive. A proxy that collects a body before
        // passing it on cannot answer at all from here.
        sender
            .send(Ok(b"data: first\n\n".to_vec()))
            .await
            .expect("send the first frame");
        let head = read_for(&mut reader, "data: first", Duration::from_secs(3)).await;
        assert!(
            head.contains("200"),
            "the stream must start before it ends: {head}"
        );

        sender
            .send(Ok(b"data: second\n\n".to_vec()))
            .await
            .expect("send the second frame");
        let more = read_for(&mut reader, "data: second", Duration::from_secs(3)).await;
        assert!(
            more.contains("data: second"),
            "a later frame must arrive on the same open stream: {more}"
        );

        drop(sender);
        drop(session);
        shell.handle.abort();
    }
}

/// Read until `wanted` shows up, or give up. A buffering proxy fails here by
/// timing out, which is the whole point of the deadline.
async fn read_for<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    wanted: &str,
    within: Duration,
) -> String {
    let mut seen = String::new();
    let deadline = tokio::time::Instant::now() + within;
    while !seen.contains(wanted) {
        let mut line = String::new();
        let read = tokio::time::timeout_at(deadline, reader.read_line(&mut line)).await;
        match read {
            Ok(Ok(0)) | Err(_) => break,
            Ok(Ok(_)) => seen.push_str(&line),
            Ok(Err(_)) => break,
        }
    }
    seen
}

type EventSender = tokio::sync::mpsc::Sender<Result<Vec<u8>, std::io::Error>>;

fn event_stream_router() -> (Router, EventSender) {
    let (sender, receiver) = tokio::sync::mpsc::channel(4);
    let receiver = Arc::new(Mutex::new(Some(receiver)));
    let router = Router::new().route(
        "/stream",
        get(move || {
            let receiver = Arc::clone(&receiver);
            async move {
                match receiver.lock().ok().and_then(|mut slot| slot.take()) {
                    Some(receiver) => (
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        Body::from_stream(ReceiverStream::new(receiver)),
                    )
                        .into_response(),
                    None => StatusCode::CONFLICT.into_response(),
                }
            }
        }),
    );
    (router, sender)
}

#[allow(clippy::expect_used)]
async fn established_event_stream(framed: &Framed, sender: &EventSender) -> BufReader<TcpStream> {
    let mut stream = TcpStream::connect(&framed.wire).await.expect("connect");
    stream
        .write_all(
            format!(
                "GET {}stream HTTP/1.1\r\nHost: {}\r\nAccept: text/event-stream\r\nConnection: close\r\n\r\n",
                framed.path, framed.host
            )
            .as_bytes(),
        )
        .await
        .expect("write");
    let mut reader = BufReader::new(stream);
    sender
        .send(Ok(b"data: established\n\n".to_vec()))
        .await
        .expect("send the first event");
    let established = read_for(&mut reader, "data: established", Duration::from_secs(3)).await;
    assert!(established.contains("200"), "{established}");
    assert!(established.contains("data: established"), "{established}");
    reader
}

// ── Nothing of this listener's reaches a Provider ───────────────────

#[derive(Clone, Default)]
struct Seen(Arc<Mutex<Vec<String>>>);

in_both_shapes! {
    /// A browser resolves `.` and `..` before it asks, so only a hand-written
    /// request carries one, and the Provider must never see it: joined onto
    /// an announced base, it would climb out of that base with the session's
    /// query attached.
    async fn a_dot_segment_is_refused_before_it_reaches_the_provider(shape: Shape, registry: &Path) {
        let seen = Seen::default();
        let session = provider_session(
            registry,
            Router::new()
                .fallback(|State(seen): State<Seen>, request: Request| async move {
                    if let Ok(mut recorded) = seen.0.lock() {
                        recorded.push(request.uri().to_string());
                    }
                    "reached"
                })
                .with_state(seen.clone()),
        )
        .await;
        let shell = serving(registry, shape).await;
        let framed = shell.framed(&session).await;
        for suffix in ["../x", "%2e%2E/x", "a/..", "a/./b", "a\\..\\b"] {
            let reply = framed.request(suffix, &[], None).await;
            assert_eq!(reply.status, 404, "{suffix}: {}", reply.body);
        }
        assert_eq!(framed.request("a/b", &[], None).await.status, 200);
        let recorded = seen.0.lock().map_or_default(|recorded| recorded.clone());
        assert_eq!(recorded.len(), 1, "only the plain path is forwarded: {recorded:?}");
        shell.handle.abort();
    }
}

in_both_shapes! {
    async fn nothing_the_person_authenticated_with_is_forwarded_to_a_provider(shape: Shape, registry: &Path) {
        let seen = Seen::default();
        let session = provider_session(
            registry,
            Router::new()
                .route(
                    "/echo",
                    any(|State(seen): State<Seen>, request: Request| async move {
                        let mut lines = vec![format!("uri {}", request.uri())];
                        for (name, value) in request.headers() {
                            lines.push(format!("{name}: {}", value.to_str().unwrap_or("?")));
                        }
                        if let Ok(mut recorded) = seen.0.lock() {
                            recorded.push(lines.join("\n"));
                        }
                        "echoed"
                    }),
                )
                .with_state(seen.clone()),
        )
        .await;
        let shell = serving(registry, shape).await;
        let credential = shell.credential();
        let framed = shell.framed(&session).await;
        let page_url = format!("http://{}{}", shell.host, shell.page_path);

        let reply = framed
            .request(
                "echo",
                &[
                    ("Cookie", &format!("afui_session={credential}")),
                    ("Authorization", &format!("Bearer {credential}")),
                    ("X-Afui-Session", &credential),
                    ("Origin", "null"),
                    ("Referer", &page_url),
                    ("Content-Type", "application/x-www-form-urlencoded"),
                ],
                Some("decision=accept"),
            )
            .await;
        assert_eq!(reply.status, 200, "{}", reply.body);

        let recorded = seen.0.lock().expect("recorded").join("\n---\n");
        assert!(
            !recorded.contains(&credential),
            "the page's own credential must not reach a Provider:\n{recorded}"
        );
        // Not merely absent by luck: the carriers themselves have no way through.
        for header in [
            "cookie",
            "authorization",
            "x-afui-session",
            "origin",
            "referer",
        ] {
            assert!(
                !recorded
                    .to_ascii_lowercase()
                    .contains(&format!("\n{header}:")),
                "`{header}` must not be forwarded:\n{recorded}"
            );
        }
        // And what the Provider does see is its own session's path, not the
        // proxy's: the two credentials never meet.
        assert!(recorded.contains("/echo"), "{recorded}");

        drop(session);
        shell.handle.abort();
    }
}

in_both_shapes! {
    async fn a_providers_own_credential_is_never_described_to_the_page(shape: Shape, registry: &Path) {
        let session = provider_session(registry, Router::new().route("/", get(|| async { "panel" }))).await;
        let shell = serving(registry, shape).await;
        let session_id = session.metadata().session_id.as_str().to_owned();
        let upstream_credential = session
            .access_url()
            .strip_prefix("http://")
            .and_then(|rest| rest.split('/').nth(1))
            .expect("the session's own credential")
            .to_owned();

        let (sessions, view) = shell.fresh().await;
        assert!(sessions.iter().any(|session| session.session_id == session_id));
        let described = format!("{sessions:?} {view:?}");
        assert!(
            !described.contains(&upstream_credential),
            "a session's own credential must stay in this process: {described}"
        );
        let mounts: Vec<String> = sessions
            .iter()
            .filter_map(|session| session.mount.as_ref())
            .map(|mount| shell.mount_address(mount))
            .collect();
        assert!(
            mounts.iter().all(|mount| !mount.contains(&upstream_credential)),
            "{mounts:?}"
        );

        drop(session);
        shell.handle.abort();
    }
}

// ── An unauthenticated request is refused ───────────────────────────

in_both_shapes! {
    async fn a_request_without_the_credential_is_refused_and_told_nothing(shape: Shape, registry: &Path) {
        let session = provider_session(registry, Router::new().route("/", get(|| async { "panel" }))).await;
        let shell = serving(registry, shape).await;
        let credential = shell.credential();

        for path in [
            "/".to_owned(),
            "/sessions".to_owned(),
            "/shell.js".to_owned(),
            format!("/{}/", "0".repeat(credential.len())),
            format!("/{}/sessions", &credential[..credential.len() - 2]),
            format!("/{credential}x/sessions"),
            "/s/00112233445566778899aabbccddeeff/".to_owned(),
        ] {
            let reply = request(&shell.wire, &shell.host, &path, &[], None).await;
            assert_eq!(
                reply.status, 404,
                "`{path}` must be refused: {}",
                reply.body
            );
            assert_eq!(
                reply.header("content-type"),
                "text/html; charset=utf-8",
                "`{path}` must render in a browser rather than download"
            );
            assert_eq!(reply.header("cache-control"), "no-store", "{path}");
            assert_eq!(reply.header("x-content-type-options"), "nosniff", "{path}");
            assert!(reply.body.contains("<title>Not Found</title>"), "{path}");
            assert!(!reply.body.contains("Open interfaces"), "{path}");
            assert!(!reply.body.contains("proxy_url_secret"), "{path}");
        }

        // The credential grants host controls, not a window-management page.
        let reply = shell.page("", &[], None).await;
        assert_eq!(reply.status, 404);
        assert!(!reply.body.contains("Open interfaces"));
        for asset in ["shell.js", "shell.css", "assets/page.html"] {
            assert_eq!(shell.page(asset, &[], None).await.status, 404);
        }

        // A live session is reachable at its own address and at no other. In
        // the per-session shape that is the whole claim: the path a session
        // would have had on the page's origin answers nothing, so a Provider UI
        // cannot be loaded onto the page's origin at all.
        let framed = shell.framed(&session).await;
        assert_eq!(framed.request("", &[], None).await.status, 200);
        if shape == Shape::OriginPerSession {
            let secret_label = framed
                .host
                .split('.')
                .next()
                .and_then(|label| label.strip_prefix("s-"))
                .expect("a session label")
                .to_owned();
            for (host, path) in [
                // The other shape's address, on the page's own host.
                (shell.host.clone(), format!("/s/{secret_label}/")),
                (shell.host.clone(), "/s/".to_owned()),
                // A name that is not the one the sessions are under, however
                // right the rest of the request is.
                (shell.wire.clone(), shell.page_path.clone()),
                (format!("s-{secret_label}.{}", shell.wire), "/".to_owned()),
                (format!("s-{secret_label}.localhost.example"), "/".to_owned()),
                // The right shape of name, naming no mount.
                (format!("s-{}.{}", "a".repeat(52), shell.host), "/".to_owned()),
                (format!("s-.{}", shell.host), "/".to_owned()),
            ] {
                let reply = request(&shell.wire, &host, &path, &[], None).await;
                assert_eq!(
                    reply.status, 404,
                    "`{host}{path}` must be refused: {}",
                    reply.body
                );
                assert!(!reply.body.contains("panel"), "{host}{path}");
            }
        }

        drop(session);
        shell.handle.abort();
    }
}

/// The page and its frames are one arrangement, and a listener that could not
/// build one refuses to start rather than serving a page whose every frame the
/// browser will blank.
#[tokio::test]
#[allow(clippy::expect_used)]
async fn a_page_advertised_away_from_its_sessions_names_refuses_to_bind() {
    let directory = tempfile::tempdir().expect("registry");
    let address = "127.0.0.1:0".parse().expect("address");
    // The default advertised authority is the bound one, and an address has no
    // names under it.
    assert!(
        SessionServer::new(address)
            .with_resolver(
                agent_first_ui::SessionResolver::default()
                    .with_external(std::sync::Arc::new(agent_first_ui::transport::TcpDialer))
            )
            .with_sessions_directory(directory.path())
            .with_advertised_host("127.0.0.1")
            .with_session_origin_host("localhost")
            .bind()
            .await
            .is_err()
    );
    assert!(
        SessionServer::new(address)
            .with_resolver(
                agent_first_ui::SessionResolver::default()
                    .with_external(std::sync::Arc::new(agent_first_ui::transport::TcpDialer))
            )
            .with_sessions_directory(directory.path())
            .with_session_origin_host("127.0.0.1")
            .bind()
            .await
            .is_err()
    );
    // Naming the same host twice, once with the port the page is reached on, is
    // not a conflict.
    let served = SessionServer::new(address)
        .with_resolver(
            agent_first_ui::SessionResolver::default()
                .with_external(std::sync::Arc::new(agent_first_ui::transport::TcpDialer)),
        )
        .with_sessions_directory(directory.path())
        .with_advertised_host("localhost:9999")
        .with_session_origin_host("localhost")
        .bind()
        .await
        .expect("bind");
    assert!(served.access_url().starts_with("http://localhost:9999/"));
}

// ── A session that ends disappears ──────────────────────────────────

in_both_shapes! {
    async fn a_session_that_ends_leaves_the_page_and_takes_its_path_with_it(shape: Shape, registry: &Path) {
        let session = provider_session(registry, Router::new().route("/", get(|| async { "panel" }))).await;
        let shell = serving(registry, shape).await;
        let session_id = session.metadata().session_id.as_str().to_owned();
        let framed = shell.framed(&session).await;
        assert_eq!(framed.request("", &[], None).await.status, 200);

        // What ending a session means: the Provider's call returned.
        drop(session);

        assert!(
            shell.listed(&session_id).await.is_none(),
            "an ended session must stop being shown"
        );
        let stale = framed.request("", &[], None).await;
        assert_eq!(stale.status, 404, "its address must stop answering too");
        assert_eq!(
            stale.header("content-type"),
            "text/html; charset=utf-8",
            "a stale top-level URL must render rather than download"
        );
        assert!(stale.body.contains("<title>Not Found</title>"));

        shell.handle.abort();
    }
}

// ── What framing costs, and what it does not ────────────────────────

in_both_shapes! {
    async fn a_framed_provider_keeps_its_policy_except_for_who_may_frame_it(shape: Shape, registry: &Path) {
        let session = provider_session_with(
            registry,
            Router::new().route(
                "/",
                get(|| async { ([(header::SET_COOKIE, "provider_state=1")], "panel") }),
            ),
            UiSecurityPolicy::isolated().with_content_security_policy(
                header::HeaderValue::from_static(
                    "default-src 'none'; script-src 'self'; frame-ancestors 'none'",
                ),
            ),
        )
        .await;
        let shell = serving(registry, shape).await;
        let framed = shell.framed(&session).await;

        let reply = framed.request("", &[("Origin", "null")], None).await;
        assert_eq!(reply.status, 200);
        let policy = reply.header("content-security-policy");
        assert!(policy.contains("script-src 'self'"), "{policy}");
        assert!(!policy.contains("frame-ancestors 'none'"), "{policy}");
        // Which origin may frame this session is the one thing the two shapes
        // disagree about, and getting it wrong blanks every frame. `'self'`
        // alone is the other shape's answer: once a session has an origin of
        // its own, the page is somewhere else, so it has to be named.
        match shape {
            Shape::OneOrigin => {
                assert!(policy.contains("frame-ancestors 'self'"), "{policy}");
                // On a path the frame's sandbox is also the response's, so a
                // frame address opened by hand stays off the page's origin.
                assert!(
                    policy.contains(", sandbox allow-scripts allow-forms allow-popups"),
                    "{policy}"
                );
            }
            Shape::OriginPerPort => {
                assert!(policy.contains("frame-ancestors 'self'"));
                assert!(!policy.contains("sandbox"));
            }
            Shape::OriginPerSession => {
                assert!(
                    policy.contains(&format!(
                        "frame-ancestors 'self' http://{host} https://{host}",
                        host = shell.host
                    )),
                    "{policy}"
                );
                assert!(!policy.contains("sandbox"), "{policy}");
            }
        }
        // A cookie the browser held for one session would be attached to the
        // next one's requests by the browser itself in one shape, and is simply
        // not this listener's to hand out in either. It is kept on this side —
        // see `a_cookie_one_session_set_is_never_sent_to_another`.
        assert!(
            !reply.headers.contains_key("set-cookie"),
            "{:?}",
            reply.headers
        );
        // A sandboxed document is cross-origin to the URL it was served from, so
        // without this its own fetches fail.
        assert_eq!(reply.header("access-control-allow-origin"), "null");
        assert!(
            !reply
                .headers
                .contains_key("access-control-allow-credentials"),
            "the proxy path is the whole authorization; there is nothing to send"
        );

        if shape == Shape::OriginPerSession {
            // With an origin of its own the framed UI is same-origin with what
            // it fetches, so it is allowed and needs no header to be. A page
            // that is neither is refused outright.
            let own = format!("http://{}", framed.host);
            let same_origin = framed.request("", &[("Origin", &own)], None).await;
            assert_eq!(same_origin.status, 200);
            assert_eq!(same_origin.header("access-control-allow-origin"), "");
            let foreign = framed
                .request("", &[("Origin", "https://attacker.example")], None)
                .await;
            assert_eq!(foreign.status, 403, "{}", foreign.body);
        }

        drop(session);
        shell.handle.abort();
    }
}

/// A preflight is a cost of the opaque origin: a sandboxed document is
/// cross-origin to the URL it was served from, so its own `fetch` becomes a
/// CORS request. It is answered here rather than upstream, and this test stays
/// in the shape that has the problem.
#[tokio::test]
#[allow(clippy::expect_used)]
async fn a_preflight_is_answered_here_rather_than_asked_of_a_provider() {
    let directory = tempfile::tempdir().unwrap();
    let registry = directory.path();
    let session = provider_session(
        registry,
        Router::new().route("/input", get(|| async { "unused" })),
    )
    .await;
    let shell = serving(registry, Shape::OneOrigin).await;
    let framed = shell.framed(&session).await;

    let mut stream = TcpStream::connect(&framed.wire).await.expect("connect");
    stream
        .write_all(
            format!(
                "OPTIONS {}input HTTP/1.1\r\nHost: {}\r\nOrigin: null\r\n\
                 Access-Control-Request-Method: POST\r\n\
                 Access-Control-Request-Headers: content-type\r\nConnection: close\r\n\r\n",
                framed.path, framed.host
            )
            .as_bytes(),
        )
        .await
        .expect("write");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read");
    let reply = parse(&String::from_utf8_lossy(&raw));
    assert_eq!(reply.status, 204, "{:?}", reply.headers);
    assert_eq!(reply.header("access-control-allow-origin"), "null");
    assert_eq!(reply.header("access-control-allow-methods"), "POST");
    assert_eq!(reply.header("access-control-allow-headers"), "content-type");

    drop(session);
    shell.handle.abort();
}

// ── A session's cookies are its own ─────────────────────────────────

/// A Provider that hands a credential over the way a proxied third-party panel does:
/// once in a query, and in a cookie on every request after it.
///
/// Both sessions in the test below use the same cookie *name*, because a
/// namespace that only worked while two Providers happened to disagree about
/// naming would not be one.
#[allow(clippy::expect_used)]
fn handoff_provider(label: &'static str, seen: Seen) -> Router {
    Router::new()
        .route(
            "/set",
            get(move || async move {
                (
                    [(
                        header::SET_COOKIE,
                        format!("handoff={label}; Path=/; Max-Age=600; HttpOnly; SameSite=Lax"),
                    )],
                    "handed off",
                )
            }),
        )
        .route(
            "/whoami",
            get(|State(seen): State<Seen>, request: Request| async move {
                let cookie = request
                    .headers()
                    .get(header::COOKIE)
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or("<none>")
                    .to_owned();
                if let Ok(mut recorded) = seen.0.lock() {
                    recorded.push(cookie.clone());
                }
                cookie
            }),
        )
        .with_state(seen)
}

/// The last `Cookie` header this Provider was sent.
#[allow(clippy::expect_used)]
fn last_seen(seen: &Seen) -> String {
    seen.0
        .lock()
        .expect("recorded")
        .last()
        .cloned()
        .unwrap_or_default()
}

in_both_shapes! {
    async fn a_cookie_one_session_set_is_never_sent_to_another(shape: Shape, registry: &Path) {
        let alpha_seen = Seen::default();
        let beta_seen = Seen::default();
        let alpha = provider_session(registry, handoff_provider("alpha", alpha_seen.clone())).await;
        let beta = provider_session(registry, handoff_provider("beta", beta_seen.clone())).await;
        let shell = serving(registry, shape).await;
        let alpha_framed = shell.framed(&alpha).await;
        let beta_framed = shell.framed(&beta).await;
        assert_ne!(
            (&alpha_framed.host, &alpha_framed.path),
            (&beta_framed.host, &beta_framed.path)
        );

        // Before anything is set, neither session is sent a cookie.
        alpha_framed.request("whoami", &[], None).await;
        assert_eq!(last_seen(&alpha_seen), "<none>");

        // A hands its credential over. The browser is still given nothing —
        // holding it is not the browser's job in either shape, and in one of
        // them a cookie it held for A would be attached to B's requests by the
        // browser itself.
        let handed = alpha_framed.request("set", &[], None).await;
        assert_eq!(handed.status, 200, "{}", handed.body);
        assert!(
            !handed.headers.contains_key("set-cookie"),
            "a proxied cookie must never reach the browser: {:?}",
            handed.headers
        );

        // A's own next request carries it, which is the whole point.
        alpha_framed.request("whoami", &[], None).await;
        assert_eq!(last_seen(&alpha_seen), "handoff=alpha");

        // B, on the same listener, is sent nothing.
        beta_framed.request("whoami", &[], None).await;
        assert_eq!(
            last_seen(&beta_seen),
            "<none>",
            "one session's cookie must not reach another"
        );

        // Nor when someone puts it on the wire by hand: `Cookie` has no line in
        // the request allowlist, so a browser or a script cannot promote itself
        // into any session's jar.
        beta_framed
            .request("whoami", &[("Cookie", "handoff=alpha")], None)
            .await;
        assert_eq!(last_seen(&beta_seen), "<none>");

        // Nor by claiming to be the other session while asking for this one:
        // the name decides which mount answers, and the jar belongs to the
        // mount rather than to the request.
        request(
            &shell.wire,
            &alpha_framed.host,
            &format!("{}whoami", beta_framed.path),
            &[],
            None,
        )
        .await;
        assert_eq!(last_seen(&beta_seen), "<none>");

        // B sets its own under the same name. Neither ends up with the other's.
        beta_framed.request("set", &[], None).await;
        beta_framed.request("whoami", &[], None).await;
        assert_eq!(last_seen(&beta_seen), "handoff=beta");
        alpha_framed.request("whoami", &[], None).await;
        assert_eq!(last_seen(&alpha_seen), "handoff=alpha");

        drop(alpha);
        drop(beta);
        shell.handle.abort();
    }; on_separate_ports
}

// ── A session AFUI does not serve ───────────────────────────────────

/// A UI served by something that is not AFUI, behind a credential of its own.
///
/// Shaped like a proxied third-party panel: the credential arrives as a query
/// parameter, a request without it is refused, and the address a person is
/// given carries it. Nothing here is minted by or known to AFUI.
#[allow(clippy::expect_used)]
fn foreign_panel(seen: Seen) -> Router {
    Router::new()
        .fallback(any(
            |State(seen): State<Seen>, request: Request| async move {
                let query = request.uri().query().unwrap_or_default().to_owned();
                if let Ok(mut recorded) = seen.0.lock() {
                    recorded.push(format!("{}?{query}", request.uri().path()));
                }
                if query
                    .split('&')
                    .any(|pair| pair == "handoff_secret=deadbeef")
                {
                    (StatusCode::OK, "panel").into_response()
                } else {
                    StatusCode::UNAUTHORIZED.into_response()
                }
            },
        ))
        .with_state(seen)
}

in_both_shapes! {
    async fn a_session_that_is_only_named_is_framed_exactly_like_one_that_is_served(shape: Shape, registry: &Path) {
        use agent_first_ui::UiUpstream;

        let seen = Seen::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind the foreign panel");
        let upstream_addr = listener.local_addr().expect("addr");
        let app = foreign_panel(seen.clone());
        let panel = tokio::spawn(async move {
            let _ignored = axum::serve(listener, app).await;
        });
        let panel_url = format!("http://{upstream_addr}/takeover/panel?handoff_secret=deadbeef");
        let announced = UiUpstream::new("remote", "takeover", &panel_url)
            .expect("upstream")
            .with_subject("captcha wall")
            .with_registry_directory(registry)
            .announce()
            .expect("announce");

        let shell = serving(registry, shape).await;
        let session_id = announced.metadata().session_id.as_str().to_owned();
        let card = shell.listed(&session_id).await.expect("listed");
        // The page is handed exactly the fields a served session gives it, and no
        // way of telling the two apart.
        assert_eq!(card["provider_slug"], "remote");
        assert_eq!(card["ui_kind_slug"], "takeover");
        assert_eq!(card["subject"], "captcha wall");
        assert!(card.get("access_url_secret").is_none());
        assert!(
            !serde_json::to_string(&card)
                .expect("json")
                .contains("deadbeef"),
            "a credential AFUI does not own is still a credential: {card}"
        );

        // Framing it reaches the panel, which means the announced address — query
        // and all — was reproduced upstream. Without that the panel answers 401.
        let framed = shell.framed_id(&session_id).await;
        let reply = framed.request("", &[], None).await;
        assert_eq!(reply.status, 200, "{}", reply.body);
        assert_eq!(last_seen(&seen), "/takeover/panel/?handoff_secret=deadbeef");

        // And on every request after it, not only the first — the panel's own
        // assets and its WebSocket carry the same credential, with the page's own
        // parameters after it.
        let asset = framed.request("app.js?resize=scale", &[], None).await;
        assert_eq!(asset.status, 200, "{}", asset.body);
        assert_eq!(
            last_seen(&seen),
            "/takeover/panel/app.js?handoff_secret=deadbeef&resize=scale"
        );

        // Negative control for the announced query: a mount built from the same
        // address without it is refused by the panel, which is what proves the 200s
        // above came from reproducing the credential rather than from the panel
        // being open.
        let unannounced = UiUpstream::new(
            "remote",
            "takeover",
            format!("http://{upstream_addr}/takeover/panel"),
        )
        .expect("upstream")
        .with_registry_directory(registry)
        .announce()
        .expect("announce");
        let bare = shell
            .framed_id(unannounced.metadata().session_id.as_str())
            .await;
        let refused = bare.request("", &[], None).await;
        assert_eq!(refused.status, 401, "{}", refused.body);

        drop(unannounced);
        drop(announced);
        shell.handle.abort();
        panel.abort();
    }
}

// ── An upgraded connection is relayed ───────────────────────────────

/// A WebSocket echo, as a Provider would serve one.
///
/// Hand-rolled onto a raw upgrade rather than taken from a framework, because
/// it has to be a route on a real session router — but the protocol on top of
/// it is a real implementation at both ends, which is what makes the test
/// evidence rather than a restatement of the proxy's own code.
#[allow(clippy::expect_used)]
fn websocket_echo() -> Router {
    use ws::{Message, WebSocketStream};

    Router::new().route(
        "/socket",
        any(|mut upgrade: Request| async move {
            let Ok((response, upgraded)) = yawc::WebSocket::upgrade(&mut upgrade) else {
                return StatusCode::BAD_REQUEST.into_response();
            };
            tokio::spawn(async move {
                let Ok(socket) = upgraded.await else {
                    return;
                };
                let mut socket = WebSocketStream::new(socket);
                // Spoken without being asked, so the test can tell a frame that
                // travelled server-to-client from one that is merely an echo.
                let _ignored = socket.send(Message::text("hello from the provider")).await;
                while let Some(Ok(message)) = socket.next().await {
                    if message.is_text() && socket.send(message).await.is_err() {
                        return;
                    }
                }
            });
            response.into_response()
        }),
    )
}

#[allow(clippy::expect_used)]
async fn established_websocket(framed: &Framed) -> ws::WebSocketStream {
    use ws::Message;

    let stream = TcpStream::connect(&framed.wire).await.expect("connect");
    let (mut socket, response) =
        ws::client_async(format!("ws://{}{}socket", framed.host, framed.path), stream)
            .await
            .expect("establish the WebSocket through the proxy");
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    let greeting = tokio::time::timeout(Duration::from_secs(3), socket.next())
        .await
        .expect("the established socket receives a greeting")
        .expect("a greeting frame")
        .expect("a readable greeting frame");
    assert_eq!(greeting, Message::text("hello from the provider"));
    socket
}

in_both_shapes! {
    /// §2.5 step 3 needs this: a remote-framebuffer panel is RFB over WebSocket, and
    /// an upgrade the proxy refuses to perform cannot be framed at all.
    async fn frames_cross_the_proxy_in_both_directions_once_the_connection_is_upgraded(
        shape: Shape,
        registry: &Path,
    ) {
        use ws::Message;

        let session = provider_session(registry, websocket_echo()).await;
        let shell = serving(registry, shape).await;
        let framed = shell.framed(&session).await;

        let stream = TcpStream::connect(&framed.wire).await.expect("connect");
        // The client library mints the key, and checks the `Sec-WebSocket-Accept` derived
        // from it. Both have to have crossed intact for this to return at all.
        // The address is the session's own — which in one shape is a name this
        // process never resolves, because the connection above is already open.
        let (mut socket, response) = ws::client_async(
            format!("ws://{}{}socket", framed.host, framed.path),
            stream,
        )
        .await
        .expect("the handshake must complete through the proxy");
        assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);

        // Provider → person, unprompted.
        let greeting = tokio::time::timeout(Duration::from_secs(5), socket.next())
            .await
            .expect("a frame from the provider")
            .expect("a frame")
            .expect("a readable frame");
        assert_eq!(greeting, Message::text("hello from the provider"));

        // Person → Provider → person, twice, on the same connection: one frame that
        // happened to work would not distinguish a relay from a fluke.
        for keystroke in ["a keystroke", "another keystroke"] {
            socket
                .send(Message::text(keystroke))
                .await
                .expect("send a frame");
            let echoed = tokio::time::timeout(Duration::from_secs(5), socket.next())
                .await
                .expect("an echo")
                .expect("a frame")
                .expect("a readable frame");
            assert_eq!(echoed, Message::text(keystroke));
        }

        socket.close().await.expect("close");
        drop(session);
        shell.handle.abort();
    }
}

// ── Walking away ────────────────────────────────────────────────────

/// Short enough to run, long enough that a loaded machine cannot cross one of
/// these windows between two requests on a real socket.
const IDLE: Duration = Duration::from_millis(700);
const GRACE: Duration = Duration::from_millis(700);

fn lapsing() -> UiAttentionPolicy {
    UiAttentionPolicy::default()
        .with_idle_timeout(IDLE)
        .with_grace_period(GRACE)
}

/// Wait out one card's whole window with somebody still at the page.
///
/// This is the shape of a person who took that card off their page and carried
/// on working: the heartbeat keeps arriving and stops naming the session, which
/// is the only way one view can end while the rest of the page does not.
async fn away_from_one_card(shell: &Shell) {
    for _ in 0..5 {
        tokio::time::sleep(IDLE / 2).await;
        shell.attend(&[]).await;
    }
}

#[tokio::test]
#[allow(clippy::unwrap_used)]
async fn viewer_visibility_does_not_renew_a_remote_mount() {
    use agent_first_ui::UiParticipantVisibility::{Hidden, Visible};
    use agent_first_ui::runtime_client::UiRuntimeClient;

    let registry = tempfile::tempdir().unwrap();
    let (provider, runtime) = UiSession::<()>::new("inspector", "review")
        .unwrap()
        .with_registry_directory(registry.path())
        .with_runtime()
        .unwrap();
    let session = provider
        .serve(Router::new(), UiUrlDelivery::new(UiExpiry::Never))
        .await
        .unwrap();
    let shell = serving_with(registry.path(), Shape::OneOrigin, lapsing()).await;
    let framed = shell.framed(&session).await;
    let client = UiRuntimeClient::connect(
        &format!("http://{}{}", framed.host, framed.path),
        "viewer-visibility",
        agent_first_ui::UiParticipantRole::viewer(),
    )
    .unwrap();
    let mut roster = runtime.subscribe_participants();
    client.set_visibility(Visible).unwrap();
    tokio::time::timeout(
        IDLE,
        roster.wait_for(|viewers| {
            viewers
                .get("viewer-visibility")
                .is_some_and(|viewer| viewer.is_actively_visible())
        }),
    )
    .await
    .unwrap()
    .unwrap();

    for index in 0..7 {
        tokio::time::sleep(IDLE / 3).await;
        shell.attend(&[]).await;
        client
            .set_visibility(if index % 2 == 0 { Hidden } else { Visible })
            .unwrap();
    }
    assert_eq!(runtime.last_input_epoch_ms(), None);
    assert_eq!(
        shell.card(session.metadata().session_id.as_str()).await["state"],
        "dead"
    );
    shell.handle.abort();
}

in_both_shapes! {
    async fn an_established_sse_stream_ends_when_its_unattended_mount_expires(shape: Shape, registry: &Path) {
        let (router, sender) = event_stream_router();
        let session = provider_session(registry, router).await;
        let shell = serving_with(registry, shape, lapsing()).await;
        let session_id = session.metadata().session_id.as_str().to_owned();
        let framed = shell.framed(&session).await;
        let mut reader = established_event_stream(&framed, &sender).await;

        // The Provider and its sender remain alive. Only the page is attended:
        // no card/list request may trigger lazy mount reconciliation before
        // the already established stream has ended on its own.
        away_from_one_card(&shell).await;
        let mut remainder = Vec::new();
        tokio::time::timeout(GRACE, reader.read_to_end(&mut remainder))
            .await
            .expect("the old SSE stream must end without another mount request")
            .expect("read the end of the SSE response");

        assert!(!session.access_token().is_revoked());
        assert_eq!(shell.card(&session_id).await["state"], "dead");
        if shape!=Shape::OriginPerPort { assert_eq!(framed.request("stream", &[], None).await.status, 404); }
        drop(sender);
        drop(session);
        shell.handle.abort();
    }; with_dedicated_ports
}

in_both_shapes! {
    async fn an_established_websocket_ends_when_its_unattended_mount_expires(shape: Shape, registry: &Path) {
        use ws::Message;

        let session = provider_session(registry, websocket_echo()).await;
        let shell = serving_with(registry, shape, lapsing()).await;
        let session_id = session.metadata().session_id.as_str().to_owned();
        let framed = shell.framed(&session).await;
        let mut socket = established_websocket(&framed).await;
        socket.send(Message::text("before expiry")).await.expect("send before expiry");
        let echoed = tokio::time::timeout(Duration::from_secs(3), socket.next())
            .await
            .expect("the established socket relays a frame")
            .expect("an echo frame")
            .expect("a readable echo frame");
        assert_eq!(echoed, Message::text("before expiry"));

        // Keep the page alive without naming this mount, and do not poll its
        // card: cancellation must reach the existing upgraded connection.
        away_from_one_card(&shell).await;
        let ended = tokio::time::timeout(GRACE, socket.next())
            .await
            .expect("the old WebSocket must end without another mount request");
        assert!(
            matches!(ended, None | Some(Err(_) | Ok(Message::Close))),
            "an expired mount must end its old WebSocket: {ended:?}"
        );

        assert!(!session.access_token().is_revoked());
        assert_eq!(shell.card(&session_id).await["state"], "dead");
        if shape!=Shape::OriginPerPort { assert_eq!(framed.request("socket", &[], None).await.status, 404); }
        drop(session);
        shell.handle.abort();
    }; with_dedicated_ports
}

in_both_shapes! {
    async fn an_established_sse_stream_survives_warning_and_renewed_attention(shape: Shape, registry: &Path) {
        let (router, sender) = event_stream_router();
        let session = provider_session(registry, router).await;
        let shell = serving_with(registry, shape, lapsing()).await;
        let session_id = session.metadata().session_id.as_str().to_owned();
        let framed = shell.framed(&session).await;
        let mut reader = established_event_stream(&framed, &sender).await;

        tokio::time::sleep(IDLE).await;
        sender.send(Ok(b"data: during warning\n\n".to_vec())).await.expect("warning event");
        let warning = read_for(&mut reader, "data: during warning", GRACE / 2).await;
        assert!(warning.contains("data: during warning"), "{warning}");

        shell.attend(&[&session_id]).await;
        // Cross the stream's initial deadline while resetting that same clock.
        // No replacement URL or connection is opened to make the test pass.
        for _ in 0..3 {
            tokio::time::sleep(IDLE / 2).await;
            shell.attend(&[&session_id]).await;
        }
        sender.send(Ok(b"data: still attended\n\n".to_vec())).await.expect("renewed event");
        let renewed = read_for(&mut reader, "data: still attended", GRACE / 2).await;
        assert!(renewed.contains("data: still attended"), "{renewed}");

        drop(reader);
        drop(sender);
        drop(session);
        shell.handle.abort();
    }
}

in_both_shapes! {
    async fn an_established_websocket_survives_warning_and_renewed_attention(shape: Shape, registry: &Path) {
        use ws::Message;

        let session = provider_session(registry, websocket_echo()).await;
        let shell = serving_with(registry, shape, lapsing()).await;
        let session_id = session.metadata().session_id.as_str().to_owned();
        let framed = shell.framed(&session).await;
        let mut socket = established_websocket(&framed).await;

        tokio::time::sleep(IDLE).await;
        socket.send(Message::text("during warning")).await.expect("warning frame");
        let warning = tokio::time::timeout(GRACE / 2, socket.next())
            .await.expect("warning echo arrives").expect("warning echo").expect("read warning echo");
        assert_eq!(warning, Message::text("during warning"));

        shell.attend(&[&session_id]).await;
        for _ in 0..3 {
            tokio::time::sleep(IDLE / 2).await;
            shell.attend(&[&session_id]).await;
        }
        socket.send(Message::text("still attended")).await.expect("renewed frame");
        let renewed = tokio::time::timeout(GRACE / 2, socket.next())
            .await.expect("renewed echo arrives").expect("renewed echo").expect("read renewed echo");
        assert_eq!(renewed, Message::text("still attended"));

        socket.close().await.expect("close");
        drop(session);
        shell.handle.abort();
    }
}

in_both_shapes! {
    async fn removing_an_announced_mount_ends_its_existing_streams_while_the_upstream_lives(shape: Shape, registry: &Path) {
        use agent_first_ui::UiUpstream;
        use ws::Message;

        let (router, sender) = event_stream_router();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind upstream");
        let upstream_addr = listener.local_addr().expect("upstream address");
        let panel = tokio::spawn(async move {
            let _ignored = axum::serve(listener, router.merge(websocket_echo())).await;
        });
        let announced = UiUpstream::new("reviewer", "panel", format!("http://{upstream_addr}/"))
            .expect("upstream")
            .with_registry_directory(registry)
            .announce()
            .expect("announce");
        let session_id = announced.metadata().session_id.as_str().to_owned();
        let shell = serving(registry, shape).await;
        let framed = shell.framed_id(&session_id).await;
        let mut events = established_event_stream(&framed, &sender).await;
        let mut socket = established_websocket(&framed).await;

        // Withdrawal, rather than upstream shutdown or an attention deadline,
        // removes the mount. Both streams must see its sticky revocation.
        drop(announced);
        assert!(shell.listed(&session_id).await.is_none());
        let mut remainder = Vec::new();
        tokio::time::timeout(Duration::from_secs(3), events.read_to_end(&mut remainder))
            .await.expect("withdrawn SSE ends").expect("read withdrawn SSE end");
        let ended = tokio::time::timeout(Duration::from_secs(3), socket.next())
            .await.expect("withdrawn WebSocket ends");
        assert!(matches!(ended, None | Some(Err(_) | Ok(Message::Close))), "{ended:?}");
        assert!(!panel.is_finished(), "the independent upstream is still serving");
        assert_eq!(framed.request("stream", &[], None).await.status, 404);

        drop(sender);
        panel.abort();
        shell.handle.abort();
    }
}

in_both_shapes! {
    async fn a_slow_answer_is_waited_for_and_an_abandoned_one_releases_the_provider(shape: Shape, registry: &Path) {
        use agent_first_ui::UiUpstream;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind upstream");
        let upstream_addr = listener.local_addr().expect("upstream address");
        let (closed, mut closed_connections) = tokio::sync::mpsc::channel(1);
        let upstream = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let closed = closed.clone();
                tokio::spawn(async move {
                    let mut reader = BufReader::new(stream);
                    let mut request_line = String::new();
                    loop {
                        let mut line = String::new();
                        match reader.read_line(&mut line).await {
                            Ok(0) | Err(_) => return,
                            Ok(_) if line == "\r\n" => break,
                            Ok(_) if request_line.is_empty() => request_line = line,
                            Ok(_) => {}
                        }
                    }
                    if request_line.contains(" /slow ") {
                        // Longer than the proxy's connect budget, so a clock on
                        // the whole exchange would have answered 502 by now.
                        tokio::time::sleep(Duration::from_secs(6)).await;
                        let _ignored = reader
                            .get_mut()
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nlate")
                            .await;
                        return;
                    }
                    // This one is never answered. Once the viewer gives up,
                    // the proxy must let go of the connection.
                    let mut byte = [0];
                    let ended = !matches!(reader.read(&mut byte).await, Ok(1..));
                    let _ignored = closed.send(ended).await;
                });
            }
        });
        let announced = UiUpstream::new("reviewer", "panel", format!("http://{upstream_addr}/"))
            .expect("upstream")
            .with_registry_directory(registry)
            .announce()
            .expect("announce");
        let shell = serving(registry, shape).await;
        let framed = shell.framed_id(announced.metadata().session_id.as_str()).await;

        let reply = tokio::time::timeout(Duration::from_secs(15), framed.request("slow", &[], None))
            .await.expect("the slow answer arrives");
        assert_eq!(reply.status, 200, "{}", reply.body);
        assert_eq!(reply.body, "late");

        let mut stream = TcpStream::connect(&framed.wire).await.expect("connect");
        stream
            .write_all(format!("GET {}never HTTP/1.1\r\nHost: {}\r\n\r\n", framed.path, framed.host).as_bytes())
            .await
            .expect("write");
        tokio::time::sleep(Duration::from_millis(500)).await;
        drop(stream);
        assert!(tokio::time::timeout(Duration::from_secs(5), closed_connections.recv())
            .await.expect("an abandoned request closes its Provider connection").expect("closed connection"));

        drop(announced);
        upstream.abort();
        shell.handle.abort();
    }
}

in_both_shapes! {
    async fn refusing_an_expired_url_before_the_first_poll_does_not_remount_it(shape: Shape, registry: &Path) {
        let session = provider_session(registry, Router::new().route("/", get(|| async { "panel" }))).await;
        let shell = serving_with(registry, shape, lapsing()).await;
        let session_id = session.metadata().session_id.as_str().to_owned();
        let framed = shell.framed(&session).await;

        away_from_one_card(&shell).await;
        assert_eq!(framed.request("", &[], None).await.status, 404);
        // This is the first list/reconcile since expiry. A revoked token for
        // the same upstream is dead, never a missing mount to mint again.
        let card = shell.card(&session_id).await;
        assert_eq!(card["state"], "dead");
        assert!(card["proxy_url_secret"].is_null());
        assert!(!session.access_token().is_revoked());

        drop(session);
        shell.handle.abort();
    }
}

in_both_shapes! {
    async fn a_late_named_heartbeat_before_the_first_poll_does_not_remount_a_lapsed_view(shape: Shape, registry: &Path) {
        let session = provider_session(registry, Router::new().route("/", get(|| async { "panel" }))).await;
        let shell = serving_with(registry, shape, lapsing()).await;
        let session_id = session.metadata().session_id.as_str().to_owned();
        let framed = shell.framed(&session).await;

        away_from_one_card(&shell).await;
        shell.attend(&[&session_id]).await;
        assert_eq!(framed.request("", &[], None).await.status, 404);
        let card = shell.card(&session_id).await;
        assert_eq!(card["state"], "dead");
        assert!(card["proxy_url_secret"].is_null());
        assert!(!session.access_token().is_revoked());

        drop(session);
        shell.handle.abort();
    }
}

in_both_shapes! {
    /// The whole arc, through the wire the browser uses: warned while still
    /// working, kept open by a person, then left alone until it is not.
    async fn a_view_warns_then_ends_and_the_address_it_was_reached_at_stops_working(shape: Shape, registry: &Path) {
        let session = provider_session(registry, Router::new().route("/", get(|| async { "panel" }))).await;
        let shell = serving_with(registry, shape, lapsing()).await;
        let session_id = session.metadata().session_id.as_str().to_owned();
        let framed = shell.framed(&session).await;
        assert_eq!(framed.request("", &[], None).await.status, 200);
        assert_eq!(shell.card(&session_id).await["state"], "live");

        // Warned — and completely usable, which is the difference between a
        // warning and the outage arriving five minutes early.
        tokio::time::sleep(IDLE).await;
        shell.attend(&[]).await;
        let warned = shell.card(&session_id).await;
        assert_eq!(warned["state"], "expiring");
        assert!(warned["expires_in_ms"].as_u64().expect("a countdown") > 0);
        assert_eq!(framed.request("", &[], None).await.status, 200);

        // A person presses the button. The address does not move, so the frame
        // is not rebuilt and whatever it was holding survives.
        tokio::time::sleep(IDLE).await;
        shell.attend(&[]).await;
        assert_eq!(shell.card(&session_id).await["state"], "expiring");
        shell.attend(&[&session_id]).await;
        let kept = shell.card(&session_id).await;
        assert_eq!(kept["state"], "live");
        assert_eq!(kept["proxy_url_secret"], warned["proxy_url_secret"]);

        // Then nobody comes back to this one.
        away_from_one_card(&shell).await;
        let lapsed = shell.card(&session_id).await;
        assert_eq!(lapsed["state"], "dead");
        assert!(
            lapsed["proxy_url_secret"].is_null(),
            "a lapsed card has no address, so the page has nothing to frame: {lapsed}"
        );
        assert_eq!(
            framed.request("", &[], None).await.status,
            404,
            "the address a frame was reached at is what a leaked URL would be, \
             and it has to stop working"
        );
        // The session itself is untouched: this expiry is a remote view ending,
        // never a Provider being shut down from a phone.
        assert!(!session.access_token().is_revoked());

        drop(session);
        shell.handle.abort();
    }
}

in_both_shapes! {
    /// Coming back is a person acting on one card, and it never resurrects the
    /// credential that lapsed.
    async fn a_lapsed_view_is_reopened_at_an_address_it_never_had_before(shape: Shape, registry: &Path) {
        let session = provider_session(registry, Router::new().route("/", get(|| async { "panel" }))).await;
        let shell = serving_with(registry, shape, lapsing()).await;
        let session_id = session.metadata().session_id.as_str().to_owned();
        let was = shell.framed(&session).await;
        away_from_one_card(&shell).await;
        assert_eq!(shell.card(&session_id).await["state"], "dead");

        // The heartbeat names it, as the page names everything it is showing.
        // That must not undo the lapse, or nothing would ever stay lapsed.
        shell.attend(&[&session_id]).await;
        assert_eq!(shell.card(&session_id).await["state"], "dead");

        let reopened = shell.reopen(&session_id).await;
        let back = shell.card(&session_id).await;
        assert_eq!(back["proxy_url_secret"], shell.mount_address(&reopened));
        assert_eq!(back["state"], "live");
        let now = shell.frame_of(back["proxy_url_secret"].as_str().expect("an address"));
        assert_eq!(now.request("", &[], None).await.status, 200);
        assert_eq!(
            was.request("", &[], None).await.status,
            404,
            "reopening mints a credential rather than resurrecting the revoked one"
        );

        drop(session);
        shell.handle.abort();
    }
}

in_both_shapes! {
    /// The original remote entry reaches questions created after walking away.
    async fn unattended_page_keeps_its_entry_and_reopens_new_questions(shape: Shape, registry: &Path) {
        let (router, sender) = event_stream_router();
        let old = provider_session(registry, router).await;
        let shell = serving_with(registry, shape, UiAttentionPolicy::default()
            .with_idle_timeout(Duration::from_secs(1))
            .with_grace_period(Duration::ZERO)).await;
        let old_id = old.metadata().session_id.as_str().to_owned();
        let framed = shell.framed(&old).await;
        let mut events = established_event_stream(&framed, &sender).await;
        tokio::time::sleep(Duration::from_millis(1200)).await;
        let mut rest = Vec::new();
        let _closed = tokio::time::timeout(Duration::from_secs(2), events.read_to_end(&mut rest))
            .await.expect("unattended streams must disconnect");
        assert_eq!(framed.request("stream", &[], None).await.status, 404);
        assert!(shell.card(&old_id).await["proxy_url_secret"].is_null());

        let session = UiSession::<u8>::new("reviewer", "question").unwrap().with_registry_directory(registry);
        let completion = session.completion();
        let router = Router::new().route("/complete", get(move || {
            let completion = completion.clone();
            async move { completion.complete(7).await; "answered" }
        }));
        let active = session.serve(router, UiUrlDelivery::new(UiExpiry::Never)).await.unwrap();
        let id = active.metadata().session_id.as_str().to_owned();
        assert_eq!(shell.page("", &[], None).await.status, 404);
        for _ in 0..2 {
            let card = shell.card(&id).await;
            assert_eq!(card["state"], "dead");
            assert!(card["proxy_url_secret"].is_null());
        }
        let (_, view) = shell.fresh().await;
        assert_eq!(view.expect("the server's state").state, UiControlServerState::Unattended);
        shell.attend(&[&old_id, &id]).await;
        assert!(shell.card(&id).await["proxy_url_secret"].is_null());
        assert!(shell.card(&old_id).await["proxy_url_secret"].is_null());
        // New arrivals after attendance resumes are automatically mounted again.
        let arriving = provider_session(registry, Router::new()).await;
        assert!(shell.card(arriving.metadata().session_id.as_str()).await["proxy_url_secret"].is_string());
        shell.reopen(&id).await;
        let card = shell.card(&id).await;
        let reopened = shell.frame_of(card["proxy_url_secret"].as_str().unwrap());
        assert_eq!(reopened.request("complete", &[], None).await.status, 200);
        assert_eq!(active.wait().await.unwrap(), Outcome::Completed(7));
        assert_eq!(framed.request("stream", &[], None).await.status, 404);
        shell.handle.abort();
    }
}

in_both_shapes! {
    /// What a lapse must not turn into: a way to learn this port hosts AFUI.
    ///
    /// The explanation above is owed to whoever held the page. It is owed to
    /// nobody else, and a listener that answered a passing scan with "an AFUI
    /// page expired here" would be answering the question the 404 exists to
    /// refuse — before and after the lapse alike.
    async fn a_lapsed_listener_still_says_nothing_to_a_credential_it_does_not_know(shape: Shape, registry: &Path) {
        let session = provider_session(registry, Router::new().route("/", get(|| async { "panel" }))).await;
        let shell = serving_with(registry, shape, lapsing()).await;

        let before = shell.wrong_credential().await;
        assert_eq!(before.status, 404, "{}", before.body);

        tokio::time::sleep(IDLE + GRACE).await;
        let after = shell.wrong_credential().await;
        assert_eq!(after.status, 404, "{}", after.body);
        assert_eq!(
            after.body, before.body,
            "a lapse must not make a stranger's 404 read differently"
        );
        assert!(
            !after.body.contains("expired"),
            "a credential this listener never issued must not be told anything: {}",
            after.body
        );

        drop(session);
        shell.handle.abort();
    }
}

in_both_shapes! {
    /// Traffic through a frame is the only evidence there is that somebody is
    /// using a Provider UI, since what happens inside one is on an origin this
    /// listener cannot read.
    async fn a_frame_being_used_keeps_itself_and_the_page_alive(shape: Shape, registry: &Path) {
        let session = provider_session(registry, Router::new().route("/", get(|| async { "panel" }))).await;
        let shell = serving_with(registry, shape, lapsing()).await;
        let session_id = session.metadata().session_id.as_str().to_owned();
        let framed = shell.framed(&session).await;

        // Well past the idle window in total, with nothing but frame traffic and
        // the page's own polling — which is not attention and must not count.
        for _ in 0..4 {
            tokio::time::sleep(IDLE / 2).await;
            assert_eq!(framed.request("", &[], None).await.status, 200);
            assert_eq!(shell.card(&session_id).await["state"], "live");
        }

        drop(session);
        shell.handle.abort();
    }
}

// ── The window delivery is untouched ────────────────────────────────

#[cfg(unix)]
#[tokio::test]
#[allow(clippy::expect_used)]
async fn a_window_still_opens_when_nothing_is_being_served() {
    use std::os::unix::fs::PermissionsExt;

    // §2.6: the delivery a Provider uses when nobody is remote must not depend
    // on this file existing. Nothing is serving in this test, on purpose.
    let directory = tempfile::tempdir().expect("stub directory");
    let script = directory.path().join("browser.sh");
    let log = directory.path().join("argv");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > {}\nfor arg in \"$@\"; do case \"$arg\" in --app=file://*) url=\"$(sed -n 's/.*location\\.replace(\"\\(.*\\)\");.*/\\1/p' \"${{arg#--app=file://}}\")\"; printf 'target %s\\n' \"$url\" >> {}; curl -fsS \"$url\" >/dev/null || exit 1 ;; esac; done\n",
            log.to_string_lossy(),
            log.to_string_lossy()
        ),
    )
    .expect("write stub");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");

    let session = UiSession::<()>::new("reviewer", "case_review")
        .expect("session")
        .with_registry_directory(directory.path().join("sessions"));
    let outcome = session
        .window(
            Router::new().route("/", get(|| async { "review" })),
            &UiWindowConfig::default().with_browser_binary(&script),
        )
        .await
        .expect("window delivery");
    assert!(matches!(outcome, Outcome::Closed));
    let launched = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(
        launched.contains("target http://127.0.0.1:"),
        "a window must still be opened onto the session's own loopback URL: {launched:?}"
    );
    assert!(
        !launched.lines().any(|line| line.starts_with("--app=http")),
        "the credentialed URL must not be in the browser's arguments: {launched:?}"
    );
}

in_both_shapes! {
    /// The control address accepts TLS termination on the same authority and
    /// rejects opaque or foreign origins in every delivery shape. A request
    /// that passes the origin check and is not an upgrade is still refused,
    /// but not as forbidden.
    async fn the_control_address_accepts_the_same_authority_over_https(shape: Shape, registry: &Path) {
        let shell = serving(registry, shape).await;
        for scheme in ["http", "https"] {
            let origin = format!("{scheme}://{}", shell.host);
            let headers = [("Origin", origin.as_str())];
            assert_ne!(shell.page("control", &headers, None).await.status, 403);
        }
        for origin in ["null", "https://foreign.example", "http://foreign.example"] {
            let headers = [("Origin", origin)];
            assert_eq!(shell.page("control", &headers, None).await.status, 403);
        }
        shell.handle.abort();
    }
}

in_both_shapes! {
    /// A host can end a session through the control connection, and only one
    /// the server shows.
    async fn a_host_can_end_a_session_through_the_control_connection(shape: Shape, registry: &Path) {
        let active = provider_session(registry, Router::new()).await;
        let id = active.metadata().session_id.as_str().to_owned();
        let shell = serving(registry, shape).await;
        shell.card(&id).await;
        shell.control().await.end(&id).await.expect("the session ends");
        assert_eq!(tokio::time::timeout(Duration::from_secs(3), active.wait()).await.unwrap().unwrap(), Outcome::Closed);
        let missing = shell.control().await.end("missing").await.expect_err("no such session");
        assert_eq!(missing.code(), "ui_control_session_unknown");
        shell.handle.abort();
    }
}

in_both_shapes! {
    /// A Provider that takes the end request and never answers it costs the
    /// host one bounded wait and a timeout, not a control that hangs.
    async fn the_shell_gives_up_on_a_provider_that_never_answers_an_end(shape: Shape, registry: &Path) {
        use agent_first_ui::UiUpstream;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind upstream");
        let upstream_addr = listener.local_addr().expect("upstream address");
        let (asked, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let upstream = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let asked = asked.clone();
                tokio::spawn(async move {
                    let mut reader = BufReader::new(stream);
                    let mut line = String::new();
                    if matches!(reader.read_line(&mut line).await, Ok(1..)) {
                        let _ignored = asked.send(line);
                        // Held open and never answered, until the proxy lets go.
                        let mut rest = Vec::new();
                        let _ignored = reader.read_to_end(&mut rest).await;
                    }
                });
            }
        });
        let announced = UiUpstream::new("reviewer", "panel", format!("http://{upstream_addr}/"))
            .expect("upstream")
            .with_registry_directory(registry)
            .announce()
            .expect("announce");
        let id = announced.metadata().session_id.as_str().to_owned();
        let shell = serving(registry, shape).await;
        shell.card(&id).await;

        let started = std::time::Instant::now();
        let refused = tokio::time::timeout(
            Duration::from_secs(15),
            shell.control().await.end(&id),
        ).await.expect("the end request has a finite budget");
        let elapsed = started.elapsed();
        assert_eq!(refused.expect_err("an end nobody answers").code(), "ui_control_timeout");
        assert!(elapsed >= Duration::from_millis(4500), "gave up before its budget: {elapsed:?}");
        assert!(elapsed < Duration::from_secs(12), "gave up long after its budget: {elapsed:?}");
        // The wait was on the Provider: it was asked, at the reserved route.
        assert_eq!(requests.recv().await.expect("the end request reached the provider"), "POST /__afui/end HTTP/1.1\r\n");

        drop(announced);
        upstream.abort();
        shell.handle.abort();
    }
}

#[tokio::test]
async fn port_origin_builder_refuses_a_hostname_shape_in_either_order() {
    let directory = tempfile::tempdir().unwrap();
    for server in [
        SessionServer::new("127.0.0.1:0".parse().unwrap())
            .with_resolver(
                agent_first_ui::SessionResolver::default()
                    .with_external(std::sync::Arc::new(agent_first_ui::transport::TcpDialer)),
            )
            .with_sessions_directory(directory.path())
            .with_session_origin_ports()
            .with_session_origin_host("localhost"),
        SessionServer::new("127.0.0.1:0".parse().unwrap())
            .with_resolver(
                agent_first_ui::SessionResolver::default()
                    .with_external(std::sync::Arc::new(agent_first_ui::transport::TcpDialer)),
            )
            .with_sessions_directory(directory.path())
            .with_session_origin_host("localhost")
            .with_session_origin_ports(),
    ] {
        assert!(matches!(
            server.bind().await,
            Err(agent_first_ui::Error::ConflictingSessionOrigins)
        ));
    }
}

#[tokio::test]
async fn native_ports_keep_headers_routing_attention_and_listener_lifetimes_together() {
    let directory = tempfile::tempdir().unwrap();
    let registry = directory.path();
    let alpha = provider_session(
        registry,
        Router::new().route("/", get(|| async { "alpha" })),
    )
    .await;
    let beta = provider_session(registry, Router::new().route("/", get(|| async { "beta" }))).await;
    let shell = serving_with(
        registry,
        Shape::OriginPerPort,
        UiAttentionPolicy::never()
            .with_idle_timeout(Duration::from_millis(800))
            .with_grace_period(Duration::from_millis(200)),
    )
    .await;
    let a = shell.framed(&alpha).await;
    let b = shell.framed(&beta).await;
    assert_ne!(a.wire, b.wire);
    assert_ne!(a.wire, shell.wire);
    let reply = a.request("", &[], None).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body, "alpha");
    assert!(!reply.header("content-security-policy").contains("sandbox"));
    assert!(
        reply
            .header("content-security-policy")
            .contains("frame-ancestors 'self'")
    );
    assert!(
        !reply
            .header("content-security-policy")
            .contains(&shell.host)
    );
    assert_eq!(reply.header("referrer-policy"), "no-referrer");
    for origin in [
        "null",
        "https://foreign.example",
        &format!("http://{}", b.host),
    ] {
        assert_eq!(a.request("", &[("Origin", origin)], None).await.status, 403);
    }
    assert_eq!(
        a.request("", &[("Origin", &format!("http://{}", a.host))], None)
            .await
            .status,
        200
    );
    assert_eq!(
        request(&a.wire, &b.host, &a.path, &[], None).await.status,
        404
    );
    assert_eq!(
        request(&a.wire, &a.host, &b.path, &[], None).await.status,
        404
    );
    assert_eq!(
        request(&shell.wire, &shell.host, &a.path, &[], None)
            .await
            .status,
        404
    );
    let page = shell.page("", &[], None).await;
    assert!(
        page.header("content-security-policy")
            .contains("frame-src 'none'")
    );
    assert!(!page.body.contains("<iframe"));
    assert_eq!(page.status, 404);
    let was = shell.card(alpha.metadata().session_id.as_str()).await;
    assert_eq!(
        was["proxy_url_secret"],
        shell.card(alpha.metadata().session_id.as_str()).await["proxy_url_secret"]
    );
    tokio::time::sleep(Duration::from_millis(1300)).await;
    let dead = shell.card(alpha.metadata().session_id.as_str()).await;
    assert_eq!(dead["state"], "dead");
    assert!(dead["proxy_url_secret"].is_null());
    assert!(
        TcpStream::connect(&a.wire).await.is_err(),
        "lapse closes the child listener"
    );
    shell.attend(&[]).await;
    shell.reopen(alpha.metadata().session_id.as_str()).await;
    let fresh = shell.framed(&alpha).await;
    assert_ne!(fresh.path, a.path);
    assert_eq!(
        request(&fresh.wire, &fresh.host, &a.path, &[], None)
            .await
            .status,
        404
    );
    assert_eq!(fresh.request("", &[], None).await.status, 200);
    drop(alpha);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        TcpStream::connect(&fresh.wire).await.is_err(),
        "registry withdrawal closes the listener without a client poll"
    );
    shell.handle.abort();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(TcpStream::connect(&b.wire).await.is_err());
}

in_both_shapes! {
    async fn shutdown_and_replacement_interrupt_both_streams(shape:Shape,registry:&Path){
        for shutdown in [false,true] {
            let (router,sender)=event_stream_router();
            let session=provider_session(registry,router.merge(websocket_echo())).await;
            let shell=serving(registry,shape).await;
            let framed=shell.framed(&session).await;
            let mut events=established_event_stream(&framed,&sender).await;
            let mut socket=established_websocket(&framed).await;
            if shutdown {
                shell.handle.abort();
            } else {
                let file=std::fs::read_dir(registry).unwrap().flatten().map(|f|f.path()).find(|p|p.extension().is_some_and(|ext|ext=="json")).unwrap();
                let mut entry:serde_json::Value=serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
                entry["registration_id"]="replacement".into();
                std::fs::write(file,serde_json::to_vec(&entry).unwrap()).unwrap();
            }
            let mut tail=vec![];
            tokio::time::timeout(Duration::from_secs(3),events.read_to_end(&mut tail)).await.unwrap().unwrap();
            assert!(!tail.ends_with(b"0\r\n\r\n"),"revoked chunks must be incomplete");
            let end=tokio::time::timeout(Duration::from_secs(3),socket.next()).await.unwrap();
            assert!(matches!(end,None|Some(Err(_)|Ok(ws::Message::Close))));
            shell.handle.abort();
        }
    }; with_dedicated_ports
}
