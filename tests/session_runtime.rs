//! The session runtime through a real hosted WebSocket: what a Provider's
//! handle does to the viewers of a session and what the viewers' frames do to
//! it. The wire's own rules are pinned by `tests/session_transport.rs`; this file is about
//! what the session adds — the viewer list, values and watches, bytes,
//! focus, the window key, and the end of the session.

#![cfg(feature = "web")]
#![allow(clippy::unwrap_used)]

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use agent_first_ui::wire::{self, Frame, frame};
use agent_first_ui::{
    UiAudience, UiBytesPolicy, UiBytesSource, UiExpiry, UiIncoming, UiRuntimeOptions, UiSession,
    UiSessionRuntime, UiSurfaceDeclaration, UiUrlDelivery,
};
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use ws::{Message, WebSocketStream, client_async};

#[path = "support/ws.rs"]
mod ws;

/// Session files use the BLAKE3 hash of the opaque ID as their filename stem.
fn file_key(session_id: &str) -> String {
    blake3::hash(session_id.as_bytes()).to_hex().to_string()
}

const RUNTIME_PATH: &str = "__afui/runtime";
/// The session protocol contract this suite's connections offer.
fn protocol() -> Option<wire::Contract> {
    Some(wire::Contract {
        version: "2.0".into(),
        extensions: Default::default(),
    })
}
const WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Action {
    Inspect { target: String },
}

#[derive(Debug, Serialize)]
struct Reply {
    rows: usize,
}

fn payload(value: &Value) -> wire::Payload {
    wire::Payload {
        encoding: wire::payload::Encoding::Json as i32,
        data: serde_json::to_vec(value).unwrap(),
    }
}

fn json_of(payload: &wire::Payload) -> Value {
    serde_json::from_slice(&payload.data).unwrap()
}

fn unordered(kind: frame::Kind) -> Frame {
    Frame {
        sequence: 0,
        kind: Some(kind),
    }
}

fn ordered(sequence: u64, kind: frame::Kind) -> Frame {
    Frame {
        sequence,
        kind: Some(kind),
    }
}

fn endpoint(access_url: &str) -> (String, String) {
    let authority = access_url
        .strip_prefix("http://")
        .and_then(|rest| rest.split('/').next())
        .unwrap_or_default()
        .to_owned();
    let url = format!(
        "{}{}",
        access_url.replacen("http://", "ws://", 1),
        RUNTIME_PATH
    );
    (authority, url)
}

async fn connect(access_url: &str) -> WebSocketStream {
    let (authority, url) = endpoint(access_url);
    let stream = TcpStream::connect(authority).await.unwrap();
    client_async(url, stream).await.unwrap().0
}

/// A viewer that speaks frames by hand.
struct Viewer {
    socket: WebSocketStream,
    queued: VecDeque<Frame>,
    sequence: u64,
    initial_hosts: wire::Hosts,
}

#[derive(Default)]
struct Hello {
    participant_id: String,
    instance_id: String,
    host: bool,
    window_key: String,
    watch: Vec<String>,
    viewer: Option<Value>,
    /// What a host declares it can distinguish; `Null` declares nothing.
    focus_dispositions: Value,
}

impl Hello {
    fn of(participant_id: &str) -> Self {
        Self {
            participant_id: participant_id.to_owned(),
            instance_id: format!("{participant_id}-instance"),
            ..Self::default()
        }
    }

    fn frame(&self) -> Frame {
        let participant = Some(wire::hello::Participant {
            last_received: 0,
            watch: self.watch.clone(),
            window_key: self.window_key.clone(),
            caller: 0,
            content: self.viewer.as_ref().map(payload),
        });
        let role = if self.host {
            wire::hello::Role::Host(wire::hello::Host {
                participant,
                offer: Some(wire::HostOffer {
                    focus: Some(wire::FocusOffer {
                        dispositions: dispositions_to_wire(&self.focus_dispositions),
                    }),
                    open_external: None,
                }),
            })
        } else {
            wire::hello::Role::Viewer(wire::hello::Viewer {
                participant,
                panel: String::new(),
                locale: String::new(),
                implements: None,
            })
        };
        unordered(frame::Kind::Hello(wire::Hello {
            protocol: protocol(),
            participant_id: self.participant_id.clone(),
            instance_id: self.instance_id.clone(),
            role: Some(role),
        }))
    }
}

/// A disposition word as the wire numbers it; a word this protocol does not
/// have is a number no build knows.
fn disposition_number(word: &str) -> i32 {
    match word {
        "" | "default" => wire::Disposition::Default as i32,
        "new" => wire::Disposition::New as i32,
        "background" => wire::Disposition::Background as i32,
        _ => 99,
    }
}

fn disposition_word(number: i32) -> &'static str {
    match wire::Disposition::try_from(number) {
        Ok(wire::Disposition::Default) => "default",
        Ok(wire::Disposition::New) => "new",
        Ok(wire::Disposition::Background) => "background",
        Err(_) => "unknown",
    }
}

/// `{"<focus key>": ["new", ...]}` as the hello of a host carries it.
fn dispositions_to_wire(declared: &Value) -> BTreeMap<String, wire::DispositionSet> {
    let Some(declared) = declared.as_object() else {
        return BTreeMap::new();
    };
    declared
        .iter()
        .map(|(key, words)| {
            let dispositions = words
                .as_array()
                .unwrap()
                .iter()
                .map(|word| disposition_number(word.as_str().unwrap()))
                .collect();
            (key.clone(), wire::DispositionSet { dispositions })
        })
        .collect()
}

fn dispositions_json(declared: &BTreeMap<String, wire::DispositionSet>) -> Value {
    Value::Object(
        declared
            .iter()
            .map(|(key, set)| {
                let words: Vec<Value> = set
                    .dispositions
                    .iter()
                    .map(|number| json!(disposition_word(*number)))
                    .collect();
                (key.clone(), Value::Array(words))
            })
            .collect(),
    )
}

/// A focus map as the wire carries it: each value a JSON payload.
fn focus_values(values: Value) -> BTreeMap<String, wire::Payload> {
    values
        .as_object()
        .unwrap()
        .iter()
        .map(|(key, value)| (key.clone(), payload(value)))
        .collect()
}

fn focus_json(values: &BTreeMap<String, wire::Payload>) -> Value {
    Value::Object(
        values
            .iter()
            .map(|(key, value)| (key.clone(), serde_json::from_slice(&value.data).unwrap()))
            .collect(),
    )
}

/// A request to the Provider, as a page opens it.
fn provider_request(request_id: &str, value: &Value) -> frame::Kind {
    frame::Kind::Request(wire::Request {
        request_id: request_id.into(),
        method: Some(wire::request::Method::Provider(wire::ProviderMethod {
            payload: Some(payload(value)),
        })),
    })
}

/// A focus request to the hosts, as a page opens it.
fn focus_request(request_id: &str, panel: &str, values: Value, disposition: &str) -> frame::Kind {
    frame::Kind::Request(wire::Request {
        request_id: request_id.into(),
        method: Some(wire::request::Method::Host(wire::HostMethod {
            method: Some(wire::host_method::Method::Focus(wire::FocusRequest {
                values: focus_values(values),
                panel: panel.into(),
                disposition: disposition_number(disposition),
            })),
        })),
    })
}

/// A focus request a host was handed: the id it travels by on the host's
/// connection, and what the runtime admitted.
fn held_focus(frame: Frame) -> Option<(String, wire::FocusRequest)> {
    match frame.kind {
        Some(frame::Kind::Request(wire::Request {
            request_id,
            method:
                Some(wire::request::Method::Host(wire::HostMethod {
                    method: Some(wire::host_method::Method::Focus(focus)),
                })),
        })) => Some((request_id, focus)),
        _ => None,
    }
}

/// A host's answer to a focus request.
fn focus_answer(request_id: &str, accepted: bool) -> frame::Kind {
    frame::Kind::RequestResult(wire::RequestResult {
        request_id: request_id.into(),
        outcome: Some(wire::request_result::Outcome::Host(
            wire::HostResult::focus(accepted),
        )),
    })
}

