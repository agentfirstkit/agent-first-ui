//! Authenticated host control endpoints. Window management belongs to the host.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::extract::{FromRequest, Request};
use axum::http::header::{HeaderValue, LOCATION};
use axum::http::{Method, Response, StatusCode};
use axum::response::IntoResponse;
use prost::Message as _;

use super::attention::{AttentionClock, Phase};
use super::mounts::MountedSession;
use super::proxy::{self, Proxied, Upstream};
use super::{Addressing, ServeState, UiAttentionPolicy, not_found};
use crate::UiAudience;
use crate::session_protocol::requests::RequestResult;
use crate::session_protocol::{
    ProviderEvent, ProviderEvents, SessionEndpoint, SessionEndpointConfig, binary_payload,
};
use crate::socket::Upgrade;
use crate::{Result, UiFailure, UiSecurityPolicy, wire};

/// How long ending a session or taking its snapshot may take in all.
pub(super) const FORWARD_BUDGET: Duration = Duration::from_secs(5);

/// The most a session may answer with: a control reply is one message, and a
/// message is at most a megabyte.
const MAX_REPLY_BYTES: usize = 768 * 1024;

/// How far a countdown's end may drift between two ticks before it is news.
const EXPIRY_TOLERANCE_MS: u64 = 1000;

const SESSION_KEY_PREFIX: &str = "session:";
const SERVER_KEY: &str = "server";

pub(super) async fn respond(
    state: &Arc<ServeState>,
    remainder: &str,
    control_authority: Option<&str>,
    request: Request,
) -> Response<Body> {
    let policy = control_policy();
    if !origin_allowed(request.headers()) {
        return finish(StatusCode::FORBIDDEN.into_response(), &policy);
    }
    let response = match (request.method(), remainder) {
        (&Method::GET, "/") if state.is_link() => direct(state, control_authority).await,
        (&Method::GET, "/control") => return upgrade(state, request).await,
        _ => not_found(),
    };
    finish(response, &policy)
}

fn control_policy() -> UiSecurityPolicy {
    UiSecurityPolicy::isolated().with_content_security_policy(HeaderValue::from_static(
        "default-src 'none'; frame-src 'none'; base-uri 'none'; frame-ancestors 'none'",
    ))
}

/// A direct URL hands off to its sole provider page without a framing shell.
async fn direct(state: &Arc<ServeState>, authority: Option<&str>) -> Response<Body> {
    let Ok((sessions, _phase)) = state.sessions(authority).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let Some(address) = sessions
        .first()
        .and_then(|session| session.address.as_ref())
    else {
        return not_found();
    };
    let Ok(location) = HeaderValue::from_str(&address.proxy_url_secret) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let mut response = StatusCode::TEMPORARY_REDIRECT.into_response();
    response.headers_mut().insert(LOCATION, location);
    response
}

/// The shell may sit behind a TLS terminator. Accept either scheme for its
/// own authority, as the frame proxy does, but never an opaque `null` origin:
/// this page is not sandboxed into an opaque origin.
pub(super) fn origin_allowed(headers: &axum::http::HeaderMap) -> bool {
    use axum::http::header::{HOST, ORIGIN};
    let Some(origin) = headers.get(ORIGIN) else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    headers
        .get(HOST)
        .and_then(|host| host.to_str().ok())
        .is_some_and(|host| {
            origin == format!("http://{host}") || origin == format!("https://{host}")
        })
}

/// The control connection: an endpoint whose Provider is this listener.
///
/// Sessions arrive on it as values, one key each, and the server's own state as
/// one more. The host answers with attendance messages and requests.
pub(super) struct ControlHub {
    endpoint: SessionEndpoint,
    published: Mutex<Published>,
    tickets: AtomicU64,
}

#[derive(Default)]
struct Published {
    /// The newest computation applied; an older one that finishes later is
    /// stale and dropped.
    applied: u64,
    sessions: BTreeMap<String, wire::control::Session>,
    view: Option<wire::control::Server>,
}

impl ControlHub {
    pub(super) fn new() -> (Self, ProviderEvents) {
        // The values are small and change rarely; compressing them would cost
        // more than it saves.
        let (endpoint, events) = SessionEndpoint::new(SessionEndpointConfig {
            compress: false,
            ..SessionEndpointConfig::default()
        });
        (
            Self {
                endpoint,
                published: Mutex::new(Published::default()),
                tickets: AtomicU64::new(0),
            },
            events,
        )
    }

