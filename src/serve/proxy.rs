//! Reverse-proxy one Provider UI, without learning anything about it.
//!
//! These rules shape this file, and each of them is a rule about what does
//! *not* cross.
//!
//! **Nothing of the listener's goes up.** Request headers are copied by
//! allowlist, not filtered by denylist. A cookie, an `Authorization`, an
//! invented `X-Anything` — none of them has a line here, so no credential the
//! listener holds can reach a Provider even if a page tries to send it one.
//!
//! **Nothing of the Provider's leaks sideways.** A `Set-Cookie` handed to the
//! browser is a cookie the browser decides where to send, and in the shape
//! where every proxied UI shares one origin the answer is "to the next one". So
//! none is handed to the browser, in either shape. The cookies a Provider sets
//! are kept in a jar that belongs to that session's mount and is attached to
//! that mount's requests only — see [`CookieJar`]. Isolation is then a property
//! of this file rather than of a browser honouring an attribute, which is worth
//! keeping even once the browser would honour one.
//!
//! **The body is never collected.** A terminal is Server-Sent Events. A proxy
//! that waits for a response to end before forwarding it would work perfectly
//! on every page and hang on the one that matters, so the response body is
//! handed on frame by frame, and so is the request body a person's keystrokes
//! arrive in.
//!
//! **An upgraded connection stops being HTTP, and is still relayed.** A VNC
//! canvas is RFB over WebSocket. Once both ends have agreed to switch, there
//! are no more requests to filter — so everything above happens during the
//! handshake, and after it the two connections are simply spliced.

use std::borrow::Cow;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use crate::transport::Dialer;
use axum::body::{Body, Bytes, HttpBody};
use axum::extract::Request;
use axum::http::header::{
    ACCEPT, ACCEPT_LANGUAGE, CACHE_CONTROL, CONNECTION, CONTENT_LENGTH, CONTENT_SECURITY_POLICY,
    CONTENT_TYPE, COOKIE, HOST, HeaderName, HeaderValue, IF_MODIFIED_SINCE, IF_NONE_MATCH,
    LOCATION, ORIGIN, RANGE, REFERRER_POLICY, SEC_WEBSOCKET_EXTENSIONS, SEC_WEBSOCKET_KEY,
    SEC_WEBSOCKET_PROTOCOL, SEC_WEBSOCKET_VERSION, SET_COOKIE, UPGRADE, USER_AGENT, VARY,
};
use axum::http::{HeaderMap, Method, Response, StatusCode, Uri};
use axum::response::IntoResponse;
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::TokioIo;
use tokio::sync::watch;

use super::attention::{AttentionClock, UiAttentionPolicy};

/// How long reaching the Provider may take: the connection and the HTTP
/// handshake. What it then does with the request — answer at once, or think
/// for a minute first — is its own business, so the wait for response headers
/// has no clock; it ends when the viewer stops waiting or the session's
/// attention and revocation rules close it.
const UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_COOKIE_NAMES: usize = 256;
/// The longest lifetime a cookie is kept for, whatever `Max-Age` asks: the
/// 400 days RFC 6265bis lets a user agent cap it at. Without a cap, whether a
/// huge `Max-Age` overflows the clock depends on the platform's time type, so
/// one Provider's cookie would be dropped on one OS and kept on another.
const MAX_COOKIE_AGE: Duration = Duration::from_hours(9600);

type Unavailable = Pin<Box<dyn Future<Output = ()> + Send>>;

const ACCESS_CONTROL_ALLOW_HEADERS: HeaderName =
    HeaderName::from_static("access-control-allow-headers");
const ACCESS_CONTROL_ALLOW_METHODS: HeaderName =
    HeaderName::from_static("access-control-allow-methods");
const ACCESS_CONTROL_ALLOW_ORIGIN: HeaderName =
    HeaderName::from_static("access-control-allow-origin");
const ACCESS_CONTROL_MAX_AGE: HeaderName = HeaderName::from_static("access-control-max-age");
const ACCESS_CONTROL_REQUEST_HEADERS: HeaderName =
    HeaderName::from_static("access-control-request-headers");
const ACCESS_CONTROL_REQUEST_METHOD: HeaderName =
    HeaderName::from_static("access-control-request-method");
const CONTENT_SECURITY_POLICY_REPORT_ONLY: HeaderName =
    HeaderName::from_static("content-security-policy-report-only");
const LAST_EVENT_ID: HeaderName = HeaderName::from_static("last-event-id");
const X_FRAME_OPTIONS: HeaderName = HeaderName::from_static("x-frame-options");
/// Set on every request this proxy forwards, so a Provider's runtime can tell
/// a remote view from the local window. Browsers cannot set it on a WebSocket
/// upgrade, and the allowlist above never copies a client's copy of it, so
/// the only way it reaches a Provider is through this hop.
pub(crate) const AFUI_REMOTE_VIEW: HeaderName = HeaderName::from_static("afui-remote-view");

/// The only request headers that reach a Provider.
///
/// Everything a browser adds that carries authority — `Cookie`,
/// `Authorization`, `Origin`, `Referer` — is absent by construction. `Origin`
/// and `Referer` are absent for a second reason: they describe the page the
/// Provider is framed in, and where a Provider UI sits is not a Provider's
/// business.
static FORWARDED_REQUEST_HEADERS: [HeaderName; 10] = [
    ACCEPT,
    ACCEPT_LANGUAGE,
    CACHE_CONTROL,
    CONTENT_LENGTH,
    CONTENT_TYPE,
    IF_MODIFIED_SINCE,
    IF_NONE_MATCH,
    // How an event stream says where it was cut off. Without it a reconnecting
    // terminal silently loses whatever arrived during the gap.
    LAST_EVENT_ID,
    RANGE,
    USER_AGENT,
];

/// The handshake headers an upgrade needs, forwarded only when the request is
/// one.
///
/// They carry no authority and identify nobody: a version, an extension list, a
/// subprotocol name, and a nonce the client invented for this handshake.
/// `Sec-WebSocket-Key` crosses verbatim because the `Sec-WebSocket-Accept` the
/// Provider derives from it is what the client checks — a proxy that minted its
/// own key would have to mint its own accept, and would be a second WebSocket
/// implementation rather than a relay.
static FORWARDED_UPGRADE_HEADERS: [HeaderName; 4] = [
    SEC_WEBSOCKET_EXTENSIONS,
    SEC_WEBSOCKET_KEY,
    SEC_WEBSOCKET_PROTOCOL,
    SEC_WEBSOCKET_VERSION,
];

/// Response headers this listener answers for, so the Provider's own values are
/// dropped rather than passed on.
static REWRITTEN_RESPONSE_HEADERS: [HeaderName; 8] = [
    // Rewritten when the Provider sent one: it says `frame-ancestors 'none'`,
    // which is right for a window and wrong for a page that is nothing but
    // frames. AFUI's sandbox goes out as a policy of its own beside it.
    CONTENT_SECURITY_POLICY,
    CONTENT_SECURITY_POLICY_REPORT_ONLY,
    // Kept, not passed on: where every proxied UI shares one origin, a cookie
    // the browser held for one is a cookie it would send to the next. It goes
    // into this mount's jar instead — in both shapes, so that which one is
    // running is never what a session's cookies depend on.
    SET_COOKIE,
    // Dropped: it cannot express "only the page that framed me", and the
    // rewritten CSP says exactly that.
    X_FRAME_OPTIONS,
    // Answered here, from the request that arrived.
    ACCESS_CONTROL_ALLOW_ORIGIN,
    VARY,
    // Always `no-referrer`: in per-session mode the session's own origin is
    // `s-<credential>.<host>`, and a Provider page that loads a third-party
    // script would otherwise tell that third party its name.
    REFERRER_POLICY,
    // Dropped: it widens a service worker's scope past the path it was served
    // from, and on a path that would be every session on this origin.
    HeaderName::from_static("service-worker-allowed"),
];

