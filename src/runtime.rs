//! The Provider's side of one live UI session.
//!
//! AFUI owns the wire (see [`crate::session_protocol`]); this module is the thin layer a
//! Provider holds. It speaks four things to the participants of a session:
//!
//! - **values**: the latest value of a key, for an audience ([`UiAudience`]):
//!   every participant or one participant (a shared value), or the participants watching the
//!   key (a watched value, in a namespace of its own);
//! - **messages**: ordered, delivered once to an audience;
//! - **requests**: a question with one answer, with progress and
//!   cancellation: a participant's to the Provider, the Provider's to a participant, and
//!   anyone's to a host (focus, opening a URL), all with one lifecycle;
//! - **bytes**: content a Provider offers or reads, which never travels in a
//!   value or message.
//!
//! Values and messages have no order between them: data that depends on each
//! other belongs in one of them.
//!
//! A participant that starts from nothing (it connected for the first time, came
//! back as a new page) is reported as [`UiIncoming::ParticipantRestarted`]. A participant
//! whose downlink backlog dropped messages is reported as [`UiIncoming::ParticipantFellBehind`]
//! and retains its values and requests. With the gate on, messages are held
//! until the Provider hands it its full state with
//! [`UiSessionRuntime::start_participant`]; preparing that state and handing it over
//! must not have another send between them.

use crate::UiFailure;
use crate::codes;
use crate::operations::UiOperationProgress;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex as StdMutex};

use bytes::Bytes;
use getrandom::fill;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::{Mutex, mpsc, oneshot, watch};

use crate::lock;
use crate::serving::UiBytesPolicy;
use crate::session_protocol::bytes::UiBytesChunk;
use crate::session_protocol::{
    Forward, HostOutcome, ProviderEvent, ProviderEvents, SessionEndpoint, SessionEndpointConfig,
    SessionLimits, decode_json,
};
use crate::wire::{self, frame};
use crate::{Error, Result, UiFocusDisposition, UiFocusValues, UiHostOffer, UiParticipantRole};

use crate::UiBytesRef;
mod endpoint;
pub(crate) use endpoint::UiSessionRuntimeEndpoint;

pub use crate::session_protocol::UiValueStats;
use crate::{UiAudience, UiParticipants};
use crate::{UiBytesOffer, UiBytesSource};

/// Maximum encoded size of one runtime frame.
pub const MAX_UI_RUNTIME_MESSAGE_BYTES: usize = crate::reserved::MAX_UI_RUNTIME_MESSAGE_BYTES;

const RUNTIME_CLOSE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);

/// The keys every connected participant is watching, as a union.
pub type UiWatchedKeys = Arc<BTreeSet<String>>;

use crate::UiPayload;

impl UiPayload {
    /// A JSON payload from any serializable value.
    fn json<T: Serialize + ?Sized>(value: &T) -> Result<Self> {
        serde_json::to_value(value)
            .map(Self::Json)
            .map_err(Error::SessionRuntimeEncode)
    }

    fn to_wire(&self) -> Result<wire::Payload> {
        match self {
            Self::Json(value) => Ok(wire::Payload {
                encoding: wire::payload::Encoding::Json as i32,
                data: serde_json::to_vec(value).map_err(Error::SessionRuntimeEncode)?,
            }),
            Self::Binary(bytes) => Ok(wire::Payload {
                encoding: wire::payload::Encoding::Binary as i32,
                data: bytes.to_vec(),
            }),
        }
    }

    fn from_wire(payload: &wire::Payload) -> std::result::Result<Self, UiFailure> {
        if payload.encoding == wire::payload::Encoding::Binary as i32 {
            return Ok(Self::Binary(Bytes::copy_from_slice(&payload.data)));
        }
        serde_json::from_slice(&payload.data)
            .map(Self::Json)
            .map_err(|_| codes::PAYLOAD_INVALID.error("the payload is not JSON"))
    }
}

/// What a runtime may be created with.
#[derive(Debug, Clone)]
pub struct UiRuntimeOptions {
    /// Bounds of the wire. Each may be raised above the baseline, never
    /// lowered; see [`UiRuntimeOptions::validate`].
    pub limits: SessionLimits,
    /// Hold messages for a participant until [`UiSessionRuntime::start_participant`].
    pub gated: bool,
    /// Offer permessage-deflate to participants.
    pub compress: bool,
    /// What the Provider may offer as bytes. With none, nothing can be offered.
    pub bytes_policy: Option<UiBytesPolicy>,
}

impl Default for UiRuntimeOptions {
    fn default() -> Self {
        Self {
            limits: SessionLimits::default(),
            gated: false,
            compress: true,
            bytes_policy: None,
        }
    }
}

impl UiRuntimeOptions {
    /// Validate baseline limits and the wire representation of the frame limit.
    pub fn validate(&self) -> Result<()> {
        let floor = SessionLimits::default();
        let limits = &self.limits;
        let sizes = [
            (limits.max_message_bytes, floor.max_message_bytes),
            (limits.max_frame_bytes, floor.max_frame_bytes),
            (limits.max_watch_keys, floor.max_watch_keys),
            (limits.max_watch_key_bytes, floor.max_watch_key_bytes),
            (
                limits.max_participant_value_keys,
                floor.max_participant_value_keys,
            ),
            (
                limits.max_participant_value_bytes,
                floor.max_participant_value_bytes,
            ),
            (limits.max_provider_requests, floor.max_provider_requests),
            (limits.max_host_requests, floor.max_host_requests),
            (limits.max_ordered_backlog, floor.max_ordered_backlog),
            (limits.max_bytes_connections, floor.max_bytes_connections),
            (limits.max_concurrent_reads, floor.max_concurrent_reads),
            (limits.max_read_bytes, floor.max_read_bytes),
        ];
        // A zero interval panics the keepalive timer and a zero timeout drops
        // every connection the moment it is established.
        if limits.keepalive_interval_ms == 0 || limits.keepalive_timeout_ms == 0 {
            return Err(Error::InvalidSessionRuntimeCapacity);
        }
        if limits.max_frame_bytes > u32::MAX as usize
            || sizes.iter().any(|(set, baseline)| set < baseline)
        {
            return Err(Error::InvalidSessionRuntimeCapacity);
        }
        Ok(())
    }
}

fn closed_error() -> UiFailure {
    codes::RUNTIME_CLOSED.error("the UI session runtime is closed")
}

/// A value one participant set for itself.
#[derive(Debug, Clone, PartialEq)]
pub struct UiParticipantValue {
    pub participant_id: String,
    pub version: u64,
    pub payload: UiPayload,
}

/// Every participant's current value, by key.
pub type UiParticipantValues = Arc<BTreeMap<String, Vec<UiParticipantValue>>>;

/// What a Provider receives.
pub enum UiIncoming {
    /// A participant asks something; answer it through the handle.
    Request(UiRequest),
    /// A participant told the Provider something that needs no answer.
    Message(UiParticipantMessage),
    /// The participant starts from nothing: hand it the full state.
    ParticipantRestarted { participant_id: String },
    /// The participant missed downlink messages: hand it a fresh state.
    ParticipantFellBehind { participant_id: String },
    /// A connection was declined before it joined, by the judge the session
    /// installed. The participant was never listed and will not be.
    ParticipantRefused(UiParticipantRefusal),
}

/// A connection the session declined to admit, as the Provider is told.
#[derive(Debug, Clone, PartialEq)]
pub struct UiParticipantRefusal {
    /// The identity the refused connection offered. Not a credential, and not
    /// in the participant list.
    pub participant_id: String,
    /// The complete failure sent to the refused connection.
    pub error: UiFailure,
}