    /// Whether any host is connected now.
    pub(super) fn connected(&self) -> bool {
        self.endpoint
            .roster()
            .values()
            .any(|viewer| viewer.connected)
    }
}

/// Accept the upgrade of the control connection.
async fn upgrade(state: &Arc<ServeState>, request: Request) -> Response<Body> {
    match Upgrade::from_request(request, &()).await {
        Ok(upgrade) => state.control.endpoint.accept(upgrade, false),
        Err(rejection) => rejection.into_response(),
    }
}

fn session_key(session_id: &str) -> String {
    format!("{SESSION_KEY_PREFIX}{session_id}")
}

fn expires_at(now_ms: u64, remaining: Duration) -> u64 {
    now_ms.saturating_add(u64::try_from(remaining.as_millis()).unwrap_or(u64::MAX))
}

/// Describe a mounted session to the host at this tick of its attention clock.
fn control_session(session: &MountedSession, now_ms: u64) -> wire::control::Session {
    use wire::control::session::{self, State};
    let state = match session.phase {
        Phase::Live => State::Live(session::Live {}),
        Phase::Expiring { remaining } => State::Expiring(session::Expiring {
            expires_at_epoch_ms: expires_at(now_ms, remaining),
        }),
        Phase::Dead => State::Dead(session::Dead {}),
    };
    let entry = &session.entry;
    wire::control::Session {
        session_id: entry.session_id.clone(),
        provider_slug: entry.provider_slug.clone(),
        ui_kind_slug: entry.ui_kind_slug.clone(),
        declaration: entry
            .declaration
            .as_ref()
            .map(wire::SurfaceDeclaration::from),
        subject: entry.subject.clone().unwrap_or_default(),
        context: entry.context.clone().unwrap_or_default(),
        waits_for_decision: entry.waits_for_decision,
        state: Some(state),
        mount: session
            .address
            .as_ref()
            .map(|address| wire::control::Mount {
                mount_secret: address.mount_secret.clone(),
                mount_port: address.mount_port.map(u32::from),
            }),
    }
}

/// A countdown end may drift between ticks without the published session changing.
fn same_session(published: &wire::control::Session, fresh: &wire::control::Session) -> bool {
    use wire::control::session::State::Expiring;
    if let (Some(Expiring(old)), Some(Expiring(new))) = (&published.state, &fresh.state)
        && old.expires_at_epoch_ms.abs_diff(new.expires_at_epoch_ms) < EXPIRY_TOLERANCE_MS
    {
        return wire::control::Session {
            state: published.state,
            ..fresh.clone()
        } == *published;
    }
    published == fresh
}

fn same_server(published: &wire::control::Server, fresh: &wire::control::Server) -> bool {
    use wire::control::server::State::Expiring;
    if let (Some(Expiring(old)), Some(Expiring(new))) = (&published.state, &fresh.state)
        && old.expires_at_epoch_ms.abs_diff(new.expires_at_epoch_ms) < EXPIRY_TOLERANCE_MS
    {
        return published.isolation == fresh.isolation;
    }
    published == fresh
}

fn control_server(addressing: &Addressing, phase: Phase, now_ms: u64) -> wire::control::Server {
    use wire::control::server::{self, State};
    let state = match phase {
        Phase::Live => State::Live(server::Live {}),
        Phase::Expiring { remaining } => State::Expiring(server::Expiring {
            expires_at_epoch_ms: expires_at(now_ms, remaining),
        }),
        Phase::Dead => State::Unattended(server::Unattended {}),
    };
    let isolation = match addressing {
        Addressing::Path => server::Isolation::OpaqueOrigin,
        Addressing::PerSession { .. } => server::Isolation::OwnOrigin,
        Addressing::PerPort => server::Isolation::PortOrigin,
    };
    wire::control::Server {
        state: Some(state),
        isolation: isolation as i32,
    }
}

fn published_value(kind: wire::control::published::Kind) -> wire::Payload {
    binary_payload(wire::control::Published { kind: Some(kind) }.encode_to_vec())
}