/// Connection-level headers, which belong to one hop and not the next.
static HOP_BY_HOP_HEADERS: [HeaderName; 8] = [
    HeaderName::from_static("connection"),
    HeaderName::from_static("keep-alive"),
    HeaderName::from_static("proxy-authenticate"),
    HeaderName::from_static("proxy-authorization"),
    HeaderName::from_static("proxy-connection"),
    HeaderName::from_static("te"),
    HeaderName::from_static("trailer"),
    HeaderName::from_static("upgrade"),
];

/// Where one proxied session is answered, from the point of view of the browser
/// that asked.
///
/// Redirects, frame ancestry and opaque-origin connection sources are derived
/// here; the upstream transport is shared by both shapes.
#[derive(Debug, Clone, Copy)]
pub(super) enum Framing<'a> {
    /// A path on the listener's own origin. The page framing it is served from
    /// that same origin, so `'self'` names it exactly.
    Path {
        mounted_at: &'a str,
        authority: Option<&'a str>,
    },
    /// An origin of this session's own, one label under the page's. The page is
    /// therefore *not* `'self'` here — it is the authority left when this
    /// session's own label is taken off the front, which is where the browser
    /// just came from.
    Origin { shell_authority: &'a str },
    /// A credential path on a dedicated port, for isolated native stores.
    NativePort { mounted_at: &'a str },
}

impl Framing<'_> {
    /// The address the browser reaches this session at, as a path. A session
    /// with an origin of its own owns the root of it.
    fn mounted_at(&self) -> &str {
        match self {
            Self::Path { mounted_at, .. } | Self::NativePort { mounted_at } => mounted_at,
            Self::Origin { .. } => "/",
        }
    }

    /// An opaque document cannot rely on WebKit resolving a connection's
    /// `'self'` source. Name only this mount, retaining the sandbox. HTTP and
    /// WS sources also match their secure upgrades behind a TLS terminator.
    fn connection_sources(&self) -> Option<String> {
        let Self::Path {
            mounted_at,
            authority: Some(authority),
        } = self
        else {
            return None;
        };
        if authority.parse::<axum::http::uri::Authority>().is_err()
            || !authority.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b':' | b'[' | b']')
            })
        {
            return None;
        }
        Some(format!(
            "http://{authority}{mounted_at} ws://{authority}{mounted_at}"
        ))
    }

    /// Who may frame this session, as a `frame-ancestors` value.
    ///
    /// Both schemes, because a person who put a TLS terminator in front — which
    /// is what §2.3 tells them to do — is reached over the other one, and this
    /// listener never learns which.
    fn frame_ancestors(&self) -> Cow<'static, str> {
        match self {
            Self::NativePort { .. } => Cow::Borrowed("'self'"),
            Self::Path { .. } => Cow::Borrowed("'self'"),
            // `'self'` too: a Provider UI that frames its own pages is their
            // ancestor, and on its own origin that is this session and nothing
            // else.
            Self::Origin { shell_authority } => Cow::Owned(format!(
                "'self' http://{shell_authority} https://{shell_authority}"
            )),
        }
    }

    /// The sandbox a proxied response carries itself, when the frame's
    /// `sandbox` attribute is not enough.
    ///
    /// On a path the attribute is the only thing keeping the UI off the page's
    /// own origin, and an attribute stays behind when someone opens the frame's
    /// URL as a page. Said in the response too, the same flags hold either way.
    /// It is a policy of its own rather than a directive in the Provider's, so
    /// that a `sandbox` the Provider wrote can narrow it but never widen it:
    /// a browser enforces every policy it is given. A session on its own
    /// origin is already kept apart by that origin.
    fn sandbox(&self) -> Option<&'static str> {
        match self {
            Self::Path { .. } => Some(
                "sandbox allow-scripts allow-forms allow-popups allow-popups-to-escape-sandbox",
            ),
            Self::Origin { .. } | Self::NativePort { .. } => None,
        }
    }
}

/// One session as this listener proxies it.
///
/// The upstream and the jar are one value because they live and die together: a
/// jar that outlived its mount would hand one session's cookies to whatever
/// took its place on the same path.
pub(super) struct Proxied {
    dialer: Arc<dyn Dialer>,
    pub(super) registration_id: String,
    pub(super) endpoint: crate::UiSessionEndpoint,
    pub(super) upstream: Upstream,
    pub(super) attention: AttentionClock,
    cookies: CookieJar,
    revoked: watch::Sender<bool>,
}

impl Proxied {
    pub(super) fn new(
        upstream: Upstream,
        entry: &crate::UiSessionEntry,
        dialer: Arc<dyn Dialer>,
    ) -> Self {
        Self {
            dialer,
            registration_id: entry.registration_id.clone(),
            endpoint: entry.endpoint.clone(),
            upstream,
            attention: AttentionClock::new(),
            cookies: CookieJar::default(),
            revoked: watch::channel(false).0,
        }
    }

    pub(super) fn revoke(&self) {
        self.revoked.send_replace(true);
    }

    /// One owned waiter follows the same resettable clocks as new requests.
    /// Revocation also wakes streams when reconciliation removes the mount.
    fn unavailable(
        self: &Arc<Self>,
        shell_attention: Arc<AttentionClock>,
        policy: UiAttentionPolicy,
    ) -> Unavailable {
        let proxied = Arc::clone(self);
        let mut revoked = self.revoked.subscribe();
        Box::pin(async move {
            let changed = async {
                while !*revoked.borrow_and_update() {
                    if revoked.changed().await.is_err() {
                        return;
                    }
                }
            };
            tokio::select! {
                biased;
                () = changed => {}
                () = proxied.attention.wait_until_dead(&policy) => proxied.revoke(),
                () = shell_attention.wait_until_dead(&policy) => proxied.revoke(),
            }
        })
    }
}

/// The driver belongs to this response, including an upgraded connection.
/// Dropping a timed-out request or its body closes the otherwise detached task.
struct ConnectionTask(tokio::task::JoinHandle<()>);

impl Drop for ConnectionTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Stream frames without collecting them, checking expiry before each frame.
struct ScopedBody {
    incoming: Option<Pin<Box<hyper::body::Incoming>>>,
    unavailable: Unavailable,
    connection: Option<ConnectionTask>,
}

impl HttpBody for ScopedBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Self::Data>, Self::Error>>> {
        let body = self.get_mut();
        if body.incoming.is_none() {
            return Poll::Ready(None);
        }
        if body.unavailable.as_mut().poll(context).is_ready() {
            body.incoming = None;
            body.connection = None;
            return Poll::Ready(Some(Err(crate::host::revoked_body())));
        }
        let Some(incoming) = body.incoming.as_mut() else {
            return Poll::Ready(None);
        };
        let frame = incoming.as_mut().poll_frame(context);
        if matches!(frame, Poll::Ready(None)) {
            body.incoming = None;
            body.connection = None;
        }
        frame.map(|frame| frame.map(|result| result.map_err(axum::Error::new)))
    }

    fn is_end_stream(&self) -> bool {
        self.incoming
            .as_ref()
            .is_none_or(|incoming| incoming.is_end_stream())
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.incoming
            .as_ref()
            .map_or_else(hyper::body::SizeHint::default, |incoming| {
                incoming.size_hint()
            })
    }
}

/// One proxied session's cookies, kept here rather than in the browser.
///
/// A cookie exists so a Provider can recognise the same visitor on the next
/// request. A panel that hands a credential over as `?handoff_secret=…` once
/// and a cookie every time after depends on exactly that, so a proxy that
/// drops cookies cannot carry it at all.
///
/// It cannot be a browser cookie in the default shape. One origin answers for
/// every framed UI there, so a cookie the browser held for one session would be
/// attached to the next session's requests, and neither `Path` scoping nor a
/// name prefix would be worth trusting: a sandboxed document has an opaque
/// origin, which is exactly the case browsers treat least consistently.
///
/// So the jar is on this side and belongs to one mount. `Set-Cookie` is still
/// dropped on the way out and `Cookie` is still absent from the request
/// allowlist, so the browser neither receives nor sends one; the only cookies a
/// Provider is ever sent are the ones it set itself, through the mount it set
/// them on. Isolation is then a property of this structure rather than of a
/// browser honouring an attribute.
///
/// Giving each session its own origin would make the browser's own cookie
/// scoping sound, and this still does not hand them back. A session's cookies
/// would then be isolated by whichever mechanism the person's shape happened to
/// select, which is a worse thing to have to reason about than one mechanism
/// that always holds — and this one costs nothing to keep.
///
/// Only `Max-Age` is honoured, because it is the attribute that decides
/// anything here: `Domain`, `Path`, `Secure`, `SameSite` and `HttpOnly` all
/// instruct a browser that is not holding this cookie. `Expires` is not
/// honoured — it would need a date parser this crate has no other use for, and
/// RFC 6265 already has `Max-Age` win wherever both appear.
#[derive(Default)]
struct CookieJar {
    cookies: Mutex<HashMap<String, Stored>>,
}