/// A message from one participant.
pub struct UiParticipantMessage {
    participant_id: String,
    payload: wire::Payload,
}

impl UiParticipantMessage {
    #[must_use]
    pub fn participant_id(&self) -> &str {
        &self.participant_id
    }

    /// The message decoded as `T`.
    pub fn payload<T: DeserializeOwned>(&self) -> std::result::Result<T, UiFailure> {
        decode_json(&self.payload)
    }

    pub fn payload_raw(&self) -> std::result::Result<UiPayload, UiFailure> {
        UiPayload::from_wire(&self.payload)
    }
}

/// One request from a participant, waiting for the Provider's answer.
///
/// Transport identity deliberately is not exposed. Dropping the handle without
/// answering fails the request with `ui_request_abandoned`.
pub struct UiRequest {
    participant_id: String,
    request_id: String,
    payload: wire::Payload,
    shared: Arc<Shared>,
    cancelled: watch::Receiver<bool>,
    finished: bool,
}

fn message_body(payload: wire::Payload) -> frame::Kind {
    frame::Kind::Message(wire::Message {
        payload: Some(payload),
    })
}

fn send_request_progress<T: Serialize>(
    shared: &Shared,
    participant_id: &str,
    request_id: &str,
    progress: &T,
) -> Result<()> {
    let payload = UiPayload::json(progress)?;
    let payload = shared.open_payload(&payload, |payload| {
        frame::Kind::RequestProgress(wire::RequestProgress {
            request_id: request_id.to_owned(),
            payload: Some(payload),
        })
    })?;
    shared
        .endpoint
        .progress_request(participant_id, request_id, payload);
    Ok(())
}

impl UiRequest {
    /// Whether this request was opened on `runtime`, not on another session's.
    #[must_use]
    pub fn belongs_to(&self, runtime: &UiSessionRuntime) -> bool {
        Arc::ptr_eq(&self.shared, &runtime.shared)
    }

    #[must_use]
    pub fn participant_id(&self) -> &str {
        &self.participant_id
    }

    /// The request's payload decoded as `T`. A failure is the Provider's to
    /// answer: [`Self::fail`] it.
    pub fn payload<T: DeserializeOwned>(&self) -> std::result::Result<T, UiFailure> {
        decode_json(&self.payload)
    }

    pub fn payload_raw(&self) -> std::result::Result<UiPayload, UiFailure> {
        UiPayload::from_wire(&self.payload)
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        *self.cancelled.borrow() || *self.shared.shutdown.borrow()
    }

    /// Observe cancellation while keeping the request available for answers.
    /// Session shutdown is observed separately by the Provider's lifecycle.
    #[must_use]
    pub fn subscribe_cancellation(&self) -> watch::Receiver<bool> {
        self.cancelled.clone()
    }

    /// Resolves when the participant cancels or leaves, or the session ends.
    pub async fn cancelled(&mut self) {
        if self.is_cancelled() {
            return;
        }
        let mut shutdown = self.shared.shutdown.clone();
        tokio::select! {
            _changed = self.cancelled.changed() => {}
            _changed = shutdown.changed() => {}
        }
    }

    pub(crate) fn operation_progress(&self) -> UiOperationProgress {
        let participant_id = self.participant_id.clone();
        let request_id = self.request_id.clone();
        let shared = Arc::clone(&self.shared);
        let cancelled = self.cancelled.clone();
        let shutdown = self.shared.shutdown.clone();
        UiOperationProgress::new(
            move || *cancelled.borrow() || *shutdown.borrow(),
            move |progress| send_request_progress(&shared, &participant_id, &request_id, &progress),
        )
    }

    /// A non-terminal update.
    pub fn progress<T: Serialize>(&self, progress: &T) -> Result<()> {
        self.progress_raw(&UiPayload::json(progress)?)
    }

    fn progress_raw(&self, progress: &UiPayload) -> Result<()> {
        let payload = self.shared.open_payload(progress, |payload| {
            frame::Kind::RequestProgress(wire::RequestProgress {
                request_id: self.request_id.clone(),
                payload: Some(payload),
            })
        })?;
        self.shared
            .endpoint
            .progress_request(&self.participant_id, &self.request_id, payload);
        Ok(())
    }

    /// Complete the request successfully.
    pub fn finish<T: Serialize>(self, result: &T) -> Result<()> {
        self.finish_raw(&UiPayload::json(result)?)
    }

    pub fn finish_raw(mut self, result: &UiPayload) -> Result<()> {
        let payload = self.shared.open_payload(result, |payload| {
            frame::Kind::RequestResult(wire::RequestResult {
                request_id: self.request_id.clone(),
                outcome: Some(wire::request_result::Outcome::Provider(
                    wire::ProviderResult {
                        payload: Some(payload),
                    },
                )),
            })
        })?;
        self.end(Ok(payload));
        Ok(())
    }

    /// Give the terminal answer a bounded chance to reach the participant before
    /// the session ends. An absent participant cannot hold completion up.
    pub async fn finish_before_session_end<T: Serialize>(self, result: &T) -> Result<()> {
        let participant = self.participant_id.clone();
        let shared = Arc::clone(&self.shared);
        self.finish(result)?;
        shared
            .endpoint
            .wait_acknowledged(&participant, RUNTIME_CLOSE_TIMEOUT)
            .await;
        Ok(())
    }

    /// Complete the request with a caller-safe error.
    pub fn fail(mut self, failure: UiFailure) -> Result<()> {
        self.shared.ensure_open()?;
        self.shared
            .check_ordered(&frame::Kind::RequestResult(wire::RequestResult {
                request_id: self.request_id.clone(),
                outcome: Some(wire::request_result::Outcome::Error((&failure).into())),
            }))?;
        self.end(Err(failure));
        Ok(())
    }

    fn end(&mut self, result: std::result::Result<wire::Payload, UiFailure>) {
        self.finished = true;
        self.shared
            .endpoint
            .finish_request(&self.participant_id, &self.request_id, result);
        self.shared
            .forget_cancel(&self.participant_id, &self.request_id);
    }
}

impl Drop for UiRequest {
    fn drop(&mut self) {
        if self.finished || self.shared.is_closed() {
            return;
        }
        self.end(Err(
            codes::REQUEST_ABANDONED.error("the UI request ended without an answer")
        ));
    }
}

/// A request the Provider sent to one participant.
pub struct UiParticipantRequest {
    shared: Arc<Shared>,
    participant_id: String,
    request_id: String,
    progress: mpsc::UnboundedReceiver<UiPayload>,
    result: oneshot::Receiver<std::result::Result<UiPayload, UiFailure>>,
}

impl UiParticipantRequest {
    /// The next progress update, or `None` once the request has ended.
    pub async fn recv_progress(&mut self) -> Option<UiPayload> {
        self.progress.recv().await
    }

    /// The participant's JSON answer, or why there is none: `ui_request_unhandled`
    /// when the page registered no handler, `ui_request_timeout`,
    /// `ui_request_cancelled`, `ui_participant_left` when the participant's grace period
    /// ran out first, and `ui_runtime_closed` when the session ended.
    pub async fn result(self) -> std::result::Result<Value, UiFailure> {
        match self.result_raw().await? {
            UiPayload::Json(value) => Ok(value),
            UiPayload::Binary(_) => Err(codes::PAYLOAD_INVALID.error("expected a JSON answer")),
        }
    }

