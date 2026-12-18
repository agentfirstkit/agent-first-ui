//! The server end of an endpoint: one WebSocket per participant connection, joined to a
//! shared [`SessionCore`].
//!
//! The endpoint owns sockets and timers only. Every decision (what a hello
//! means, which frames a participant is owed, who hears a message) is the core's;
//! the endpoint moves bytes in and out of it. It does not know about sessions:
//! whatever hosts it supplies an upgraded connection and consumes
//! [`ProviderEvent`]s.
//!
//! The core is one `std::sync::Mutex` and is never held across an await.
//! Frames the core addresses to a participant are queued, still under the lock, onto
//! that participant's current connection, so the order the core decided is the
//! order the connection writes.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use axum::response::Response;
use serde_json::json;
use tokio::sync::{mpsc, watch};

use super::participants::UiParticipants;
use crate::UiFailure;
use crate::codes;
use crate::lock;
use crate::serving::UiBytesPolicy;
use crate::socket::{Incoming, ServerSocket, Upgrade};
use crate::wire::{self, Frame, frame};

use super::bytes::{
    BytesHub, SidePeer, UiBytesChunk, UiBytesOffer, UiBytesRef, UiBytesSource, hub::Register,
};
use super::core::{Forward, HelloInput, HostOutcome, Output, ProviderEvent, SessionCore};
use super::requests::RequestResult;
use super::values::{UiAudience, UiValueStats};
use super::{SessionLimits, unordered};
use crate::UiParticipantRole;

const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

/// What an endpoint is configured with.
#[derive(Debug, Clone)]
pub(crate) struct SessionEndpointConfig {
    pub limits: SessionLimits,
    /// How long a participant that dropped may stay away before it leaves.
    pub grace: Duration,
    /// Hold messages for a participant until `start_participant`.
    pub gated: bool,
    /// How many messages and requests may wait for the Provider to read them.
    pub provider_inbox: usize,
    /// Offer permessage-deflate.
    pub compress: bool,
    /// A participant that presents this key in its hello is the local window.
    /// With none, a participant is remote exactly when it came through a proxy.
    pub window_key: Option<String>,
    /// What the Provider may offer as bytes.
    pub bytes_policy: UiBytesPolicy,
    /// The host requests the runtime answers itself for the local window,
    /// as the host of the window it opened. Another connection asks them of
    /// the session's hosts.
    pub window_host: crate::UiHostOffer,
}

impl Default for SessionEndpointConfig {
    fn default() -> Self {
        Self {
            limits: SessionLimits::default(),
            grace: Duration::from_secs(30),
            gated: false,
            provider_inbox: 64,
            compress: true,
            window_key: None,
            bytes_policy: UiBytesPolicy::new(0, std::iter::empty::<String>()),
            window_host: crate::UiHostOffer::default(),
        }
    }
}

/// How long a read of a participant's bytes waits for its bytes connection.
const BYTES_CONNECT_WAIT: Duration = Duration::from_secs(10);

enum ToConn {
    Frame(Box<Frame>),
    Close(UiFailure),
}

struct Conn {
    generation: u64,
    tx: mpsc::UnboundedSender<ToConn>,
}

/// What every participant is sent in its welcome, and can change while the endpoint
/// runs.
#[derive(Default)]
struct WelcomeExtras {
    metadata: Option<crate::UiSessionMetadata>,
    focus: Option<wire::Focus>,
}

struct Inner {
    config: SessionEndpointConfig,
    welcome: Mutex<WelcomeExtras>,
    core: Mutex<SessionCore>,
    conns: Mutex<BTreeMap<String, Conn>>,
    events: mpsc::UnboundedSender<ProviderEvent>,
    pending: Arc<AtomicUsize>,
    generation: AtomicU64,
    ended: watch::Sender<bool>,
    grace_ms: AtomicU64,
    bytes: BytesHub,
}

fn counts_toward_inbox(event: &ProviderEvent) -> bool {
    matches!(
        event,
        ProviderEvent::Message { .. } | ProviderEvent::Request { .. }
    )
}

/// What the Provider reads.
pub(crate) struct ProviderEvents {
    receiver: mpsc::UnboundedReceiver<ProviderEvent>,
    /// Weak, so the Provider's reader does not keep the endpoint, and with it
    /// the sending half of `receiver`, alive.
    endpoint: Weak<Inner>,
}

impl ProviderEvents {
    pub(crate) async fn recv(&mut self) -> Option<ProviderEvent> {
        let event = self.recv_uncounted().await?;
        if counts_toward_inbox(&event)
            && let Some(inner) = self.endpoint.upgrade()
        {
            inner.inbox_taken();
        }
        Some(event)
    }

