//! The runtime wire endpoint against real connections: the real endpoint behind an
//! axum route, the real native client, and a raw viewer that speaks frames by
//! hand where a test needs to control exactly what is sent and acknowledged.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::runtime::ws;

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::time::Duration;

use crate::UiBytesRef;
use crate::runtime_client::{ClientEvent, ConnectionState, UiRuntimeClient};
use crate::session_protocol::bytes::UiBytesSource;
use crate::session_protocol::{
    ProviderEvent, ProviderEvents, SessionEndpoint, SessionEndpointConfig, SessionLimits,
    json_payload,
};
use crate::wire::{self, Frame, Payload, frame};
use crate::{UiAudience, UiBytesPolicy};
use axum::Router;
use axum::extract::State;
use axum::response::Response;
use axum::routing::get;
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;

const WAIT: Duration = Duration::from_secs(8);

fn json(text: &str) -> Payload {
    json_payload(text.as_bytes().to_vec())
}

fn text_of(payload: &Payload) -> String {
    String::from_utf8(payload.data.clone()).unwrap()
}

async fn upgrade(
    State(endpoint): State<SessionEndpoint>,
    upgrade: yawc::IncomingUpgrade,
) -> Response {
    endpoint.accept(upgrade, false)
}

async fn upgrade_bytes(
    State(endpoint): State<SessionEndpoint>,
    upgrade: yawc::IncomingUpgrade,
) -> Response {
    endpoint.accept_bytes(upgrade)
}

async fn http_bytes(
    State(endpoint): State<SessionEndpoint>,
    axum::extract::Path(id): axum::extract::Path<String>,
    headers: axum::http::HeaderMap,
) -> Response {
    let range = headers
        .get(axum::http::header::RANGE)
        .and_then(|value| value.to_str().ok());
    endpoint.serve_bytes(&id, range).await
}

/// An endpoint behind a listener, standing in for a Provider.
struct Rig {
    endpoint: SessionEndpoint,
    events: ProviderEvents,
    addr: SocketAddr,
    server: JoinHandle<()>,
}

impl Rig {
    fn base(&self) -> String {
        format!("http://{}/", self.addr)
    }

    fn url(&self) -> String {
        format!("ws://{}/__afui/runtime", self.addr)
    }

    /// The next Provider event that satisfies `pick`; others are skipped.
    async fn event<T>(&mut self, pick: impl Fn(ProviderEvent) -> Option<T>) -> T {
        tokio::time::timeout(WAIT, async {
            loop {
                let event = self.events.recv().await.expect("the endpoint is alive");
                if let Some(found) = pick(event) {
                    return found;
                }
            }
        })
        .await
        .expect("a provider event arrives")
    }

    async fn message(&mut self) -> (String, String) {
        self.event(|event| match event {
            ProviderEvent::Message {
                participant_id,
                payload,
            } => Some((participant_id, text_of(&payload))),
            _ => None,
        })
        .await
    }
}