    pub async fn result_raw(mut self) -> std::result::Result<UiPayload, UiFailure> {
        let mut shutdown = self.shared.shutdown.clone();
        if *shutdown.borrow() {
            return Err(closed_error());
        }
        tokio::select! {
            answer = &mut self.result => answer.unwrap_or_else(|_| Err(closed_error())),
            _ended = shutdown.wait_for(|ended| *ended) => Err(closed_error()),
        }
    }

    /// Withdraw the request. The participant is told, and the result fails with
    /// `ui_request_cancelled`. Does nothing once the request is answered.
    pub fn cancel(&self) {
        self.shared
            .endpoint
            .cancel_request(&self.participant_id, &self.request_id);
    }
}

struct OpenRequest {
    progress: mpsc::UnboundedSender<UiPayload>,
    done: oneshot::Sender<std::result::Result<UiPayload, UiFailure>>,
}

#[derive(Default)]
struct Requests {
    next: u64,
    open: BTreeMap<(String, String), OpenRequest>,
}

enum Incoming {
    Request {
        participant_id: String,
        request_id: String,
        payload: wire::Payload,
        cancelled: watch::Receiver<bool>,
    },
    Message {
        participant_id: String,
        payload: wire::Payload,
    },
    Restarted {
        participant_id: String,
    },
    FellBehind {
        participant_id: String,
    },
    Refused(UiParticipantRefusal),
}

/// What the Provider side of the runtime shares between its handle, the
/// endpoint the host mounts, and the task that reads the endpoint's events.
struct Shared {
    endpoint: SessionEndpoint,
    max_message_bytes: usize,
    max_frame_bytes: usize,
    max_ordered_backlog: usize,
    gated: bool,
    bytes_policy: Option<UiBytesPolicy>,
    incoming: mpsc::UnboundedSender<Incoming>,
    focus: watch::Sender<UiFocusValues>,
    metadata: StdMutex<Option<crate::UiSessionMetadata>>,
    input_recorder: StdMutex<crate::registry::InputRecorder>,
    roster: watch::Sender<UiParticipants>,
    watched: watch::Sender<UiWatchedKeys>,
    participant_values: watch::Sender<UiParticipantValues>,
    values: StdMutex<BTreeMap<String, BTreeMap<String, UiParticipantValue>>>,
    requests: StdMutex<Requests>,
    cancels: StdMutex<BTreeMap<(String, String), watch::Sender<bool>>>,
    /// Host requests the Provider itself made, waiting for their end.
    provider_asks: StdMutex<BTreeMap<String, oneshot::Sender<HostOutcome>>>,
    next_ask: std::sync::atomic::AtomicU64,
    shutdown: watch::Receiver<bool>,
    last_input_epoch_ms: StdMutex<Option<u64>>,
    last_registry_input_write_ms: StdMutex<u64>,
    /// Proof that a surface is the local window AFUI itself opened. Only a
    /// window launched through AFUI is handed it, in the URL fragment, which
    /// never reaches a server; see [`window_url`].
    window_key: String,
}

fn link_error(error: UiFailure) -> Error {
    match error.code() {
        code if code == codes::PARTICIPANT_UNKNOWN.code => Error::SessionRuntimeParticipantUnknown,
        code if code == codes::BACKLOG_FULL.code || code == codes::REQUESTS_FULL.code => {
            Error::SessionRuntimeBusy
        }
        code => Error::SessionRuntimeRefused {
            code: code.to_string(),
            message: error.message().to_owned(),
        },
    }
}

impl Shared {
    fn is_closed(&self) -> bool {
        *self.shutdown.borrow()
    }

    fn ensure_open(&self) -> Result<()> {
        if self.is_closed() {
            Err(Error::SessionRuntimeClosed)
        } else {
            Ok(())
        }
    }

    fn offer_bytes(&self, source: UiBytesSource, media_type: &str) -> Result<UiBytesOffer> {
        self.ensure_open()?;
        let policy = self.policy()?;
        let size_bytes = source
            .length()
            .map_or(0, |length| usize::try_from(length).unwrap_or(usize::MAX));
        self.endpoint
            .offer_bytes(source, media_type)
            .map_err(|error| bytes_error(error, media_type, size_bytes, policy))
    }

    fn policy(&self) -> Result<&UiBytesPolicy> {
        self.bytes_policy
            .as_ref()
            .ok_or(Error::SessionRuntimeBlobsDisabled)
    }

    fn check_ordered(&self, frame: &frame::Kind) -> Result<()> {
        let size_bytes = crate::session_protocol::ordered::frame_len(frame);
        if size_bytes > self.max_frame_bytes {
            return Err(Error::SessionRuntimeFrameTooLarge {
                size_bytes,
                max_bytes: self.max_frame_bytes,
            });
        }
        Ok(())
    }

    fn open_payload(
        &self,
        payload: &UiPayload,
        frame: impl FnOnce(wire::Payload) -> frame::Kind,
    ) -> Result<wire::Payload> {
        self.ensure_open()?;
        let payload = payload.to_wire()?;
        self.check_ordered(&frame(payload.clone()))?;
        Ok(payload)
    }

    /// The wire form of a value, once the session is known to be open and the
    /// value frame within `max_message_bytes`: a value is off the ordered path
    /// and never travels in pieces.
    fn open_value(&self, key: &str, payload: &UiPayload) -> Result<wire::Payload> {
        use prost::Message as _;
        self.ensure_open()?;
        let payload = payload.to_wire()?;
        let frame = wire::Frame {
            sequence: 0,
            kind: Some(wire::frame::Kind::Value(wire::Value {
                key: key.to_owned(),
                version: u64::MAX,
                cleared: false,
                payload: Some(payload),
                watched: true,
            })),
        };
        let frame_bytes = frame.encoded_len();
        let size_bytes = 1 + prost::length_delimiter_len(frame_bytes) + frame_bytes;
        if size_bytes > self.max_message_bytes {
            return Err(Error::SessionRuntimeFrameTooLarge {
                size_bytes,
                max_bytes: self.max_message_bytes,
            });
        }
        match frame.kind {
            Some(wire::frame::Kind::Value(value)) => Ok(value.payload.unwrap_or_default()),
            _ => Ok(wire::Payload::default()),
        }
    }

    fn forget_cancel(&self, participant: &str, request_id: &str) {
        lock(&self.cancels).remove(&(participant.to_string(), request_id.to_string()));
    }

    fn publish_participant_values(&self) {
        let snapshot: BTreeMap<String, Vec<UiParticipantValue>> = {
            let values = lock(&self.values);
            let mut by_key: BTreeMap<String, Vec<UiParticipantValue>> = BTreeMap::new();
            for entries in values.values() {
                for (key, value) in entries {
                    by_key.entry(key.clone()).or_default().push(value.clone());
                }
            }
            by_key
        };
        self.participant_values.send_replace(Arc::new(snapshot));
    }

    fn drop_participant_values(&self, participant: &str) {
        if lock(&self.values).remove(participant).is_some() {
            self.publish_participant_values();
        }
    }

    fn declaration(&self) -> Option<crate::UiSurfaceDeclaration> {
        lock(&self.metadata)
            .as_ref()
            .and_then(|metadata| metadata.declaration.clone())
    }