struct Stored {
    value: String,
    expires_at: Option<Instant>,
}

impl CookieJar {
    /// Take one `Set-Cookie` the Provider wrote, instead of the browser taking
    /// it.
    fn store(&self, directive: &HeaderValue) {
        let Ok(directive) = directive.to_str() else {
            return;
        };
        let mut attributes = directive.split(';');
        let Some((name, value)) = attributes
            .next()
            .and_then(|pair| pair.split_once('='))
            .map(|(name, value)| (name.trim(), value.trim()))
        else {
            return;
        };
        if name.is_empty() {
            return;
        }
        let max_age = attributes
            .filter_map(|attribute| attribute.split_once('='))
            .find(|(key, _)| key.trim().eq_ignore_ascii_case("max-age"))
            .and_then(|(_, seconds)| seconds.trim().parse::<i64>().ok());
        let Ok(mut cookies) = self.cookies.lock() else {
            return;
        };
        let now = Instant::now();
        cookies.retain(|_, stored| stored.expires_at.is_none_or(|expiry| now < expiry));
        match max_age {
            // How a Provider deletes one.
            Some(seconds) if seconds <= 0 => {
                cookies.remove(name);
            }
            _ => {
                let expires_at = match max_age {
                    Some(seconds) => {
                        let Ok(seconds) = u64::try_from(seconds) else {
                            return;
                        };
                        let Some(expiry) =
                            now.checked_add(Duration::from_secs(seconds).min(MAX_COOKIE_AGE))
                        else {
                            return;
                        };
                        Some(expiry)
                    }
                    None => None,
                };
                if !cookies.contains_key(name) && cookies.len() >= MAX_COOKIE_NAMES {
                    return;
                }
                cookies.insert(
                    name.to_owned(),
                    Stored {
                        value: value.to_owned(),
                        expires_at,
                    },
                );
            }
        }
    }

    /// What this mount, and only this mount, sends upstream.
    fn header(&self) -> Option<HeaderValue> {
        let mut cookies = self.cookies.lock().ok()?;
        let now = Instant::now();
        cookies.retain(|_, stored| stored.expires_at.is_none_or(|expiry| now < expiry));
        if cookies.is_empty() {
            return None;
        }
        // Sorted so the same jar produces the same header twice running.
        let mut pairs: Vec<String> = cookies
            .iter()
            .map(|(name, stored)| format!("{name}={}", stored.value))
            .collect();
        pairs.sort();
        HeaderValue::from_str(&pairs.join("; ")).ok()
    }
}

/// Where one proxied session actually lives.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Upstream {
    origin: url::Origin,
    /// Preserve the HTTP Host spelling, including an explicit default port.
    authority: String,
    /// The prefix this session's host routes on — for a session AFUI serves,
    /// that is its credential. Read from the registry, never leaves this
    /// process.
    base_path: String,
    /// The part of the address that is not a path.
    ///
    /// A session AFUI serves never has one. A session that only *names* an
    /// upstream may: a panel that puts its handoff credential in
    /// `?handoff_secret=…` makes that as much a part of the address as the
    /// path is. It is reproduced on every request to this mount rather than
    /// interpreted — the proxy neither reads these parameters nor knows what
    /// they mean, exactly as it neither reads nor knows the path prefix.
    base_query: Option<String>,
}

impl Upstream {
    pub(super) fn parse(access_url: &str) -> Option<Self> {
        let rest = access_url.strip_prefix("http://")?;
        let boundary = rest.find(['/', '?']).unwrap_or(rest.len());
        let (authority, remainder) = rest.split_at(boundary);
        let origin = crate::registry::endpoint_url(access_url, false)
            .ok()?
            .origin();
        let (path, query) = match remainder.split_once('?') {
            Some((path, query)) => (path, Some(query.to_owned()).filter(|q| !q.is_empty())),
            None => (remainder, None),
        };
        Some(Self {
            origin,
            authority: authority.to_owned(),
            base_path: path.trim_end_matches('/').to_owned(),
            base_query: query,
        })
    }

    /// The address one forwarded request is asked for upstream.
    ///
    /// The session's own query comes first so that a Provider reading the first
    /// occurrence of a parameter reads the announced one — the address a
    /// person was given wins over anything a page later put in a link.
    fn target(&self, remainder: &str, query: Option<&str>) -> String {
        match (&self.base_query, query) {
            (None, None) => format!("{}{remainder}", self.base_path),
            (None, Some(query)) => format!("{}{remainder}?{query}", self.base_path),
            (Some(base), None) => format!("{}{remainder}?{base}", self.base_path),
            (Some(base), Some(query)) => {
                format!("{}{remainder}?{base}&{query}", self.base_path)
            }
        }
    }
}