async fn rig_with(config: SessionEndpointConfig) -> Rig {
    let (endpoint, events) = SessionEndpoint::new(config);
    let app = Router::new()
        .route("/__afui/runtime", get(upgrade))
        .route("/__afui/runtime/bytes", get(upgrade_bytes))
        .route("/__afui/bytes/{id}", get(http_bytes))
        .with_state(endpoint.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Rig {
        endpoint,
        events,
        addr,
        server,
    }
}

async fn rig() -> Rig {
    rig_with(SessionEndpointConfig::default()).await
}

fn config(edit: impl FnOnce(&mut SessionEndpointConfig)) -> SessionEndpointConfig {
    let mut config = SessionEndpointConfig::default();
    edit(&mut config);
    config
}

async fn connected(rig: &Rig, viewer: &str) -> UiRuntimeClient {
    let client =
        UiRuntimeClient::connect(&rig.base(), viewer, crate::UiParticipantRole::viewer()).unwrap();
    let mut state = client.subscribe_connection();
    tokio::time::timeout(WAIT, async {
        while *state.borrow_and_update() != ConnectionState::Live {
            state.changed().await.unwrap();
        }
    })
    .await
    .expect("the client connects");
    client
}

async fn next_event(events: &mut tokio::sync::broadcast::Receiver<ClientEvent>) -> ClientEvent {
    tokio::time::timeout(WAIT, events.recv())
        .await
        .expect("a client event arrives")
        .expect("the event stream is open")
}

async fn no_event(events: &mut tokio::sync::broadcast::Receiver<ClientEvent>) {
    let waited = tokio::time::timeout(Duration::from_millis(300), events.recv()).await;
    assert!(waited.is_err(), "no event was expected, got {waited:?}");
}

async fn value_of(client: &UiRuntimeClient, key: &str, text: &str) {
    value_in(client.subscribe_values(), key, text).await;
}

async fn watched_value_of(client: &UiRuntimeClient, key: &str, text: &str) {
    value_in(client.subscribe_watched_values(), key, text).await;
}

async fn value_in(
    mut values: tokio::sync::watch::Receiver<crate::runtime_client::ClientValues>,
    key: &str,
    text: &str,
) {
    tokio::time::timeout(WAIT, async {
        loop {
            let current = values
                .borrow_and_update()
                .get(key)
                .map(|v| text_of(&v.payload));
            if current.as_deref() == Some(text) {
                return;
            }
            values.changed().await.unwrap();
        }
    })
    .await
    .expect("the value arrives");
}

fn has_value(client: &UiRuntimeClient, key: &str) -> bool {
    client.subscribe_values().borrow().contains_key(key)
}

/// A viewer that speaks frames by hand and acknowledges nothing by itself.
struct Raw {
    socket: ws::WebSocketStream,
    queued: VecDeque<Frame>,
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

fn message_frame(sequence: u64, text: &str) -> Frame {
    ordered(
        sequence,
        frame::Kind::Message(wire::Message {
            payload: Some(json(text)),
        }),
    )
}

impl Raw {
    async fn connect(
        rig: &Rig,
        viewer: &str,
        instance: &str,
        last_received: u64,
        watch: &[&str],
    ) -> Self {
        let stream = TcpStream::connect(rig.addr).await.unwrap();
        let origin = rig.base();
        let (socket, _) = ws::client_with_headers(
            rig.url(),
            stream,
            &[("origin", origin.trim_end_matches('/'))],
        )
        .await
        .unwrap();
        let mut raw = Self {
            socket,
            queued: VecDeque::new(),
        };
        raw.send(vec![unordered(frame::Kind::Hello(wire::Hello {
            protocol: Some(protocol("2.0")),
            participant_id: viewer.into(),
            instance_id: instance.into(),
            role: Some(wire::hello::Role::Viewer(wire::hello::Viewer {
                participant: Some(wire::hello::Participant {
                    last_received,
                    watch: watch.iter().map(|key| (*key).to_string()).collect(),
                    ..Default::default()
                }),
                ..Default::default()
            })),
        }))])
        .await;
        raw
    }

    async fn send(&mut self, frames: Vec<Frame>) {
        let bytes = wire::encode_batch(&frames);
        self.socket.send(ws::Message::Binary(bytes)).await.unwrap();
    }

    /// The next frame, or `None` once the connection is closed.
    async fn next(&mut self) -> Option<Frame> {
        loop {
            if let Some(frame) = self.queued.pop_front() {
                return Some(frame);
            }
            let message = tokio::time::timeout(WAIT, self.socket.next())
                .await
                .expect("the endpoint answers in time")?;
            match message {
                Ok(ws::Message::Binary(bytes)) => {
                    self.queued.extend(wire::decode_batch(&bytes).unwrap());
                }
                Ok(ws::Message::Close) | Err(_) => return None,
                Ok(_) => {}
            }
        }
    }

    /// Frames up to and including the first one `stop` accepts.
    async fn until(&mut self, stop: impl Fn(&frame::Kind) -> bool) -> Vec<Frame> {
        let mut seen = Vec::new();
        loop {
            let frame = self.next().await.expect("the connection stays open");
            let done = frame.kind.as_ref().is_some_and(&stop);
            seen.push(frame);
            if done {
                return seen;
            }
        }
    }

    async fn synced(&mut self) -> Vec<Frame> {
        self.until(|kind| matches!(kind, frame::Kind::Synced(_)))
            .await
    }

    /// Whether nothing arrives for a while.
    async fn quiet(&mut self) -> bool {
        if !self.queued.is_empty() {
            return false;
        }
        tokio::time::timeout(Duration::from_millis(300), self.socket.next())
            .await
            .is_err()
    }

    async fn drop_connection(mut self) {
        let _ = self.socket.close().await;
    }
}

fn kinds(frames: &[Frame]) -> Vec<&frame::Kind> {
    frames.iter().filter_map(|f| f.kind.as_ref()).collect()
}

fn texts(frames: &[Frame]) -> Vec<String> {
    frames
        .iter()
        .filter_map(|f| match &f.kind {
            Some(frame::Kind::Message(m)) => m.payload.as_ref().map(text_of),
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------- uplink

#[tokio::test]
async fn an_uplink_value_reaches_the_provider_and_a_clear_follows_it() {
    let mut rig = rig().await;
    let client = connected(&rig, "pa").await;
    client.set_value("pending", json("1")).unwrap();
    let (key, payload) = rig
        .event(|event| match event {
            ProviderEvent::Value { key, payload, .. } => Some((key, payload)),
            _ => None,
        })
        .await;
    assert_eq!(key, "pending");
    assert_eq!(text_of(&payload.unwrap()), "1");
    client.clear_value("pending").unwrap();
    let cleared = rig
        .event(|event| match event {
            ProviderEvent::Value { payload, .. } => Some(payload),
            _ => None,
        })
        .await;
    assert!(cleared.is_none());
}

#[tokio::test]
async fn an_uplink_message_arrives_once_and_in_order() {
    let mut rig = rig().await;
    let client = connected(&rig, "pa").await;
    for index in 0..5 {
        client.send_message(json(&index.to_string())).await.unwrap();
    }
    for index in 0..5 {
        assert_eq!(rig.message().await, ("pa".into(), index.to_string()));
    }
}

#[tokio::test]
async fn an_uplink_request_carries_progress_and_an_answer() {
    let mut rig = rig().await;
    let client = connected(&rig, "pa").await;
    let mut request = client.request(json("ask")).await.unwrap();
    let (viewer, request_id) = rig
        .event(|event| match event {
            ProviderEvent::Request {
                participant_id,
                request_id,
                payload,
            } => {
                assert_eq!(text_of(&payload), "ask");
                Some((participant_id, request_id))
            }
            _ => None,
        })
        .await;
    assert_eq!(request_id, request.request_id());
    rig.endpoint
        .progress_request(&viewer, &request_id, json("half"));
    assert_eq!(text_of(&request.progress().await.unwrap()), "half");
    rig.endpoint
        .finish_request(&viewer, &request_id, Ok(json("done")));
    assert_eq!(text_of(&request.result().await.unwrap()), "done");
}

#[tokio::test]
async fn an_uplink_request_can_be_cancelled_and_the_provider_hears_it() {
    let mut rig = rig().await;
    let client = connected(&rig, "pa").await;
    let request = client.request(json("ask")).await.unwrap();
    let request_id = rig
        .event(|event| match event {
            ProviderEvent::Request { request_id, .. } => Some(request_id),
            _ => None,
        })
        .await;
    request.cancel();
    let cancelled = rig
        .event(|event| match event {
            ProviderEvent::RequestCancelled { request_id, .. } => Some(request_id),
            _ => None,
        })
        .await;
    assert_eq!(cancelled, request_id);
    assert_eq!(
        request.result().await.unwrap_err().code(),
        crate::codes::REQUEST_CANCELLED.code
    );
}

#[tokio::test]
async fn an_uplink_request_the_provider_fails_ends_with_its_code() {
    let mut rig = rig().await;
    let client = connected(&rig, "pa").await;
    let request = client.request(json("ask")).await.unwrap();
    let request_id = rig
        .event(|event| match event {
            ProviderEvent::Request { request_id, .. } => Some(request_id),
            _ => None,
        })
        .await;
    rig.endpoint.finish_request(
        "pa",
        &request_id,
        Err(crate::UiFailure::new("inspector_refused", "no")),
    );
    assert_eq!(
        request.result().await.unwrap_err().code(),
        "inspector_refused"
    );
}

// -------------------------------------------------------------- downlink

#[tokio::test]
async fn a_downlink_value_for_everyone_for_watchers_and_for_one_participant() {
    let rig = rig().await;
    let a = connected(&rig, "pa").await;
    let b = connected(&rig, "pb").await;
    b.watch(["status"]).await.unwrap();
    // The watch is applied by the time the next value for it is published.
    tokio::time::sleep(Duration::from_millis(200)).await;
    rig.endpoint
        .publish_value(UiAudience::All, "everyone", json("1"))
        .unwrap();
    rig.endpoint
        .publish_value(UiAudience::Watching("status".into()), "status", json("2"))
        .unwrap();
    rig.endpoint
        .publish_value(UiAudience::Participant("pa".into()), "mine", json("3"))
        .unwrap();
    value_of(&a, "everyone", "1").await;
    value_of(&b, "everyone", "1").await;
    watched_value_of(&b, "status", "2").await;
    value_of(&a, "mine", "3").await;
    assert!(
        !has_value(&b, "status"),
        "a watched value is not a shared value"
    );
    assert!(!a.subscribe_watched_values().borrow().contains_key("status"));
    assert!(!has_value(&b, "mine"));
    rig.endpoint
        .clear_value(UiAudience::All, "everyone")
        .unwrap();
    tokio::time::timeout(WAIT, async {
        while has_value(&a, "everyone") || has_value(&b, "everyone") {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the clear arrives");
}

#[tokio::test]
async fn a_downlink_message_for_everyone_for_watchers_and_for_one_participant() {
    let rig = rig().await;
    let a = connected(&rig, "pa").await;
    let b = connected(&rig, "pb").await;
    b.watch(["status"]).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut a_events = a.subscribe_events();
    let mut b_events = b.subscribe_events();
    rig.endpoint
        .send_message(UiAudience::All, json("all"))
        .unwrap();
    rig.endpoint
        .send_message(UiAudience::Watching("status".into()), json("watchers"))
        .unwrap();
    rig.endpoint
        .send_message(UiAudience::Participant("pa".into()), json("only-a"))
        .unwrap();
    let mut seen_a = Vec::new();
    for _ in 0..2 {
        if let ClientEvent::Message(payload) = next_event(&mut a_events).await {
            seen_a.push(text_of(&payload));
        }
    }
    let mut seen_b = Vec::new();
    for _ in 0..2 {
        if let ClientEvent::Message(payload) = next_event(&mut b_events).await {
            seen_b.push(text_of(&payload));
        }
    }
    assert_eq!(seen_a, ["all", "only-a"]);
    assert_eq!(seen_b, ["all", "watchers"]);
    no_event(&mut a_events).await;
    no_event(&mut b_events).await;
}

#[tokio::test]
async fn a_request_to_a_participant_carries_progress_and_an_answer() {
    let mut rig = rig().await;
    let client = connected(&rig, "pa").await;
    let mut events = client.subscribe_events();
    rig.endpoint
        .open_request("pa", "r1", json("question"), Duration::from_secs(5))
        .unwrap();
    let ClientEvent::Request {
        request_id,
        payload,
    } = next_event(&mut events).await
    else {
        panic!("a request event");
    };
    assert_eq!(
        (request_id.as_str(), text_of(&payload).as_str()),
        ("r1", "question")
    );
    client.progress_request("r1", json("working")).unwrap();
    let progress = rig
        .event(|event| match event {
            ProviderEvent::RequestProgress { payload, .. } => Some(text_of(&payload)),
            _ => None,
        })
        .await;
    assert_eq!(progress, "working");
    client.finish_request("r1", Ok(json("answer"))).unwrap();
    let result = rig
        .event(|event| match event {
            ProviderEvent::RequestSettled { result, .. } => Some(result),
            _ => None,
        })
        .await;
    assert_eq!(text_of(&result.unwrap()), "answer");
}

#[tokio::test]
async fn a_request_to_a_participant_can_be_cancelled_by_the_provider() {
    let mut rig = rig().await;
    let client = connected(&rig, "pa").await;
    let mut events = client.subscribe_events();
    rig.endpoint
        .open_request("pa", "r1", json("question"), Duration::from_secs(5))
        .unwrap();
    assert!(matches!(
        next_event(&mut events).await,
        ClientEvent::Request { .. }
    ));
    rig.endpoint.cancel_request("pa", "r1");
    assert!(matches!(
        next_event(&mut events).await,
        ClientEvent::RequestCancelled { .. }
    ));
    let result = rig
        .event(|event| match event {
            ProviderEvent::RequestSettled { result, .. } => Some(result),
            _ => None,
        })
        .await;
    assert_eq!(
        result.unwrap_err().code(),
        crate::codes::REQUEST_CANCELLED.code
    );
}

#[tokio::test]
async fn a_request_to_a_participant_that_is_not_answered_times_out() {
    let mut rig = rig().await;
    let client = connected(&rig, "pa").await;
    let mut events = client.subscribe_events();
    rig.endpoint
        .open_request("pa", "r1", json("question"), Duration::from_millis(300))
        .unwrap();
    assert!(matches!(
        next_event(&mut events).await,
        ClientEvent::Request { .. }
    ));
    let result = rig
        .event(|event| match event {
            ProviderEvent::RequestSettled { result, .. } => Some(result),
            _ => None,
        })
        .await;
    assert_eq!(
        result.unwrap_err().code(),
        crate::codes::REQUEST_TIMEOUT.code
    );
    // The viewer is told to stop.
    assert!(matches!(
        next_event(&mut events).await,
        ClientEvent::RequestCancelled { .. }
    ));
}

// ------------------------------------------------- reconnect, uplink side

#[tokio::test]
async fn a_reconnecting_instance_is_not_delivered_the_same_uplink_frame_twice() {
    let mut rig = rig().await;
    let mut raw = Raw::connect(&rig, "pa", "i1", 0, &[]).await;
    raw.synced().await;
    raw.send(vec![message_frame(1, "one"), message_frame(2, "two")])
        .await;
    assert_eq!(rig.message().await.1, "one");
    assert_eq!(rig.message().await.1, "two");
    // The viewer never read the acknowledgement; it reconnects and sends again.
    raw.drop_connection().await;
    let mut again = Raw::connect(&rig, "pa", "i1", 0, &[]).await;
    let welcome = again.next().await.unwrap();
    let Some(frame::Kind::Welcome(welcome)) = welcome.kind else {
        panic!("a welcome first");
    };
    assert_eq!(welcome.last_received, 2);
    assert!(!welcome.restarted);
    again.synced().await;
    again
        .send(vec![
            message_frame(1, "one"),
            message_frame(2, "two"),
            message_frame(3, "three"),
        ])
        .await;
    assert_eq!(rig.message().await.1, "three");
    let ack = again
        .until(|kind| matches!(kind, frame::Kind::Ack(ack) if ack.sequence == 3))
        .await;
    assert!(!ack.is_empty());
}

/// A Provider that is not reading makes the sender wait, never lose: what the
/// inbox cannot take is held unacknowledged, the sender's own backlog fills and
/// refuses new work as retryable, and every message arrives once, in order.
#[tokio::test]
async fn a_provider_that_falls_behind_slows_the_sender_and_loses_nothing() {
    let mut rig = rig_with(config(|config| config.provider_inbox = 4)).await;
    let client = connected(&rig, "pa").await;
    let mut events = client.subscribe_events();
    let mut waited = false;
    let sender = tokio::spawn(async move {
        for index in 0..300 {
            loop {
                match client.send_message(json(&index.to_string())).await {
                    Ok(()) => break,
                    Err(error) if error.is_retryable() => {
                        waited = true;
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    Err(error) => panic!("{error}"),
                }
            }
        }
        (client, waited)
    });
    // Read nothing until the sender has had to wait.
    tokio::time::sleep(Duration::from_millis(300)).await;
    for index in 0..300 {
        assert_eq!(rig.message().await, ("pa".to_owned(), index.to_string()));
    }
    let (_client, waited) = sender.await.unwrap();
    assert!(waited, "the sender never had to wait");
    while let Ok(event) = events.try_recv() {
        assert!(!matches!(event, ClientEvent::Rejected { .. }), "{event:?}");
    }
}

#[tokio::test]
async fn a_full_client_buffer_refuses_new_work_but_still_sends_an_answer() {
    let mut rig = rig().await;
    let client = connected(&rig, "pa").await;
    let mut events = client.subscribe_events();
    rig.endpoint
        .open_request("pa", "r1", json("question"), Duration::from_secs(30))
        .unwrap();
    assert!(matches!(
        next_event(&mut events).await,
        ClientEvent::Request { .. }
    ));
    // Take the server away: the client drops and cannot get back.
    rig.server.abort();
    let _ = (&mut rig.server).await;
    client.reconnect().unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut refused = None;
    for index in 0..200 {
        if let Err(error) = client.send_message(json(&index.to_string())).await {
            refused = Some(error);
            break;
        }
    }
    let refused = refused.expect("the buffer fills");
    assert_eq!(refused.code(), crate::codes::BACKLOG_FULL.code);
    assert!(refused.is_retryable());
    // The answer still goes into the buffer.
    client.finish_request("r1", Ok(json("answer"))).unwrap();
}

// ----------------------------------------------- reconnect, downlink side

#[tokio::test]
async fn a_reconnecting_instance_is_replayed_what_it_missed_and_only_that() {
    let rig = rig().await;
    let mut raw = Raw::connect(&rig, "pa", "i1", 0, &[]).await;
    raw.synced().await;
    for text in ["m1", "m2", "m3"] {
        rig.endpoint
            .send_message(UiAudience::Participant("pa".into()), json(text))
            .unwrap();
    }
    let first = raw
        .until(|kind| matches!(kind, frame::Kind::Message(m) if m.payload.as_ref().is_some_and(|p| text_of(p) == "m3")))
        .await;
    assert_eq!(texts(&first), ["m1", "m2", "m3"]);
    // Only the first was received before the connection dropped.
    raw.drop_connection().await;
    let mut again = Raw::connect(&rig, "pa", "i1", 1, &[]).await;
    let frames = again.until(|kind| matches!(kind, frame::Kind::Message(m) if m.payload.as_ref().is_some_and(|p| text_of(p) == "m3"))).await;
    assert_eq!(texts(&frames), ["m2", "m3"]);
}

#[tokio::test]
async fn an_overflowing_downlink_backlog_restarts_the_participant_and_keeps_the_connection() {
    let mut rig = rig_with(config(|c| c.limits.max_ordered_backlog = 3)).await;
    let mut raw = Raw::connect(&rig, "pa", "i1", 0, &[]).await;
    raw.synced().await;
    for index in 0..6 {
        rig.endpoint
            .send_message(
                UiAudience::Participant("pa".into()),
                json(&index.to_string()),
            )
            .unwrap();
    }
    let seen = raw
        .until(|kind| matches!(kind, frame::Kind::Restart(_)))
        .await;
    assert!(
        kinds(&seen)
            .iter()
            .any(|kind| matches!(kind, frame::Kind::Restart(_)))
    );
    // The Provider is told to send full state again.
    rig.event(|event| match event {
        ProviderEvent::ParticipantFellBehind { .. } => Some(()),
        _ => None,
    })
    .await;
    // The connection is still alive.
    raw.send(vec![unordered(frame::Kind::Ping(wire::Ping {}))])
        .await;
    raw.until(|kind| matches!(kind, frame::Kind::Pong(_))).await;
}

#[tokio::test]
async fn a_new_instance_loses_what_the_old_one_held() {
    let mut rig = rig().await;
    let mut old = Raw::connect(&rig, "pa", "i1", 0, &["status"]).await;
    old.synced().await;
    old.send(vec![
        unordered(frame::Kind::Value(wire::Value {
            key: "pending".into(),
            version: 1,
            cleared: false,
            payload: Some(json("1")),
            watched: false,
        })),
        ordered(
            1,
            frame::Kind::Request(wire::Request {
                request_id: "old-request".into(),
                method: Some(wire::request::Method::Provider(wire::ProviderMethod {
                    payload: Some(json("ask")),
                })),
            }),
        ),
    ])
    .await;
    rig.event(|event| match event {
        ProviderEvent::Request { .. } => Some(()),
        _ => None,
    })
    .await;
    let mut new = Raw::connect(&rig, "pa", "i2", 0, &[]).await;
    let welcome = new.next().await.unwrap();
    let Some(frame::Kind::Welcome(welcome)) = welcome.kind else {
        panic!("a welcome first");
    };
    assert!(welcome.restarted);
    new.synced().await;
    let cancelled = rig
        .event(|event| match event {
            ProviderEvent::RequestCancelled { request_id, .. } => Some(request_id),
            _ => None,
        })
        .await;
    assert_eq!(cancelled, "old-request");
    rig.event(|event| match event {
        ProviderEvent::ParticipantRestarted { .. } => Some(()),
        _ => None,
    })
    .await;
    // The old watch is gone: a message for its watchers reaches nobody here.
    rig.endpoint
        .send_message(UiAudience::Watching("status".into()), json("watchers"))
        .unwrap();
    rig.endpoint
        .send_message(UiAudience::All, json("all"))
        .unwrap();
    let frames = new
        .until(|kind| matches!(kind, frame::Kind::Message(m) if m.payload.as_ref().is_some_and(|p| text_of(p) == "all")))
        .await;
    assert_eq!(texts(&frames), ["all"]);
}

#[tokio::test]
async fn a_dropped_participant_is_listed_as_not_connected_at_once_and_leaves_after_grace() {
    let mut rig = rig_with(config(|c| c.grace = Duration::from_millis(400))).await;
    let mut raw = Raw::connect(&rig, "pa", "i1", 0, &[]).await;
    raw.synced().await;
    rig.endpoint
        .open_request("pa", "r1", json("question"), Duration::from_secs(30))
        .unwrap();
    raw.drop_connection().await;
    rig.event(|event| match event {
        ProviderEvent::RosterChanged(roster) if roster.get("pa").is_some_and(|v| !v.connected) => {
            Some(())
        }
        _ => None,
    })
    .await;
    assert!(!rig.endpoint.roster()["pa"].connected);
    let result = rig
        .event(|event| match event {
            ProviderEvent::RequestSettled { result, .. } => Some(result),
            _ => None,
        })
        .await;
    assert_eq!(
        result.unwrap_err().code(),
        crate::codes::PARTICIPANT_LEFT.code
    );
    rig.event(|event| match event {
        ProviderEvent::ParticipantLeft { .. } => Some(()),
        _ => None,
    })
    .await;
    assert!(rig.endpoint.roster().is_empty());
}

// ------------------------------------------------------------- keepalive

#[tokio::test]
async fn a_peer_that_sends_nothing_is_dropped_within_the_deadline() {
    let rig = rig_with(config(|c| {
        c.limits.keepalive_interval_ms = 100;
        c.limits.keepalive_timeout_ms = 400;
    }))
    .await;
    let mut raw = Raw::connect(&rig, "pa", "i1", 0, &[]).await;
    raw.synced().await;
    let started = std::time::Instant::now();
    let seen = raw
        .until(|kind| matches!(kind, frame::Kind::Closed(_)))
        .await;
    let Some(frame::Kind::Closed(closed)) = seen.last().and_then(|f| f.kind.clone()) else {
        panic!("a closed frame last");
    };
    assert_eq!(
        closed.error.as_ref().unwrap().code,
        crate::codes::KEEPALIVE_TIMEOUT.code
    );
    assert!(!closed.error.as_ref().unwrap().message.is_empty());
    assert!(started.elapsed() < Duration::from_secs(3));
    // The endpoint pinged while it waited.
    assert!(
        kinds(&seen)
            .iter()
            .any(|kind| matches!(kind, frame::Kind::Ping(_)))
    );
}

// ---------------------------------------------------------- value sync

#[tokio::test]
async fn a_reconnect_gets_the_full_state_then_synced_and_a_cleared_key_is_gone() {
    let rig = rig().await;
    rig.endpoint
        .publish_value(UiAudience::All, "a", json("1"))
        .unwrap();
    rig.endpoint
        .publish_value(UiAudience::All, "b", json("2"))
        .unwrap();
    let mut raw = Raw::connect(&rig, "pa", "i1", 0, &[]).await;
    let first = raw.synced().await;
    let values: Vec<&str> = first
        .iter()
        .filter_map(|f| match &f.kind {
            Some(frame::Kind::Value(v)) => Some(v.key.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(values, ["a", "b"]);
    assert!(matches!(
        first.first().unwrap().kind,
        Some(frame::Kind::Welcome(_))
    ));
    assert!(matches!(
        first.last().unwrap().kind,
        Some(frame::Kind::Synced(_))
    ));
    assert!(
        !first
            .iter()
            .any(|frame| matches!(frame.kind, Some(frame::Kind::Focus(_))))
    );
    let Some(frame::Kind::Hosts(hosts)) = &first[first.len() - 2].kind else {
        panic!("host offers precede Synced");
    };
    assert!(hosts.offers.is_empty());
    raw.drop_connection().await;
    rig.endpoint.clear_value(UiAudience::All, "a").unwrap();
    let mut again = Raw::connect(&rig, "pa", "i1", 0, &[]).await;
    let second = again.synced().await;
    let values: Vec<&str> = second
        .iter()
        .filter_map(|f| match &f.kind {
            Some(frame::Kind::Value(v)) => Some(v.key.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(values, ["b"]);
}

#[tokio::test]
async fn the_native_client_drops_a_key_cleared_while_it_was_away() {
    let rig = rig().await;
    rig.endpoint
        .publish_value(UiAudience::All, "a", json("1"))
        .unwrap();
    let client = connected(&rig, "pa").await;
    value_of(&client, "a", "1").await;
    // Hold the endpoint's answer to the next hello: clear first, then reconnect.
    rig.endpoint.clear_value(UiAudience::All, "a").unwrap();
    client.reconnect().unwrap();
    let mut state = client.subscribe_connection();
    tokio::time::timeout(WAIT, async {
        while has_value(&client, "a") {
            let _ = tokio::time::timeout(Duration::from_millis(20), state.changed()).await;
        }
    })
    .await
    .expect("the cleared key goes away");
}

// ----------------------------------------------------------------- gate

#[tokio::test]
async fn a_gated_participant_hears_nothing_until_it_is_started() {
    let rig = rig_with(config(|c| c.gated = true)).await;
    let mut raw = Raw::connect(&rig, "pa", "i1", 0, &[]).await;
    raw.synced().await;
    rig.endpoint
        .send_message(UiAudience::All, json("early"))
        .unwrap();
    assert!(raw.quiet().await);
    rig.endpoint.start_participant("pa", json("full")).unwrap();
    rig.endpoint
        .send_message(UiAudience::All, json("later"))
        .unwrap();
    let frames = raw
        .until(|kind| matches!(kind, frame::Kind::Message(m) if m.payload.as_ref().is_some_and(|p| text_of(p) == "later")))
        .await;
    assert_eq!(texts(&frames), ["full", "later"]);
}

// --------------------------------------------------------- bounded batch

#[tokio::test]
async fn one_oversize_frame_in_a_batch_is_refused_and_the_rest_take_effect() {
    let mut rig = rig().await;
    let mut raw = Raw::connect(&rig, "pa", "i1", 0, &[]).await;
    raw.synced().await;
    raw.send(vec![
        unordered(frame::Kind::Value(wire::Value {
            key: "big".into(),
            version: 1,
            cleared: false,
            payload: Some(Payload {
                encoding: wire::payload::Encoding::Json as i32,
                data: vec![b'x'; 5000],
            }),
            watched: false,
        })),
        message_frame(1, "fine"),
    ])
    .await;
    let seen = raw
        .until(|kind| matches!(kind, frame::Kind::Rejected(_)))
        .await;
    let Some(frame::Kind::Rejected(rejected)) = seen.last().and_then(|f| f.kind.clone()) else {
        panic!("a rejection");
    };
    assert_eq!(
        rejected.error.unwrap().code,
        crate::codes::LIMIT_EXCEEDED.code
    );
    assert_eq!(rig.message().await.1, "fine");
    raw.send(vec![unordered(frame::Kind::Ping(wire::Ping {}))])
        .await;
    raw.until(|kind| matches!(kind, frame::Kind::Pong(_))).await;
}

#[tokio::test]
async fn an_oversized_piece_batch_is_rejected_under_its_first_sequence() {
    let mut rig = rig().await;
    let mut raw = Raw::connect(&rig, "pa", "i1", 0, &[]).await;
    raw.synced().await;
    raw.send(vec![
        Frame {
            sequence: 1,
            kind: Some(frame::Kind::Piece(wire::Piece {
                total_bytes: (SessionLimits::default().max_frame_bytes + 1) as u32,
                data: vec![1],
            })),
        },
        message_frame(2, "fine"),
    ])
    .await;
    let seen = raw
        .until(|kind| matches!(kind, frame::Kind::Rejected(_)))
        .await;
    let Some(frame::Kind::Rejected(rejected)) = seen.last().and_then(|frame| frame.kind.as_ref())
    else {
        panic!("first piece is refused");
    };
    assert_eq!(rejected.sequence, 1);
    assert_eq!(
        rejected.error.as_ref().unwrap().code,
        crate::codes::FRAME_TOO_LARGE.code
    );
    assert_eq!(rig.message().await.1, "fine");
}

// -------------------------------------------------------------- session

#[tokio::test]
async fn ending_the_session_closes_every_connection_with_a_reason() {
    let rig = rig().await;
    let mut raw = Raw::connect(&rig, "pa", "i1", 0, &[]).await;
    raw.synced().await;
    rig.endpoint.end();
    let seen = raw
        .until(|kind| matches!(kind, frame::Kind::Closed(_)))
        .await;
    let Some(frame::Kind::Closed(closed)) = seen.last().and_then(|f| f.kind.clone()) else {
        panic!("a closed frame last");
    };
    assert_eq!(
        closed.error.as_ref().unwrap().code,
        crate::codes::SESSION_ENDED.code
    );
    assert_eq!(
        closed.error.as_ref().unwrap().message,
        "the UI session ended"
    );
}

#[tokio::test]
async fn a_second_connection_for_the_same_participant_replaces_the_first() {
    let rig = rig().await;
    let mut first = Raw::connect(&rig, "pa", "i1", 0, &[]).await;
    first.synced().await;
    let mut second = Raw::connect(&rig, "pa", "i1", 0, &[]).await;
    second.synced().await;
    let seen = first
        .until(|kind| matches!(kind, frame::Kind::Closed(_)))
        .await;
    let Some(frame::Kind::Closed(closed)) = seen.last().and_then(|f| f.kind.clone()) else {
        panic!("a closed frame last");
    };
    assert_eq!(
        closed.error.as_ref().unwrap().code,
        crate::codes::PARTICIPANT_REPLACED.code
    );
    assert_eq!(
        closed.error.as_ref().unwrap().message,
        "this participant was opened somewhere else"
    );
    assert!(rig.endpoint.roster()["pa"].connected);
}

#[tokio::test]
async fn a_hello_with_another_protocol_is_refused_with_both_contracts() {
    refused_hello(Some(protocol("9.0")), "pa")
        .await
        .assert_closed(
            crate::codes::PROTOCOL_UNSUPPORTED.code,
            wire::error::Class::Unsupported,
            "this runtime requires session protocol 2.0; the hello offered 9.0",
            Some(serde_json::json!({
                "requires": {"version": "2.0"},
                "offered": {"version": "9.0"},
                "missing": [{"kind": "version", "requires": "2.0", "offered": "9.0"}],
            })),
        );
}

#[tokio::test]
async fn a_hello_that_names_no_contract_is_malformed() {
    refused_hello(None, "pa").await.assert_closed(
        crate::codes::PROTOCOL_INVALID.code,
        wire::error::Class::Invalid,
        "the hello names no session protocol contract",
        None,
    );
    refused_hello(Some(protocol("1")), "pa")
        .await
        .assert_closed(
            crate::codes::PROTOCOL_INVALID.code,
            wire::error::Class::Invalid,
            "the hello names no session protocol contract",
            None,
        );
}

/// The session protocol contract at `version`, with no extension.
fn protocol(version: &str) -> wire::Contract {
    wire::Contract {
        version: version.into(),
        extensions: Default::default(),
    }
}

#[tokio::test]
async fn session_declarations_govern_viewers_before_they_join() {
    use crate::{UiContract, UiParticipantRole};
    use serde_json::json;

    let requires = json!({"version": "1.1", "extensions": {"x:chart": "1.0"}});
    let offered = |version: &str| Some(UiContract::new(version.parse().unwrap()));
    let role = |panel: Option<&str>, implements| UiParticipantRole::Viewer {
        panel: panel.map(str::to_owned),
        locale: None,
        implements,
    };
    #[derive(serde::Deserialize)]
    struct ContractCase {
        implements: serde_json::Value,
        code: &'static str,
        missing: serde_json::Value,
    }
    let contract_cases: Vec<ContractCase> = serde_json::from_str(include_str!(
        "../spec/afui-view-v1/conformance/protocol/extension-refusals.json"
    ))
    .unwrap();
    let mut rig = rig().await;
    for (declared, view) in [(false, false), (true, false), (true, true)] {
        let declaration = declared.then(|| {
            json!({
                "contract": if view {"afui.view"} else {"inspector.table"},
                "requires": requires,
                "default_panel": "main",
                "panels": [{"id": "main", "title": "Main"}]
            })
        });
        rig.endpoint.set_metadata(
            serde_json::from_value(json!({
                "provider_slug": "inspector", "ui_kind_slug": "table",
                "session_id": "session", "declaration": declaration,
                "view": view.then(|| json!({})),
            }))
            .unwrap(),
        );
        let valid = UiContract::from_declared(&requires).unwrap();
        let mut cases = vec![
            (UiParticipantRole::host(), None),
            (role(None, Some(valid)), None),
            (
                role(None, None),
                view.then(|| {
                    (
                        crate::codes::IMPLEMENTS_REQUIRED.code,
                        json!({"requires": requires}),
                    )
                }),
            ),
            (
                role(Some("ghost"), offered("2.0")),
                declared.then(|| {
                    (
                        crate::codes::PANEL_UNDECLARED.code,
                        json!({"panel":"ghost","declared":["main"]}),
                    )
                }),
            ),
        ];
        cases.extend(contract_cases.iter().map(|case| {
            (
            role(Some("main"), UiContract::from_declared(&case.implements)),
            declared.then(|| (case.code, json!({
                "requires": requires, "offered": case.implements, "missing": case.missing,
            }))),
        )
        }));
        for (index, (role, refusal)) in cases.into_iter().enumerate() {
            let id = format!("viewer-{declared}-{view}-{index}");
            let client = UiRuntimeClient::connect(&rig.base(), &id, role).unwrap();
            let mut state = client.subscribe_connection();
            let state = tokio::time::timeout(
                WAIT,
                state.wait_for(|state| {
                    matches!(state, ConnectionState::Live | ConnectionState::Closed(_))
                }),
            )
            .await
            .unwrap()
            .unwrap()
            .clone();
            if let Some((code, details)) = refusal {
                let ConnectionState::Closed(error) = state else {
                    panic!("{id} joined when it should be refused");
                };
                assert_eq!(error.code(), code, "{id}");
                assert_eq!(error.details(), Some(&details), "{id}");
                let (viewer, reported) = rig
                    .event(|event| match event {
                        ProviderEvent::Refused {
                            participant_id,
                            error,
                        } => Some((participant_id, error)),
                        _ => None,
                    })
                    .await;
                assert_eq!(viewer, id);
                assert_eq!(reported, error);
                assert!(!rig.endpoint.roster().contains_key(&id));
            } else {
                assert_eq!(state, ConnectionState::Live, "{id}");
                assert!(rig.endpoint.roster()[&id].connected);
            }
        }
    }
    // Refusals are final. The Provider hears no duplicate when clients would retry.
    assert!(
        tokio::time::timeout(Duration::from_millis(600), async {
            while let Some(event) = rig.events.recv().await {
                if let ProviderEvent::Refused { participant_id, .. } = event {
                    panic!("duplicate refusal for {participant_id}");
                }
            }
        })
        .await
        .is_err()
    );
}

#[tokio::test]
async fn a_hello_with_a_malformed_renderer_contract_is_a_protocol_error() {
    refused_hello_with(
        Some(protocol("2.0")),
        "renderer",
        Some(wire::hello::Role::Viewer(wire::hello::Viewer {
            implements: Some(protocol("1")),
            ..Default::default()
        })),
    )
    .await
    .assert_closed(
        crate::codes::PROTOCOL_INVALID.code,
        wire::error::Class::Invalid,
        "invalid renderer contract in hello",
        None,
    );
}

#[tokio::test]
async fn opaque_connection_keys_agree_between_endpoint_and_native_client() {
    let cases: Vec<(String, bool)> =
        serde_json::from_str(include_str!("../spec/afui-session-v2/fixtures/keys.json")).unwrap();
    let rig = rig().await;
    for (key, valid) in cases {
        if valid {
            let mut raw = Raw::connect(&rig, &key, &key, 0, &[]).await;
            assert!(matches!(
                raw.next().await.unwrap().kind,
                Some(frame::Kind::Welcome(_))
            ));
            drop(raw);
            let _client = connected(&rig, &key).await;
        } else {
            let client =
                UiRuntimeClient::connect(&rig.base(), &key, crate::UiParticipantRole::viewer());
            assert_eq!(
                client.err().unwrap().code(),
                crate::codes::CLIENT_ID_INVALID.code,
                "{key:?}"
            );
            for (viewer, instance) in [(&*key, "valid-instance"), ("valid-viewer", &*key)] {
                let mut raw = Raw::connect(&rig, viewer, instance, 0, &[]).await;
                let mut frames = Vec::new();
                while let Some(frame) = raw.next().await {
                    frames.push(frame.kind.unwrap());
                }
                Refusal(frames).assert_closed(
                    crate::codes::PROTOCOL_INVALID.code,
                    wire::error::Class::Invalid,
                    "the hello needs valid participant_id and instance_id keys",
                    None,
                );
            }
        }
    }
}

#[tokio::test]
async fn a_main_hello_that_takes_no_role_is_refused() {
    refused_hello_with(Some(protocol("2.0")), "pa", None)
        .await
        .assert_closed(
            crate::codes::PROTOCOL_INVALID.code,
            wire::error::Class::Invalid,
            "the hello of a main connection takes the viewer or the host role",
            None,
        );
    refused_hello_with(
        Some(protocol("2.0")),
        "pa",
        Some(wire::hello::Role::Bytes(wire::hello::Bytes {})),
    )
    .await
    .assert_closed(
        crate::codes::PROTOCOL_INVALID.code,
        wire::error::Class::Invalid,
        "the hello of a main connection takes the viewer or the host role",
        None,
    );
}

struct Refusal(Vec<frame::Kind>);

impl Refusal {
    /// A refused connection is one frame: the close, carrying the refusal.
    fn assert_closed(
        self,
        code: &str,
        class: wire::error::Class,
        message: &str,
        details: Option<serde_json::Value>,
    ) {
        assert_eq!(
            self.0,
            [frame::Kind::Closed(wire::Closed {
                error: Some(wire::Error {
                    code: code.into(),
                    class: class as i32,
                    message: message.into(),
                    details: details.as_ref().map(wire::Payload::json),
                    ..Default::default()
                }),
            })]
        );
    }
}

async fn refused_hello(protocol: Option<wire::Contract>, participant_id: &str) -> Refusal {
    refused_hello_with(
        protocol,
        participant_id,
        Some(wire::hello::Role::Viewer(wire::hello::Viewer::default())),
    )
    .await
}

async fn refused_hello_with(
    protocol: Option<wire::Contract>,
    participant_id: &str,
    role: Option<wire::hello::Role>,
) -> Refusal {
    let rig = rig().await;
    let stream = TcpStream::connect(rig.addr).await.unwrap();
    let origin = rig.base();
    let (mut socket, _) = ws::client_with_headers(
        rig.url(),
        stream,
        &[("origin", origin.trim_end_matches('/'))],
    )
    .await
    .unwrap();
    let hello = wire::encode_batch(&[unordered(frame::Kind::Hello(wire::Hello {
        protocol,
        participant_id: participant_id.into(),
        instance_id: "i1".into(),
        role,
    }))]);
    socket.send(ws::Message::Binary(hello)).await.unwrap();
    let mut kinds = Vec::new();
    while let Some(Ok(ws::Message::Binary(bytes))) = socket.next().await {
        kinds.extend(
            wire::decode_batch(&bytes)
                .unwrap()
                .into_iter()
                .filter_map(|frame| frame.kind),
        );
    }
    Refusal(kinds)
}

#[tokio::test]
async fn a_hello_over_a_limit_is_closed_with_the_limit_code_not_a_protocol_reason() {
    let rig = rig().await;
    let keys: Vec<String> = (0..=SessionLimits::default().max_watch_keys)
        .map(|index| format!("key-{index}"))
        .collect();
    let names: Vec<&str> = keys.iter().map(String::as_str).collect();
    let mut raw = Raw::connect(&rig, "pa", "i1", 0, &names).await;
    let seen = raw
        .until(|kind| matches!(kind, frame::Kind::Closed(_)))
        .await;
    assert!(
        !seen
            .iter()
            .any(|frame| matches!(frame.kind, Some(frame::Kind::Rejected(_)))),
        "a refused connection is not also sent a rejected frame: {seen:?}"
    );
    let Some(frame::Kind::Closed(closed)) = seen.last().and_then(|f| f.kind.clone()) else {
        panic!("a closed frame last");
    };
    assert_eq!(
        closed.error.as_ref().unwrap().code,
        crate::codes::LIMIT_EXCEEDED.code
    );
    assert!(!closed.error.as_ref().unwrap().message.is_empty());
}

const BYTES_TYPE: &str = "application/octet-stream";

fn bytes_config(edit: impl FnOnce(&mut SessionEndpointConfig)) -> SessionEndpointConfig {
    config(|config| {
        config.bytes_policy = UiBytesPolicy::new(64 << 20, [BYTES_TYPE]);
        edit(config);
    })
}

/// Deterministic content that is not periodic at the read size.
fn content(len: usize) -> Vec<u8> {
    (0..len)
        .map(|index| ((index * 31 + index / 251) % 256) as u8)
        .collect()
}

fn memory(data: &[u8]) -> UiBytesSource {
    UiBytesSource::Memory(bytes::Bytes::copy_from_slice(data))
}

async fn provider_read_all(
    rig: &Rig,
    viewer: &str,
    reference: &UiBytesRef,
) -> Result<Vec<u8>, crate::UiFailure> {
    let mut out = Vec::new();
    loop {
        let chunk = rig
            .endpoint
            .read_participant_bytes(viewer, reference, out.len() as u64, usize::MAX)
            .await?;
        out.extend_from_slice(&chunk.data);
        if chunk.end {
            return Ok(out);
        }
    }
}

/// One plain HTTP request; returns the status line, the headers and the body.
async fn http_get(rig: &Rig, path: &str, range: Option<&str>) -> (u16, String, Vec<u8>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut stream = TcpStream::connect(rig.addr).await.unwrap();
    let range = range.map_or(String::new(), |range| format!("Range: {range}\r\n"));
    let request = format!("GET {path} HTTP/1.1\r\nHost: x\r\n{range}Connection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8(raw[..split].to_vec()).unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    let mut body = raw[split + 4..].to_vec();
    if head.to_lowercase().contains("transfer-encoding: chunked") {
        body = dechunk(&body);
    }
    (status, head.to_lowercase(), body)
}

fn dechunk(mut raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let line_end = raw.windows(2).position(|w| w == b"\r\n").unwrap();
        let size =
            usize::from_str_radix(std::str::from_utf8(&raw[..line_end]).unwrap(), 16).unwrap();
        raw = &raw[line_end + 2..];
        if size == 0 {
            return out;
        }
        out.extend_from_slice(&raw[..size]);
        raw = &raw[size + 2..];
    }
}

#[tokio::test]
async fn the_client_reads_provider_bytes_larger_than_one_read() {
    let rig = rig_with(bytes_config(|_| {})).await;
    let client = connected(&rig, "pa").await;
    let data = content(700 * 1024 + 17);
    let offer = rig.endpoint.offer_bytes(memory(&data), BYTES_TYPE).unwrap();
    let reference = offer.reference();
    assert_eq!(reference.size_bytes, Some(data.len() as u64));
    let first = client.read_bytes(&reference, 0, usize::MAX).await.unwrap();
    assert_eq!(first.data.len(), 256 * 1024);
    assert!(!first.end);
    let all = client.read_all(&reference, 1 << 20).await.unwrap();
    assert_eq!(&all[..], &data[..]);
    let too_small = client.read_all(&reference, 1024).await.unwrap_err();
    assert_eq!(too_small.code(), crate::codes::LIMIT_EXCEEDED.code);
}

#[tokio::test]
async fn the_provider_reads_participant_bytes_larger_than_one_read() {
    let rig = rig_with(bytes_config(|_| {})).await;
    let client = connected(&rig, "pa").await;
    let data = content(700 * 1024 + 5);
    let offer = client.offer_bytes(memory(&data), BYTES_TYPE).unwrap();
    // Nothing was downloaded yet: the read asks the viewer for a connection.
    let all = provider_read_all(&rig, "pa", &offer.reference())
        .await
        .unwrap();
    assert_eq!(all, data);
}

#[tokio::test]
async fn a_reference_is_not_readable_through_another_participant() {
    let rig = rig_with(bytes_config(|_| {})).await;
    let pa = connected(&rig, "pa").await;
    let _pb = connected(&rig, "pb").await;
    let offer = pa.offer_bytes(memory(b"private"), BYTES_TYPE).unwrap();
    let error = rig
        .endpoint
        .read_participant_bytes("pb", &offer.reference(), 0, 16)
        .await
        .unwrap_err();
    assert_eq!(error.code(), crate::codes::BYTES_NOT_FOUND.code);
    let unknown = rig
        .endpoint
        .read_participant_bytes("nobody", &offer.reference(), 0, 16)
        .await
        .unwrap_err();
    assert_eq!(unknown.code(), crate::codes::PARTICIPANT_UNKNOWN.code);
}

#[tokio::test]
async fn a_read_continues_after_the_bytes_connection_drops() {
    let rig = rig_with(bytes_config(|_| {})).await;
    let client = connected(&rig, "pa").await;
    let data = content(3 * 256 * 1024 + 99);
    let offer = rig.endpoint.offer_bytes(memory(&data), BYTES_TYPE).unwrap();
    let reference = offer.reference();
    let mut got = Vec::new();
    let first = client.read_bytes(&reference, 0, 256 * 1024).await.unwrap();
    got.extend_from_slice(&first.data);
    client.drop_bytes_connection().await;
    // The next chunk is read from where the first one ended.
    loop {
        let chunk = client
            .read_bytes(&reference, got.len() as u64, 256 * 1024)
            .await
            .unwrap();
        got.extend_from_slice(&chunk.data);
        if chunk.end {
            break;
        }
    }
    assert_eq!(got, data);
    // The same, from the provider's side.
    let own = content(2 * 256 * 1024 + 3);
    let viewer_offer = client.offer_bytes(memory(&own), BYTES_TYPE).unwrap();
    let viewer_ref = viewer_offer.reference();
    let first = rig
        .endpoint
        .read_participant_bytes("pa", &viewer_ref, 0, usize::MAX)
        .await
        .unwrap();
    client.drop_bytes_connection().await;
    let mut got = first.data.to_vec();
    while got.len() < own.len() {
        let chunk = rig
            .endpoint
            .read_participant_bytes("pa", &viewer_ref, got.len() as u64, usize::MAX)
            .await
            .unwrap();
        got.extend_from_slice(&chunk.data);
    }
    assert_eq!(got, own);
}

#[tokio::test]
async fn a_dropped_bytes_connection_leaves_the_main_connection_alone() {
    let mut rig = rig_with(bytes_config(|_| {})).await;
    let client = connected(&rig, "pa").await;
    let offer = rig
        .endpoint
        .offer_bytes(memory(b"abc"), BYTES_TYPE)
        .unwrap();
    client.read_bytes(&offer.reference(), 0, 8).await.unwrap();
    client.drop_bytes_connection().await;
    assert_eq!(
        *client.subscribe_connection().borrow(),
        ConnectionState::Live
    );
    client.send_message(json("still here")).await.unwrap();
    assert_eq!(rig.message().await, ("pa".into(), "still here".into()));
}

#[tokio::test]
async fn a_revoked_reference_is_not_found_and_release_revokes_when_asked() {
    let rig = rig_with(bytes_config(|_| {})).await;
    let client = connected(&rig, "pa").await;
    let dropped = rig
        .endpoint
        .offer_bytes(memory(b"abc"), BYTES_TYPE)
        .unwrap();
    let dropped_ref = dropped.reference();
    client.read_bytes(&dropped_ref, 0, 8).await.unwrap();
    drop(dropped);
    let error = client.read_bytes(&dropped_ref, 0, 8).await.unwrap_err();
    assert_eq!(error.code(), crate::codes::BYTES_NOT_FOUND.code);

    let once = rig
        .endpoint
        .offer_bytes(memory(b"xyz"), BYTES_TYPE)
        .unwrap()
        .revoke_on_release();
    let once_ref = once.reference();
    assert!(!once.is_revoked());
    client.read_bytes(&once_ref, 0, 8).await.unwrap();
    let keep = rig
        .endpoint
        .offer_bytes(memory(b"xyz"), BYTES_TYPE)
        .unwrap();
    client.release(&keep.reference());
    client.release(&once_ref);
    // The release travels on the bytes connection; wait until it has landed.
    tokio::time::timeout(WAIT, async {
        loop {
            match client.read_bytes(&once_ref, 0, 8).await {
                Err(error) => return error.code().to_owned(),
                Ok(_) => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        }
    })
    .await
    .map(|code| assert_eq!(code, crate::codes::BYTES_NOT_FOUND.code))
    .expect("the release revokes the reference");
    tokio::time::timeout(WAIT, once.revoked())
        .await
        .expect("the offer learns it was revoked");
    assert!(once.is_revoked());
    assert!(!keep.is_revoked());
    client.read_bytes(&keep.reference(), 0, 8).await.unwrap();
}

#[tokio::test]
async fn a_read_of_bytes_whose_participant_instance_is_replaced_fails_as_source_gone() {
    let rig = rig_with(bytes_config(|_| {})).await;
    let old = connected(&rig, "pa").await;
    let (source, _growth) = UiBytesSource::growing(false);
    let offer = old.offer_bytes(source, BYTES_TYPE).unwrap();
    let reference = offer.reference();
    let endpoint = rig.endpoint.clone();
    let waiting = tokio::spawn(async move {
        endpoint
            .read_participant_bytes("pa", &reference, 0, 16)
            .await
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let _new = connected(&rig, "pa").await;
    let error = tokio::time::timeout(WAIT, waiting)
        .await
        .expect("the read ends")
        .unwrap()
        .unwrap_err();
    assert_eq!(error.code(), crate::codes::BYTES_SOURCE_GONE.code);
}

#[tokio::test]
async fn a_bytes_connection_of_another_instance_is_refused() {
    let rig = rig_with(bytes_config(|_| {})).await;
    let _client = connected(&rig, "pa").await;
    let stream = TcpStream::connect(rig.addr).await.unwrap();
    let origin = rig.base();
    let (mut socket, _) = ws::client_with_headers(
        format!("ws://{}/__afui/runtime/bytes", rig.addr),
        stream,
        &[("origin", origin.trim_end_matches('/'))],
    )
    .await
    .unwrap();
    let hello = wire::encode_batch(&[unordered(frame::Kind::Hello(wire::Hello {
        protocol: Some(protocol("2.0")),
        participant_id: "pa".into(),
        instance_id: "some-other-instance".into(),
        role: Some(wire::hello::Role::Bytes(wire::hello::Bytes {})),
    }))]);
    socket.send(ws::Message::Binary(hello)).await.unwrap();
    let mut reasons = Vec::new();
    while let Some(Ok(ws::Message::Binary(bytes))) = socket.next().await {
        for frame in wire::decode_batch(&bytes).unwrap() {
            if let Some(frame::Kind::Closed(closed)) = frame.kind {
                reasons.push(closed.error.unwrap_or_default().code);
            }
        }
    }
    assert_eq!(reasons, [crate::codes::INSTANCE_MISMATCH.code]);
}

#[tokio::test]
async fn a_large_read_does_not_slow_requests_on_the_main_connection() {
    let mut rig = rig_with(bytes_config(|_| {})).await;
    let client = connected(&rig, "pa").await;
    let data = content(8 << 20);
    let offer = rig.endpoint.offer_bytes(memory(&data), BYTES_TYPE).unwrap();
    let reference = offer.reference();
    let reader = {
        let client = client.clone();
        tokio::spawn(async move { client.read_all(&reference, 16 << 20).await })
    };
    let mut slowest = Duration::ZERO;
    let mut round_trips = 0;
    while !reader.is_finished() {
        let started = std::time::Instant::now();
        let request = client.request(json("ping")).await.unwrap();
        let (viewer, request_id) = rig
            .event(|event| match event {
                ProviderEvent::Request {
                    participant_id,
                    request_id,
                    ..
                } => Some((participant_id, request_id)),
                _ => None,
            })
            .await;
        rig.endpoint
            .finish_request(&viewer, &request_id, Ok(json("pong")));
        request.result().await.unwrap();
        slowest = slowest.max(started.elapsed());
        round_trips += 1;
    }
    assert_eq!(reader.await.unwrap().unwrap().len(), data.len());
    assert!(round_trips > 0);
    assert!(
        slowest < Duration::from_secs(2),
        "slowest round trip {slowest:?}"
    );
}

#[tokio::test]
async fn a_growing_source_holds_a_read_at_its_end_until_bytes_or_its_end_arrive() {
    let rig = rig_with(bytes_config(|_| {})).await;
    let client = connected(&rig, "pa").await;
    let (source, growth) = UiBytesSource::growing(false);
    let offer = rig.endpoint.offer_bytes(source, BYTES_TYPE).unwrap();
    let reference = offer.reference();
    assert_eq!(reference.size_bytes, None);
    assert_eq!(reference.url, None);
    growth.append(b"abc");
    let first = client.read_bytes(&reference, 0, 16).await.unwrap();
    assert_eq!((&first.data[..], first.end), (&b"abc"[..], false));

    let waiting = {
        let client = client.clone();
        let reference = reference.clone();
        tokio::spawn(async move { client.read_bytes(&reference, 3, 16).await })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!waiting.is_finished(), "the read waits at the end");
    growth.append(b"de");
    let more = waiting.await.unwrap().unwrap();
    assert_eq!((&more.data[..], more.end), (&b"de"[..], false));

    growth.finish();
    let last = client.read_bytes(&reference, 5, 16).await.unwrap();
    assert!(last.data.is_empty());
    assert!(last.end);
}

#[tokio::test]
async fn cancelling_a_waiting_read_frees_its_slot() {
    let rig = rig_with(bytes_config(|config| {
        config.limits.max_concurrent_reads = 1
    }))
    .await;
    let client = connected(&rig, "pa").await;
    let (source, _growth) = UiBytesSource::growing(false);
    let waiting_offer = rig.endpoint.offer_bytes(source, BYTES_TYPE).unwrap();
    let plain = rig
        .endpoint
        .offer_bytes(memory(b"plain"), BYTES_TYPE)
        .unwrap();
    let reference = waiting_offer.reference();
    {
        let waiting = client.read_bytes(&reference, 0, 16);
        tokio::pin!(waiting);
        assert!(
            tokio::time::timeout(Duration::from_millis(300), &mut waiting)
                .await
                .is_err(),
            "the first read is still waiting"
        );
        let error = tokio::time::timeout(WAIT, client.read_bytes(&plain.reference(), 0, 16))
            .await
            .expect("the saturated connection answers")
            .unwrap_err();
        assert_eq!(error.code(), crate::codes::READS_FULL.code);
        assert_eq!(error.class().as_str(), "unavailable");
        assert!(error.is_retryable());
    }
    // With one slot, this only succeeds when the cancelled read let it go.
    let chunk = tokio::time::timeout(WAIT, client.read_bytes(&plain.reference(), 0, 16))
        .await
        .expect("the slot is free")
        .unwrap();
    assert_eq!(&chunk.data[..], b"plain");
}

#[tokio::test]
async fn a_sequential_source_refuses_a_position_it_released() {
    let rig = rig_with(bytes_config(|_| {})).await;
    let client = connected(&rig, "pa").await;
    let (source, growth) = UiBytesSource::growing(true);
    let offer = rig.endpoint.offer_bytes(source, BYTES_TYPE).unwrap();
    let reference = offer.reference();
    growth.append(b"abcdef");
    client.read_bytes(&reference, 0, 3).await.unwrap();
    client.read_bytes(&reference, 3, 3).await.unwrap();
    let error = client.read_bytes(&reference, 0, 3).await.unwrap_err();
    assert_eq!(error.code(), crate::codes::BYTES_OFFSET_EXPIRED.code);
}

#[tokio::test]
async fn http_serves_known_length_bytes_with_a_single_range() {
    let rig = rig_with(bytes_config(|_| {})).await;
    let data = content(1000);
    let offer = rig.endpoint.offer_bytes(memory(&data), BYTES_TYPE).unwrap();
    let url = format!("/{}", offer.reference().url.unwrap());

    let (status, head, body) = http_get(&rig, &url, None).await;
    assert_eq!(status, 200);
    assert_eq!(body, data);
    assert!(head.contains("cache-control: no-store"));
    assert!(head.contains("x-content-type-options: nosniff"));
    assert!(head.contains("content-disposition: inline"));

    let (status, head, body) = http_get(&rig, &url, Some("bytes=10-19")).await;
    assert_eq!(status, 206);
    assert_eq!(body, &data[10..20]);
    assert!(head.contains("content-range: bytes 10-19/1000"));

    let (status, head, body) = http_get(&rig, &url, Some("bytes=990-")).await;
    assert_eq!(status, 206);
    assert_eq!(body, &data[990..]);
    assert!(head.contains("content-range: bytes 990-999/1000"));

    let (status, _, _) = http_get(&rig, &url, Some("bytes=2000-")).await;
    assert_eq!(status, 416);

    drop(offer);
    let (status, _, _) = http_get(&rig, &url, None).await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn http_reads_a_file_by_segment_and_has_no_address_for_a_growing_source() {
    let rig = rig_with(bytes_config(|_| {})).await;
    let directory = tempfile::tempdir().unwrap();
    let data = content(300 * 1024);
    std::fs::write(directory.path().join("big.bin"), &data).unwrap();
    let file = std::fs::File::open(directory.path().join("big.bin")).unwrap();
    let offer = rig
        .endpoint
        .offer_bytes(UiBytesSource::File(file), BYTES_TYPE)
        .unwrap();
    let reference = offer.reference();
    assert_eq!(reference.size_bytes, Some(data.len() as u64));
    let url = format!("/{}", reference.url.clone().unwrap());
    let (status, _, body) = http_get(&rig, &url, Some("bytes=70000-200000")).await;
    assert_eq!(status, 206);
    assert_eq!(body, &data[70000..=200000]);
    let (status, _, body) = http_get(&rig, &url, None).await;
    assert_eq!(status, 200);
    assert_eq!(body, data);

    let client = connected(&rig, "pa").await;
    assert_eq!(
        &client.read_all(&reference, 1 << 20).await.unwrap()[..],
        &data[..]
    );

    let (source, _growth) = UiBytesSource::growing(false);
    let growing = rig.endpoint.offer_bytes(source, BYTES_TYPE).unwrap();
    let (status, _, _) = http_get(
        &rig,
        &format!("/__afui/bytes/{}", growing.reference().ref_id),
        None,
    )
    .await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn offers_outside_the_policy_are_refused() {
    let rig = rig_with(bytes_config(|config| {
        config.bytes_policy = UiBytesPolicy::new(8, ["image/png"]);
    }))
    .await;
    assert!(
        rig.endpoint
            .offer_bytes(memory(b"12345678"), "image/png")
            .is_ok()
    );
    assert!(
        rig.endpoint
            .offer_bytes(memory(b"123456789"), "image/png")
            .is_err()
    );
    assert!(rig.endpoint.offer_bytes(memory(b"1"), "text/html").is_err());
}

#[tokio::test]
async fn participant_visibility_is_passive_and_survives_a_resume() {
    use crate::UiParticipantVisibility::{Hidden, Unknown};
    let mut rig = rig().await;
    let client = connected(&rig, "viewer-visibility").await;
    let read_visibility = |event: ProviderEvent| match event {
        ProviderEvent::RosterChanged(roster) => roster
            .get("viewer-visibility")
            .map(|viewer| (viewer.connected, viewer.visibility)),
        ProviderEvent::ParticipantActive { .. } => panic!("visibility must not count as input"),
        _ => None,
    };
    assert_eq!(rig.event(read_visibility).await, (true, Unknown));
    client.set_visibility(Hidden).unwrap();
    assert_eq!(rig.event(read_visibility).await, (true, Hidden));
    client.reconnect().unwrap();
    assert_eq!(rig.event(read_visibility).await, (false, Unknown));
    assert_eq!(rig.event(read_visibility).await, (true, Hidden));
}