    fn record_input(&self) {
        let now = crate::clock::epoch_millis();
        *lock(&self.last_input_epoch_ms) = Some(now);
        let should_write = {
            let mut last = lock(&self.last_registry_input_write_ms);
            if now.saturating_sub(*last) >= 10_000 {
                *last = now;
                true
            } else {
                false
            }
        };
        if !should_write {
            return;
        }
        let recorder = lock(&self.input_recorder).clone();
        let _ = recorder.record(now);
    }

    fn reject(&self, participant: &str, error: UiFailure) {
        self.endpoint.send_frame(
            participant,
            frame::Kind::Rejected(wire::Rejected {
                error: Some((&error).into()),
                ..Default::default()
            }),
        );
    }

    /// Act on one event of the endpoint.
    fn handle(&self, event: ProviderEvent) {
        match event {
            ProviderEvent::ParticipantRestarted { participant_id } => {
                self.drop_participant_values(&participant_id);
                let _ = self.incoming.send(Incoming::Restarted { participant_id });
            }
            ProviderEvent::ParticipantFellBehind { participant_id } => {
                let _ = self.incoming.send(Incoming::FellBehind { participant_id });
            }
            ProviderEvent::Refused {
                participant_id,
                error,
            } => {
                let _ = self.incoming.send(Incoming::Refused(UiParticipantRefusal {
                    participant_id,
                    error,
                }));
            }
            ProviderEvent::ParticipantLeft { participant_id } => {
                self.drop_participant_values(&participant_id)
            }
            ProviderEvent::Connected { .. } => {}
            ProviderEvent::RosterChanged(roster) => {
                self.roster.send_replace(roster);
            }
            ProviderEvent::WatchedChanged(keys) => {
                self.watched.send_replace(Arc::new(keys));
            }
            ProviderEvent::Value {
                participant_id,
                key,
                version,
                payload,
            } => {
                {
                    let mut values = lock(&self.values);
                    let entries = values.entry(participant_id.clone()).or_default();
                    match payload.as_ref().map(UiPayload::from_wire) {
                        Some(Ok(payload)) => {
                            entries.insert(
                                key,
                                UiParticipantValue {
                                    participant_id,
                                    version,
                                    payload,
                                },
                            );
                        }
                        _ => {
                            entries.remove(&key);
                        }
                    }
                }
                self.publish_participant_values();
            }
            ProviderEvent::Message {
                participant_id,
                payload,
            } => {
                let _ = self.incoming.send(Incoming::Message {
                    participant_id,
                    payload,
                });
            }
            ProviderEvent::Request {
                participant_id,
                request_id,
                payload,
            } => {
                let (tx, cancelled) = watch::channel(false);
                lock(&self.cancels).insert((participant_id.clone(), request_id.clone()), tx);
                let _ = self.incoming.send(Incoming::Request {
                    participant_id,
                    request_id,
                    payload,
                    cancelled,
                });
            }
            ProviderEvent::RequestCancelled {
                participant_id,
                request_id,
            } => {
                if let Some(tx) = lock(&self.cancels).get(&(participant_id, request_id)) {
                    let _ = tx.send(true);
                }
            }
            ProviderEvent::RequestProgress {
                participant_id,
                request_id,
                payload,
            } => {
                let requests = lock(&self.requests);
                if let (Some(open), Ok(payload)) = (
                    requests.open.get(&(participant_id, request_id)),
                    UiPayload::from_wire(&payload),
                ) {
                    let _ = open.progress.send(payload);
                }
            }
            ProviderEvent::RequestSettled {
                participant_id,
                request_id,
                result,
            } => {
                let open = lock(&self.requests)
                    .open
                    .remove(&(participant_id, request_id));
                if let Some(open) = open {
                    let answer = match result {
                        Ok(payload) => UiPayload::from_wire(&payload),
                        Err(failure) => Err(failure),
                    };
                    let _ = open.done.send(answer);
                }
            }
            ProviderEvent::ParticipantActive { .. } => self.record_input(),
            ProviderEvent::Focus {
                participant_id,
                values,
            } => {
                self.on_focus(&participant_id, wire::focus_from_wire(values));
            }
            ProviderEvent::HostRequest {
                participant_id,
                request_id,
                method,
            } => self.on_host_request(&participant_id, &request_id, method),
            ProviderEvent::HostSettled { request_id, result } => {
                if let Some(waiting) = lock(&self.provider_asks).remove(&request_id) {
                    let _ = waiting.send(result);
                }
            }
        }
    }

    /// A host request, from a participant or (as the empty asker) from the
    /// Provider: admitted by what its method requires, then handed to a host
    /// that offers the method, answered by the runtime for its own window, or
    /// ended as unsupported.
    fn on_host_request(&self, asker: &str, request_id: &str, method: wire::HostMethod) {
        let mut method = match self.admit_host_request(asker, method) {
            Ok(method) => method,
            Err(failure) => {
                self.endpoint
                    .finish_host_request(asker, request_id, Err(failure));
                return;
            }
        };
        let name = method
            .method
            .as_ref()
            .map_or("", wire::host_method::Method::name)
            .to_owned();
        let mut forward = self
            .endpoint
            .forward_host_request(asker, request_id, method.clone());
        if matches!(forward, Forward::Unoffered)
            && let Some(wire::host_method::Method::Focus(focus)) = &mut method.method
            && wire::disposition(focus.disposition) != UiFocusDisposition::Default
        {
            focus.disposition = wire::Disposition::Default as i32;
            forward = self
                .endpoint
                .forward_host_request(asker, request_id, method.clone());
        }
        let outcome = match forward {
            Forward::Sent | Forward::Closed => return,
            Forward::TooLarge => {
                Err(codes::FRAME_TOO_LARGE.error("the forwarded request exceeds max_frame_bytes"))
            }
            Forward::Unoffered
                if matches!(
                    method.method,
                    Some(wire::host_method::Method::OpenExternal(_))
                ) && self.endpoint.answer_host_request_locally(asker, request_id) =>
            {
                answer_as_window(&method)
            }
            Forward::Unoffered => Err(codes::REQUEST_UNSUPPORTED
                .error(format!("no host of this session answers {name:?}"))),
        };
        self.endpoint
            .finish_host_request(asker, request_id, outcome);
    }

    /// What a method requires before any host sees it. A focus request must
    /// name only keys its panel may request. The Provider always requests the default disposition.
    fn admit_host_request(
        &self,
        asker: &str,
        method: wire::HostMethod,
    ) -> std::result::Result<wire::HostMethod, UiFailure> {
        let Some(wire::host_method::Method::Focus(focus)) = method.method else {
            return Ok(method);
        };
        let invalid = || codes::FOCUS_INVALID.error(FOCUS_REQUEST_INVALID);
        // A request that names no panel asks from the one its viewer shows.
        let shown = match self
            .endpoint
            .roster()
            .get(asker)
            .map(|participant| participant.role.clone())
        {
            Some(UiParticipantRole::Viewer {
                panel: Some(shown), ..
            }) if focus.panel.is_empty() => shown,
            _ => focus.panel.clone(),
        };
        let values = wire::focus_from_wire(focus.values.clone()).ok_or_else(invalid)?;
        let panel = self.request_panel(&shown, &values).ok_or_else(invalid)?;
        let disposition = if asker.is_empty() {
            UiFocusDisposition::Default
        } else {
            wire::disposition(focus.disposition)
        };
        Ok(wire::HostMethod {
            method: Some(wire::host_method::Method::Focus(wire::FocusRequest {
                values: focus.values,
                panel,
                disposition: wire::Disposition::from(disposition) as i32,
            })),
        })
    }