    /// The next event without freeing its place in the inbox. The reader
    /// frees it with [`SessionEndpoint::inbox_taken`] once the Provider has taken it.
    pub(crate) async fn recv_uncounted(&mut self) -> Option<ProviderEvent> {
        self.receiver.recv().await
    }
}

/// An endpoint: the core, its connections, and the calls a Provider makes.
#[derive(Clone)]
pub(crate) struct SessionEndpoint {
    inner: Arc<Inner>,
}

impl SessionEndpoint {
    pub(crate) fn new(config: SessionEndpointConfig) -> (Self, ProviderEvents) {
        let (events, receiver) = mpsc::unbounded_channel();
        let pending = Arc::new(AtomicUsize::new(0));
        let core = SessionCore::new(
            config.limits.clone(),
            config.gated,
            config.window_host.clone(),
        );
        let config_grace = config.grace;
        let endpoint = Self {
            inner: Arc::new(Inner {
                welcome: Mutex::new(WelcomeExtras::default()),
                config,
                core: Mutex::new(core),
                conns: Mutex::new(BTreeMap::new()),
                events,
                pending: Arc::clone(&pending),
                generation: AtomicU64::new(0),
                ended: watch::channel(false).0,
                grace_ms: AtomicU64::new(
                    u64::try_from(config_grace.as_millis()).unwrap_or(u64::MAX),
                ),
                bytes: BytesHub::default(),
            }),
        };
        let events = ProviderEvents {
            receiver,
            endpoint: Arc::downgrade(&endpoint.inner),
        };
        (endpoint, events)
    }

    /// Accept an upgraded connection. `proxied` says it came through a proxy
    /// for a person on another device.
    pub(crate) fn accept(&self, upgrade: Upgrade, proxied: bool) -> Response {
        let inner = Arc::clone(&self.inner);
        crate::socket::accept(
            upgrade,
            inner.config.limits.max_message_bytes,
            inner.config.compress,
            move |socket| inner.serve(socket, proxied),
        )
    }

    /// An event counted toward the inbox was taken by the Provider.
    pub(crate) fn inbox_taken(&self) {
        self.inner.inbox_taken();
    }

    /// How long a participant that dropped may stay away, from now on.
    pub(crate) fn set_grace(&self, grace: Duration) {
        let millis = u64::try_from(grace.as_millis()).unwrap_or(u64::MAX);
        self.inner.grace_ms.store(millis, Ordering::Relaxed);
    }