impl ServeState {
    /// Bring the mount table in line with what is running and publish whatever
    /// differs from the last time. Returns every session as now published.
    pub(super) async fn publish_control(&self) -> Result<Vec<wire::control::Session>> {
        let ticket = self.control.tickets.fetch_add(1, Ordering::SeqCst) + 1;
        let (sessions, phase) = self.sessions(None).await?;
        let now_ms = crate::clock::epoch_millis();
        let fresh: BTreeMap<String, wire::control::Session> = sessions
            .iter()
            .map(|session| control_session(session, now_ms))
            .map(|session| (session.session_id.clone(), session))
            .collect();
        let view = control_server(&self.addressing, phase, now_ms);

        let mut published = crate::lock(&self.control.published);
        if ticket > published.applied {
            published.applied = ticket;
            let endpoint = &self.control.endpoint;
            for (id, session) in &fresh {
                let unchanged = published
                    .sessions
                    .get(id)
                    .is_some_and(|old| same_session(old, session));
                if !unchanged {
                    let _ = endpoint.publish_value(
                        UiAudience::All,
                        &session_key(id),
                        published_value(wire::control::published::Kind::Session(session.clone())),
                    );
                    published.sessions.insert(id.clone(), session.clone());
                }
            }
            let gone: Vec<String> = published
                .sessions
                .keys()
                .filter(|id| !fresh.contains_key(*id))
                .cloned()
                .collect();
            for id in gone {
                let _ = endpoint.clear_value(UiAudience::All, &session_key(&id));
                published.sessions.remove(&id);
            }
            let view_unchanged = published
                .view
                .as_ref()
                .is_some_and(|old| same_server(old, &view));
            if !view_unchanged {
                let _ = endpoint.publish_value(
                    UiAudience::All,
                    SERVER_KEY,
                    published_value(wire::control::published::Kind::Server(view)),
                );
                published.view = Some(view);
            }
        }
        Ok(published.sessions.values().cloned().collect())
    }
}

/// Everything a host says to the server.
pub(super) async fn serve_events(state: Arc<ServeState>, mut events: ProviderEvents) {
    while let Some(event) = events.recv().await {
        match event {
            ProviderEvent::Connected { .. } => {
                let _ = state.publish_control().await;
            }
            ProviderEvent::Message { payload, .. } => attend(&state, &payload).await,
            ProviderEvent::Request {
                participant_id,
                request_id,
                payload,
            } => {
                let state = Arc::clone(&state);
                tokio::spawn(async move {
                    let result = answer(&state, &payload).await;
                    state
                        .control
                        .endpoint
                        .finish_request(&participant_id, &request_id, result);
                });
            }
            _ => {}
        }
    }
}

/// Somebody is here, and these are the sessions they can see.
///
/// One message for both the heartbeat a host sends while it is visible and the
/// button a person presses during a warning, because they are the same claim:
/// there is a person in front of this. What it cannot do is bring a lapsed
/// session back — that is a `reopen` request, one session at a time.
///
/// A body that is malformed renews the server and nothing else. The message
/// itself is the evidence; the list is only ever a refinement of it, and
/// refusing the whole claim over a bad list would let a host bug end a session
/// somebody is watching.
async fn attend(state: &Arc<ServeState>, payload: &wire::Payload) {
    let watching = wire::control::Attend::decode(payload.data.as_slice())
        .map_or_default(|attend| attend.session_ids);
    // Record sessions that arrived while unattended before restarting the clock.
    if state.sessions(None).await.is_err() {
        return;
    }
    state.attend(&watching);
    let _ = state.publish_control().await;
}

fn unknown_session() -> UiFailure {
    crate::codes::CONTROL_SESSION_UNKNOWN.error("this server shows no session with that id")
}

fn upstream_failed(message: &str) -> UiFailure {
    crate::codes::CONTROL_UPSTREAM_FAILED.error(message)
}