    fn on_focus(&self, participant: &str, values: Option<UiFocusValues>) {
        let allowed = values.as_ref().is_some_and(|values| {
            self.declaration().is_some_and(|declaration| {
                values.keys().all(|key| {
                    declaration
                        .panels
                        .iter()
                        .any(|panel| panel.reads_focus.contains(key))
                })
            })
        });
        let Some(values) = values.filter(|_| allowed) else {
            self.reject(
                participant,
                codes::FOCUS_INVALID.error("focus contains an undeclared key"),
            );
            return;
        };
        let focus = wire::Focus {
            values: wire::focus_to_wire(&values),
        };
        self.focus.send_replace(values);
        self.endpoint.set_focus(focus.clone());
        self.endpoint.send_to_all(&frame::Kind::Focus(focus));
    }

    fn request_panel(&self, panel: &str, values: &UiFocusValues) -> Option<String> {
        let declaration = self.declaration()?;
        let panel = declaration.panel(if panel.is_empty() {
            &declaration.default_panel
        } else {
            panel
        })?;
        values
            .keys()
            .all(|key| panel.requests_focus.contains(key))
            .then(|| panel.id.clone())
    }
}

/// The task that reads the endpoint's events until the session ends.
async fn pump(shared: Arc<Shared>, mut events: ProviderEvents) {
    let mut shutdown = shared.shutdown.clone();
    loop {
        tokio::select! {
            biased;
            _changed = shutdown.changed() => return,
            event = events.recv_uncounted() => {
                let Some(event) = event else { return };
                shared.handle(event);
            }
        }
    }
}

/// The Provider side of a session's UI runtime.
pub struct UiSessionRuntime {
    incoming: Mutex<mpsc::UnboundedReceiver<Incoming>>,
    shared: Arc<Shared>,
    closer: UiSessionRuntimeCloser,
}

pub(crate) struct UiSessionRuntimeMount {
    pub(crate) endpoint: UiSessionRuntimeEndpoint,
    pub(crate) closer: UiSessionRuntimeCloser,
}

#[derive(Clone)]
pub(crate) struct UiSessionRuntimeCloser {
    shutdown: watch::Sender<bool>,
    endpoint: SessionEndpoint,
    operation_offers: Arc<StdMutex<Vec<UiBytesOffer>>>,
}

impl UiSessionRuntime {
    pub(crate) fn new(options: UiRuntimeOptions) -> Result<(Self, UiSessionRuntimeMount)> {
        options.validate()?;
        let runtime =
            tokio::runtime::Handle::try_current().map_err(|_| Error::SessionRuntimeClosed)?;
        let window_key = random_window_key()?;
        let max_message_bytes = options.limits.max_message_bytes;
        let max_frame_bytes = options.limits.max_frame_bytes;
        let max_ordered_backlog = options.limits.max_ordered_backlog;
        let bytes_policy = options.bytes_policy.clone();
        let mut config = SessionEndpointConfig {
            limits: options.limits,
            gated: options.gated,
            compress: options.compress,
            window_key: Some(window_key.clone()),
            window_host: UiHostOffer::default().with_open_external(),
            ..SessionEndpointConfig::default()
        };
        if let Some(policy) = options.bytes_policy {
            config.bytes_policy = policy;
        }
        let (endpoint, events) = SessionEndpoint::new(config);
        let (incoming_tx, incoming_rx) = mpsc::unbounded_channel();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let shared = Arc::new(Shared {
            endpoint: endpoint.clone(),
            max_message_bytes,
            max_frame_bytes,
            max_ordered_backlog,
            gated: options.gated,
            bytes_policy,
            incoming: incoming_tx,
            focus: watch::channel(BTreeMap::new()).0,
            metadata: StdMutex::new(None),
            input_recorder: StdMutex::default(),
            roster: watch::channel(Arc::new(BTreeMap::new())).0,
            watched: watch::channel(Arc::new(BTreeSet::new())).0,
            participant_values: watch::channel(Arc::new(BTreeMap::new())).0,
            values: StdMutex::new(BTreeMap::new()),
            requests: StdMutex::new(Requests::default()),
            cancels: StdMutex::new(BTreeMap::new()),
            provider_asks: StdMutex::new(BTreeMap::new()),
            next_ask: std::sync::atomic::AtomicU64::new(0),
            shutdown: shutdown_rx,
            last_input_epoch_ms: StdMutex::new(None),
            last_registry_input_write_ms: StdMutex::new(0),
            window_key,
        });
        drop(runtime.spawn(pump(Arc::clone(&shared), events)));
        let closer = UiSessionRuntimeCloser {
            shutdown: shutdown_tx,
            endpoint,
            operation_offers: Arc::default(),
        };
        Ok((
            Self {
                incoming: Mutex::new(incoming_rx),
                shared: Arc::clone(&shared),
                closer: closer.clone(),
            },
            UiSessionRuntimeMount {
                endpoint: UiSessionRuntimeEndpoint::new(shared),
                closer,
            },
        ))
    }

    /// The timestamp in epoch milliseconds of the last human interaction with this surface.
    pub fn last_input_epoch_ms(&self) -> Option<u64> {
        *lock(&self.shared.last_input_epoch_ms)
    }

    /// Observe the host's latest focus independently of values and messages.
    /// Focus only identifies a selection; providers fetch its data themselves.
    pub fn subscribe_focus(&self) -> watch::Receiver<UiFocusValues> {
        self.shared.focus.subscribe()
    }

    /// The keys every connected participant is showing, as a union. Publish a
    /// key's value once when it enters the union, then again on each change.
    pub fn subscribe_watched(&self) -> watch::Receiver<UiWatchedKeys> {
        self.shared.watched.subscribe()
    }

    /// Everyone currently looking at this session, by participant identity.
    ///
    /// A participant joins when its hello is accepted. A dropped connection does
    /// not remove it: it is listed as not connected and leaves only when it
    /// has had no connection for the grace period
    /// ([`Self::set_participant_grace`]), so a reload or a network blip is not a
    /// departure.
    pub fn subscribe_participants(&self) -> watch::Receiver<UiParticipants> {
        self.shared.roster.subscribe()
    }

    /// How long a participant without a connection stays in the list. Applies to
    /// disconnections from now on. Defaults to [`crate::DEFAULT_UI_PARTICIPANT_GRACE`].
    pub fn set_participant_grace(&self, grace: std::time::Duration) {
        self.shared.endpoint.set_grace(grace);
    }

    /// Each participant's latest values, by key.
    pub fn subscribe_participant_values(&self) -> watch::Receiver<UiParticipantValues> {
        self.shared.participant_values.subscribe()
    }

    /// Assign the value of a key for an audience.
    ///
    /// `All` and `Participant` publish a shared value, which a page reads with
    /// `onValue`; a shared key keeps the audience it was first published to.
    /// `Watching(key)` publishes a watched value under that same key, which
    /// only the participants watching it read, through `watch`. The two are separate
    /// namespaces: a watched `"state"` never touches the shared `"state"`.
    /// Nothing is kept for a watched key nobody watches; a participant that starts
    /// watching it later is sent the value kept for it.
    pub fn publish_value<T: Serialize>(
        &self,
        audience: UiAudience,
        key: &str,
        value: &T,
    ) -> Result<()> {
        self.publish_value_raw(audience, key, &UiPayload::json(value)?)
    }