/// A request's end as the asker hears it.
fn ended(frame: Frame) -> Option<(String, wire::request_result::Outcome)> {
    match frame.kind {
        Some(frame::Kind::RequestResult(result)) => {
            Some((result.request_id, result.outcome.unwrap()))
        }
        _ => None,
    }
}

impl Viewer {
    async fn start(socket: WebSocketStream, hello: &Hello) -> Self {
        let mut viewer = Self {
            socket,
            queued: VecDeque::new(),
            sequence: 0,
            initial_hosts: wire::Hosts::default(),
        };
        viewer.send(hello.frame()).await;
        viewer
            .next(|frame| matches!(frame.kind, Some(frame::Kind::Welcome(_))).then_some(()))
            .await;
        viewer.initial_hosts = viewer
            .next(|frame| match frame.kind {
                Some(frame::Kind::Hosts(hosts)) => Some(hosts),
                _ => None,
            })
            .await;
        viewer
            .next(|frame| matches!(frame.kind, Some(frame::Kind::Synced(_))).then_some(()))
            .await;
        viewer
    }

    async fn open(access_url: &str, participant_id: &str) -> Self {
        Self::start(connect(access_url).await, &Hello::of(participant_id)).await
    }

    async fn open_with(access_url: &str, hello: &Hello) -> Self {
        Self::start(connect(access_url).await, hello).await
    }

    async fn send(&mut self, frame: Frame) {
        let bytes = wire::encode_batch(&[frame]);
        self.socket.send(Message::Binary(bytes)).await.unwrap();
    }

    /// Send an ordered frame, numbering it.
    async fn send_ordered(&mut self, kind: frame::Kind) {
        self.sequence += 1;
        self.send(ordered(self.sequence, kind)).await;
    }

    /// The next frame `pick` accepts, within five seconds; others are skipped.
    async fn next<T>(&mut self, pick: impl Fn(Frame) -> Option<T>) -> T {
        tokio::time::timeout(WAIT, async {
            loop {
                while let Some(frame) = self.queued.pop_front() {
                    if let Some(found) = pick(frame) {
                        return found;
                    }
                }
                let message = self
                    .socket
                    .next()
                    .await
                    .expect("the socket stays open")
                    .unwrap();
                if let Message::Binary(bytes) = message {
                    self.queued.extend(wire::decode_batch(&bytes).unwrap());
                }
            }
        })
        .await
        .expect("the frame arrives")
    }

    /// The next frame `pick` accepts, if one arrives within `wait`.
    async fn next_within<T>(
        &mut self,
        wait: Duration,
        pick: impl Fn(Frame) -> Option<T>,
    ) -> Option<T> {
        tokio::time::timeout(wait, async {
            loop {
                while let Some(frame) = self.queued.pop_front() {
                    if let Some(found) = pick(frame) {
                        return Some(found);
                    }
                }
                match self.socket.next().await {
                    Some(Ok(Message::Binary(bytes))) => {
                        self.queued.extend(wire::decode_batch(&bytes).unwrap());
                    }
                    Some(Ok(_)) => {}
                    _ => return None,
                }
            }
        })
        .await
        .ok()
        .flatten()
    }

    async fn value(&mut self, key: &str) -> Value {
        self.next(|frame| match frame.kind {
            Some(frame::Kind::Value(value)) if value.key == key => {
                Some(json_of(&value.payload.unwrap()))
            }
            _ => None,
        })
        .await
    }

    /// The next value of `key` in one namespace: the shared one, or the
    /// watched one.
    async fn value_in(&mut self, key: &str, watched: bool) -> Value {
        self.next(|frame| match frame.kind {
            Some(frame::Kind::Value(value)) if value.key == key && value.watched == watched => {
                Some(json_of(&value.payload.unwrap()))
            }
            _ => None,
        })
        .await
    }

    /// Open a connection and return, with it, every value the session sent
    /// before it said the sync was complete.
    async fn open_with_sync(access_url: &str, hello: &Hello) -> (Self, Vec<wire::Value>) {
        let mut viewer = Self {
            socket: connect(access_url).await,
            queued: VecDeque::new(),
            sequence: 0,
            initial_hosts: wire::Hosts::default(),
        };
        viewer.send(hello.frame()).await;
        let mut values = Vec::new();
        loop {
            let frame = viewer
                .next(|frame| match frame.kind {
                    Some(frame::Kind::Value(_) | frame::Kind::Synced(_)) => Some(frame),
                    _ => None,
                })
                .await;
            match frame.kind {
                Some(frame::Kind::Value(value)) => values.push(value),
                _ => return (viewer, values),
            }
        }
    }

    async fn message(&mut self) -> Value {
        self.next(|frame| match frame.kind {
            Some(frame::Kind::Message(message)) => Some(json_of(&message.payload.unwrap())),
            _ => None,
        })
        .await
    }

    async fn rejected(&mut self) -> wire::Rejected {
        self.next(|frame| match frame.kind {
            Some(frame::Kind::Rejected(rejected)) => Some(rejected),
            _ => None,
        })
        .await
    }

    async fn watch(&mut self, keys: &[&str]) {
        self.send(unordered(frame::Kind::Watch(wire::Watch {
            keys: keys.iter().map(|key| (*key).to_owned()).collect(),
        })))
        .await;
    }

    async fn set_value(&mut self, key: &str, version: u64, value: Option<&Value>) {
        self.send(unordered(frame::Kind::Value(wire::Value {
            key: key.to_owned(),
            version,
            cleared: value.is_none(),
            payload: value.map(payload),
            watched: false,
        })))
        .await;
    }
}

async fn live_session() -> (agent_first_ui::ActiveUiSession<()>, UiSessionRuntime) {
    live_session_with(UiRuntimeOptions::default()).await
}

async fn live_session_with(
    options: UiRuntimeOptions,
) -> (agent_first_ui::ActiveUiSession<()>, UiSessionRuntime) {
    let (session, runtime) = UiSession::<()>::new("inspector", "console")
        .unwrap()
        .with_runtime_options(options)
        .unwrap();
    let active = session
        .serve(Router::new(), UiUrlDelivery::new(UiExpiry::Never))
        .await
        .unwrap();
    (active, runtime)
}