/// Pass one request to a Provider UI and stream its answer back.
///
/// `framing` is where the browser reaches this session, which both redirects
/// and framing depend on. A Provider that redirects names its own address, and its own
/// address contains its own credential: sending that to the browser would both
/// hand out a credential that never leaves this process and point a phone at a
/// loopback port that, on a phone, is the phone. And a Provider that says
/// `frame-ancestors 'none'` has to be told which page may frame it, which is a
/// different origin in each shape.
pub(super) async fn forward(
    proxied: Arc<Proxied>,
    shell_attention: Arc<AttentionClock>,
    attention_policy: UiAttentionPolicy,
    framing: Framing<'_>,
    remainder: &str,
    mut request: Request,
) -> Response<Body> {
    let upstream = &proxied.upstream;
    if has_dot_segment(remainder) {
        return super::not_found();
    }
    if !origin_allowed(request.headers()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if is_preflight(&request) {
        // Answered here rather than upstream. A Provider that serves a window
        // has no reason to have written a CORS route, and being framed is not a
        // reason to make it write one.
        return preflight_response(request.headers());
    }
    let origin = request.headers().get(ORIGIN).cloned();
    // Taken before the request is pulled apart: the handle onto the connection
    // this request arrived on lives in its extensions, and it is the only way
    // back to the socket once the exchange stops being HTTP.
    let protocol = upgrade_requested(request.headers());
    let downstream = protocol.as_ref().map(|_| hyper::upgrade::on(&mut request));
    let (parts, body) = request.into_parts();
    let target = upstream.target(remainder, parts.uri.query());
    let Ok(uri) = target.parse::<Uri>() else {
        return bad_gateway();
    };
    let Ok(host) = HeaderValue::from_str(&upstream.authority) else {
        return bad_gateway();
    };
    let mut outbound = hyper::Request::builder().method(parts.method).uri(uri);
    if let Some(headers) = outbound.headers_mut() {
        headers.insert(HOST, host);
        headers.insert(AFUI_REMOTE_VIEW, HeaderValue::from_static("1"));
        for name in &FORWARDED_REQUEST_HEADERS {
            for value in parts.headers.get_all(name) {
                headers.append(name, value.clone());
            }
        }
        // Never the browser's cookies: `Cookie` has no line in the allowlist. These are the
        // ones this Provider set on this mount, coming back to it.
        if let Some(cookie) = proxied.cookies.header() {
            headers.insert(COOKIE, cookie);
        }
        if let Some(protocol) = &protocol {
            // Both are hop-by-hop, and this proxy is the hop asking.
            headers.insert(CONNECTION, HeaderValue::from_static("upgrade"));
            headers.insert(UPGRADE, protocol.clone());
            for name in &FORWARDED_UPGRADE_HEADERS {
                for value in parts.headers.get_all(name) {
                    headers.append(name, value.clone());
                }
            }
        }
    }
    let Ok(outbound) = outbound.body(body) else {
        return bad_gateway();
    };
    let mut unavailable = proxied.unavailable(Arc::clone(&shell_attention), attention_policy);
    let connected = tokio::select! {
        biased;
        () = &mut unavailable => return super::not_found(),
        result = tokio::time::timeout(UPSTREAM_CONNECT_TIMEOUT, proxied.dialer.dial(&upstream.origin)) => result,
    };
    let Ok(Ok(stream)) = connected else {
        return bad_gateway();
    };
    let handshaken = tokio::select! {
        biased;
        () = &mut unavailable => return super::not_found(),
        result = tokio::time::timeout(UPSTREAM_CONNECT_TIMEOUT, hyper::client::conn::http1::handshake(TokioIo::new(stream))) => result,
    };
    let Ok(Ok((mut sender, connection))) = handshaken else {
        return bad_gateway();
    };
    // One connection per proxied request, driven for as long as the body is
    // still arriving. Nothing is pooled: an event stream that shares a
    // connection with a form post is an event stream waiting behind it.
    //
    // `with_upgrades` is what lets that connection stop being HTTP part way
    // through and be handed back as a socket instead.
    // The driver also listens independently: a downstream socket under
    // backpressure may stop polling its response body for a while.
    let mut connection_unavailable = proxied.unavailable(shell_attention, attention_policy);
    let connection = ConnectionTask(tokio::spawn(async move {
        tokio::select! {
            biased;
            () = &mut connection_unavailable => {}
            result = connection.with_upgrades() => { let _ignored = result; }
        }
    }));
    let answered = tokio::select! {
        biased;
        () = &mut unavailable => return super::not_found(),
        result = sender.send_request(outbound) => result,
    };
    let Ok(mut response) = answered else {
        return bad_gateway();
    };
    for directive in response.headers().get_all(SET_COOKIE) {
        proxied.cookies.store(directive);
    }
    if response.status() == StatusCode::SWITCHING_PROTOCOLS
        && let Some(downstream) = downstream
    {
        return splice(&mut response, downstream, framing, unavailable, connection);
    }
    let (parts, incoming) = response.into_parts();
    // `Body::new` wraps rather than reads: the frames the Provider produces are
    // the frames the person receives, when the Provider produces them.
    let mut response = Response::new(Body::new(ScopedBody {
        incoming: Some(Box::pin(incoming)),
        unavailable,
        connection: Some(connection),
    }));
    *response.status_mut() = parts.status;
    copy_response_headers(&parts.headers, response.headers_mut(), framing);
    relocate(response.headers_mut(), upstream, framing.mounted_at());
    allow_reading(response.headers_mut(), origin.as_ref());
    response
}

/// Whether this request is asking to stop speaking HTTP, and what it wants to
/// speak instead.
///
/// `Connection` is a comma-separated list of the headers that belong to this
/// hop only, so `upgrade` has to be looked for inside it rather than compared
/// against the whole value.
fn upgrade_requested(headers: &HeaderMap) -> Option<HeaderValue> {
    let asked = headers.get_all(CONNECTION).iter().any(|value| {
        value.to_str().is_ok_and(|value| {
            value
                .split(',')
                .any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
        })
    });
    asked.then(|| headers.get(UPGRADE).cloned()).flatten()
}

/// Join the two connections once both ends have agreed to switch.
///
/// After a `101` there is no more HTTP to inspect in either direction — a VNC
/// canvas is RFB frames, and framing them again would be inventing a protocol.
/// Everything this proxy decides was decided during the handshake above; from
/// here it copies bytes until one side stops.
fn splice(
    response: &mut hyper::Response<hyper::body::Incoming>,
    downstream: OnUpgrade,
    framing: Framing<'_>,
    mut unavailable: Unavailable,
    connection: ConnectionTask,
) -> Response<Body> {
    let upstream = hyper::upgrade::on(&mut *response);
    tokio::spawn(async move {
        let _connection = connection;
        let relay = async move {
            let (Ok(downstream), Ok(upstream)) = (downstream.await, upstream.await) else {
                return;
            };
            let mut downstream = TokioIo::new(downstream);
            let mut upstream = TokioIo::new(upstream);
            let _ignored = tokio::io::copy_bidirectional(&mut downstream, &mut upstream).await;
        };
        tokio::select! {
            biased;
            () = &mut unavailable => {}
            () = relay => {}
        }
    });
    let mut switching = Response::new(Body::empty());
    *switching.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let headers = switching.headers_mut();
    // `Sec-WebSocket-Accept` is among these: it is the Provider's answer to the
    // client's own key, and the client is the one that checks it.
    copy_response_headers(response.headers(), headers, framing);
    // Dropped as hop-by-hop on the way through, and this is the hop they
    // describe, so they are written rather than copied.
    headers.insert(CONNECTION, HeaderValue::from_static("upgrade"));
    if let Some(protocol) = response.headers().get(UPGRADE) {
        headers.insert(UPGRADE, protocol.clone());
    }
    switching
}

/// Point a Provider's redirect back at the path the browser can reach.
///
/// A `Location` the Provider wrote names its own host and its own credentialed
/// base path. Rewritten, it names this listener and the proxy path instead; a
/// `Location` that points somewhere else entirely is left alone, because a
/// Provider sending someone off its own site is not this proxy's business.
///
/// A redirect that stays on the session also loses the announced query. A
/// panel that keeps `?handoff_secret=…` on a trailing-slash redirect would
/// otherwise put that credential in the browser's address bar and history, and
/// [`Upstream::target`] adds it back on the next request anyway.
fn relocate(headers: &mut HeaderMap, upstream: &Upstream, mounted_at: &str) {
    let Some(location) = headers.get(LOCATION).and_then(|value| value.to_str().ok()) else {
        return;
    };
    let absolute = format!("http://{}{}", upstream.authority, upstream.base_path);
    let rest = location.strip_prefix(&absolute).or_else(|| {
        // A network-path reference names another authority, even when this
        // upstream's base path is empty and would match every string.
        if location.starts_with('/') && !location.starts_with("//") {
            location.strip_prefix(&upstream.base_path)
        } else {
            None
        }
    });
    let rewritten = match rest.filter(|rest| rest.is_empty() || rest.starts_with(['/', '?', '#'])) {
        Some(rest) => format!("{mounted_at}{}", rest.trim_prefix('/')),
        // Resolved against the address the browser is already at, which is
        // this session's.
        None if !names_an_authority(location) => location.to_owned(),
        // Elsewhere on the upstream's own address is left where it points —
        // a window on this machine can still follow it — but not with the
        // announced query, which would put the credential in the address bar.
        None if same_origin(location, &upstream.authority) => location.to_owned(),
        None => return,
    };
    let rewritten = match &upstream.base_query {
        Some(base) => without_parameters(&rewritten, base),
        None => rewritten,
    };
    if let Ok(value) = HeaderValue::from_str(&rewritten) {
        headers.insert(LOCATION, value);
    }
}

/// Whether a path climbs out of where it was mounted.
///
/// A browser resolves `.` and `..` before it asks, so only a hand-written
/// request carries one — and an upstream that resolves it after this proxy
/// joined the path onto its base would answer a path outside that base, with
/// the session's announced query attached.
fn has_dot_segment(path: &str) -> bool {
    path.split(['/', '\\']).any(|segment| {
        let segment = segment.to_ascii_lowercase().replace("%2e", ".");
        segment == "." || segment == ".."
    })
}

/// Whether `location` is an absolute `http://` URL on `authority`.
fn same_origin(location: &str, authority: &str) -> bool {
    let origin = format!("http://{authority}");
    location
        .get(..origin.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(&origin))
        && location[origin.len()..]
            .chars()
            .next()
            .is_none_or(|next| matches!(next, '/' | '?' | '#'))
}

/// Whether a URL reference names a host of its own: `scheme:` or `//host`.
fn names_an_authority(reference: &str) -> bool {
    if reference.starts_with("//") {
        return true;
    }
    reference.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|first: char| first.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    })
}