    pub fn publish_value_raw(
        &self,
        audience: UiAudience,
        key: &str,
        payload: &UiPayload,
    ) -> Result<()> {
        let payload = self.shared.open_value(key, payload)?;
        self.shared
            .endpoint
            .publish_value(audience, key, payload)
            .map_err(link_error)
    }

    /// What each value key has cost since the runtime started, by key name.
    ///
    /// A key appears once it has been published to. `published` counts its
    /// publishes and `bytes` their total payload size; the runtime does not
    /// compare values, so an equal republish counts too. A shared and a watched
    /// value of the same key name are counted together. A key with many
    /// publishes or many bytes is the first place to look for data stored at
    /// the wrong rate.
    #[must_use]
    pub fn value_stats(&self) -> std::collections::BTreeMap<String, UiValueStats> {
        self.shared.endpoint.value_stats()
    }

    /// Remove the value of a key for an audience.
    pub fn clear_value(&self, audience: UiAudience, key: &str) -> Result<()> {
        self.shared.ensure_open()?;
        self.shared
            .endpoint
            .clear_value(audience, key)
            .map_err(link_error)
    }

    /// Whether this runtime holds messages for a participant until
    /// [`Self::start_participant`], as [`UiRuntimeOptions::gated`] asked.
    #[must_use]
    pub fn is_gated(&self) -> bool {
        self.shared.gated
    }

    /// How many ordered messages may wait for a participant that has not read them.
    #[must_use]
    pub fn max_ordered_backlog(&self) -> usize {
        self.shared.max_ordered_backlog
    }

    /// Whether `message` is within `max_frame_bytes`, as [`Self::send_message`]
    /// would send it; `SessionRuntimeFrameTooLarge` when it is not. A message
    /// over `max_message_bytes` is within it: it travels in pieces.
    pub fn validate_message_size(&self, message: &impl Serialize) -> Result<()> {
        self.shared
            .open_payload(&UiPayload::json(message)?, message_body)
            .map(drop)
    }

    /// Send a message to an audience, in order and once.
    pub fn send_message<T: Serialize>(&self, audience: UiAudience, message: &T) -> Result<()> {
        self.send_message_raw(audience, &UiPayload::json(message)?)
    }

    pub fn send_message_raw(&self, audience: UiAudience, payload: &UiPayload) -> Result<()> {
        let payload = self.shared.open_payload(payload, message_body)?;
        self.shared
            .endpoint
            .send_message(audience, payload)
            .map_err(link_error)
    }

    /// Hand a participant its full state and open the gate for it. Without a gate
    /// this is an ordinary message.
    pub fn start_participant<T: Serialize>(&self, participant_id: &str, full: &T) -> Result<()> {
        self.start_participant_raw(participant_id, &UiPayload::json(full)?)
    }

    pub fn start_participant_raw(&self, participant_id: &str, payload: &UiPayload) -> Result<()> {
        let payload = self.shared.open_payload(payload, message_body)?;
        self.shared
            .endpoint
            .start_participant(participant_id, payload)
            .map_err(link_error)
    }

    /// Ask one participant something and wait for its single answer.
    pub fn request<T: Serialize>(
        &self,
        participant_id: &str,
        payload: &T,
        timeout: std::time::Duration,
    ) -> Result<UiParticipantRequest> {
        self.request_raw(participant_id, &UiPayload::json(payload)?, timeout)
    }

    pub fn request_raw(
        &self,
        participant_id: &str,
        payload: &UiPayload,
        timeout: std::time::Duration,
    ) -> Result<UiParticipantRequest> {
        let request_id = {
            let mut requests = lock(&self.shared.requests);
            requests.next = requests.next.saturating_add(1);
            format!("r{}", requests.next)
        };
        let payload = self.shared.open_payload(payload, |payload| {
            frame::Kind::Request(wire::Request {
                request_id: request_id.clone(),
                method: Some(wire::request::Method::Provider(wire::ProviderMethod {
                    payload: Some(payload),
                })),
            })
        })?;
        let (progress_tx, progress) = mpsc::unbounded_channel();
        let (done, result) = oneshot::channel();
        lock(&self.shared.requests).open.insert(
            (participant_id.to_owned(), request_id.clone()),
            OpenRequest {
                progress: progress_tx,
                done,
            },
        );
        if let Err(error) =
            self.shared
                .endpoint
                .open_request(participant_id, &request_id, payload, timeout)
        {
            lock(&self.shared.requests)
                .open
                .remove(&(participant_id.to_string(), request_id));
            return Err(link_error(error));
        }
        Ok(UiParticipantRequest {
            shared: Arc::clone(&self.shared),
            participant_id: participant_id.to_string(),
            request_id,
            progress,
            result,
        })
    }