    /// Wait until the participant has acknowledged every ordered frame sent to it,
    /// or `limit` passes. A participant that is not there cannot hold this up.
    pub(crate) async fn wait_acknowledged(&self, participant: &str, limit: Duration) {
        let _ = tokio::time::timeout(limit, async {
            loop {
                let (open, behind) = {
                    let core = lock(&self.inner.core);
                    (
                        core.roster().get(participant).is_some_and(|v| v.connected),
                        core.unacknowledged(participant),
                    )
                };
                if !open || behind == 0 {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
    }

    /// Replace the metadata used for admission and later welcomes.
    pub(crate) fn set_metadata(&self, metadata: crate::UiSessionMetadata) {
        lock(&self.inner.welcome).metadata = Some(metadata);
    }

    /// Retain the focus for later connection synchronizations.
    pub(crate) fn set_focus(&self, focus: wire::Focus) {
        lock(&self.inner.welcome).focus = Some(focus);
    }

    /// The current value of a key published to every participant.
    pub(crate) fn retained(&self) -> Vec<(String, wire::Payload)> {
        lock(&self.inner.core)
            .retained()
            .map(|(key, value)| (key.to_owned(), value.clone()))
            .collect()
    }

    /// Send one frame that is not on the ordered path to a participant's current
    /// connection. It is lost when the participant has none.
    pub(crate) fn send_frame(&self, participant: &str, kind: frame::Kind) {
        if let Some(conn) = lock(&self.inner.conns).get(participant) {
            let _ = conn.tx.send(ToConn::Frame(Box::new(unordered(kind))));
        }
    }

    /// Send one unordered frame to every connected participant.
    pub(crate) fn send_to_all(&self, kind: &frame::Kind) {
        for conn in lock(&self.inner.conns).values() {
            let _ = conn
                .tx
                .send(ToConn::Frame(Box::new(unordered(kind.clone()))));
        }
    }

    pub(crate) fn roster(&self) -> UiParticipants {
        lock(&self.inner.core).roster()
    }

    /// What each published value key has cost so far, by key.
    pub(crate) fn value_stats(&self) -> BTreeMap<String, UiValueStats> {
        lock(&self.inner.core).value_stats()
    }

    pub(crate) fn publish_value(
        &self,
        audience: UiAudience,
        key: &str,
        payload: wire::Payload,
    ) -> Result<(), UiFailure> {
        self.with_core(|core| core.publish_value(audience, key, payload))
    }

    pub(crate) fn clear_value(&self, audience: UiAudience, key: &str) -> Result<(), UiFailure> {
        self.with_core(|core| core.clear_value(audience, key))
    }

    pub(crate) fn send_message(
        &self,
        audience: UiAudience,
        payload: wire::Payload,
    ) -> Result<(), UiFailure> {
        self.with_core(|core| core.send_message(audience, payload))
    }

    pub(crate) fn start_participant(
        &self,
        participant: &str,
        payload: wire::Payload,
    ) -> Result<(), UiFailure> {
        self.with_core(|core| core.start_participant(participant, payload))
    }

    /// Open a request to a participant. It ends as a timeout when `timeout` runs
    /// out before the participant answers.
    pub(crate) fn open_request(
        &self,
        participant: &str,
        request_id: &str,
        payload: wire::Payload,
        timeout: Duration,
    ) -> Result<(), UiFailure> {
        let deadline = Instant::now() + timeout;
        self.with_core(|core| core.open_request(participant, request_id, payload, deadline))?;
        let inner = Arc::clone(&self.inner);
        tokio::spawn(async move {
            // A little past the deadline: the core compares against its own
            // clock reading.
            tokio::time::sleep(timeout + Duration::from_millis(5)).await;
            let mut core = lock(&inner.core);
            let out = core.expire_requests(Instant::now());
            inner.dispatch(out);
        });
        Ok(())
    }

    pub(crate) fn cancel_request(&self, participant: &str, request_id: &str) {
        let mut core = lock(&self.inner.core);
        let out = core.cancel_request(participant, request_id);
        self.inner.dispatch(out);
    }

    pub(crate) fn progress_request(
        &self,
        participant: &str,
        request_id: &str,
        payload: wire::Payload,
    ) {
        let mut core = lock(&self.inner.core);
        let out = core.progress_request(participant, request_id, payload);
        self.inner.dispatch(out);
    }

    pub(crate) fn finish_request(
        &self,
        participant: &str,
        request_id: &str,
        result: RequestResult,
    ) {
        let mut core = lock(&self.inner.core);
        let out = core.finish_request(participant, request_id, result);
        self.inner.dispatch(out);
    }

    /// Open a host request the Provider makes itself.
    pub(crate) fn open_host_request(&self, request_id: &str) -> Result<(), UiFailure> {
        lock(&self.inner.core).open_host_request(request_id)
    }

    /// Hand an admitted host request to a host that offers its method.
    pub(crate) fn forward_host_request(
        &self,
        asker: &str,
        request_id: &str,
        method: wire::HostMethod,
    ) -> Forward {
        let mut core = lock(&self.inner.core);
        let (forward, out) = core.forward_host_request(asker, request_id, method);
        self.inner.dispatch(out);
        forward
    }

    /// Whether the runtime answers this waiting host request itself, as the
    /// host of the local window `asker` is.
    pub(crate) fn answer_host_request_locally(&self, asker: &str, request_id: &str) -> bool {
        lock(&self.inner.core).answer_host_request_locally(asker, request_id)
    }

    /// End a host request the runtime settles itself.
    pub(crate) fn finish_host_request(&self, asker: &str, request_id: &str, outcome: HostOutcome) {
        let mut core = lock(&self.inner.core);
        let out = core.finish_host_request(asker, request_id, outcome);
        self.inner.dispatch(out);
    }

    /// The Provider gives up on a host request it made.
    pub(crate) fn cancel_host_request(&self, request_id: &str) {
        let mut core = lock(&self.inner.core);
        let out = core.cancel_host_request(request_id);
        self.inner.dispatch(out);
    }

    /// Accept an upgraded bytes connection of a participant.
    pub(crate) fn accept_bytes(&self, upgrade: Upgrade) -> Response {
        let inner = Arc::clone(&self.inner);
        crate::socket::accept(
            upgrade,
            inner.config.limits.max_message_bytes,
            false,
            move |socket| inner.serve_bytes(socket),
        )
    }

    /// Offer bytes the participants can read. Refused unless the policy admits the
    /// media type and, for a source of known length, its size.
    pub(crate) fn offer_bytes(
        &self,
        source: UiBytesSource,
        media_type: &str,
    ) -> Result<UiBytesOffer, UiFailure> {
        let policy = &self.inner.config.bytes_policy;
        if !policy.admits(media_type) {
            return Err(codes::BYTES_MEDIA_TYPE_DENIED.error("the media type is not admitted"));
        }
        if source
            .length()
            .is_some_and(|length| length > policy.max_bytes())
        {
            return Err(codes::LIMIT_EXCEEDED.error("the bytes are larger than the policy allows"));
        }
        self.inner.bytes.table.offer(source, media_type, true)
    }

    /// The HTTP answer for an address `__afui/bytes/<id>`: only bytes of a
    /// known length that a Provider offered, with a single `Range` if given.
    pub(crate) async fn serve_bytes(&self, id: &str, range: Option<&str>) -> Response {
        use axum::response::IntoResponse;

        match self.inner.bytes.table.entry(id) {
            Some(entry) => super::bytes::http::respond(entry, range).await,
            None => axum::http::StatusCode::NOT_FOUND.into_response(),
        }
    }

    /// Read bytes a participant offered. A participant without a bytes connection is
    /// asked to open one and given ten seconds to do so.
    pub(crate) async fn read_participant_bytes(
        &self,
        participant: &str,
        reference: &UiBytesRef,
        offset: u64,
        max_len: usize,
    ) -> Result<UiBytesChunk, UiFailure> {
        if !self.inner.bytes.knows(participant) {
            return Err(codes::PARTICIPANT_UNKNOWN.error("no such participant"));
        }
        let max_len = max_len.min(self.inner.config.limits.max_read_bytes);
        let mut attempt = 0;
        loop {
            attempt += 1;
            let peer = self.participant_bytes_peer(participant).await?;
            match peer.read_remote(&reference.ref_id, offset, max_len).await {
                Err(error) if error.code() == codes::BYTES_CONNECTION_LOST.code && attempt < 3 => {}
                other => return other,
            }
        }
    }

    /// The participant no longer needs a reference it offered.
    pub(crate) fn release_participant_bytes(&self, participant: &str, reference: &UiBytesRef) {
        if let Some(peer) = self.inner.bytes.peer_for(participant) {
            peer.release_remote(&reference.ref_id);
        }
    }

    async fn participant_bytes_peer(&self, participant: &str) -> Result<Arc<SidePeer>, UiFailure> {
        if let Some(peer) = self.inner.bytes.peer_for(participant) {
            return Ok(peer);
        }
        if let Some(conn) = lock(&self.inner.conns).get(participant) {
            let _ = conn.tx.send(ToConn::Frame(Box::new(unordered(
                frame::Kind::BytesWanted(wire::BytesWanted {}),
            ))));
        }
        self.inner
            .bytes
            .wait_peer(participant, BYTES_CONNECT_WAIT)
            .await
            .ok_or_else(|| {
                codes::BYTES_SOURCE_GONE.error("the participant did not open a bytes connection")
            })
    }

    /// The session ended: every participant is told and its connection closed.
    pub(crate) fn end(&self) {
        self.inner.ended.send_replace(true);
        self.inner.bytes.end();
        for conn in lock(&self.inner.conns).values() {
            let _ = conn.tx.send(ToConn::Close(
                codes::SESSION_ENDED.error("the UI session ended"),
            ));
        }
    }

    fn with_core(
        &self,
        call: impl FnOnce(&mut SessionCore) -> Result<Output, UiFailure>,
    ) -> Result<(), UiFailure> {
        let mut core = lock(&self.inner.core);
        let out = call(&mut core)?;
        self.inner.dispatch(out);
        Ok(())
    }
}

impl Inner {
    /// The Provider took a message or request: its place goes to the oldest
    /// one held while the inbox was full.
    fn inbox_taken(&self) {
        let _ = self
            .pending
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
        let mut core = lock(&self.core);
        if !core.has_held() {
            return;
        }
        let room = self
            .config
            .provider_inbox
            .saturating_sub(self.pending.load(Ordering::SeqCst));
        if room > 0 {
            let out = core.release_held(room);
            self.dispatch(out);
        }
    }

    /// Queue what the core produced. Called with the core locked, so the
    /// order the core decided is the order of each connection's queue.
    fn dispatch(&self, out: Output) {
        for event in out.events {
            if let ProviderEvent::ParticipantLeft { participant_id } = &event {
                self.bytes.left(participant_id);
            }
            if counts_toward_inbox(&event) {
                self.pending.fetch_add(1, Ordering::SeqCst);
            }
            let _ = self.events.send(event);
        }
        if out.frames.is_empty() {
            return;
        }
        let conns = lock(&self.conns);
        for outbound in out.frames {
            if let Some(conn) = conns.get(&outbound.participant_id) {
                let _ = conn.tx.send(ToConn::Frame(Box::new(outbound.frame)));
            }
        }
    }

    fn complete_sync(&self, participant: &str, out: &mut Output) {
        let extras = lock(&self.welcome);
        let mut hosts_index = None;
        for (index, outbound) in out.frames.iter_mut().enumerate() {
            if outbound.participant_id != participant {
                continue;
            }
            match &mut outbound.frame.kind {
                Some(frame::Kind::Welcome(welcome)) => {
                    welcome.metadata = extras.metadata.as_ref().map(wire::SessionMetadata::from);
                }
                Some(frame::Kind::Hosts(_)) => {
                    hosts_index = Some(index);
                    break;
                }
                _ => {}
            }
        }
        if let (Some(index), Some(focus)) = (hosts_index, extras.focus.as_ref()) {
            out.frames.insert(
                index,
                super::core::Outbound {
                    participant_id: participant.to_owned(),
                    frame: unordered(frame::Kind::Focus(focus.clone())),
                },
            );
        }
    }

    /// Judge a viewer against the session's declared panels and render contract.
    fn admit_role(&self, role: &UiParticipantRole) -> Result<(), UiFailure> {
        let UiParticipantRole::Viewer {
            panel, implements, ..
        } = role
        else {
            return Ok(());
        };
        let welcome = lock(&self.welcome);
        let Some(metadata) = &welcome.metadata else {
            return Ok(());
        };
        let Some(declaration) = &metadata.declaration else {
            return Ok(());
        };
        if let Some(panel) = panel
            && declaration.panel(panel).is_none()
        {
            return Err(codes::PANEL_UNDECLARED.error("the session declares no such panel")
                .with_details(json!({
                    "panel": panel,
                    "declared": declaration.panels.iter().map(|panel| &panel.id).collect::<Vec<_>>(),
                })));
        }
        let requires = &declaration.requires;
        if let Some(offered) = implements
            && let Err(mismatch) = requires.unmet_by(offered)
        {
            return Err(codes::CONTRACT_UNSUPPORTED
                .error("the renderer does not meet the session's requirements")
                .with_details(json!({
                    "requires": requires,
                    "offered": offered,
                    "missing": mismatch.missing_json(),
                })));
        }
        if metadata.view.is_some() && implements.is_none() {
            return Err(codes::IMPLEMENTS_REQUIRED
                .error("the viewer must declare its renderer contract")
                .with_details(json!({"requires": requires})));
        }
        Ok(())
    }

    async fn refuse_participant(
        &self,
        socket: &mut ServerSocket,
        participant_id: String,
        error: UiFailure,
    ) {
        let _ = self.events.send(ProviderEvent::Refused {
            participant_id,
            error: error.clone(),
        });
        send_closed(socket, &error).await;
    }

    fn presents_window_key(&self, candidate: &str) -> bool {
        use subtle::ConstantTimeEq;
        self.config.window_key.as_ref().is_some_and(|key| {
            !candidate.is_empty() && bool::from(candidate.as_bytes().ct_eq(key.as_bytes()))
        })
    }

    /// The first message of a connection, or `None` when it never comes or the
    /// session ends first.
    async fn first_batch(&self, socket: &mut ServerSocket) -> Option<Vec<Frame>> {
        let mut ended = self.ended.subscribe();
        tokio::select! {
            batch = read_hello(socket) => batch,
            _ = ended.wait_for(|ended| *ended) => None,
        }
    }

    async fn serve(self: Arc<Self>, mut socket: ServerSocket, proxied: bool) {
        let Some(mut first) = self.first_batch(&mut socket).await else {
            let _ = socket.close().await;
            return;
        };
        let Some(frame::Kind::Hello(hello)) = first.remove(0).kind else {
            send_closed(
                &mut socket,
                &codes::PROTOCOL_INVALID.error("the first frame must be a hello"),
            )
            .await;
            return;
        };
        if !admit_hello(&mut socket, &hello).await {
            return;
        }
        let (role, participant) = match hello.role {
            Some(wire::hello::Role::Viewer(viewer)) => {
                let Ok(implements) = viewer
                    .implements
                    .map(crate::UiContract::try_from)
                    .transpose()
                else {
                    self.refuse_participant(
                        &mut socket,
                        hello.participant_id,
                        codes::PROTOCOL_INVALID.error("invalid renderer contract in hello"),
                    )
                    .await;
                    return;
                };
                (
                    UiParticipantRole::Viewer {
                        panel: (!viewer.panel.is_empty()).then_some(viewer.panel),
                        locale: (!viewer.locale.is_empty()).then_some(viewer.locale),
                        implements,
                    },
                    viewer.participant.unwrap_or_default(),
                )
            }
            Some(wire::hello::Role::Host(host)) => (
                UiParticipantRole::Host(host.offer.map_or_default(crate::UiHostOffer::from)),
                host.participant.unwrap_or_default(),
            ),
            _ => {
                send_closed(
                    &mut socket,
                    &codes::PROTOCOL_INVALID
                        .error("the hello of a main connection takes the viewer or the host role"),
                )
                .await;
                return;
            }
        };
        if *self.ended.borrow() {
            send_closed(
                &mut socket,
                &codes::SESSION_ENDED.error("the UI session ended"),
            )
            .await;
            return;
        }
        // Remote unless proven local. Only a window the host opened holds the
        // key, so only it may ask this machine to open a URL. Without a
        // configured key a participant is remote exactly when it was proxied.
        let remote = proxied
            || (self.config.window_key.is_some()
                && !self.presents_window_key(&participant.window_key));
        if let Err(refusal) = self.admit_role(&role) {
            self.refuse_participant(&mut socket, hello.participant_id, refusal)
                .await;
            return;
        }
        let participant_id = hello.participant_id.clone();
        let instance = hello.instance_id.clone();
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let joined = {
            let mut core = lock(&self.core);
            let input = HelloInput {
                participant_id: participant_id.clone(),
                instance_id: hello.instance_id,
                last_received: participant.last_received,
                caller: participant.caller().into(),
                watch: participant.watch,
                role,
                remote,
                content: participant.content,
            };
            match core.hello(input, generation) {
                Ok(mut out) => {
                    self.complete_sync(&participant_id, &mut out);
                    if let Some(old) = lock(&self.conns).insert(
                        participant_id.clone(),
                        Conn {
                            generation,
                            tx: tx.clone(),
                        },
                    ) {
                        let _ = old.tx.send(ToConn::Close(
                            codes::PARTICIPANT_REPLACED
                                .error("this participant was opened somewhere else"),
                        ));
                    }
                    self.dispatch(out);
                    self.bytes.joined(&participant_id, &instance);
                    Ok(())
                }
                Err(error) => Err(error),
            }
        };
        if let Err(error) = joined {
            send_closed(&mut socket, &error).await;
            return;
        }
        // The rest of the hello's batch is ordinary traffic.
        for frame in first {
            self.handle_participant_frame(&participant_id, frame);
        }
        self.run(&mut socket, &participant_id, &mut rx).await;
        self.disconnect(&participant_id, generation);
    }

    /// A bytes connection: one hello, then reads in both directions until
    /// either end closes.
    async fn serve_bytes(self: Arc<Self>, mut socket: ServerSocket) {
        let Some(mut first) = self.first_batch(&mut socket).await else {
            let _ = socket.close().await;
            return;
        };
        let Some(frame::Kind::Hello(hello)) = first.remove(0).kind else {
            send_closed(
                &mut socket,
                &codes::PROTOCOL_INVALID.error("the first frame must be a hello"),
            )
            .await;
            return;
        };
        if !admit_hello(&mut socket, &hello).await {
            return;
        }
        if !matches!(hello.role, Some(wire::hello::Role::Bytes(_))) {
            send_closed(
                &mut socket,
                &codes::PROTOCOL_INVALID
                    .error("the hello of a bytes connection takes the bytes role"),
            )
            .await;
            return;
        }
        let limits = &self.config.limits;
        let (out, mut outgoing) = mpsc::unbounded_channel();
        let peer = SidePeer::new(self.bytes.table.clone(), limits, out);
        let registered = {
            self.bytes.register(
                &hello.participant_id,
                &hello.instance_id,
                &peer,
                limits.max_bytes_connections,
            )
        };
        match registered {
            Ok(()) => {}
            Err(Register::Mismatch) => {
                send_closed(
                    &mut socket,
                    &codes::INSTANCE_MISMATCH
                        .error("the bytes connection names another instance of this participant"),
                )
                .await;
                return;
            }
            Err(Register::TooMany) => {
                send_closed(
                    &mut socket,
                    &codes::LIMIT_EXCEEDED.error("too many bytes connections"),
                )
                .await;
                return;
            }
        }
        for frame in first {
            peer.handle(frame);
        }
        let mut closing = peer.subscribe_close();
        let mut tick = tokio::time::interval(Duration::from_millis(u64::from(
            limits.keepalive_interval_ms,
        )));
        let mut last_received = Instant::now();
        let timeout = Duration::from_millis(u64::from(limits.keepalive_timeout_ms));
        loop {
            tokio::select! {
                incoming = socket.recv() => match incoming {
                    Some(Ok(Incoming::Binary(bytes))) => {
                        last_received = Instant::now();
                        let Ok(frames) = wire::decode_batch_with_limit(&bytes, limits.max_message_bytes) else {
                            send_closed(&mut socket, &codes::PROTOCOL_INVALID.error("undecodable batch")).await;
                            break;
                        };
                        for frame in frames {
                            peer.handle(frame);
                        }
                    }
                    Some(Ok(Incoming::Control)) => last_received = Instant::now(),
                    Some(Ok(Incoming::Text)) => {
                        send_closed(&mut socket, &codes::PROTOCOL_INVALID.error("text messages are not part of the protocol")).await;
                        break;
                    }
                    Some(Ok(Incoming::Close) | Err(_)) | None => break,
                },
                queued = outgoing.recv() => {
                    let Some(first) = queued else { break };
                    let mut frames = vec![first];
                    while let Ok(next) = outgoing.try_recv() {
                        frames.push(next);
                    }
                    if super::write_frames(&mut socket, &frames, limits.max_message_bytes).await.is_err() {
                        break;
                    }
                }
                changed = closing.changed() => {
                    let reason = if changed.is_ok() { closing.borrow().clone() } else { None };
                    if let Some(reason) = reason {
                        send_closed(&mut socket, &reason).await;
                    }
                    break;
                }
                _ = tick.tick() => {
                    if Instant::now().duration_since(last_received) > timeout {
                        send_closed(&mut socket, &codes::KEEPALIVE_TIMEOUT.error("nothing was heard on the connection in time")).await;
                        break;
                    }
                }
            }
        }
        peer.close(UiFailure::new(
            codes::BYTES_CONNECTION_LOST.code,
            "the bytes connection ended",
        ));
        self.bytes.unregister(&hello.participant_id, &peer);
    }

    fn handle_participant_frame(&self, participant: &str, frame: Frame) {
        let mut core = lock(&self.core);
        let full = self.pending.load(Ordering::SeqCst) >= self.config.provider_inbox;
        let out = core.frame_from_participant(participant, frame, full);
        self.dispatch(out);
    }

    async fn run(
        &self,
        socket: &mut ServerSocket,
        participant: &str,
        rx: &mut mpsc::UnboundedReceiver<ToConn>,
    ) {
        let limits = &self.config.limits;
        let interval = Duration::from_millis(u64::from(limits.keepalive_interval_ms));
        let timeout = Duration::from_millis(u64::from(limits.keepalive_timeout_ms));
        let step = (interval.min(timeout) / 4).max(Duration::from_millis(5));
        let mut tick = tokio::time::interval(step);
        let mut last_sent = Instant::now();
        let mut last_received = Instant::now();
        loop {
            tokio::select! {
                incoming = socket.recv() => match incoming {
                    Some(Ok(Incoming::Binary(bytes))) => {
                        last_received = Instant::now();
                        match wire::decode_batch_with_limit(&bytes, limits.max_message_bytes) {
                            Ok(frames) => {
                                for frame in frames {
                                    self.handle_participant_frame(participant, frame);
                                }
                            }
                            Err(_) => {
                                send_closed(socket, &codes::PROTOCOL_INVALID.error("undecodable batch")).await;
                                return;
                            }
                        }
                    }
                    Some(Ok(Incoming::Control)) => last_received = Instant::now(),
                    Some(Ok(Incoming::Text)) => {
                        send_closed(socket, &codes::PROTOCOL_INVALID.error("text messages are not part of the protocol")).await;
                        return;
                    }
                    Some(Ok(Incoming::Close) | Err(_)) | None => return,
                },
                queued = rx.recv() => {
                    let Some(first) = queued else { return };
                    let mut frames = Vec::new();
                    let mut closing = None;
                    match first {
                        ToConn::Frame(frame) => frames.push(*frame),
                        ToConn::Close(reason) => closing = Some(reason),
                    }
                    while closing.is_none() {
                        match rx.try_recv() {
                            Ok(ToConn::Frame(frame)) => frames.push(*frame),
                            Ok(ToConn::Close(reason)) => closing = Some(reason),
                            Err(_) => break,
                        }
                    }
                    coalesce_values(&mut frames);
                    if let Some(reason) = &closing {
                        frames.push(closed(reason));
                    }
                    if super::write_frames(socket, &frames, limits.max_message_bytes).await.is_err() {
                        return;
                    }
                    last_sent = Instant::now();
                    if closing.is_some() {
                        let _ = socket.close().await;
                        return;
                    }
                }
                _ = tick.tick() => {
                    let now = Instant::now();
                    if now.duration_since(last_received) > timeout {
                        send_closed(socket, &codes::KEEPALIVE_TIMEOUT.error("nothing was heard on the connection in time")).await;
                        return;
                    }
                    if now.duration_since(last_sent) >= interval {
                        let ping = [unordered(frame::Kind::Ping(wire::Ping {}))];
                        if super::write_frames(socket, &ping, limits.max_message_bytes).await.is_err() {
                            return;
                        }
                        last_sent = now;
                    }
                }
            }
        }
    }

    fn disconnect(self: &Arc<Self>, participant: &str, generation: u64) {
        let ticket = {
            let mut core = lock(&self.core);
            let (ticket, out) = core.disconnect(participant, generation, Instant::now());
            let mut conns = lock(&self.conns);
            if conns
                .get(participant)
                .is_some_and(|conn| conn.generation == generation)
            {
                conns.remove(participant);
            }
            drop(conns);
            self.dispatch(out);
            ticket
        };
        let Some(ticket) = ticket else { return };
        let inner = Arc::clone(self);
        let participant = participant.to_string();
        tokio::spawn(async move {
            let grace = Duration::from_millis(inner.grace_ms.load(Ordering::Relaxed));
            tokio::time::sleep(grace).await;
            let mut core = lock(&inner.core);
            let out = core.expire(&participant, ticket);
            inner.dispatch(out);
        });
    }
}

/// A value is only its latest: of several frames for one key of one namespace
/// in one batch, only the last is written. Frames of other kinds keep their order.
fn coalesce_values(frames: &mut Vec<Frame>) {
    let mut seen = std::collections::BTreeSet::new();
    let mut keep: Vec<bool> = vec![true; frames.len()];
    for (index, frame) in frames.iter().enumerate().rev() {
        if let Some(frame::Kind::Value(value)) = &frame.kind
            && !seen.insert((value.watched, value.key.clone()))
        {
            keep[index] = false;
        }
    }
    let mut flags = keep.into_iter();
    frames.retain(|_| flags.next().unwrap_or(true));
}

/// Read the first message: a batch whose first frame is the hello.
async fn read_hello(socket: &mut ServerSocket) -> Option<Vec<Frame>> {
    let wait = async {
        loop {
            match socket.recv().await? {
                Ok(Incoming::Binary(bytes)) => {
                    return wire::decode_batch(&bytes).ok().filter(|f| !f.is_empty());
                }
                Ok(Incoming::Control) => {}
                _ => return None,
            }
        }
    };
    tokio::time::timeout(HELLO_TIMEOUT, wait)
        .await
        .ok()
        .flatten()
}

fn closed(error: &UiFailure) -> Frame {
    unordered(frame::Kind::Closed(wire::Closed {
        error: Some(error.into()),
    }))
}

/// Judge what every hello says before its role: the protocol it implements
/// and who is connecting. A hello this refuses has been answered with the
/// closing frame, and the connection is over.
async fn admit_hello(socket: &mut ServerSocket, hello: &wire::Hello) -> bool {
    let offered = hello
        .protocol
        .clone()
        .map(crate::UiContract::try_from)
        .transpose();
    let Ok(Some(offered)) = offered else {
        send_closed(
            socket,
            &codes::PROTOCOL_INVALID.error("the hello names no session protocol contract"),
        )
        .await;
        return false;
    };
    let requires = super::protocol();
    if let Err(mismatch) = requires.unmet_by(&offered) {
        refuse_protocol(socket, &requires, &offered, &mismatch).await;
        return false;
    }
    if crate::validate_key("participant_id", &hello.participant_id).is_err()
        || crate::validate_key("instance_id", &hello.instance_id).is_err()
    {
        send_closed(
            socket,
            &codes::PROTOCOL_INVALID
                .error("the hello needs valid participant_id and instance_id keys"),
        )
        .await;
        return false;
    }
    true
}

/// Refuse a hello whose protocol does not satisfy what this runtime requires.
/// The refusal carries both contracts and what is lacking, so the side that is
/// out of date can be told apart from a hello that was merely malformed.
async fn refuse_protocol(
    socket: &mut ServerSocket,
    requires: &crate::UiContract,
    offered: &crate::UiContract,
    mismatch: &crate::UiContractMismatch,
) {
    let error = codes::PROTOCOL_UNSUPPORTED
        .error(format!(
            "this runtime requires session protocol {}; the hello offered {}",
            requires.version, offered.version
        ))
        .with_details(serde_json::json!({
            "requires": requires.to_json(),
            "offered": offered.to_json(),
            "missing": mismatch.missing_json(),
        }));
    send_closed(socket, &error).await;
}

/// The last thing said on a connection: why it ends, then the close. A
/// connection the runtime refuses ends the same way, with the refusal's own
/// code as the reason, so a limit refusal is not reported as a protocol
/// violation.
async fn send_closed(socket: &mut ServerSocket, error: &UiFailure) {
    let _ = super::write_frames(socket, &[closed(error)], usize::MAX / 2).await;
    let _ = socket.close().await;
}