async fn answer(state: &Arc<ServeState>, payload: &wire::Payload) -> RequestResult {
    use wire::control::reply::Kind as Reply;
    use wire::control::request::Kind as Ask;

    let request = wire::control::Request::decode(payload.data.as_slice())
        .ok()
        .and_then(|request| request.kind)
        .ok_or_else(|| crate::codes::PROTOCOL_INVALID.error("not a control request"))?;
    // A request is answered against a server that has just looked at the
    // registry, and what that found is published before the answer is sent: a
    // host that asks and then reads its values is never reading older ones.
    let _ = state.publish_control().await;
    let reply = match request {
        Ask::Reopen(reopen) => reopen_session(state, &reopen.session_id).await?,
        Ask::End(end) => {
            forward_to_session(state, &end.session_id, crate::SESSION_END_PATH).await?;
            Reply::Ended(wire::control::reply::Ended {})
        }
        Ask::Snapshot(snapshot) => {
            let body =
                forward_to_session(state, &snapshot.session_id, crate::SESSION_SNAPSHOT_PATH)
                    .await?;
            let snapshot: crate::UiSnapshot = serde_json::from_slice(&body).map_err(|_| {
                upstream_failed("the session answered with something that is not a snapshot")
            })?;
            Reply::Snapshot(wire::control::Snapshot::from(&snapshot))
        }
    };
    Ok(binary_payload(
        wire::control::Reply { kind: Some(reply) }.encode_to_vec(),
    ))
}

/// Put one lapsed session back on the server, with a credential of its own.
async fn reopen_session(
    state: &Arc<ServeState>,
    session_id: &str,
) -> std::result::Result<wire::control::reply::Kind, UiFailure> {
    let entries = state
        .entries()
        .await
        .map_err(|_| upstream_failed("the session registry could not be read"))?;
    if !entries.iter().any(|entry| entry.session_id == session_id) {
        return Err(unknown_session());
    }
    if !state.reopen(session_id) {
        return Err(crate::codes::CONTROL_NO_LAPSE
            .error("this session is not lapsed, so there is nothing to reopen"));
    }
    let sessions = state
        .publish_control()
        .await
        .map_err(|_| upstream_failed("the session could not be mounted again"))?;
    let mount = sessions
        .into_iter()
        .find(|session| session.session_id == session_id)
        .and_then(|session| session.mount)
        .ok_or_else(|| upstream_failed("the session could not be mounted again"))?;
    Ok(wire::control::reply::Kind::Reopened(
        wire::control::reply::Reopened { mount: Some(mount) },
    ))
}

/// Post to one of a session's own reserved routes and return what it answered.
///
/// A live mount is used as it is. An expired one is not needed: ending a
/// session or taking its snapshot is not a use of the view, so the session's
/// address from the registry is reached directly, and no clock is renewed by
/// it.
async fn forward_to_session(
    state: &Arc<ServeState>,
    session_id: &str,
    route: &str,
) -> std::result::Result<Vec<u8>, UiFailure> {
    let _closing = state.closing_request(&Method::POST, route);
    let entries = state
        .entries()
        .await
        .map_err(|_| upstream_failed("the session registry could not be read"))?;
    let entry = entries
        .iter()
        .find(|entry| entry.session_id == session_id)
        .ok_or_else(unknown_session)?;
    let (proxied, attention, policy) = match state.mount_session(session_id) {
        Some(proxied)
            if proxied.registration_id != entry.registration_id
                || proxied.endpoint != entry.endpoint =>
        {
            return Err(unknown_session());
        }
        Some(proxied) => (
            proxied,
            Arc::clone(&state.attention),
            state.attention_policy,
        ),
        None => {
            let upstream = entry
                .endpoint
                .logical_url_secret()
                .ok()
                .as_deref()
                .and_then(Upstream::parse)
                .ok_or_else(|| upstream_failed("the session has no address to reach"))?;
            (
                Arc::new(Proxied::new(
                    upstream,
                    entry,
                    state
                        .resolve
                        .resolve(entry)
                        .map_err(|_| upstream_failed("the session transport is unavailable"))?,
                )),
                Arc::new(AttentionClock::new()),
                UiAttentionPolicy::never(),
            )
        }
    };
    let mut request = Request::new(Body::empty());
    *request.method_mut() = Method::POST;
    let path = format!("/{route}");
    let exchange = async {
        let response = proxy::forward(
            proxied,
            attention,
            policy,
            proxy::Framing::Path {
                mounted_at: "/",
                authority: None,
            },
            &path,
            request,
        )
        .await;
        let status = response.status();
        if !status.is_success() {
            return Err(upstream_failed(&format!("the session answered {status}")));
        }
        to_bytes(response.into_body(), MAX_REPLY_BYTES)
            .await
            .map(|bytes| bytes.to_vec())
            .map_err(|_| upstream_failed("the session's answer could not be carried"))
    };
    // The proxy waits for a Provider's answer as long as its caller does, so
    // this is what bounds an answer the Provider never gives. It is asked first
    // so that a Provider still unreachable when it runs out — the proxy's own
    // connect budget is the same five seconds — is reported as a timeout
    // rather than a refusal.
    tokio::select! {
        biased;
        () = tokio::time::sleep(FORWARD_BUDGET) => Err(crate::codes::CONTROL_TIMEOUT.error("the session did not answer in time",
        )),
        result = exchange => result,
    }
}