/// `reference` without any query parameter `announced` carries.
fn without_parameters(reference: &str, announced: &str) -> String {
    let (before_fragment, fragment) = match reference.split_once('#') {
        Some((before, fragment)) => (before, Some(fragment)),
        None => (reference, None),
    };
    let Some((path, query)) = before_fragment.split_once('?') else {
        return reference.to_owned();
    };
    let announced: Vec<&str> = announced.split('&').collect();
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| !pair.is_empty() && !announced.contains(pair))
        .collect();
    let mut out = path.to_owned();
    if !kept.is_empty() {
        out.push('?');
        out.push_str(&kept.join("&"));
    }
    if let Some(fragment) = fragment {
        out.push('#');
        out.push_str(fragment);
    }
    out
}

/// Who may talk to a proxied UI at all.
///
/// `null` is the framed UI itself: a sandboxed document has an opaque origin,
/// so every request it makes — including to the URL it was loaded from — says
/// `null`. The scheme pair covers the person having put a TLS terminator in
/// front, which is exactly what §2.3 tells them to do.
fn origin_allowed(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(ORIGIN).and_then(|value| value.to_str().ok()) else {
        return true;
    };
    if origin == "null" {
        return true;
    }
    headers
        .get(HOST)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|host| {
            origin == format!("http://{host}") || origin == format!("https://{host}")
        })
}

fn is_preflight(request: &Request) -> bool {
    request.method() == Method::OPTIONS
        && request
            .headers()
            .contains_key(ACCESS_CONTROL_REQUEST_METHOD)
}

fn preflight_response(headers: &HeaderMap) -> Response<Body> {
    let mut response = StatusCode::NO_CONTENT.into_response();
    let out = response.headers_mut();
    if let Some(method) = headers.get(ACCESS_CONTROL_REQUEST_METHOD) {
        out.insert(ACCESS_CONTROL_ALLOW_METHODS, method.clone());
    }
    if let Some(requested) = headers.get(ACCESS_CONTROL_REQUEST_HEADERS) {
        out.insert(ACCESS_CONTROL_ALLOW_HEADERS, requested.clone());
    }
    out.insert(ACCESS_CONTROL_MAX_AGE, HeaderValue::from_static("600"));
    allow_reading(out, headers.get(ORIGIN));
    response
}

/// Let a framed UI read its own answers.
///
/// A sandboxed document is cross-origin to the URL it was served from, so
/// without this its own `fetch` and `EventSource` calls fail. Only the opaque
/// origin is answered — a real page that guessed the URL is told nothing — and
/// credentials are never allowed, because there are none to send: the proxy
/// path is the whole authorization.
fn allow_reading(headers: &mut HeaderMap, origin: Option<&HeaderValue>) {
    headers.insert(VARY, HeaderValue::from_static("Origin"));
    if origin.is_some_and(|origin| origin == "null") {
        headers.insert(
            ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static("null"),
        );
    }
}

fn copy_response_headers(from: &HeaderMap, to: &mut HeaderMap, framing: Framing<'_>) {
    // A header the upstream names in `Connection` is about its connection to
    // this proxy, which ends here, as much as the fixed list is.
    let connection_scoped: Vec<HeaderName> = from
        .get_all(CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|token| HeaderName::from_bytes(token.trim().as_bytes()).ok())
        .collect();
    for (name, value) in from {
        if REWRITTEN_RESPONSE_HEADERS.contains(name)
            || HOP_BY_HOP_HEADERS.contains(name)
            || connection_scoped.contains(name)
        {
            continue;
        }
        // Framing was decoded on the way in and is re-encoded on the way out;
        // repeating the upstream's answer would describe a body that no longer
        // exists in that shape.
        if name == axum::http::header::TRANSFER_ENCODING {
            continue;
        }
        to.append(name, value.clone());
    }
    // Every policy the Provider sent, each rewritten on its own: a browser
    // enforces all of them, so dropping any would loosen the page.
    let mut provider_policies: Vec<String> = from
        .get_all(CONTENT_SECURITY_POLICY)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .map(str::to_owned)
        .collect();
    // `X-Frame-Options` is dropped because it cannot name the page in front;
    // a Provider that limited framing only that way keeps a limit, written as
    // the `frame-ancestors` it meant.
    if provider_policies.is_empty() && from.contains_key(X_FRAME_OPTIONS) {
        provider_policies.push(String::new());
    }
    for policy in provider_policies {
        if let Ok(policy) = HeaderValue::from_str(&framed_policy(&policy, framing)) {
            to.append(CONTENT_SECURITY_POLICY, policy);
        }
    }
    // Report-only policies block nothing, but a `frame-ancestors 'none'` in
    // one would report every frame as a violation.
    for policy in from
        .get_all(CONTENT_SECURITY_POLICY_REPORT_ONLY)
        .iter()
        .filter_map(|value| value.to_str().ok())
    {
        if let Ok(policy) = HeaderValue::from_str(&framed_policy(policy, framing)) {
            to.append(CONTENT_SECURITY_POLICY_REPORT_ONLY, policy);
        }
    }
    if let Some(sandbox) = framing.sandbox() {
        to.append(CONTENT_SECURITY_POLICY, HeaderValue::from_static(sandbox));
    }
    to.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
}