    /// Ask a host, as the Provider itself, and wait for the end of the
    /// request. A host that offers the method answers it; with none, it fails
    /// with `ui_request_unsupported`. Dropping the future withdraws the
    /// request, and the host holding it is told.
    pub async fn request_host(
        &self,
        method: wire::HostMethod,
    ) -> std::result::Result<wire::HostResult, UiFailure> {
        self.shared.ensure_open().map_err(|_| closed_error())?;
        let request_id = format!(
            "p{}",
            self.shared
                .next_ask
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                + 1
        );
        self.shared.endpoint.open_host_request(&request_id)?;
        let (answer, waiting) = oneshot::channel();
        lock(&self.shared.provider_asks).insert(request_id.clone(), answer);
        struct Withdraw<'a> {
            shared: &'a Shared,
            request_id: String,
            answered: bool,
        }
        impl Drop for Withdraw<'_> {
            fn drop(&mut self) {
                if self.answered {
                    return;
                }
                lock(&self.shared.provider_asks).remove(&self.request_id);
                self.shared.endpoint.cancel_host_request(&self.request_id);
            }
        }
        let mut guard = Withdraw {
            shared: &self.shared,
            request_id,
            answered: false,
        };
        self.shared.on_host_request("", &guard.request_id, method);
        let mut shutdown = self.shared.shutdown.clone();
        let outcome = tokio::select! {
            answer = waiting => answer.unwrap_or_else(|_| Err(closed_error())),
            _ended = shutdown.wait_for(|ended| *ended) => Err(closed_error()),
        };
        guard.answered = true;
        outcome
    }

    /// Ask the host to take focus, as the Provider itself, and wait for its
    /// answer: [`Self::request_host`] with the `focus` method. Fails with
    /// `ui_focus_invalid` for a key the declaration does not let this session
    /// request.
    pub async fn request_focus(
        &self,
        values: &UiFocusValues,
    ) -> std::result::Result<bool, UiFailure> {
        self.request_panel_focus("", values).await
    }

    /// Ask from a named panel. An empty panel selects the session default.
    pub async fn request_panel_focus(
        &self,
        panel: &str,
        values: &UiFocusValues,
    ) -> std::result::Result<bool, UiFailure> {
        let result = self
            .request_host(wire::HostMethod {
                method: Some(wire::host_method::Method::Focus(wire::FocusRequest {
                    values: wire::focus_to_wire(values),
                    panel: panel.to_owned(),
                    disposition: wire::Disposition::Default as i32,
                })),
            })
            .await?;
        match result.method {
            Some(wire::host_result::Method::Focus(focus)) => Ok(focus.accepted),
            _ => Err(codes::PROTOCOL_INVALID
                .error("the host answered a focus request with another method's result")),
        }
    }

    /// What this runtime may offer as bytes, when it may offer any.
    #[cfg(feature = "template")]
    pub(crate) fn bytes_policy(&self) -> Option<UiBytesPolicy> {
        self.shared.bytes_policy.clone()
    }

    /// Offer bytes the participants can read. Dropping the offer withdraws it.
    pub fn offer_bytes(
        &self,
        source: UiBytesSource,
        media_type: impl AsRef<str>,
    ) -> Result<UiBytesOffer> {
        self.shared.offer_bytes(source, media_type.as_ref())
    }

    pub(crate) fn operation_file_issuer(
        &self,
    ) -> impl FnOnce(crate::UiFileResult) -> std::result::Result<UiBytesRef, UiFailure> + use<>
    {
        let shared = Arc::clone(&self.shared);
        let offers = Arc::clone(&self.closer.operation_offers);
        move |file| {
            let mut offers = lock(&offers);
            offers.retain(|offer| !offer.is_revoked());
            let offer = shared
                .offer_bytes(UiBytesSource::File(file.file), &file.media_type)
                .map_err(|error| match error {
                    Error::SessionRuntimeRefused { code, message } => UiFailure::new(code, message),
                    _ => UiFailure::new(error.kind().as_str(), error.to_string()),
                })?
                .revoke_on_release();
            let reference = offer.reference();
            offers.push(offer);
            Ok(reference)
        }
    }

    /// Offer a file under `root`, read by position and never whole.
    pub fn offer_file(
        &self,
        root: &std::path::Path,
        relative: &std::path::Path,
        media_type: impl AsRef<str>,
    ) -> Result<UiBytesOffer> {
        self.shared.ensure_open()?;
        let policy = self.shared.policy()?;
        let file = policy
            .open(root, relative)
            .map_err(|refusal| match refusal {
                crate::serving::OpenRefusal::TooLarge(length) => {
                    Error::SessionRuntimeBlobRejected {
                        media_type: media_type.as_ref().to_string(),
                        size_bytes: usize::try_from(length).unwrap_or(usize::MAX),
                        max_bytes: policy.max_bytes(),
                    }
                }
                crate::serving::OpenRefusal::Missing => Error::SessionRuntimeRefused {
                    code: codes::BYTES_NOT_FOUND.code.to_string(),
                    message: "the file is missing or is not a regular file under the root"
                        .to_string(),
                },
            })?;
        self.shared
            .offer_bytes(UiBytesSource::File(file), media_type.as_ref())
    }

    /// Read bytes a participant offered.
    pub async fn read_bytes(
        &self,
        participant_id: &str,
        reference: &UiBytesRef,
        offset: u64,
        max_len: usize,
    ) -> std::result::Result<UiBytesChunk, UiFailure> {
        self.shared
            .endpoint
            .read_participant_bytes(participant_id, reference, offset, max_len)
            .await
    }

    /// Tell a participant the Provider no longer needs a reference it offered.
    pub fn release_bytes(&self, participant_id: &str, reference: &UiBytesRef) {
        self.shared
            .endpoint
            .release_participant_bytes(participant_id, reference);
    }

    /// Receive the next thing a participant did, or `None` once the session has
    /// ended.
    pub async fn recv(&self) -> Result<Option<UiIncoming>> {
        let mut incoming = self.incoming.lock().await;
        let mut shutdown = self.shared.shutdown.clone();
        loop {
            if *shutdown.borrow() {
                return Ok(None);
            }
            tokio::select! {
                next = incoming.recv() => {
                    let Some(next) = next else { return Ok(None) };
                    if *shutdown.borrow() {
                        return Ok(None);
                    }
                    match next {
                        Incoming::FellBehind { participant_id } => {
                            return Ok(Some(UiIncoming::ParticipantFellBehind { participant_id }));
                        }
                        Incoming::Restarted { participant_id } => {
                            return Ok(Some(UiIncoming::ParticipantRestarted { participant_id }));
                        }
                        Incoming::Refused(refusal) => {
                            return Ok(Some(UiIncoming::ParticipantRefused(refusal)));
                        }
                        Incoming::Message { participant_id, payload } => {
                            self.shared.endpoint.inbox_taken();
                            return Ok(Some(UiIncoming::Message(UiParticipantMessage {
                                participant_id,
                                payload,
                            })));
                        }
                        Incoming::Request { participant_id, request_id, payload, cancelled } => {
                            self.shared.endpoint.inbox_taken();
                            if *cancelled.borrow() {
                                self.shared.forget_cancel(&participant_id, &request_id);
                                continue;
                            }
                            return Ok(Some(UiIncoming::Request(UiRequest {
                                participant_id,
                                request_id,
                                payload,
                                shared: Arc::clone(&self.shared),
                                cancelled,
                                finished: false,
                            })));
                        }
                    }
                }
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        return Ok(None);
                    }
                }
            }
        }
    }
}

/// Why a focus request was refused: the map is not a focus map, or it names a
/// key the panel does not request.
const FOCUS_REQUEST_INVALID: &str = "focus request contains an undeclared key or invalid map";

fn bytes_error(
    error: UiFailure,
    media_type: &str,
    size_bytes: usize,
    policy: &UiBytesPolicy,
) -> Error {
    if matches!(error.code(), code if code == codes::LIMIT_EXCEEDED.code || code == codes::BYTES_MEDIA_TYPE_DENIED.code)
    {
        return Error::SessionRuntimeBlobRejected {
            media_type: media_type.to_string(),
            size_bytes,
            max_bytes: policy.max_bytes(),
        };
    }
    Error::SessionRuntimeRefused {
        code: error.code().to_owned(),
        message: error.message().to_owned(),
    }
}

impl Drop for UiSessionRuntime {
    fn drop(&mut self) {
        self.closer.close();
    }
}

/// The fragment parameter a local window's URL carries its key in.
const WINDOW_KEY_FRAGMENT: &str = "afui-window";
const WINDOW_KEY_BYTES: usize = 32;

fn random_window_key() -> Result<String> {
    let mut bytes = [0_u8; WINDOW_KEY_BYTES];
    fill(&mut bytes).map_err(|error| {
        Error::Random(std::io::Error::other(format!(
            "could not generate UI window key: {error}"
        )))
    })?;
    Ok(hex::encode(bytes))
}

impl UiSessionRuntimeCloser {
    pub(crate) fn close(&self) {
        let _ignored = self.shutdown.send(true);
        self.endpoint.end();
        lock(&self.operation_offers).clear();
    }
}

/// Answer a host request as the host of the local window AFUI opened: the
/// methods of [`SessionEndpointConfig::window_host`].
fn answer_as_window(method: &wire::HostMethod) -> HostOutcome {
    match &method.method {
        Some(wire::host_method::Method::OpenExternal(open)) => open_external(&open.url),
        other => Err(codes::REQUEST_UNSUPPORTED.error(format!(
            "the window does not answer {:?}",
            other.as_ref().map_or("", wire::host_method::Method::name)
        ))),
    }
}

/// Hand a URL to the system browser, for the local window only: only plain
/// `http`/`https`, never through a shell. A remote view has a browser of its
/// own, and the machine this runtime is on is not where that person is, so a
/// remote request never reaches here.
fn open_external(url: &str) -> HostOutcome {
    if crate::external::external_url_rejection(url).is_some() {
        return Err(codes::OPEN_EXTERNAL_URL_INVALID
            .error("only a plain http or https URL can be opened outside the page"));
    }
    match crate::external::open_in_system_browser(url) {
        Ok(()) => Ok(wire::HostResult {
            method: Some(wire::host_result::Method::OpenExternal(
                wire::OpenExternalResult {},
            )),
        }),
        Err(error) => Err(codes::OPEN_EXTERNAL_FAILED
            .error(format!("the system browser could not be started: {error}"))),
    }
}