fn finish(mut response: Response<Body>, policy: &UiSecurityPolicy) -> Response<Body> {
    policy.apply_headers(response.headers_mut());
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serve::{mounts::MountedAddress, tests::entry};
    use wire::control::session::State;

    fn live() -> MountedSession {
        MountedSession {
            entry: entry("reviewer", "http://127.0.0.1:1/upstream/"),
            phase: Phase::Live,
            address: Some(MountedAddress {
                mount_secret: "mount".to_owned(),
                proxy_url_secret: "http://127.0.0.1:4100/mount/".to_owned(),
                mount_port: Some(4100),
            }),
        }
    }

    #[test]
    fn a_live_session_carries_its_mount_and_no_expiry() {
        let mut session = live();
        session.entry.subject = Some("Review".to_owned());
        session.entry.context = Some("console".to_owned());
        session.entry.waits_for_decision = true;
        let message = control_session(&session, 1_000);
        assert!(matches!(message.state, Some(State::Live(_))));
        let mount = message.mount.unwrap();
        assert_eq!(mount.mount_secret, "mount");
        assert_eq!(mount.mount_port, Some(4100));
        assert_eq!(message.subject, "Review");
        assert_eq!(message.context, "console");
        assert!(message.waits_for_decision);
    }

    #[test]
    fn an_expiring_session_reports_when_it_ends() {
        let session = MountedSession {
            phase: Phase::Expiring {
                remaining: Duration::from_secs(5),
            },
            ..live()
        };
        let message = control_session(&session, 1_000);
        let expiry = |message: wire::control::Session| {
            let Some(State::Expiring(expiring)) = message.state else {
                panic!("the session is expiring");
            };
            expiring.expires_at_epoch_ms
        };
        assert_eq!(expiry(message), 6_000);
        assert_eq!(expiry(control_session(&session, u64::MAX)), u64::MAX);
    }

    #[test]
    fn a_dead_session_is_still_described() {
        let session = MountedSession {
            phase: Phase::Dead,
            address: None,
            ..live()
        };
        let message = control_session(&session, 1_000);
        assert_eq!(message.session_id, session.entry.session_id);
        assert!(matches!(message.state, Some(State::Dead(_))));
        assert!(message.mount.is_none());
    }

    #[test]
    fn expiring_updates_keep_the_published_deadline_until_it_changes_enough() {
        let phase = Phase::Expiring {
            remaining: Duration::from_secs(5),
        };
        let mut mounted = MountedSession { phase, ..live() };
        let published = control_session(&mounted, 1000);
        assert!(same_session(&published, &control_session(&mounted, 1999)));
        assert!(!same_session(&published, &control_session(&mounted, 2000)));
        mounted.entry.subject = Some("Changed".into());
        assert!(!same_session(&published, &control_session(&mounted, 1999)));

        let published = control_server(&Addressing::Path, phase, 1000);
        assert!(same_server(
            &published,
            &control_server(&Addressing::Path, phase, 1999)
        ));
        assert!(!same_server(
            &published,
            &control_server(&Addressing::Path, phase, 2000)
        ));
        assert!(!same_server(
            &published,
            &control_server(&Addressing::PerPort, phase, 1999)
        ));
    }

    #[test]
    fn absent_subject_and_context_are_empty() {
        let message = control_session(&live(), 1_000);
        assert!(message.subject.is_empty());
        assert!(message.context.is_empty());
    }
}