/// Let the page that framed this UI frame it, and nothing else.
///
/// A Provider writes `frame-ancestors 'none'` because its own delivery is a
/// window nobody should be able to embed. Framed, that directive is the one
/// thing standing between the person and their own page, so it is replaced by
/// the narrowest value that names that page — and which value that is depends
/// on the shape: `'self'` when the page and this session share an origin, and
/// the page's own authority when they no longer do. Getting this wrong does not
/// leak anything; it blanks every frame.
///
/// Only a policy the Provider sent is rewritten. One that sent none put no
/// limit on framing, and adding one would blank the frames a Provider UI nests
/// inside itself.
fn framed_policy(policy: &str, framing: Framing<'_>) -> String {
    let ancestors = framing.frame_ancestors();
    let connection_sources = framing.connection_sources();
    let mut directives: Vec<String> = Vec::new();
    let mut replaced = false;
    let mut has_connect = false;
    let mut default_connection = None;
    let mut default_seen = false;
    for directive in policy.split(';') {
        let directive = directive.trim();
        if directive.is_empty() {
            continue;
        }
        let name = directive.split_whitespace().next().unwrap_or_default();
        if name.eq_ignore_ascii_case("frame-ancestors") {
            directives.push(format!("frame-ancestors {ancestors}"));
            replaced = true;
        } else {
            let is_connect = name.eq_ignore_ascii_case("connect-src");
            has_connect |= is_connect;
            if let Some(sources) = &connection_sources {
                let rewrite = || {
                    directive
                        .split_whitespace()
                        .skip(1)
                        .map(|source| {
                            if source.eq_ignore_ascii_case("'self'") {
                                sources.as_str()
                            } else {
                                source
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                if name.eq_ignore_ascii_case("default-src") && !default_seen {
                    default_seen = true;
                    if directive
                        .split_whitespace()
                        .skip(1)
                        .any(|source| source.eq_ignore_ascii_case("'self'"))
                    {
                        default_connection = Some(rewrite());
                    }
                }
                if is_connect {
                    directives.push(format!("{name} {}", rewrite()));
                    continue;
                }
            }
            directives.push(directive.to_owned());
        }
    }
    if !has_connect && let Some(sources) = default_connection {
        directives.push(format!("connect-src {sources}"));
    }
    if !replaced {
        // A Provider that said nothing about framing gets the same answer as
        // one that did: only the page in front of it.
        directives.push(format!("frame-ancestors {ancestors}"));
    }
    directives.join("; ")
}

fn bad_gateway() -> Response<Body> {
    StatusCode::BAD_GATEWAY.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_upstream_keeps_the_sessions_credential_as_its_path_prefix() {
        let upstream = Upstream::parse("http://127.0.0.1:8080/abc123/").unwrap();
        assert_eq!(upstream.authority, "127.0.0.1:8080");
        assert_eq!(upstream.base_path, "/abc123");
        assert_eq!(
            Upstream::parse("http://127.0.0.1:8080/abc123"),
            Some(Upstream {
                origin: url::Url::parse("http://127.0.0.1:8080").unwrap().origin(),
                authority: "127.0.0.1:8080".to_owned(),
                base_path: "/abc123".to_owned(),
                base_query: None,
            })
        );
        assert!(Upstream::parse("https://example.com/abc/").is_none());
        assert!(Upstream::parse("http:///abc/").is_none());
    }

    #[test]
    fn an_announced_upstream_keeps_the_query_its_credential_lives_in() {
        // A handoff credential carried in the query. Dropping it would proxy
        // every request to a listener that answers 401.
        let upstream =
            Upstream::parse("http://127.0.0.1:9222/takeover/panel?handoff_secret=deadbeef")
                .unwrap();
        assert_eq!(upstream.base_path, "/takeover/panel");
        assert_eq!(
            upstream.base_query.as_deref(),
            Some("handoff_secret=deadbeef")
        );
        // Every request to this mount is asked for with the announced address,
        // not just the first one.
        assert_eq!(
            upstream.target("/", None),
            "/takeover/panel/?handoff_secret=deadbeef"
        );
        assert_eq!(
            upstream.target("/websockify", Some("path=s%2Fabc%2Fwebsockify")),
            "/takeover/panel/websockify?handoff_secret=deadbeef&path=s%2Fabc%2Fwebsockify"
        );
        // A session AFUI serves is unchanged: no query announced, none added.
        let served = Upstream::parse("http://127.0.0.1:8080/abc123/").unwrap();
        assert_eq!(served.target("/style.css", None), "/abc123/style.css");
        assert_eq!(served.target("/x", Some("a=1")), "/abc123/x?a=1");
    }

    #[test]
    fn a_re_minted_upstream_is_a_different_upstream() {
        // The mount table reuses a proxy path only while the address behind it
        // is the same one. A fresh credential is a fresh address, so the frame
        // is pointed at a new mount rather than kept on a dead credential.
        assert_ne!(
            Upstream::parse("http://127.0.0.1:9222/takeover/panel?handoff_secret=one"),
            Upstream::parse("http://127.0.0.1:9222/takeover/panel?handoff_secret=two")
        );
    }

    #[test]
    fn framing_is_narrowed_to_the_page_in_front_rather_than_removed() {
        let framing = Framing::Path {
            mounted_at: "/s/abc/",
            authority: None,
        };
        assert_eq!(
            framed_policy(
                "default-src 'none'; frame-ancestors 'none'; connect-src 'self'",
                framing
            ),
            "default-src 'none'; frame-ancestors 'self'; connect-src 'self'"
        );
        assert_eq!(
            framed_policy("default-src 'self'", framing),
            "default-src 'self'; frame-ancestors 'self'"
        );
        assert_eq!(
            framed_policy("FRAME-ANCESTORS https://elsewhere.example", framing),
            "frame-ancestors 'self'"
        );
    }

    #[test]
    fn opaque_connections_name_only_the_public_mount_and_keep_other_policy() {
        let framing = Framing::Path {
            mounted_at: "/s/reviewer/",
            authority: Some("phone.example:8787"),
        };
        assert_eq!(
            framed_policy(
                "default-src 'none'; script-src 'self'; connect-src 'self' https://api.example; frame-ancestors 'none'",
                framing
            ),
            "default-src 'none'; script-src 'self'; connect-src http://phone.example:8787/s/reviewer/ ws://phone.example:8787/s/reviewer/ https://api.example; frame-ancestors 'self'"
        );
        assert_eq!(
            framed_policy("default-src 'self'; img-src 'none'", framing),
            "default-src 'self'; img-src 'none'; connect-src http://phone.example:8787/s/reviewer/ ws://phone.example:8787/s/reviewer/; frame-ancestors 'self'"
        );
        for policy in [
            "default-src 'none'",
            "default-src 'none'; default-src 'self'",
            "default-src 'self'; connect-src 'none'",
        ] {
            let rendered = framed_policy(policy, framing);
            assert!(!rendered.contains("http://"), "{rendered}");
            assert!(!rendered.contains("ws://"), "{rendered}");
        }
    }

    #[test]
    fn opaque_connection_sources_do_not_accept_policy_syntax_from_an_authority() {
        for authority in [
            "",
            "phone.example;script-src *",
            "phone.example/path",
            "user@phone.example",
        ] {
            assert!(
                Framing::Path {
                    mounted_at: "/s/reviewer/",
                    authority: Some(authority),
                }
                .connection_sources()
                .is_none()
            );
        }
        let origin = Framing::Origin {
            shell_authority: "phone.example:8787",
        };
        assert!(origin.connection_sources().is_none());
        assert!(framed_policy("connect-src 'self'", origin).starts_with("connect-src 'self';"));
    }

    #[test]
    fn a_session_on_a_path_stays_sandboxed_when_opened_as_a_page() {
        let framing = Framing::Path {
            mounted_at: "/s/abc/",
            authority: None,
        };
        // A Provider that sent no policy still gets the sandbox: opened
        // top-level, the frame's `sandbox` attribute is gone and only the
        // response says it. No `frame-ancestors` is added, so frames the
        // Provider nests inside itself still load.
        let mut headers = HeaderMap::new();
        copy_response_headers(&HeaderMap::new(), &mut headers, framing);
        let policies: Vec<_> = headers.get_all(CONTENT_SECURITY_POLICY).iter().collect();
        assert_eq!(
            policies,
            ["sandbox allow-scripts allow-forms allow-popups allow-popups-to-escape-sandbox"]
        );
        assert_eq!(headers[REFERRER_POLICY], "no-referrer");

        // A Provider's own `sandbox` cannot widen AFUI's: it stays a policy of
        // its own, and a browser enforces both.
        let mut upstream = HeaderMap::new();
        upstream.insert(
            CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("sandbox allow-scripts allow-same-origin"),
        );
        upstream.insert(
            HeaderName::from_static("service-worker-allowed"),
            HeaderValue::from_static("/"),
        );
        let mut headers = HeaderMap::new();
        copy_response_headers(&upstream, &mut headers, framing);
        let policies: Vec<_> = headers.get_all(CONTENT_SECURITY_POLICY).iter().collect();
        assert_eq!(
            policies,
            [
                "sandbox allow-scripts allow-same-origin; frame-ancestors 'self'",
                "sandbox allow-scripts allow-forms allow-popups allow-popups-to-escape-sandbox",
            ]
        );
        assert!(!headers.contains_key("service-worker-allowed"));

        // A Provider that limited framing only with `X-Frame-Options` keeps a
        // limit once that header is dropped.
        let mut upstream = HeaderMap::new();
        upstream.insert(X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
        let mut headers = HeaderMap::new();
        copy_response_headers(&upstream, &mut headers, framing);
        let policies: Vec<_> = headers.get_all(CONTENT_SECURITY_POLICY).iter().collect();
        assert_eq!(policies[0], "frame-ancestors 'self'");
        assert!(!headers.contains_key(X_FRAME_OPTIONS));

        // A header the upstream scopes to its own connection stops here with
        // that connection.
        let mut upstream = HeaderMap::new();
        upstream.insert(
            CONNECTION,
            HeaderValue::from_static("close, X-Upstream-Debug"),
        );
        upstream.insert(
            HeaderName::from_static("x-upstream-debug"),
            HeaderValue::from_static("internal"),
        );
        upstream.insert(CONTENT_TYPE, HeaderValue::from_static("text/html"));
        let mut headers = HeaderMap::new();
        copy_response_headers(&upstream, &mut headers, framing);
        assert!(!headers.contains_key("x-upstream-debug"));
        assert!(!headers.contains_key(CONNECTION));
        assert_eq!(headers[CONTENT_TYPE], "text/html");

        // Every policy a Provider sent survives, report-only ones included.
        let mut upstream = HeaderMap::new();
        upstream.append(
            CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("img-src 'self'"),
        );
        upstream.append(
            CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("script-src 'none'"),
        );
        upstream.insert(
            CONTENT_SECURITY_POLICY_REPORT_ONLY,
            HeaderValue::from_static("default-src 'none'; frame-ancestors 'none'"),
        );
        let mut headers = HeaderMap::new();
        copy_response_headers(&upstream, &mut headers, framing);
        let policies: Vec<_> = headers.get_all(CONTENT_SECURITY_POLICY).iter().collect();
        assert_eq!(
            policies,
            [
                "img-src 'self'; frame-ancestors 'self'",
                "script-src 'none'; frame-ancestors 'self'",
                "sandbox allow-scripts allow-forms allow-popups allow-popups-to-escape-sandbox",
            ]
        );
        assert_eq!(
            headers[CONTENT_SECURITY_POLICY_REPORT_ONLY],
            "default-src 'none'; frame-ancestors 'self'"
        );
    }

    #[test]
    fn a_path_that_climbs_out_of_its_mount_is_not_forwarded() {
        for path in [
            "/../json/version",
            "/a/..",
            "/%2e%2E/x",
            "/./x",
            "/a\\..\\b",
        ] {
            assert!(has_dot_segment(path), "{path}");
        }
        for path in ["/", "/a/b", "/a..b", "/.well-known/x", "/v1.2/x"] {
            assert!(!has_dot_segment(path), "{path}");
        }
    }

    #[test]
    fn a_proxied_page_never_tells_a_third_party_the_sessions_name() {
        let mut upstream = HeaderMap::new();
        upstream.insert(REFERRER_POLICY, HeaderValue::from_static("unsafe-url"));
        let mut headers = HeaderMap::new();
        copy_response_headers(
            &upstream,
            &mut headers,
            Framing::Origin {
                shell_authority: "phone.example:8787",
            },
        );
        assert_eq!(headers[REFERRER_POLICY], "no-referrer");
        assert_eq!(headers.get_all(REFERRER_POLICY).iter().count(), 1);
    }

    #[test]
    fn a_session_on_its_own_origin_names_the_page_rather_than_itself() {
        // `'self'` alone is right in the other shape and catastrophic in this
        // one: here `'self'` is the session's own origin and the page is a
        // different one, so every frame would blank. It stays in the list only
        // for frames the Provider UI nests inside itself.
        let framing = Framing::Origin {
            shell_authority: "phone.example:8787",
        };
        assert_eq!(
            framed_policy("default-src 'none'; frame-ancestors 'none'", framing),
            "default-src 'none'; frame-ancestors 'self' http://phone.example:8787 \
             https://phone.example:8787"
        );
        assert_eq!(
            framed_policy("default-src 'self'", framing),
            "default-src 'self'; frame-ancestors 'self' http://phone.example:8787 \
             https://phone.example:8787"
        );
        // And the session owns the root of its own origin, so a Provider's
        // redirect is rewritten to a path rather than under a mount prefix.
        assert_eq!(framing.mounted_at(), "/");
        let upstream = Upstream::parse("http://127.0.0.1:8080/sessionsecret/").unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(LOCATION, HeaderValue::from_static("/sessionsecret/done"));
        relocate(&mut headers, &upstream, framing.mounted_at());
        assert_eq!(headers[LOCATION], "/done");
    }

    #[test]
    fn only_the_framed_ui_is_allowed_to_read_what_it_asked_for() {
        let mut headers = HeaderMap::new();
        allow_reading(&mut headers, Some(&HeaderValue::from_static("null")));
        assert_eq!(headers[ACCESS_CONTROL_ALLOW_ORIGIN], "null");

        let mut headers = HeaderMap::new();
        allow_reading(
            &mut headers,
            Some(&HeaderValue::from_static("https://attacker.example")),
        );
        assert!(!headers.contains_key(ACCESS_CONTROL_ALLOW_ORIGIN));
        assert_eq!(headers[VARY], "Origin");
    }

    #[test]
    fn a_provider_is_never_told_which_page_framed_it() {
        for headers in [
            FORWARDED_REQUEST_HEADERS.as_slice(),
            FORWARDED_UPGRADE_HEADERS.as_slice(),
        ] {
            assert!(!headers.contains(&ORIGIN));
            assert!(!headers.contains(&axum::http::header::REFERER));
            assert!(!headers.contains(&COOKIE));
            assert!(!headers.contains(&axum::http::header::AUTHORIZATION));
        }
    }

    /// What this jar would put on the next request to its own mount.
    fn sent(jar: &CookieJar) -> Option<String> {
        jar.header()
            .and_then(|value| value.to_str().map(str::to_owned).ok())
    }

    #[test]
    fn a_jar_holds_one_mounts_cookies_and_forgets_the_ones_it_was_told_to() {
        let jar = CookieJar::default();
        assert_eq!(sent(&jar), None);

        jar.store(&HeaderValue::from_static(
            "provider_handoff=abc123; Path=/takeover; Max-Age=600; HttpOnly; SameSite=Lax",
        ));
        // Only the pair crosses. Every other attribute instructs a browser, and
        // no browser is holding this.
        assert_eq!(sent(&jar).as_deref(), Some("provider_handoff=abc123"));

        jar.store(&HeaderValue::from_static("theme=dark"));
        assert_eq!(
            sent(&jar).as_deref(),
            Some("provider_handoff=abc123; theme=dark")
        );

        // A later value for the same name replaces the earlier one rather than
        // being sent alongside it.
        jar.store(&HeaderValue::from_static("theme=light"));
        assert_eq!(
            sent(&jar).as_deref(),
            Some("provider_handoff=abc123; theme=light")
        );

        // How a Provider deletes one, and the only reason this jar reads
        // `Max-Age` at all.
        jar.store(&HeaderValue::from_static(
            "provider_handoff=; Path=/takeover; Max-Age=0",
        ));
        assert_eq!(sent(&jar).as_deref(), Some("theme=light"));
    }

    #[test]
    fn a_jar_stops_offering_a_cookie_once_its_lifetime_is_over() {
        let jar = CookieJar::default();
        jar.store(&HeaderValue::from_static("gone=1; Max-Age=1"));
        assert!(sent(&jar).is_some());
        if let Ok(mut cookies) = jar.cookies.lock()
            && let Some(stored) = cookies.get_mut("gone")
        {
            stored.expires_at = Some(Instant::now() - Duration::from_secs(1));
        }
        assert_eq!(sent(&jar), None);
    }

    #[test]
    fn a_jar_caps_a_huge_max_age_instead_of_overflowing() {
        let jar = CookieJar::default();
        jar.store(&HeaderValue::from_static(
            "huge=value; Max-Age=9223372036854775807",
        ));
        assert_eq!(sent(&jar).as_deref(), Some("huge=value"));
        let expiry = jar
            .cookies
            .lock()
            .unwrap_or_else(|error| error.into_inner())["huge"]
            .expires_at
            .expect("a Max-Age cookie expires");
        assert!(expiry <= Instant::now() + MAX_COOKIE_AGE);
    }

    #[test]
    fn a_jar_caps_new_names_but_allows_updates_and_deletions() {
        let jar = CookieJar::default();
        for index in 0..MAX_COOKIE_NAMES {
            jar.store(&HeaderValue::from_str(&format!("cookie_{index}=value")).unwrap());
        }
        jar.store(&HeaderValue::from_static("extra=rejected"));
        assert_eq!(jar.cookies.lock().unwrap().len(), MAX_COOKIE_NAMES);
        assert!(!jar.cookies.lock().unwrap().contains_key("extra"));

        jar.store(&HeaderValue::from_static("cookie_0=updated"));
        assert_eq!(
            jar.cookies.lock().unwrap().get("cookie_0").unwrap().value,
            "updated"
        );
        jar.store(&HeaderValue::from_static("cookie_1=; Max-Age=0"));
        jar.store(&HeaderValue::from_static("extra=accepted"));
        assert_eq!(jar.cookies.lock().unwrap().len(), MAX_COOKIE_NAMES);
        assert!(!jar.cookies.lock().unwrap().contains_key("cookie_1"));
        assert!(jar.cookies.lock().unwrap().contains_key("extra"));
    }

    #[test]
    fn a_jar_reuses_expired_slots_when_storing_new_cookies() {
        let jar = CookieJar::default();
        for index in 0..MAX_COOKIE_NAMES - 1 {
            jar.store(&HeaderValue::from_str(&format!("cookie_{index}=value")).unwrap());
        }
        jar.store(&HeaderValue::from_static("expired=value; Max-Age=1"));
        if let Some(stored) = jar.cookies.lock().unwrap().get_mut("expired") {
            stored.expires_at = Some(Instant::now() - Duration::from_secs(1));
        }
        jar.store(&HeaderValue::from_static("new=accepted"));
        assert_eq!(jar.cookies.lock().unwrap().len(), MAX_COOKIE_NAMES);
        assert!(!jar.cookies.lock().unwrap().contains_key("expired"));
        assert!(jar.cookies.lock().unwrap().contains_key("new"));
    }

    #[tokio::test]
    async fn a_shell_deadline_ends_a_mount_whose_own_clock_is_still_attended() {
        let proxied = Arc::new(Proxied::new(
            Upstream::parse("http://127.0.0.1:8080/panel/").unwrap(),
            &crate::serve::tests::entry("panel", "http://127.0.0.1:8080/panel/"),
            Arc::new(crate::transport::TcpDialer),
        ));
        let shell = Arc::new(AttentionClock::new());
        let policy = UiAttentionPolicy::never()
            .with_idle_timeout(Duration::from_millis(700))
            .with_grace_period(Duration::ZERO);
        let unavailable = proxied.unavailable(shell, policy);
        let attend_mount = async {
            loop {
                tokio::time::sleep(Duration::from_millis(50)).await;
                proxied.attention.attend();
            }
        };
        tokio::select! {
            result = tokio::time::timeout(Duration::from_secs(2), unavailable) => {
                assert!(result.is_ok(), "the shell deadline must cancel even an attended mount");
            }
            () = attend_mount => {}
        }
        assert!(*proxied.revoked.borrow());
        assert_eq!(
            proxied.attention.phase(&policy),
            super::super::attention::Phase::Live
        );
    }

    #[test]
    fn only_a_request_that_asked_to_stop_speaking_http_is_treated_as_one() {
        let mut headers = HeaderMap::new();
        assert_eq!(upgrade_requested(&headers), None);
        // An `Upgrade` nobody listed in `Connection` is advertising, not asking.
        headers.insert(UPGRADE, HeaderValue::from_static("websocket"));
        assert_eq!(upgrade_requested(&headers), None);
        // Browsers send `keep-alive, Upgrade`, so the token has to be found
        // inside the list rather than compared against it.
        headers.insert(CONNECTION, HeaderValue::from_static("keep-alive, Upgrade"));
        assert_eq!(
            upgrade_requested(&headers),
            Some(HeaderValue::from_static("websocket"))
        );
        headers.insert(CONNECTION, HeaderValue::from_static("close"));
        assert_eq!(upgrade_requested(&headers), None);
    }

    #[test]
    fn a_redirect_names_the_path_the_browser_can_reach_rather_than_a_loopback_credential() {
        let upstream = Upstream::parse("http://127.0.0.1:8080/sessionsecret/").unwrap();
        for location in [
            "http://127.0.0.1:8080/sessionsecret/done",
            "/sessionsecret/done",
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(LOCATION, HeaderValue::from_static(location));
            relocate(&mut headers, &upstream, "/s/proxysecret/");
            assert_eq!(headers[LOCATION], "/s/proxysecret/done");
        }
        // Somewhere that is not this session stays exactly as the Provider
        // wrote it.
        let mut headers = HeaderMap::new();
        headers.insert(
            LOCATION,
            HeaderValue::from_static("https://elsewhere.example/x"),
        );
        relocate(&mut headers, &upstream, "/s/proxysecret/");
        assert_eq!(headers[LOCATION], "https://elsewhere.example/x");
    }

    #[test]
    fn redirects_match_whole_base_paths_and_keep_queries_and_fragments() {
        let upstream = Upstream::parse("http://127.0.0.1:8080/sessionsecret/").unwrap();
        for (location, expected) in [
            ("/sessionsecret?step=done", "/s/proxysecret/?step=done"),
            ("/sessionsecret#done", "/s/proxysecret/#done"),
            ("/sessionsecret//done", "/s/proxysecret//done"),
            (
                "http://127.0.0.1:8080/sessionsecret?step=done",
                "/s/proxysecret/?step=done",
            ),
            (
                "http://127.0.0.1:8080/sessionsecret#done",
                "/s/proxysecret/#done",
            ),
            ("/sessionsecret-other/done", "/sessionsecret-other/done"),
            (
                "http://127.0.0.1:8080/sessionsecret-other/done",
                "http://127.0.0.1:8080/sessionsecret-other/done",
            ),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(LOCATION, HeaderValue::from_str(location).unwrap());
            relocate(&mut headers, &upstream, "/s/proxysecret/");
            assert_eq!(headers[LOCATION], expected, "{location}");
        }
        let root = Upstream::parse("http://127.0.0.1:8080/").unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            LOCATION,
            HeaderValue::from_static("//elsewhere.example/done"),
        );
        relocate(&mut headers, &root, "/s/proxysecret/");
        assert_eq!(headers[LOCATION], "//elsewhere.example/done");
    }

    #[test]
    fn a_redirect_never_hands_the_browser_the_announced_query() {
        let upstream =
            Upstream::parse("http://127.0.0.1:9222/takeover/panel?handoff_secret=X").unwrap();
        for (location, expected) in [
            (
                "http://127.0.0.1:9222/takeover/panel/?handoff_secret=X",
                "/s/proxysecret/",
            ),
            (
                "/takeover/panel/?handoff_secret=X&autoconnect=1#top",
                "/s/proxysecret/?autoconnect=1#top",
            ),
            (
                "vnc.html?handoff_secret=X&autoconnect=1",
                "vnc.html?autoconnect=1",
            ),
            // Outside the base path but on the upstream's own address: still
            // where it points, but without the secret.
            (
                "http://127.0.0.1:9222/takeover/login?handoff_secret=X",
                "http://127.0.0.1:9222/takeover/login",
            ),
            (
                "HTTP://127.0.0.1:9222/takeover/login?handoff_secret=X&next=1",
                "HTTP://127.0.0.1:9222/takeover/login?next=1",
            ),
            // Another port is another origin.
            (
                "http://127.0.0.1:92220/?handoff_secret=X",
                "http://127.0.0.1:92220/?handoff_secret=X",
            ),
            // A parameter that only shares the name is the page's own.
            ("vnc.html?handoff_secret=Y", "vnc.html?handoff_secret=Y"),
            // Somewhere else entirely is still not this proxy's business.
            (
                "https://elsewhere.example/?handoff_secret=X",
                "https://elsewhere.example/?handoff_secret=X",
            ),
            (
                "//elsewhere.example/?handoff_secret=X",
                "//elsewhere.example/?handoff_secret=X",
            ),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(LOCATION, HeaderValue::from_str(location).unwrap());
            relocate(&mut headers, &upstream, "/s/proxysecret/");
            assert_eq!(headers[LOCATION], expected, "{location}");
        }
    }

    #[test]
    fn a_request_from_somewhere_that_is_not_this_page_is_refused() {
        let mut headers = HeaderMap::new();
        assert!(origin_allowed(&headers), "a navigation sends no Origin");
        headers.insert(HOST, HeaderValue::from_static("phone.example:8787"));
        headers.insert(ORIGIN, HeaderValue::from_static("null"));
        assert!(origin_allowed(&headers));
        headers.insert(
            ORIGIN,
            HeaderValue::from_static("https://phone.example:8787"),
        );
        assert!(
            origin_allowed(&headers),
            "a TLS terminator in front is the documented shape"
        );
        headers.insert(ORIGIN, HeaderValue::from_static("https://attacker.example"));
        assert!(!origin_allowed(&headers));
    }
}