#[cfg(test)]
#[path = "../tests/support/ws.rs"]
pub(crate) mod ws;

#[cfg(test)]
mod tests {
    use axum::Router;
    use futures_util::{SinkExt, StreamExt};

    use super::*;
    use crate::runtime::ws::{Message, client_with_headers};

    /// Remote unless proven local: only the key AFUI hands its own window
    /// makes a surface local, and a proxied connection is remote even with it.
    /// Coming straight to the listener proves nothing — a Provider's own
    /// listener, a tunnel or a mapped port reaches it from another machine.
    #[tokio::test]
    async fn only_the_window_key_makes_a_surface_local() {
        let host = crate::UiHost::bind_local().await.unwrap();
        let (active, _runtime) = {
            let _guard = crate::ENV_LOCK
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let (session, runtime) = crate::UiSession::<()>::new("inspector", "console")
                .unwrap()
                .with_context("project-one")
                .unwrap()
                .with_runtime()
                .unwrap();
            let active = host
                .attach(session, Router::new(), crate::UiExpiry::Never)
                .unwrap();
            (active, runtime)
        };
        let (base, key) = active
            .window_url()
            .split_once(&format!("#{WINDOW_KEY_FRAGMENT}="))
            .expect("a session with a runtime opens its window with a key");
        assert_eq!(base, active.access_url());
        assert_eq!(key.len(), WINDOW_KEY_BYTES * 2);
        let endpoint = format!("{}__afui/runtime", base.replacen("http://", "ws://", 1));
        let wrong = "0".repeat(WINDOW_KEY_BYTES * 2);

        for (index, (case, window_key, proxied, remote)) in [
            ("no key", None, false, true),
            ("wrong key", Some(wrong.as_str()), false, true),
            ("window key", Some(key), false, false),
            ("window key through the proxy", Some(key), true, true),
        ]
        .into_iter()
        .enumerate()
        {
            let remote_name = crate::serve::AFUI_REMOTE_VIEW;
            let remote_header = [(remote_name.as_str(), "1")];
            let headers: &[(&str, &str)] = if proxied { &remote_header } else { &[] };
            let stream = tokio::net::TcpStream::connect(host.local_addr().unwrap())
                .await
                .unwrap();
            let (surface, _) = client_with_headers(&endpoint, stream, headers)
                .await
                .unwrap();
            let (mut sink, mut frames) = surface.split();
            let hello = wire::Frame {
                sequence: 0,
                kind: Some(frame::Kind::Hello(wire::Hello {
                    protocol: Some(crate::wire::Contract::from(
                        &crate::session_protocol::protocol(),
                    )),
                    participant_id: "surface".to_owned(),
                    // Each case is a page of its own: a request is on the
                    // ordered path, and the same instance would be resumed.
                    instance_id: format!("surface-{index}"),
                    role: Some(wire::hello::Role::Viewer(wire::hello::Viewer {
                        participant: Some(wire::hello::Participant {
                            window_key: window_key.unwrap_or_default().to_owned(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    })),
                })),
            };
            sink.send(Message::Binary(wire::encode_batch(&[hello])))
                .await
                .unwrap();
            let mut queued = std::collections::VecDeque::new();
            let mut next =
                async |frames: &mut futures_util::stream::SplitStream<ws::WebSocketStream>| loop {
                    if let Some(frame) = queued.pop_front() {
                        break frame;
                    }
                    let message =
                        tokio::time::timeout(std::time::Duration::from_secs(5), frames.next())
                            .await
                            .expect("the runtime answers")
                            .expect("the socket stays open")
                            .unwrap();
                    if let Message::Binary(bytes) = message {
                        queued.extend(wire::decode_batch(&bytes).unwrap());
                    }
                };
            let welcome = loop {
                if let Some(frame::Kind::Welcome(welcome)) = next(&mut frames).await.kind {
                    break welcome;
                }
            };
            assert_eq!(welcome.remote, remote, "{case}");
            let metadata = crate::UiSessionMetadata::try_from(welcome.metadata.unwrap()).unwrap();
            assert_eq!(&metadata, active.metadata());
            assert_eq!(metadata.context.as_deref(), Some("project-one"));

            // Only the local window is offered `open_external` by the runtime
            // itself; with no host, a remote one is told nobody answers it.
            let Some(frame::Kind::Hosts(hosts)) = next(&mut frames).await.kind else {
                panic!("host offers precede synchronization");
            };
            let offered = hosts.offers;
            assert_eq!(
                offered.iter().any(|offer| offer.open_external.is_some()),
                !remote,
                "{case}"
            );
            // `javascript:` is refused by the URL check, which only a local
            // window reaches. Either way nothing is handed to a browser here.
            let open = wire::Frame {
                sequence: 1,
                kind: Some(frame::Kind::Request(wire::Request {
                    request_id: "o1".to_owned(),
                    method: Some(wire::request::Method::Host(wire::HostMethod {
                        method: Some(wire::host_method::Method::OpenExternal(
                            wire::OpenExternalRequest {
                                url: "javascript:alert(1)".to_owned(),
                            },
                        )),
                    })),
                })),
            };
            sink.send(Message::Binary(wire::encode_batch(&[open])))
                .await
                .unwrap();
            let answer = loop {
                if let Some(frame::Kind::RequestResult(result)) = next(&mut frames).await.kind {
                    break result;
                }
            };
            let expected = if remote {
                codes::REQUEST_UNSUPPORTED.code
            } else {
                "ui_open_external_url_invalid"
            };
            assert_eq!(answer.request_id, "o1", "{case}");
            let Some(wire::request_result::Outcome::Error(error)) = answer.outcome else {
                panic!("{case}: the request fails");
            };
            assert_eq!(error.code, expected, "{case}");
        }
        drop(active);
        host.shutdown().await.unwrap();
    }

    #[test]
    fn the_window_refuses_odd_urls_before_anything_runs() {
        let refused = open_external("javascript:alert(1)").unwrap_err();
        assert_eq!(refused.code(), "ui_open_external_url_invalid");
    }

    #[test]
    fn limits_may_be_raised_and_never_lowered() {
        let mut options = UiRuntimeOptions::default();
        options.validate().unwrap();
        options.limits.max_provider_requests *= 2;
        options.limits.max_host_requests *= 2;
        options.validate().unwrap();
        options.limits.max_watch_keys -= 1;
        assert!(options.validate().is_err());
    }

    #[test]
    fn a_zero_keepalive_is_refused_instead_of_panicking_or_dropping_every_connection() {
        for edit in [
            |limits: &mut SessionLimits| limits.keepalive_interval_ms = 0,
            |limits: &mut SessionLimits| limits.keepalive_timeout_ms = 0,
        ] {
            let mut options = UiRuntimeOptions::default();
            edit(&mut options.limits);
            assert!(matches!(
                options.validate(),
                Err(Error::InvalidSessionRuntimeCapacity)
            ));
        }
    }

    #[tokio::test]
    async fn a_request_dropped_unanswered_is_not_left_open() {
        let (runtime, mount) = UiSessionRuntime::new(UiRuntimeOptions::default()).unwrap();
        // No participant ever connected, so nothing arrives: recv ends with the
        // session.
        let pending = tokio::spawn(async move { runtime.recv().await });
        mount.closer.close();
        assert!(pending.await.unwrap().unwrap().is_none());
    }
}