async fn http_get(url: &str) -> (u16, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let rest = url.strip_prefix("http://").unwrap();
    let (authority, path) = rest.split_once('/').unwrap();
    let mut stream = TcpStream::connect(authority).await.unwrap();
    stream
        .write_all(
            format!("GET /{path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).await.unwrap();
    let response = String::from_utf8_lossy_owned(bytes);
    let status = response
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or_default();
    (status, response)
}

async fn within<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(WAIT, future).await.unwrap()
}

/// The next request the Provider receives; a viewer starting from nothing is
/// reported first and is not what these tests look at.
async fn next_request(runtime: &UiSessionRuntime) -> agent_first_ui::UiRequest {
    loop {
        match within(runtime.recv()).await.unwrap().unwrap() {
            UiIncoming::Request(request) => return request,
            UiIncoming::ParticipantRestarted { .. } | UiIncoming::ParticipantFellBehind { .. } => {}
            UiIncoming::Message(_) | UiIncoming::ParticipantRefused(_) => {
                panic!("expected a request")
            }
        }
    }
}

#[tokio::test]
async fn a_socket_without_hello_closes_when_its_session_ends() {
    let host = agent_first_ui::UiHost::bind_local().await.unwrap();
    let (session, _runtime) = UiSession::<()>::new("inspector", "console")
        .unwrap()
        .with_runtime()
        .unwrap();
    let active = host
        .attach(session, Router::new(), UiExpiry::Never)
        .unwrap();
    let mut socket = connect(active.access_url()).await;
    drop(active);
    let closed = tokio::time::timeout(Duration::from_secs(1), socket.next())
        .await
        .expect("ending a session must release sockets that never send hello");
    assert!(matches!(closed, None | Some(Err(_) | Ok(Message::Close))));
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_socket_without_hello_has_a_deadline_while_the_session_stays_open() {
    let host = agent_first_ui::UiHost::bind_local().await.unwrap();
    let (session, _runtime) = UiSession::<()>::new("inspector", "console")
        .unwrap()
        .with_runtime()
        .unwrap();
    let active = host
        .attach(session, Router::new(), UiExpiry::Never)
        .unwrap();
    let mut socket = connect(active.access_url()).await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(11)).await;
    tokio::time::resume();
    let closed = tokio::time::timeout(Duration::from_secs(1), socket.next())
        .await
        .expect("a silent upgraded socket must expire while its session remains open");
    assert!(matches!(closed, None | Some(Err(_) | Ok(Message::Close))));
    assert_eq!(host.session_count(), 1);
    drop(active);
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn values_requests_and_messages_cross_only_inside_the_afui_envelope() {
    let (active, runtime) = live_session().await;
    let mut viewer = Viewer::open(active.access_url(), "viewer-envelope").await;

    // A value for everyone reaches the viewer as the Provider published it.
    runtime
        .publish_value(UiAudience::All, "state", &json!({"phase": "ready"}))
        .unwrap();
    assert_eq!(viewer.value("state").await, json!({"phase": "ready"}));
    runtime
        .send_message(UiAudience::All, &json!({"note": "hello"}))
        .unwrap();
    assert_eq!(viewer.message().await, json!({"note": "hello"}));

    // A request carries only the page's payload; its identity is AFUI's.
    viewer
        .send_ordered(provider_request(
            "q1",
            &json!({"type": "inspect", "target": "disk"}),
        ))
        .await;
    let request = next_request(&runtime).await;
    assert_eq!(request.participant_id(), "viewer-envelope");
    assert_eq!(
        request.payload::<Action>().unwrap(),
        Action::Inspect {
            target: "disk".into()
        }
    );
    request.progress(&json!({"step": 1})).unwrap();
    request.finish(&Reply { rows: 3 }).unwrap();
    let progress = viewer
        .next(|frame| match frame.kind {
            Some(frame::Kind::RequestProgress(progress)) => Some(progress),
            _ => None,
        })
        .await;
    assert_eq!(progress.request_id, "q1");
    assert_eq!(json_of(&progress.payload.unwrap()), json!({"step": 1}));
    let (_, done) = viewer.next(ended).await;
    let wire::request_result::Outcome::Provider(done) = done else {
        panic!("an answer");
    };
    assert_eq!(json_of(&done.payload.unwrap()), json!({"rows": 3}));
}

#[tokio::test]
async fn a_payload_of_the_wrong_shape_is_the_providers_to_refuse() {
    let (active, runtime) = live_session().await;
    let mut viewer = Viewer::open(active.access_url(), "viewer-wrong").await;
    viewer
        .send_ordered(provider_request("q1", &json!({"type": "unheard-of"})))
        .await;
    let request = next_request(&runtime).await;
    let failure = request.payload::<Action>().unwrap_err();
    assert_eq!(failure.code(), "ui_payload_invalid");
    request.fail(failure).unwrap();
    let (_, failed) = viewer.next(ended).await;
    let wire::request_result::Outcome::Error(failed) = failed else {
        panic!("a failure");
    };
    assert_eq!(failed.code, "ui_payload_invalid");
}

#[tokio::test]
async fn a_request_dropped_unanswered_fails_instead_of_hanging() {
    let (active, runtime) = live_session().await;
    let mut viewer = Viewer::open(active.access_url(), "viewer-abandon").await;
    viewer
        .send_ordered(provider_request("q1", &json!({})))
        .await;
    drop(next_request(&runtime).await);
    let (_, failed) = viewer.next(ended).await;
    let wire::request_result::Outcome::Error(failed) = failed else {
        panic!("a failure");
    };
    assert_eq!(failed.code, "ui_request_abandoned");
}

#[tokio::test]
async fn offered_bytes_are_bounded_served_and_revoked_by_afui() {
    let session = UiSession::<()>::new("inspector", "bytes_view").unwrap();
    let (session, runtime) = session
        .with_runtime_options(UiRuntimeOptions {
            bytes_policy: Some(UiBytesPolicy::new(8, ["image/png"])),
            ..UiRuntimeOptions::default()
        })
        .unwrap();
    let offer = runtime
        .offer_bytes(UiBytesSource::Memory(b"tiny".to_vec().into()), "image/png")
        .unwrap();
    let reference = offer.reference();
    assert_eq!(reference.media_type, "image/png");
    assert_eq!(reference.size_bytes, Some(4));
    assert!(matches!(
        runtime.offer_bytes(UiBytesSource::Memory(b"<p>".to_vec().into()), "text/html"),
        Err(agent_first_ui::Error::SessionRuntimeBlobRejected { .. })
    ));
    assert!(matches!(
        runtime.offer_bytes(UiBytesSource::Memory(vec![0; 9].into()), "image/png"),
        Err(agent_first_ui::Error::SessionRuntimeBlobRejected { .. })
    ));

    let active = session
        .serve(Router::new(), UiUrlDelivery::new(UiExpiry::Never))
        .await
        .unwrap();
    let url = format!("{}{}", active.access_url(), reference.url.as_ref().unwrap());
    let (status, response) = http_get(&url).await;
    assert_eq!(status, 200, "{response}");
    let lower = response.to_ascii_lowercase();
    assert!(lower.contains("content-type: image/png"));
    assert!(lower.contains("cache-control: no-store"));
    assert!(response.ends_with("tiny"));

    drop(offer);
    assert_eq!(http_get(&url).await.0, 404);
}

#[tokio::test]
async fn an_offered_file_reports_its_size_and_a_missing_one_is_not_found() {
    let session = UiSession::<()>::new("inspector", "file_view").unwrap();
    let (_session, runtime) = session
        .with_runtime_options(UiRuntimeOptions {
            bytes_policy: Some(UiBytesPolicy::new(1024, ["image/png"])),
            ..UiRuntimeOptions::default()
        })
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("real.bin"), [7_u8; 100]).unwrap();

    let offer = runtime
        .offer_file(
            directory.path(),
            std::path::Path::new("real.bin"),
            "image/png",
        )
        .unwrap();
    assert_eq!(offer.reference().size_bytes, Some(100));

    // The file is there but its type is not admitted: the refusal carries the
    // file's real size, not zero.
    match runtime.offer_file(
        directory.path(),
        std::path::Path::new("real.bin"),
        "text/html",
    ) {
        Err(agent_first_ui::Error::SessionRuntimeBlobRejected { size_bytes, .. }) => {
            assert_eq!(size_bytes, 100);
        }
        other => panic!("expected a rejected blob, got {:?}", other.map(|_| ())),
    }

    // A file that is not there is not found, not over a limit.
    match runtime.offer_file(
        directory.path(),
        std::path::Path::new("absent.bin"),
        "image/png",
    ) {
        Err(agent_first_ui::Error::SessionRuntimeRefused { code, .. }) => {
            assert_eq!(code, "ui_bytes_not_found");
        }
        other => panic!("expected not found, got {:?}", other.map(|_| ())),
    }

    // A file that is there but over the bound is rejected with its real size.
    std::fs::write(directory.path().join("big.bin"), [7_u8; 2048]).unwrap();
    match runtime.offer_file(
        directory.path(),
        std::path::Path::new("big.bin"),
        "image/png",
    ) {
        Err(agent_first_ui::Error::SessionRuntimeBlobRejected {
            size_bytes,
            max_bytes,
            ..
        }) => {
            assert_eq!((size_bytes, max_bytes), (2048, 1024));
        }
        other => panic!("expected a rejected blob, got {:?}", other.map(|_| ())),
    }
}

#[tokio::test]
async fn a_runtime_without_a_bytes_policy_offers_nothing() {
    let (_active, runtime) = live_session().await;
    assert!(matches!(
        runtime.offer_bytes(UiBytesSource::Memory(b"x".to_vec().into()), "image/png"),
        Err(agent_first_ui::Error::SessionRuntimeBlobsDisabled)
    ));
}

async fn union_becomes(runtime: &UiSessionRuntime, expected: &[&str]) {
    let mut watched = runtime.subscribe_watched();
    let expected: std::collections::BTreeSet<String> =
        expected.iter().map(|key| (*key).to_string()).collect();
    within(watched.wait_for(|keys| **keys == expected))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_watched_key_receives_its_value_and_an_unwatched_one_does_not() {
    let (active, runtime) = live_session().await;
    let mut viewer = Viewer::open(active.access_url(), "viewer-watch").await;
    viewer.watch(&["alpha"]).await;
    union_becomes(&runtime, &["alpha"]).await;
    runtime
        .publish_value(UiAudience::Watching("alpha".into()), "alpha", &json!(1))
        .unwrap();
    runtime
        .publish_value(UiAudience::Watching("beta".into()), "beta", &json!(2))
        .unwrap();
    assert_eq!(viewer.value("alpha").await, json!(1));
    assert!(
        viewer
            .next_within(Duration::from_millis(300), |frame| match frame.kind {
                Some(frame::Kind::Value(value)) if value.key == "beta" => Some(()),
                _ => None,
            })
            .await
            .is_none()
    );
}

#[tokio::test]
async fn a_key_watched_later_receives_the_retained_value_at_once() {
    let (active, runtime) = live_session().await;
    let mut viewer = Viewer::open(active.access_url(), "viewer-late").await;
    let mut other = Viewer::open(active.access_url(), "viewer-other").await;
    other.watch(&["alpha"]).await;
    union_becomes(&runtime, &["alpha"]).await;
    runtime
        .publish_value(
            UiAudience::Watching("alpha".into()),
            "alpha",
            &json!("kept"),
        )
        .unwrap();
    assert_eq!(other.value("alpha").await, json!("kept"));
    viewer.watch(&["alpha"]).await;
    assert_eq!(viewer.value("alpha").await, json!("kept"));
}

#[tokio::test]
async fn the_provider_sees_the_union_and_loses_a_key_when_its_only_participant_leaves() {
    let (active, runtime) = live_session().await;
    runtime.set_participant_grace(Duration::from_millis(100));
    let mut first = Viewer::open(active.access_url(), "viewer-one").await;
    let mut second = Viewer::open(active.access_url(), "viewer-two").await;
    first.watch(&["a", "b"]).await;
    second.watch(&["b", "c"]).await;
    union_becomes(&runtime, &["a", "b", "c"]).await;
    drop(first);
    union_becomes(&runtime, &["b", "c"]).await;
    second.watch(&[]).await;
    union_becomes(&runtime, &[]).await;
}

/// A shared and a watched value of one key are two namespaces with different
/// lifetimes: each reaches only its own reader, revoking the last watch
/// collects the watched value and leaves the shared one, and the shared one is
/// sent again to the viewer when it comes back.
#[tokio::test]
async fn shared_and_watched_values_of_one_key_live_apart() {
    let (active, runtime) = live_session().await;
    runtime
        .publish_value(UiAudience::All, "shelf", &json!({"shared": 1}))
        .unwrap();
    let mut viewer = Viewer::open(active.access_url(), "viewer-shelf").await;
    viewer.watch(&["shelf"]).await;
    union_becomes(&runtime, &["shelf"]).await;
    runtime
        .publish_value(
            UiAudience::Watching("shelf".into()),
            "shelf",
            &json!({"watched": 1}),
        )
        .unwrap();
    assert_eq!(viewer.value_in("shelf", true).await, json!({"watched": 1}));
    runtime
        .publish_value(UiAudience::All, "shelf", &json!({"shared": 2}))
        .unwrap();
    assert_eq!(viewer.value_in("shelf", false).await, json!({"shared": 2}));

    // Revoking the only watch collects the watched value, and only it.
    viewer.watch(&[]).await;
    union_becomes(&runtime, &[]).await;
    drop(viewer);

    // The same viewer comes back as a new instance: the sync carries the shared
    // value and nothing from the watched namespace.
    let hello = Hello {
        instance_id: "viewer-shelf-reloaded".into(),
        ..Hello::of("viewer-shelf")
    };
    let (mut again, synced) = Viewer::open_with_sync(active.access_url(), &hello).await;
    let shelf: Vec<(bool, Value)> = synced
        .iter()
        .filter(|value| value.key == "shelf")
        .map(|value| (value.watched, json_of(value.payload.as_ref().unwrap())))
        .collect();
    assert_eq!(shelf, [(false, json!({"shared": 2}))]);

    // Watching the key again finds nothing kept for it in the watched
    // namespace.
    again.watch(&["shelf"]).await;
    union_becomes(&runtime, &["shelf"]).await;
    assert!(
        again
            .next_within(Duration::from_millis(300), |frame| match frame.kind {
                Some(frame::Kind::Value(value)) if value.key == "shelf" && value.watched => {
                    Some(())
                }
                _ => None,
            })
            .await
            .is_none()
    );
}

#[tokio::test]
async fn a_watch_set_over_the_limit_is_refused_and_the_old_set_stays() {
    let (active, runtime) = live_session().await;
    let mut viewer = Viewer::open(active.access_url(), "viewer-limit").await;
    viewer.watch(&["a"]).await;
    union_becomes(&runtime, &["a"]).await;
    let too_many: Vec<String> = (0..1025).map(|n| format!("k{n}")).collect();
    viewer
        .send(unordered(frame::Kind::Watch(wire::Watch {
            keys: too_many,
        })))
        .await;
    assert_eq!(
        viewer.rejected().await.error.unwrap().code,
        "ui_limit_exceeded"
    );
    union_becomes(&runtime, &["a"]).await;
}

#[tokio::test]
async fn participant_values_reach_the_provider_per_participant_and_vanish_when_it_leaves() {
    let (active, runtime) = live_session().await;
    runtime.set_participant_grace(Duration::from_millis(100));
    let mut values = runtime.subscribe_participant_values();
    let mut one = Viewer::open(active.access_url(), "viewer-one").await;
    let mut two = Viewer::open(active.access_url(), "viewer-two").await;
    one.set_value("size", 1, Some(&json!({"w": 10}))).await;
    two.set_value("size", 1, Some(&json!({"w": 20}))).await;
    within(values.wait_for(|table| table.get("size").is_some_and(|entries| entries.len() == 2)))
        .await
        .unwrap();
    {
        let table = values.borrow();
        let mut seen: Vec<(String, Value)> = table["size"]
            .iter()
            .map(|entry| {
                let agent_first_ui::UiPayload::Json(value) = &entry.payload else {
                    panic!("expected JSON");
                };
                (entry.participant_id.clone(), value.clone())
            })
            .collect();
        seen.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            seen,
            [
                ("viewer-one".to_owned(), json!({"w": 10})),
                ("viewer-two".to_owned(), json!({"w": 20}))
            ]
        );
    }
    drop(one);
    within(values.wait_for(|table| table.get("size").is_some_and(|entries| entries.len() == 1)))
        .await
        .unwrap();
    two.set_value("size", 2, None).await;
    within(values.wait_for(|table| table.is_empty()))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_participant_value_over_the_limit_is_refused_and_the_rest_stand() {
    let (active, runtime) = live_session().await;
    let mut values = runtime.subscribe_participant_values();
    let mut viewer = Viewer::open(active.access_url(), "viewer-big").await;
    viewer.set_value("ok", 1, Some(&json!(1))).await;
    viewer
        .set_value("big", 2, Some(&json!("x".repeat(5000))))
        .await;
    assert_eq!(
        viewer.rejected().await.error.unwrap().code,
        "ui_limit_exceeded"
    );
    within(values.wait_for(|table| table.contains_key("ok")))
        .await
        .unwrap();
    assert!(!values.borrow().contains_key("big"));
}

#[tokio::test]
async fn input_frame_updates_registry_and_runtime_and_throttles_disk_writes() {
    let (active, runtime) = live_session().await;
    let session_id = active.metadata().session_id.as_str().to_owned();
    let mut viewer = Viewer::open(active.access_url(), "viewer-input").await;

    assert_eq!(runtime.last_input_epoch_ms(), None);
    let entry_file = agent_first_ui::sessions_directory()
        .unwrap()
        .join(format!("{}.json", file_key(&session_id)));
    let initial_entry: agent_first_ui::UiSessionEntry =
        serde_json::from_slice(&std::fs::read(&entry_file).unwrap()).unwrap();
    assert_eq!(initial_entry.last_input_epoch_ms, None);

    viewer
        .send(unordered(frame::Kind::ParticipantActive(
            wire::ParticipantActive {},
        )))
        .await;
    let mut observed_epoch = None;
    for _ in 0..50 {
        if let Some(epoch) = runtime.last_input_epoch_ms() {
            observed_epoch = Some(epoch);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let observed_epoch = observed_epoch.expect("runtime must observe input");
    assert!(observed_epoch > 0);

    let updated_entry: agent_first_ui::UiSessionEntry =
        serde_json::from_slice(&std::fs::read(&entry_file).unwrap()).unwrap();
    assert_eq!(updated_entry.last_input_epoch_ms, Some(observed_epoch));
    assert_eq!(
        updated_entry.announced_at_epoch_ms,
        initial_entry.announced_at_epoch_ms
    );

    // A canary in the entry shows whether a second input rewrites the file.
    let mut canary_entry = updated_entry.clone();
    canary_entry.subject = Some("canary-subject".into());
    std::fs::write(&entry_file, serde_json::to_vec(&canary_entry).unwrap()).unwrap();
    viewer
        .send(unordered(frame::Kind::ParticipantActive(
            wire::ParticipantActive {},
        )))
        .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let post_entry: agent_first_ui::UiSessionEntry =
        serde_json::from_slice(&std::fs::read(&entry_file).unwrap()).unwrap();
    assert_eq!(
        post_entry.subject,
        Some("canary-subject".into()),
        "file must not be rewritten within 10s"
    );
}

#[tokio::test]
async fn a_second_connection_with_the_same_participant_identity_replaces_the_first() {
    let (active, _runtime) = live_session().await;
    let mut first = Viewer::open(active.access_url(), "preplaced0001").await;
    let _second = Viewer::open(active.access_url(), "preplaced0001").await;
    let reason = first
        .next(|frame| match frame.kind {
            Some(frame::Kind::Closed(closed)) => Some(closed.error.unwrap_or_default().code),
            _ => None,
        })
        .await;
    assert_eq!(reason, "ui_participant_replaced");
}

async fn listed(runtime: &UiSessionRuntime, ids: &[&str]) {
    let mut viewers = runtime.subscribe_participants();
    within(viewers.wait_for(|list| {
        let mut present: Vec<&str> = list.keys().map(String::as_str).collect();
        present.sort_unstable();
        present == ids
    }))
    .await
    .unwrap();
}

#[tokio::test]
async fn a_connected_participant_is_listed_with_its_hello() {
    let (active, runtime) = live_session().await;
    let hello = Hello {
        viewer: Some(json!({"capabilities": ["tables"]})),
        ..Hello::of("viewer-hello")
    };
    let _viewer = Viewer::open_with(active.access_url(), &hello).await;
    listed(&runtime, &["viewer-hello"]).await;
    let viewers = runtime.subscribe_participants().borrow().clone();
    let viewer = &viewers["viewer-hello"];
    assert_eq!(viewer.content, json!({"capabilities": ["tables"]}));
    assert!(viewer.connected);
    assert!(!viewer.role.is_host());
}

#[tokio::test]
async fn visibility_is_reported_separately_from_provider_content_and_values() {
    let (active, runtime) = live_session().await;
    let mut raw = Viewer::open_with(
        active.access_url(),
        &Hello {
            viewer: Some(json!("application-owned string")),
            ..Hello::of("reviewer")
        },
    )
    .await;
    let mut roster = runtime.subscribe_participants();
    let values = runtime.subscribe_participant_values();
    let before = values.borrow().clone();
    within(roster.wait_for(|roster| {
        roster.get("reviewer").is_some_and(|viewer| {
            viewer.content == "application-owned string"
                && viewer.visibility == agent_first_ui::UiParticipantVisibility::Unknown
        })
    }))
    .await
    .unwrap();
    raw.send(unordered(frame::Kind::Visibility(wire::Visibility {
        state: wire::visibility::State::Visible as i32,
    })))
    .await;
    within(roster.wait_for(|roster| {
        roster["reviewer"].visibility == agent_first_ui::UiParticipantVisibility::Visible
    }))
    .await
    .unwrap();
    assert_eq!(*values.borrow(), before);

    let content =
        json!({"caller": "program", "visibility": "hidden", "implements": {"version": "1.0"}});
    let _spoofed = Viewer::open_with(
        active.access_url(),
        &Hello {
            viewer: Some(content.clone()),
            ..Hello::of("console")
        },
    )
    .await;
    let roster = within(roster.wait_for(|roster| roster.contains_key("console")))
        .await
        .unwrap();
    let viewer = &roster["console"];
    assert_eq!(viewer.content, content);
    assert_eq!(
        viewer.caller,
        agent_first_ui::operations::UiCallerKind::Person
    );
    assert_eq!(
        viewer.visibility,
        agent_first_ui::UiParticipantVisibility::Unknown
    );
    assert!(matches!(
        viewer.role,
        agent_first_ui::UiParticipantRole::Viewer {
            implements: None,
            ..
        }
    ));
}

#[tokio::test]
async fn reconnecting_within_the_grace_period_never_leaves_the_list_and_grace_ends_it() {
    let (active, runtime) = live_session().await;
    runtime.set_participant_grace(Duration::from_millis(400));
    let first = Viewer::open(active.access_url(), "viewer-grace").await;
    listed(&runtime, &["viewer-grace"]).await;
    drop(first);
    // Dropped, not departed: listed as not connected.
    let mut viewers = runtime.subscribe_participants();
    within(viewers.wait_for(|list| list.get("viewer-grace").is_some_and(|v| !v.connected)))
        .await
        .unwrap();
    let back = Viewer::open(active.access_url(), "viewer-grace").await;
    within(viewers.wait_for(|list| list.get("viewer-grace").is_some_and(|v| v.connected)))
        .await
        .unwrap();
    drop(back);
    listed(&runtime, &[]).await;
}

#[tokio::test]
async fn an_oversized_ordered_message_reports_the_encoded_size() {
    let (_active, runtime) = live_session().await;
    let limit = agent_first_ui::SessionLimits::default().max_frame_bytes;
    let data = vec![0; limit - 1];
    let size = wire::encode_batch(&[Frame {
        sequence: 0,
        kind: Some(frame::Kind::Message(wire::Message {
            payload: Some(wire::Payload {
                encoding: wire::payload::Encoding::Binary as i32,
                data: data.clone(),
            }),
        })),
    }])
    .len();
    assert!(size > limit);
    let error = runtime
        .send_message_raw(
            UiAudience::All,
            &agent_first_ui::UiPayload::Binary(data.into()),
        )
        .unwrap_err();
    assert!(
        matches!(error, agent_first_ui::Error::SessionRuntimeFrameTooLarge {
        size_bytes, max_bytes,
    } if size_bytes == size && max_bytes == limit)
    );
}

#[tokio::test]
async fn a_message_for_one_participant_reaches_only_that_participant() {
    let (active, runtime) = live_session().await;
    let mut one = Viewer::open(active.access_url(), "viewer-one").await;
    let mut two = Viewer::open(active.access_url(), "viewer-two").await;
    listed(&runtime, &["viewer-one", "viewer-two"]).await;
    runtime
        .send_message(
            UiAudience::Participant("viewer-two".into()),
            &json!("for two"),
        )
        .unwrap();
    runtime
        .send_message(UiAudience::All, &json!("for all"))
        .unwrap();
    assert_eq!(two.message().await, json!("for two"));
    assert_eq!(two.message().await, json!("for all"));
    assert_eq!(one.message().await, json!("for all"));
    assert!(matches!(
        runtime.send_message(UiAudience::Participant("nobody".into()), &json!(1)),
        Err(agent_first_ui::Error::SessionRuntimeParticipantUnknown)
    ));
}

#[tokio::test]
async fn a_shared_key_keeps_the_audience_it_was_first_published_to() {
    let (active, runtime) = live_session().await;
    let _viewer = Viewer::open(active.access_url(), "viewer-one").await;
    listed(&runtime, &["viewer-one"]).await;
    runtime
        .publish_value(UiAudience::All, "state", &json!(1))
        .unwrap();
    assert!(matches!(
        runtime.publish_value(UiAudience::Participant("viewer-one".into()), "state", &json!(2)),
        Err(agent_first_ui::Error::SessionRuntimeRefused { code, .. }) if code == "ui_key_audience"
    ));
    // A watched value is its own namespace: the same key is free there.
    runtime
        .publish_value(UiAudience::Watching("state".into()), "state", &json!(3))
        .unwrap();
    // A watched value is published under the key it is watched by.
    assert!(matches!(
        runtime.publish_value(UiAudience::Watching("other".into()), "state", &json!(4)),
        Err(agent_first_ui::Error::SessionRuntimeRefused { code, .. }) if code == "ui_key_audience"
    ));
}

#[tokio::test]
async fn the_gate_holds_messages_until_the_participant_is_started() {
    let (active, runtime) = live_session_with(UiRuntimeOptions {
        gated: true,
        ..UiRuntimeOptions::default()
    })
    .await;
    let mut viewer = Viewer::open(active.access_url(), "viewer-gated").await;
    let UiIncoming::ParticipantRestarted { participant_id } =
        within(runtime.recv()).await.unwrap().unwrap()
    else {
        panic!("a new viewer starts from nothing");
    };
    assert_eq!(participant_id, "viewer-gated");
    runtime
        .send_message(UiAudience::All, &json!("held"))
        .unwrap();
    runtime
        .start_participant("viewer-gated", &json!({"full": true}))
        .unwrap();
    runtime
        .send_message(UiAudience::All, &json!("after"))
        .unwrap();
    assert_eq!(viewer.message().await, json!({"full": true}));
    assert_eq!(viewer.message().await, json!("after"));
}

#[tokio::test]
async fn a_participant_that_falls_behind_keeps_its_values_and_requests_until_its_instance_changes()
{
    let (active, runtime) = live_session().await;
    let mut viewer = Viewer::open(active.access_url(), "reviewer").await;
    assert!(matches!(
        within(runtime.recv()).await.unwrap(),
        Some(UiIncoming::ParticipantRestarted { .. })
    ));
    let mut values = runtime.subscribe_participant_values();
    viewer
        .set_value("selection", 1, Some(&json!("selected")))
        .await;
    within(values.wait_for(|table| table.contains_key("selection")))
        .await
        .unwrap();
    viewer
        .send_ordered(provider_request("held", &json!(1)))
        .await;
    let held = next_request(&runtime).await;

    for index in 0..=agent_first_ui::SessionLimits::default().max_ordered_backlog {
        runtime
            .send_message(UiAudience::Participant("reviewer".into()), &json!(index))
            .unwrap();
    }
    let event = within(runtime.recv()).await.unwrap().unwrap();
    assert!(
        matches!(event, UiIncoming::ParticipantFellBehind { participant_id } if participant_id == "reviewer")
    );
    assert!(values.borrow().contains_key("selection"));
    assert!(!held.is_cancelled());
    held.finish(&json!("done")).unwrap();
    let (id, result) = viewer.next(ended).await;
    assert_eq!(id, "held");
    assert!(matches!(result, wire::request_result::Outcome::Provider(_)));

    viewer
        .send_ordered(provider_request("replaced", &json!(2)))
        .await;
    let mut replaced = next_request(&runtime).await;
    let mut hello = Hello::of("reviewer");
    hello.instance_id = "second-instance".into();
    let _new_viewer = Viewer::open_with(active.access_url(), &hello).await;
    let event = within(runtime.recv()).await.unwrap().unwrap();
    assert!(
        matches!(event, UiIncoming::ParticipantRestarted { participant_id } if participant_id == "reviewer")
    );
    assert!(!values.borrow().contains_key("selection"));
    within(replaced.cancelled()).await;
}

#[tokio::test]
async fn a_participant_answers_a_request_and_only_the_addressed_participant_can() {
    let (active, runtime) = live_session().await;
    let mut one = Viewer::open(active.access_url(), "viewer-one").await;
    let mut two = Viewer::open(active.access_url(), "viewer-two").await;
    listed(&runtime, &["viewer-one", "viewer-two"]).await;
    let mut asked = runtime
        .request("viewer-one", &json!({"q": 1}), Duration::from_secs(10))
        .unwrap();
    let (open, asked_payload) = one
        .next(|frame| match frame.kind {
            Some(frame::Kind::Request(wire::Request {
                request_id,
                method: Some(wire::request::Method::Provider(provider)),
            })) => Some((request_id, provider.payload.unwrap())),
            _ => None,
        })
        .await;
    assert_eq!(json_of(&asked_payload), json!({"q": 1}));
    let answer = |value: Value| {
        frame::Kind::RequestResult(wire::RequestResult {
            request_id: open.clone(),
            outcome: Some(wire::request_result::Outcome::Provider(
                wire::ProviderResult {
                    payload: Some(payload(&value)),
                },
            )),
        })
    };
    // The other viewer cannot answer it.
    two.send_ordered(answer(json!("forged"))).await;
    one.send_ordered(frame::Kind::RequestProgress(wire::RequestProgress {
        request_id: open.clone(),
        payload: Some(payload(&json!("half"))),
    }))
    .await;
    assert_eq!(
        within(asked.recv_progress()).await,
        Some(agent_first_ui::UiPayload::Json(json!("half")))
    );
    one.send_ordered(answer(json!({"a": 1}))).await;
    assert_eq!(within(asked.result()).await.unwrap(), json!({"a": 1}));
}

#[tokio::test]
async fn a_request_fails_when_its_participant_leaves_times_out_or_is_cancelled() {
    let (active, runtime) = live_session().await;
    runtime.set_participant_grace(Duration::from_millis(100));
    let mut viewer = Viewer::open(active.access_url(), "viewer-one").await;
    listed(&runtime, &["viewer-one"]).await;

    let slow = runtime
        .request("viewer-one", &json!(1), Duration::from_millis(200))
        .unwrap();
    assert_eq!(
        within(slow.result()).await.unwrap_err().code(),
        "ui_request_timeout"
    );

    let cancelled = runtime
        .request("viewer-one", &json!(2), Duration::from_secs(10))
        .unwrap();
    let open = viewer
        .next(|frame| match frame.kind {
            Some(frame::Kind::Request(wire::Request {
                request_id,
                method: Some(wire::request::Method::Provider(provider)),
            })) if json_of(provider.payload.as_ref().unwrap()) == json!(2) => Some(request_id),
            _ => None,
        })
        .await;
    cancelled.cancel();
    viewer
        .next(|frame| match frame.kind {
            Some(frame::Kind::RequestCancel(cancel)) if cancel.request_id == open => Some(()),
            _ => None,
        })
        .await;
    assert_eq!(
        within(cancelled.result()).await.unwrap_err().code(),
        "ui_request_cancelled"
    );

    let abandoned = runtime
        .request("viewer-one", &json!(3), Duration::from_secs(10))
        .unwrap();
    drop(viewer);
    assert_eq!(
        within(abandoned.result()).await.unwrap_err().code(),
        "ui_participant_left"
    );

    assert!(matches!(
        runtime.request("viewer-one", &json!(4), Duration::from_secs(1)),
        Err(agent_first_ui::Error::SessionRuntimeParticipantUnknown)
    ));
}

#[tokio::test]
async fn ending_the_session_tells_participants_and_wakes_the_provider() {
    let (active, runtime) = live_session().await;
    let mut viewer = Viewer::open(active.access_url(), "viewer-end").await;
    let receiving = tokio::spawn(async move { runtime.recv().await });
    drop(active);
    let reason = viewer
        .next(|frame| match frame.kind {
            Some(frame::Kind::Closed(closed)) => Some(closed.error.unwrap_or_default().code),
            _ => None,
        })
        .await;
    assert_eq!(reason, "ui_session_ended");
    assert!(within(receiving).await.unwrap().unwrap().is_none());
}

#[tokio::test]
async fn a_host_pushes_focus_and_every_viewer_hears_it() {
    let host = agent_first_ui::UiHost::bind_local().await.unwrap();
    let (session, runtime) = UiSession::<()>::new("inspector", "console")
        .unwrap()
        .with_declaration(UiSurfaceDeclaration {
            contract: "inspector.console".into(),
            requires: agent_first_ui::UiContract::new(agent_first_ui::UiVersion::new(1, 0)),
            cardinality: agent_first_ui::UiSurfaceCardinality::Multiple,
            schemas: Default::default(),
            default_panel: "console".into(),
            panels: vec![
                agent_first_ui::UiPanelDeclaration {
                    id: "console".into(),
                    title: "Console".into(),
                    reads_focus: vec!["inspector:item".into()],
                    requests_focus: vec!["inspector:item".into()],
                },
                agent_first_ui::UiPanelDeclaration {
                    id: "reviewer".into(),
                    title: "Reviewer".into(),
                    reads_focus: vec!["inspector:item".into()],
                    requests_focus: Vec::new(),
                },
            ],
        })
        .unwrap()
        .with_runtime()
        .unwrap();
    let active = host
        .attach(session, Router::new(), UiExpiry::Never)
        .unwrap();
    let mut page = Viewer::open(active.access_url(), "page").await;
    let mut host_viewer = Viewer::open_with(
        active.access_url(),
        &Hello {
            host: true,
            ..Hello::of("host")
        },
    )
    .await;
    listed(&runtime, &["host", "page"]).await;

    // The host pushes focus; the runtime validates it and tells everyone.
    let mut focus = runtime.subscribe_focus();
    host_viewer
        .send(unordered(frame::Kind::Focus(wire::Focus {
            values: focus_values(json!({"inspector:item": "item-42"})),
        })))
        .await;
    within(focus.wait_for(|values| values.contains_key("inspector:item")))
        .await
        .unwrap();
    for viewer in [&mut page, &mut host_viewer] {
        let pushed = viewer
            .next(|frame| match frame.kind {
                Some(frame::Kind::Focus(focus)) => Some(focus.values),
                _ => None,
            })
            .await;
        assert_eq!(focus_json(&pushed), json!({"inspector:item": "item-42"}));
    }
    runtime
        .publish_value(UiAudience::All, "ready", &json!(true))
        .unwrap();
    drop(page);
    let mut resumed = connect(active.access_url()).await;
    resumed
        .send(Message::Binary(wire::encode_batch(&[
            Hello::of("page").frame()
        ])))
        .await
        .unwrap();
    let synced = within(async {
        let mut received = Vec::new();
        while let Some(message) = resumed.next().await {
            let Message::Binary(bytes) = message.unwrap() else {
                continue;
            };
            for frame in wire::decode_batch(&bytes).unwrap() {
                let kind = frame.kind.unwrap();
                let done = matches!(kind, frame::Kind::Synced(_));
                received.push(kind);
                if done {
                    return received;
                }
            }
        }
        panic!("the runtime closed during synchronization");
    })
    .await;
    assert!(matches!(synced.as_slice(), [
        frame::Kind::Welcome(welcome), frame::Kind::Value(value),
        frame::Kind::Focus(focus), frame::Kind::Hosts(offers), frame::Kind::Synced(_),
    ] if !welcome.restarted
        && value.key == "ready"
        && focus_json(&focus.values) == json!({"inspector:item": "item-42"})
        && offers.offers.len() == 1));
    let mut page = Viewer {
        socket: resumed,
        queued: VecDeque::new(),
        sequence: 0,
        initial_hosts: wire::Hosts::default(),
    };

    // An undeclared key is refused and changes nothing.
    host_viewer
        .send(unordered(frame::Kind::Focus(wire::Focus {
            values: focus_values(json!({"inspector:other": 1})),
        })))
        .await;
    assert_eq!(
        host_viewer.rejected().await.error.unwrap().code,
        "ui_focus_invalid"
    );

    // A page asks; the runtime hands the request to the host under an id of
    // its own and the host's answer back to the page under the page's.
    page.send_ordered(focus_request(
        "f1",
        "",
        json!({"inspector:item": "item-7"}),
        "",
    ))
    .await;
    let (held, request) = host_viewer.next(held_focus).await;
    assert_ne!(held, "f1");
    assert_eq!(request.panel, "console");
    host_viewer.send_ordered(focus_answer(&held, true)).await;
    let (id, outcome) = page.next(ended).await;
    assert_eq!(id, "f1");
    assert_eq!(
        outcome,
        wire::request_result::Outcome::Host(wire::HostResult::focus(true))
    );

    // A key the declaration does not let a page request is refused at once.
    page.send_ordered(focus_request(
        "f2",
        "reviewer",
        json!({"inspector:item": "x"}),
        "",
    ))
    .await;
    let (id, outcome) = page.next(ended).await;
    assert_eq!(id, "f2");
    let wire::request_result::Outcome::Error(error) = outcome else {
        panic!("refused");
    };
    assert_eq!(error.code, "ui_focus_invalid");

    // A page that withdraws its request tells the host.
    page.send_ordered(focus_request(
        "f3",
        "",
        json!({"inspector:item": "item-8"}),
        "",
    ))
    .await;
    let (held, _) = host_viewer.next(held_focus).await;
    page.send_ordered(frame::Kind::RequestCancel(wire::RequestCancel {
        request_id: "f3".into(),
    }))
    .await;
    let cancelled = host_viewer
        .next(|frame| match frame.kind {
            Some(frame::Kind::RequestCancel(cancelled)) => Some(cancelled),
            _ => None,
        })
        .await;
    assert_eq!(cancelled.request_id, held);
    drop(active);
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_provider_can_ask_the_host_for_focus_itself() {
    let host = agent_first_ui::UiHost::bind_local().await.unwrap();
    let (session, runtime) = UiSession::<()>::new("inspector", "console")
        .unwrap()
        .with_declaration(UiSurfaceDeclaration {
            contract: "inspector.console".into(),
            requires: agent_first_ui::UiContract::new(agent_first_ui::UiVersion::new(1, 0)),
            cardinality: agent_first_ui::UiSurfaceCardinality::Multiple,
            schemas: Default::default(),
            default_panel: "console".into(),
            panels: vec![agent_first_ui::UiPanelDeclaration {
                id: "console".into(),
                title: "Console".into(),
                reads_focus: vec![],
                requests_focus: vec!["inspector:item".into()],
            }],
        })
        .unwrap()
        .with_runtime()
        .unwrap();
    let active = host
        .attach(session, Router::new(), UiExpiry::Never)
        .unwrap();
    let runtime = std::sync::Arc::new(runtime);
    let mut host_viewer = Viewer::open_with(
        active.access_url(),
        &Hello {
            host: true,
            ..Hello::of("host")
        },
    )
    .await;
    let asking = {
        let runtime = std::sync::Arc::clone(&runtime);
        tokio::spawn(async move {
            runtime
                .request_focus(&[("inspector:item".to_owned(), json!("item-9"))].into())
                .await
        })
    };
    let (held, _) = host_viewer.next(held_focus).await;
    host_viewer.send_ordered(focus_answer(&held, true)).await;
    assert!(within(asking).await.unwrap().unwrap());
    assert_eq!(
        runtime
            .request_focus(&[("inspector:undeclared".to_owned(), json!(1))].into())
            .await
            .unwrap_err()
            .code(),
        "ui_focus_invalid"
    );
    drop(active);
    host.shutdown().await.unwrap();
}

/// A host request whose method no listed host offers ends at once with
/// `ui_request_unsupported`, the same for the Provider's own and a page's.
#[tokio::test]
async fn a_host_request_nobody_offers_is_unsupported() {
    let host = agent_first_ui::UiHost::bind_local().await.unwrap();
    let (session, runtime) = dispositions_session();
    let active = host
        .attach(session, Router::new(), UiExpiry::Never)
        .unwrap();
    let mut page = Viewer::open(active.access_url(), "page").await;
    assert_eq!(
        runtime
            .request_focus(&[("inspector:item".to_owned(), json!("item-9"))].into())
            .await
            .unwrap_err()
            .code(),
        "ui_request_unsupported"
    );
    page.send_ordered(focus_request(
        "f1",
        "",
        json!({"inspector:item": "item-7"}),
        "",
    ))
    .await;
    let (id, outcome) = page.next(ended).await;
    assert_eq!(id, "f1");
    let wire::request_result::Outcome::Error(error) = outcome else {
        panic!("unsupported");
    };
    assert_eq!(error.code, "ui_request_unsupported");
    assert_eq!(error.class, wire::error::Class::Unsupported as i32);
    drop(active);
    host.shutdown().await.unwrap();
}

fn dispositions_session() -> (UiSession<()>, agent_first_ui::UiSessionRuntime) {
    UiSession::<()>::new("inspector", "console")
        .unwrap()
        .with_declaration(UiSurfaceDeclaration {
            contract: "inspector.console".into(),
            requires: agent_first_ui::UiContract::new(agent_first_ui::UiVersion::new(1, 0)),
            cardinality: agent_first_ui::UiSurfaceCardinality::Multiple,
            schemas: Default::default(),
            default_panel: "console".into(),
            panels: vec![agent_first_ui::UiPanelDeclaration {
                id: "console".into(),
                title: "Console".into(),
                reads_focus: vec![],
                requests_focus: vec![
                    "inspector:item".into(),
                    "inspector:other".into(),
                    "inspector:plain".into(),
                ],
            }],
        })
        .unwrap()
        .with_runtime()
        .unwrap()
}

async fn ask_with(
    page: &mut Viewer,
    host: &mut Viewer,
    id: &str,
    key: &str,
    disposition: &str,
) -> String {
    page.send_ordered(focus_request(id, "", json!({ key: 1 }), disposition))
        .await;
    let (held, request) = host.next(held_focus).await;
    host.send_ordered(focus_answer(&held, true)).await;
    page.next(|frame| ended(frame).filter(|(ended, _)| ended == id))
        .await;
    disposition_word(request.disposition).to_owned()
}

#[tokio::test]
async fn a_host_declares_dispositions_and_requests_carry_only_what_it_declared() {
    let host = agent_first_ui::UiHost::bind_local().await.unwrap();
    let (session, runtime) = dispositions_session();
    let active = host
        .attach(session, Router::new(), UiExpiry::Never)
        .unwrap();
    let mut early = Viewer::open(active.access_url(), "early").await;
    assert!(
        early
            .initial_hosts
            .offers
            .iter()
            .all(|offer| offer.focus.is_none())
    );
    let mut host_viewer = Viewer::open_with(
        active.access_url(),
        &Hello {
            host: true,
            focus_dispositions: json!({
                "inspector:item": ["new", "background"],
                "inspector:other": ["new", "teleport"],
            }),
            ..Hello::of("host")
        },
    )
    .await;
    // A viewer that was already connected hears the declaration; one that
    // connects later has it before Synced.
    let announced = early
        .next(|frame| match frame.kind {
            Some(frame::Kind::Hosts(changed)) => changed
                .offers
                .into_iter()
                .find_map(|offer| offer.focus.map(|focus| focus.dispositions)),
            _ => None,
        })
        .await;
    let declared = json!({"inspector:item": ["new", "background"], "inspector:other": ["new"]});
    assert_eq!(dispositions_json(&announced), declared);
    let late = Viewer::open(active.access_url(), "late").await;
    assert_eq!(
        dispositions_json(
            &late
                .initial_hosts
                .offers
                .into_iter()
                .find_map(|offer| offer.focus.map(|focus| focus.dispositions))
                .unwrap()
        ),
        declared
    );

    let mut asked = Vec::new();
    for (id, key, disposition) in [
        ("d1", "inspector:item", "new"),
        ("d2", "inspector:item", "background"),
        ("d3", "inspector:item", ""),
        ("d4", "inspector:item", "default"),
        // Unknown values are answered as the ordinary opening.
        ("d5", "inspector:item", "teleport"),
        // A value the key did not declare is the ordinary opening too.
        ("d6", "inspector:other", "background"),
        ("d7", "inspector:plain", "new"),
    ] {
        asked.push(ask_with(&mut early, &mut host_viewer, id, key, disposition).await);
    }
    assert_eq!(
        asked,
        [
            "new",
            "background",
            "default",
            "default",
            "default",
            "default",
            "default"
        ]
    );

    // The Provider's own ask is always the ordinary opening, whatever the
    // hosts declared.
    let runtime = std::sync::Arc::new(runtime);
    let asking = {
        let runtime = std::sync::Arc::clone(&runtime);
        tokio::spawn(async move {
            runtime
                .request_focus(&[("inspector:item".to_owned(), json!("item-9"))].into())
                .await
        })
    };
    let (held, request) = host_viewer.next(held_focus).await;
    assert_eq!(disposition_word(request.disposition), "default");
    host_viewer.send_ordered(focus_answer(&held, true)).await;
    assert!(within(asking).await.unwrap().unwrap());

    drop(active);
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn one_host_must_offer_the_disposition_for_every_requested_key() {
    let ui_host = agent_first_ui::UiHost::bind_local().await.unwrap();
    let (session, runtime) = dispositions_session();
    let active = ui_host
        .attach(session, Router::new(), UiExpiry::Never)
        .unwrap();
    let url = active.access_url();
    let background = |id: &str, focus_dispositions: Value| Hello {
        host: true,
        focus_dispositions,
        ..Hello::of(id)
    };
    let hello_a = background("host-a", json!({"inspector:item": ["background"]}));
    let hello_b = background("host-b", json!({"inspector:other": ["background"]}));
    let hello_c = background(
        "host-c",
        json!({
            "inspector:item": ["background"], "inspector:other": ["background"],
        }),
    );
    let mut a = Viewer::open_with(url, &hello_a).await;
    let mut b = Viewer::open_with(url, &hello_b).await;
    let mut page = Viewer::open(url, "renderer").await;
    assert_eq!(
        ask_with(&mut page, &mut b, "one", "inspector:other", "background").await,
        "background"
    );

    let both = json!({"inspector:item": 1, "inspector:other": 2});
    page.send_ordered(focus_request("split", "", both.clone(), "background"))
        .await;
    let (held, request) = a.next(held_focus).await;
    assert_eq!(disposition_word(request.disposition), "default");
    assert_eq!(focus_json(&request.values), both);
    a.send_ordered(focus_answer(&held, true)).await;

    let mut c = Viewer::open_with(url, &hello_c).await;
    page.send_ordered(focus_request("whole", "", both.clone(), "background"))
        .await;
    let (held, request) = c.next(held_focus).await;
    assert_eq!(disposition_word(request.disposition), "background");
    assert_eq!(focus_json(&request.values), both);
    c.send_ordered(focus_answer(&held, true)).await;
    page.next(|frame| ended(frame).filter(|(id, _)| id == "whole"))
        .await;

    drop(c);
    let mut roster = runtime.subscribe_participants();
    within(roster.wait_for(|viewers| viewers.get("host-c").is_some_and(|host| !host.connected)))
        .await
        .unwrap();
    let later = json!({"inspector:item": 3, "inspector:other": 4});
    page.send_ordered(focus_request("reconnect", "", later.clone(), "background"))
        .await;
    assert!(
        a.next_within(Duration::from_millis(100), held_focus)
            .await
            .is_none()
    );

    let mut c = Viewer::open_with(url, &hello_c).await;
    c.sequence = 1;
    let (held, request) = c
        .next(|frame| held_focus(frame).filter(|(_, focus)| focus_json(&focus.values) == later))
        .await;
    assert_eq!(disposition_word(request.disposition), "background");
    c.send_ordered(focus_answer(&held, true)).await;
    page.next(|frame| ended(frame).filter(|(id, _)| id == "reconnect"))
        .await;
}
