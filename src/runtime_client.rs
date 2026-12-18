//! Native consumer of the session runtime that `afui.connect()` also speaks.
//!
//! One task owns the connection. It keeps this client's instance identity,
//! reconnects with backoff, and on every reconnect tells the endpoint what it
//! has already received, what it watches, and every value it holds, then
//! resends the ordered frames the endpoint has not acknowledged. Callers see
//! the latest values as a `watch` (shared values and watched values apart, as
//! two namespaces), ordered traffic as a broadcast, and requests as handles.
//!
//! Requests have one lifecycle whatever they ask and whoever answers: they
//! travel on the ordered path, so a reconnect of the same instance delivers
//! each once and keeps it open at both ends; when the endpoint started over
//! instead, every request open at either end ends with
//! `ui_request_interrupted` and none is sent again.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::transport::{DialError, Dialer, TcpDialer};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use url::Url;

use crate::codes;
use crate::socket::{Incoming, Socket};
use crate::wire::{self, Frame, Payload, frame};
use crate::{UiFailure, UiParticipantRole};

mod control;
pub mod rows;

pub use control::{
    UiControlClient, UiControlMount, UiControlServer, UiControlServerState, UiControlSession,
    UiControlState,
};

use crate::lock;
use crate::session_protocol::bytes::{
    BytesTable, SidePeer, UiBytesChunk, UiBytesOffer, UiBytesRef, UiBytesSource,
};
pub use crate::session_protocol::decode_json;
use crate::session_protocol::ordered::{
    OrderedReceiver, OrderedSender, PushKind, PushOutcome, Received,
};
use crate::session_protocol::{SessionLimits, json_payload, unordered, write_frames};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const BACKOFF_FIRST: Duration = Duration::from_millis(100);
const BACKOFF_MAX: Duration = Duration::from_secs(5);

/// The runtime's first frame was not a welcome or closing frame of this
/// protocol, or could not be decoded: it speaks another session protocol, and
/// connecting again would only meet it again.
fn unrecognized_protocol() -> UiFailure {
    codes::PROTOCOL_UNRECOGNIZED.error(format!(
            "the runtime did not answer with a welcome of session protocol {}; it speaks a different session protocol",
            crate::reserved::SESSION_PROTOCOL
        ),
    )
}

fn closed() -> UiFailure {
    codes::RUNTIME_CLOSED.error("the UI runtime is closed")
}

/// What is still in flight fails with when this client closes itself.
fn closed_locally() -> UiFailure {
    codes::RUNTIME_CLOSED.error("the UI runtime was closed locally")
}

/// What a request open at this end fails with when the endpoint started over:
/// it is not sent again, because whether it was acted on is unknown.
fn interrupted() -> UiFailure {
    codes::REQUEST_INTERRUPTED
        .error("the session started over before answering; the request was not sent again")
}

pub type ClientResult<T> = Result<T, UiFailure>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    /// Never connected yet.
    Connecting,
    /// Welcomed and synchronized.
    Live,
    /// The connection dropped; trying again.
    Reconnecting,
    /// Ended for good, and why: the error the session closed the connection
    /// with (its code `ui_session_ended`, `ui_participant_replaced` when this
    /// participant identity connected again elsewhere, or the code of the refusal
    /// when the connection was refused, with the refusal's structured
    /// `details`), or `ui_runtime_closed` after [`UiRuntimeClient::close`].
    /// What was in flight failed with the same error.
    Closed(UiFailure),
}

/// A value the Provider published, shared or watched.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientValue {
    pub version: u64,
    pub payload: Payload,
}

/// One namespace of values, by key.
pub type ClientValues = Arc<BTreeMap<String, ClientValue>>;

/// Ordered traffic and notices.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientEvent {
    Message(Payload),
    /// Droppable frames were discarded for this client; start over from the
    /// Provider's full state.
    Restart,
    /// The Provider opened a request to this client.
    Request {
        request_id: String,
        payload: Payload,
    },
    RequestCancelled {
        request_id: String,
    },
    /// The endpoint refused one operation.
    Rejected {
        error: UiFailure,
        sequence: u64,
    },
}

/// A host request this client, as a host, holds until it answers: the method
/// the runtime admitted, under the id it travels by on this connection. A
/// focus request carries the panel the runtime admitted and the disposition
/// this host can open for every requested key.
#[derive(Debug, Clone, PartialEq)]
pub struct HostRequest {
    pub request_id: String,
    pub method: wire::host_method::Method,
}

/// The keys a client watches: the set [`UiRuntimeClient::watch`] replaced, and
/// the keys held by live [`WatchHandle`]s with how many hold each. The wire set
/// is their union, so neither way of watching cancels the other.
#[derive(Default)]
struct WatchSet {
    explicit: BTreeSet<String>,
    counted: BTreeMap<String, usize>,
}

impl WatchSet {
    fn union(&self) -> BTreeSet<String> {
        self.explicit
            .iter()
            .chain(self.counted.keys())
            .cloned()
            .collect()
    }
}

/// Withdraws a watched key when dropped. Several handles may watch the same
/// key; the key leaves the set when the last one is dropped, unless
/// [`UiRuntimeClient::watch`] still names it.
pub struct WatchHandle {
    key: String,
    watchers: Arc<Mutex<WatchSet>>,
    commands: mpsc::UnboundedSender<Command>,
}

impl Drop for WatchHandle {
    fn drop(&mut self) {
        let mut set = lock(&self.watchers);
        match set.counted.get_mut(&self.key) {
            Some(count) if *count > 1 => {
                *count -= 1;
                return;
            }
            _ => {
                set.counted.remove(&self.key);
            }
        }
        let (reply, _) = oneshot::channel();
        let _ = self.commands.send(Command::Watch {
            keys: set.union(),
            reply,
        });
    }
}

/// What a request this client opened was answered with, in the shape of its
/// method.
enum Answer {
    Provider(Payload),
    Host(wire::HostResult),
}

/// A request this client opened. Dropping it before its answer cancels it:
/// whoever was answering is told, and the request no longer counts against the
/// open limit.
pub struct ClientRequest {
    request_id: String,
    progress: mpsc::UnboundedReceiver<Payload>,
    result: Option<oneshot::Receiver<ClientResult<Answer>>>,
    commands: mpsc::UnboundedSender<Command>,
    /// The answer arrived; nothing is left to cancel.
    settled: bool,
}

impl Drop for ClientRequest {
    fn drop(&mut self) {
        if !self.settled {
            let _ = self.commands.send(Command::Cancel(self.request_id.clone()));
        }
    }
}

impl ClientRequest {
    pub fn request_id(&self) -> &str {
        &self.request_id
    }

    /// The next progress report, or `None` once the request has ended. Only a
    /// request to the Provider reports progress.
    pub async fn progress(&mut self) -> Option<Payload> {
        self.progress.recv().await
    }

    /// Withdraw the request: it fails with `ui_request_cancelled` here, and
    /// whoever was answering it is told.
    pub fn cancel(&self) {
        let _ = self.commands.send(Command::Cancel(self.request_id.clone()));
    }

    async fn answer(&mut self) -> ClientResult<Answer> {
        // Once the caller asks for the final answer it cannot read progress
        // again. Stop accumulating updates while the Provider is still busy.
        self.progress.close();
        while self.progress.try_recv().is_ok() {}
        let Some(result) = self.result.take() else {
            return Err(closed());
        };
        let outcome = result.await.unwrap_or_else(|_| Err(closed()));
        self.settled = true;
        outcome
    }

    /// The Provider's answer to a request opened with
    /// [`UiRuntimeClient::request`].
    pub async fn result(mut self) -> ClientResult<Payload> {
        match self.answer().await? {
            Answer::Provider(payload) => Ok(payload),
            Answer::Host(_) => Err(mismatched()),
        }
    }

    /// A host's answer to a request opened with
    /// [`UiRuntimeClient::request_host`].
    pub async fn host_result(mut self) -> ClientResult<wire::HostResult> {
        match self.answer().await? {
            Answer::Host(result) => Ok(result),
            Answer::Provider(_) => Err(mismatched()),
        }
    }

    /// Whether the host took focus, for a request opened with
    /// [`UiRuntimeClient::request_focus`].
    pub async fn focus_accepted(self) -> ClientResult<bool> {
        match self.host_result().await?.method {
            Some(wire::host_result::Method::Focus(focus)) => Ok(focus.accepted),
            _ => Err(mismatched()),
        }
    }

    /// The next progress report decoded as JSON `T`.
    pub async fn progress_json<T: serde::de::DeserializeOwned>(
        &mut self,
    ) -> Option<ClientResult<T>> {
        self.progress().await.map(|payload| decode_json(&payload))
    }

    /// The answer decoded as JSON `T`.
    pub async fn json<T: serde::de::DeserializeOwned>(self) -> ClientResult<T> {
        decode_json(&self.result().await?)
    }
}

fn mismatched() -> UiFailure {
    codes::PROTOCOL_INVALID.error("the request was answered in the shape of another method")
}

enum Command {
    /// A participant value changed in the shared table; flush it after the
    /// coalescing interval.
    ValuesChanged,
    Message {
        payload: Payload,
        reply: oneshot::Sender<ClientResult<()>>,
    },
    Request {
        request_id: String,
        method: wire::request::Method,
        progress: mpsc::UnboundedSender<Payload>,
        done: oneshot::Sender<ClientResult<Answer>>,
        reply: oneshot::Sender<ClientResult<()>>,
    },
    Cancel(String),
    PushFocus(crate::UiFocusValues),
    Visibility(crate::UiParticipantVisibility),
    AnswerHost(wire::RequestResult),
    Watch {
        keys: BTreeSet<String>,
        reply: oneshot::Sender<ClientResult<()>>,
    },
    Progress(wire::RequestProgress),
    Finish(wire::RequestResult),
    Reconnect,
    /// Reach the same session at another address from the next connection on.
    Retarget(Url, Option<Arc<dyn Dialer>>),
    DialRejected(watch::Receiver<()>, UiFailure),
    Close,
}

/// What a native participant declares to the runtime and its Provider.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientHello {
    pub caller: crate::operations::UiCallerKind,
    pub content: Option<Payload>,
}

impl Default for ClientHello {
    fn default() -> Self {
        Self {
            caller: crate::operations::UiCallerKind::Person,
            content: None,
        }
    }
}

/// Options for connecting a native participant to a session runtime.
#[derive(Default)]
pub struct UiRuntimeConnectOptions {
    /// What the participant declares to the runtime and its Provider.
    pub hello: ClientHello,
}

struct ConnectionOptions {
    path: &'static str,
    websocket_deflate: bool,
    hello: ClientHello,
    dialer: Arc<dyn Dialer>,
}

/// A reconnecting client of one session's runtime.
#[derive(Clone)]
pub struct UiRuntimeClient {
    commands: mpsc::UnboundedSender<Command>,
    values: watch::Receiver<ClientValues>,
    watched_values: watch::Receiver<ClientValues>,
    connection: watch::Receiver<ConnectionState>,
    metadata: watch::Receiver<Option<crate::UiSessionMetadata>>,
    focus: watch::Receiver<crate::UiFocusValues>,
    host_requests: watch::Receiver<Vec<HostRequest>>,
    hosts: watch::Receiver<Vec<crate::UiHostOffer>>,
    events: broadcast::Sender<ClientEvent>,
    next_request: Arc<AtomicU64>,
    watchers: Arc<Mutex<WatchSet>>,
    instance_id: String,
    state: Arc<Mutex<ClientState>>,
    side: Arc<BytesConnections>,
    runtime: tokio::runtime::Handle,
}

/// What every clone of a client, its bytes connection and its connection task
/// share: the limits as of the last welcome, and the participant values it holds.
struct ClientState {
    /// [`SessionLimits::default()`] until the first welcome, the same baseline the
    /// page kernel starts from.
    limits: SessionLimits,
    values: ParticipantValues,
    connection_failure: Option<UiFailure>,
}

/// The participant values this client holds, by key: its version and content,
/// `None` once cleared. Resent whole after every welcome; between welcomes
/// only the keys in `dirty` go out, once per coalescing interval.
#[derive(Default)]
struct ParticipantValues {
    held: BTreeMap<String, (u64, Option<Payload>)>,
    dirty: BTreeSet<String>,
    version: u64,
}

impl ParticipantValues {
    fn is_live(&self, key: &str) -> bool {
        self.held
            .get(key)
            .is_some_and(|(_, payload)| payload.is_some())
    }

    fn live(&self) -> usize {
        self.held
            .values()
            .filter(|(_, payload)| payload.is_some())
            .count()
    }
}

fn visibility_frame(visibility: crate::UiParticipantVisibility) -> Frame {
    unordered(frame::Kind::Visibility(wire::Visibility {
        state: wire::visibility::State::from(visibility) as i32,
    }))
}

fn value_frame(key: &str, version: u64, payload: Option<&Payload>) -> Frame {
    unordered(frame::Kind::Value(wire::Value {
        key: key.to_owned(),
        version,
        cleared: payload.is_none(),
        payload: payload.cloned(),
        watched: false,
    }))
}

/// The session runtime of an address, resolved as the page kernel resolves its own: plain HTTP with a
/// host, the path taken as the session's directory, and the query and fragment left behind. Those
/// belong to one navigation of a page (the panel it opens, the launch id its first load consumes,
/// the window key it moves into its own storage), so the address a window or a link is given
/// connects as it stands, and neither part is ever sent to the runtime.
fn runtime_url(access_url: &str) -> ClientResult<Url> {
    let mut url = Url::parse(access_url)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
        .ok_or_else(|| codes::RUNTIME_URL_INVALID.error("invalid session URL"))?;
    url.set_query(None);
    url.set_fragment(None);
    if !url.path().ends_with('/') {
        let directory = format!("{}/", url.path());
        url.set_path(&directory);
    }
    Ok(url)
}

fn instance_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    format!(
        "{nanos:x}-{:x}-{:x}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

impl UiRuntimeClient {
    /// Start a client on the caller's Tokio runtime. `access_url` may be the
    /// address a page is opened on: its query and fragment belong to that
    /// navigation and are left behind. `participant_id` is the
    /// identity the Provider sees; it must be unique to one participant. `role` is
    /// how it takes part: a viewer of one panel, or the host.
    pub fn connect(
        access_url: &str,
        participant_id: &str,
        role: UiParticipantRole,
    ) -> ClientResult<Self> {
        Self::connect_with_options(
            access_url,
            participant_id,
            role,
            UiRuntimeConnectOptions::default(),
        )
    }

    /// Start a client with a custom participant hello.
    pub fn connect_with_options(
        access_url: &str,
        participant_id: &str,
        role: UiParticipantRole,
        options: UiRuntimeConnectOptions,
    ) -> ClientResult<Self> {
        Self::connect_with_dialer(
            access_url,
            participant_id,
            role,
            options,
            Arc::new(TcpDialer),
        )
    }

    /// Start a client using the application's dialer for all connections.
    pub fn connect_with_dialer(
        access_url: &str,
        participant_id: &str,
        role: crate::UiParticipantRole,
        options: UiRuntimeConnectOptions,
        dialer: Arc<dyn Dialer>,
    ) -> ClientResult<Self> {
        Self::connect_at(
            access_url,
            participant_id,
            role,
            ConnectionOptions {
                path: crate::reserved::SESSION_RUNTIME_PATH,
                websocket_deflate: true,
                hello: options.hello,
                dialer,
            },
        )
    }

    /// Start the client at the configured path under `access_url`.
    fn connect_at(
        access_url: &str,
        participant_id: &str,
        role: UiParticipantRole,
        options: ConnectionOptions,
    ) -> ClientResult<Self> {
        let access_url = runtime_url(access_url)?;
        if crate::validate_key("participant_id", participant_id).is_err() {
            return Err(codes::CLIENT_ID_INVALID.error("invalid runtime client identity"));
        }
        let handle = tokio::runtime::Handle::try_current()
            .map_err(|_| codes::RUNTIME_MISSING.error("a Tokio runtime is required"))?;
        let (commands, receiver) = mpsc::unbounded_channel();
        let (values_tx, values) = watch::channel(Arc::new(BTreeMap::new()));
        let (watched_values_tx, watched_values) = watch::channel(Arc::new(BTreeMap::new()));
        let (connection_tx, connection) = watch::channel(ConnectionState::Connecting);
        let (events, _) = broadcast::channel(256);
        let (metadata_tx, metadata) = watch::channel(None);
        let (focus_tx, focus) = watch::channel(BTreeMap::new());
        let (host_requests_tx, host_requests) = watch::channel(Vec::new());
        let (hosts_tx, hosts) = watch::channel(Vec::new());
        let instance = instance_id();
        let limits = SessionLimits::default();
        let state = Arc::new(Mutex::new(ClientState {
            limits: limits.clone(),
            values: ParticipantValues::default(),
            connection_failure: None,
        }));
        let side = Arc::new(BytesConnections {
            route: Mutex::new(SideState {
                route: SideRoute {
                    url: access_url.clone(),
                    dialer: Arc::clone(&options.dialer),
                },
                peer: None,
            }),
            changed: watch::channel(()).0,
            opening: tokio::sync::Mutex::new(()),
            commands: commands.downgrade(),
            participant_id: participant_id.to_string(),
            instance_id: instance.clone(),
            table: BytesTable::default(),
            state: Arc::clone(&state),
            closed: AtomicBool::new(false),
        });
        let actor = Actor {
            state: Arc::clone(&state),
            side: Arc::clone(&side),
            url: access_url,
            dialer: options.dialer,
            path: options.path,
            compress: options.websocket_deflate,
            participant_id: participant_id.to_string(),
            instance_id: instance.clone(),
            role,
            hello: options.hello,
            visibility: crate::UiParticipantVisibility::Unknown,
            commands: receiver,
            values: values_tx,
            watched_values: watched_values_tx,
            connection: connection_tx,
            metadata: metadata_tx,
            focus: focus_tx,
            host_requests: host_requests_tx,
            hosts: hosts_tx,
            events: events.clone(),
            up: OrderedSender::uplink(&limits),
            down: OrderedReceiver::new(&limits),
            value_flush: None,
            watching: BTreeSet::new(),
            requests: BTreeMap::new(),
            provider_requests: BTreeSet::new(),
            welcomed_before: false,
            live: false,
            staging: None,
            closing: None,
        };
        handle.spawn(actor.run());
        Ok(Self {
            commands,
            values,
            watched_values,
            connection,
            metadata,
            focus,
            host_requests,
            hosts,
            events,
            next_request: Arc::new(AtomicU64::new(0)),
            watchers: Arc::new(Mutex::new(WatchSet::default())),
            instance_id: instance,
            state,
            side,
            runtime: handle,
        })
    }

    /// Shared values: what the Provider published to every participant or to this
    /// one (`UiAudience::All` or `UiAudience::Participant`). Watched values are
    /// not here; see [`Self::subscribe_watched_values`].
    pub fn subscribe_values(&self) -> watch::Receiver<ClientValues> {
        self.values.clone()
    }

    /// Watched values: what the Provider published to the participants watching a
    /// key (`UiAudience::Watching`), for the keys this client watches. A
    /// separate namespace from [`Self::subscribe_values`]: the same key may
    /// hold a value in each.
    pub fn subscribe_watched_values(&self) -> watch::Receiver<ClientValues> {
        self.watched_values.clone()
    }

    pub fn subscribe_connection(&self) -> watch::Receiver<ConnectionState> {
        self.connection.clone()
    }

    /// The latest failure to establish or synchronize this connection.
    /// Automatic retries retain it until synchronization or a change of address.
    pub fn last_connection_failure(&self) -> Option<UiFailure> {
        lock(&self.state).connection_failure.clone()
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<ClientEvent> {
        self.events.subscribe()
    }

    /// What the session says about itself, as of the last welcome.
    pub fn subscribe_metadata(&self) -> watch::Receiver<Option<crate::UiSessionMetadata>> {
        self.metadata.clone()
    }

    /// The host's latest focus.
    pub fn subscribe_focus(&self) -> watch::Receiver<crate::UiFocusValues> {
        self.focus.clone()
    }

    /// For a host: the host requests it holds and has not answered. One
    /// leaves the list when it is answered, withdrawn by its asker, or ended
    /// because its asker started over.
    pub fn subscribe_host_requests(&self) -> watch::Receiver<Vec<HostRequest>> {
        self.host_requests.clone()
    }

    /// Individual host offers in identity order, followed by the local runtime's
    /// offer if applicable. A gesture can use a disposition when at least one
    /// offer supports it for every focus key (see [`crate::UiHostOffer::opens`]).
    pub fn subscribe_hosts(&self) -> watch::Receiver<Vec<crate::UiHostOffer>> {
        self.hosts.clone()
    }

    /// Watch one key until the handle is dropped. Unlike [`Self::watch`] this
    /// adds to what is watched, so unrelated parts of a program can each hold
    /// their own. The two compose: the client watches the keys the last
    /// [`Self::watch`] named together with the keys of every live handle, and
    /// neither call withdraws what the other asked for.
    pub fn watch_key(&self, key: &str) -> ClientResult<WatchHandle> {
        {
            let mut set = lock(&self.watchers);
            *set.counted.entry(key.to_string()).or_insert(0) += 1;
            let (reply, _) = oneshot::channel();
            if let Err(error) = self.send(Command::Watch {
                keys: set.union(),
                reply,
            }) {
                set.counted.remove(key);
                return Err(error);
            }
        }
        Ok(WatchHandle {
            key: key.to_string(),
            watchers: Arc::clone(&self.watchers),
            commands: self.commands.clone(),
        })
    }

    /// For a host: tell the session the current focus.
    pub fn push_focus(&self, values: crate::UiFocusValues) -> ClientResult<()> {
        self.send(Command::PushFocus(values))
    }

    /// Ask a host. The request ends with the host's answer
    /// ([`ClientRequest::host_result`]), or fails with `ui_request_unsupported`
    /// when no host of the session answers the method.
    pub async fn request_host(&self, method: wire::HostMethod) -> ClientResult<ClientRequest> {
        self.open_request(wire::request::Method::Host(method)).await
    }

    /// Ask the host to take focus: [`Self::request_host`] with the `focus`
    /// method. Read the answer with [`ClientRequest::focus_accepted`]; it fails
    /// with `ui_focus_invalid` for a key the session did not declare.
    pub async fn request_focus(
        &self,
        values: &crate::UiFocusValues,
    ) -> ClientResult<ClientRequest> {
        self.request_panel_focus("", values, crate::UiFocusDisposition::Default)
            .await
    }

    /// Ask from a mounted panel. An empty panel selects the session default.
    /// `disposition` is how to open the request; the runtime opens it the
    /// ordinary way for a disposition the hosts did not declare for every key.
    pub async fn request_panel_focus(
        &self,
        panel: &str,
        values: &crate::UiFocusValues,
        disposition: crate::UiFocusDisposition,
    ) -> ClientResult<ClientRequest> {
        self.request_host(wire::HostMethod {
            method: Some(wire::host_method::Method::Focus(wire::FocusRequest {
                values: wire::focus_to_wire(values),
                panel: panel.to_owned(),
                disposition: wire::Disposition::from(disposition) as i32,
            })),
        })
        .await
    }

    /// For a host: answer a host request it holds. An answer to a request that
    /// is no longer held is dropped.
    pub fn answer_host_request(
        &self,
        request_id: &str,
        result: ClientResult<wire::HostResult>,
    ) -> ClientResult<()> {
        let outcome = match result {
            Ok(answer) => wire::request_result::Outcome::Host(answer),
            Err(error) => wire::request_result::Outcome::Error((&error).into()),
        };
        let answer = wire::RequestResult {
            request_id: request_id.to_owned(),
            outcome: Some(outcome),
        };
        self.check_frame_size(&frame::Kind::RequestResult(answer.clone()))?;
        self.send(Command::AnswerHost(answer))
    }

    /// Report whether this client's surface is visible to a person.
    pub fn set_visibility(&self, visibility: crate::UiParticipantVisibility) -> ClientResult<()> {
        self.send(Command::Visibility(visibility))
    }

    /// Assign a value the Provider can read: droppable and coalesced, so only
    /// the latest value of a key within one coalescing interval goes out, and
    /// every value is resent whole on every reconnect. Checked here against
    /// the session's limits: an empty key fails with `ui_value_key_invalid`; a
    /// payload over `max_participant_value_bytes`, or a new key beyond
    /// `max_participant_value_keys` live ones, with `ui_limit_exceeded`. Updating
    /// a key that holds a value takes no new slot.
    pub fn set_value(&self, key: &str, payload: Payload) -> ClientResult<()> {
        self.write_value(key, Some(payload))
    }

    /// Clear a value. Clearing a key that holds none does nothing. After the
    /// client closed, both fail with `ui_runtime_closed`.
    pub fn clear_value(&self, key: &str) -> ClientResult<()> {
        self.write_value(key, None)
    }

    fn write_value(&self, key: &str, payload: Option<Payload>) -> ClientResult<()> {
        if self.side.closed.load(Ordering::SeqCst) {
            return Err(closed());
        }
        if key.is_empty() {
            return Err(codes::VALUE_KEY_INVALID.error("a value key must not be empty"));
        }
        {
            let mut state = lock(&self.state);
            let max_bytes = state.limits.max_participant_value_bytes;
            let max_keys = state.limits.max_participant_value_keys;
            let values = &mut state.values;
            let live = values.is_live(key);
            match &payload {
                None if !live => return Ok(()),
                None => {}
                Some(payload) => {
                    if payload.data.len() > max_bytes {
                        return Err(codes::LIMIT_EXCEEDED
                            .error(format!("a value may be at most {max_bytes} bytes")));
                    }
                    if !live && values.live() >= max_keys {
                        return Err(codes::LIMIT_EXCEEDED
                            .error(format!("this client may hold at most {max_keys} values")));
                    }
                }
            }
            values.version += 1;
            let version = values.version;
            values.held.insert(key.to_owned(), (version, payload));
            values.dirty.insert(key.to_owned());
        }
        self.send(Command::ValuesChanged)
    }

    /// Send a message. A full buffer is a retryable error.
    pub async fn send_message(&self, payload: Payload) -> ClientResult<()> {
        let (reply, answer) = oneshot::channel();
        self.send(Command::Message { payload, reply })?;
        answer.await.unwrap_or_else(|_| Err(closed()))
    }

    /// Open a request to the Provider.
    pub async fn request(&self, payload: Payload) -> ClientResult<ClientRequest> {
        self.open_request(wire::request::Method::Provider(wire::ProviderMethod {
            payload: Some(payload),
        }))
        .await
    }

    async fn open_request(&self, method: wire::request::Method) -> ClientResult<ClientRequest> {
        let request_id = format!(
            "{}-{}",
            self.instance_id,
            self.next_request.fetch_add(1, Ordering::Relaxed)
        );
        let (progress_tx, progress) = mpsc::unbounded_channel();
        let (done, result) = oneshot::channel();
        let (reply, answer) = oneshot::channel();
        self.send(Command::Request {
            request_id: request_id.clone(),
            method,
            progress: progress_tx,
            done,
            reply,
        })?;
        // Arm cancellation before yielding. The actor may have submitted
        // the request even if the caller never polls the acknowledgement.
        let request = ClientRequest {
            request_id,
            progress,
            result: Some(result),
            commands: self.commands.clone(),
            settled: false,
        };
        answer.await.unwrap_or_else(|_| Err(closed()))?;
        Ok(request)
    }

    /// Open a request whose payload is JSON.
    pub async fn request_value<T: serde::Serialize>(
        &self,
        payload: &T,
    ) -> ClientResult<ClientRequest> {
        self.request(json_value(payload)?).await
    }

    /// Call a named operation and decode its JSON answer.
    pub async fn call_operation<I: serde::Serialize, O: serde::de::DeserializeOwned>(
        &self,
        operation: &str,
        input: &I,
    ) -> ClientResult<O> {
        self.call_operation_with_key(operation, input, None).await
    }

    /// Call a named operation with a domain idempotency key when required.
    pub async fn call_operation_with_key<I: serde::Serialize, O: serde::de::DeserializeOwned>(
        &self,
        operation: &str,
        input: &I,
        idempotency_key: Option<&str>,
    ) -> ClientResult<O> {
        #[derive(serde::Serialize)]
        struct OperationCall<'a, I> {
            operation: &'a str,
            input: &'a I,
            #[serde(skip_serializing_if = "Option::is_none")]
            idempotency_key: Option<&'a str>,
        }

        self.request_value(&OperationCall {
            operation,
            input,
            idempotency_key,
        })
        .await?
        .json()
        .await
    }

    /// Replace the set of keys this client watches explicitly. Keys held by
    /// live [`WatchHandle`]s from [`Self::watch_key`] stay watched.
    pub async fn watch<I, K>(&self, keys: I) -> ClientResult<()>
    where
        I: IntoIterator<Item = K>,
        K: Into<String>,
    {
        let (reply, answer) = oneshot::channel();
        {
            let mut set = lock(&self.watchers);
            set.explicit = keys.into_iter().map(Into::into).collect();
            self.send(Command::Watch {
                keys: set.union(),
                reply,
            })?;
        }
        answer.await.unwrap_or_else(|_| Err(closed()))
    }

    /// Report progress on a request the Provider opened.
    pub fn progress_request(&self, request_id: &str, payload: Payload) -> ClientResult<()> {
        let progress = wire::RequestProgress {
            request_id: request_id.to_owned(),
            payload: Some(payload),
        };
        self.check_frame_size(&frame::Kind::RequestProgress(progress.clone()))?;
        self.send(Command::Progress(progress))
    }

    /// Answer a request the Provider opened.
    pub fn finish_request(
        &self,
        request_id: &str,
        result: ClientResult<Payload>,
    ) -> ClientResult<()> {
        let outcome = match result {
            Ok(payload) => wire::request_result::Outcome::Provider(wire::ProviderResult {
                payload: Some(payload),
            }),
            Err(error) => wire::request_result::Outcome::Error((&error).into()),
        };
        let answer = wire::RequestResult {
            request_id: request_id.to_owned(),
            outcome: Some(outcome),
        };
        self.check_frame_size(&frame::Kind::RequestResult(answer.clone()))?;
        self.send(Command::Finish(answer))
    }

    fn check_frame_size(&self, body: &frame::Kind) -> ClientResult<()> {
        let max = lock(&self.state).limits.max_frame_bytes;
        if crate::session_protocol::ordered::frame_len(body) > max {
            return Err(codes::FRAME_TOO_LARGE.error("the frame exceeds max_frame_bytes"));
        }
        Ok(())
    }

    /// Drop the connection and reconnect now; mostly useful to a test.
    pub fn reconnect(&self) -> ClientResult<()> {
        self.send(Command::Reconnect)
    }

    /// Reach the same session through another address, such as a new local
    /// proxy in front of it, and reconnect there now. The client keeps its place:
    /// its identity, what it has received, what it watches and the values it
    /// holds, so the endpoint resends only what this client has not seen.
    pub fn retarget(&self, access_url: &str) -> ClientResult<()> {
        let url = runtime_url(access_url)?;
        self.send(Command::Retarget(url, None))
    }

    /// Replace the logical endpoint and its dialer in the same reconnect.
    pub fn retarget_with_dialer(
        &self,
        access_url: &str,
        dialer: Arc<dyn Dialer>,
    ) -> ClientResult<()> {
        self.send(Command::Retarget(runtime_url(access_url)?, Some(dialer)))
    }

    pub fn close(&self) {
        self.side.stop();
        let _ = self.commands.send(Command::Close);
    }

    /// Offer bytes the Provider can read. Dropping the offer revokes it.
    pub fn offer_bytes(
        &self,
        source: UiBytesSource,
        media_type: &str,
    ) -> ClientResult<UiBytesOffer> {
        self.side.table.offer(source, media_type, false)
    }

    /// Read up to `max_len` bytes of `reference` at `offset`. A bytes connection
    /// that ends under the read is opened again and the read sent again.
    pub async fn read_bytes(
        &self,
        reference: &UiBytesRef,
        offset: u64,
        max_len: usize,
    ) -> ClientResult<UiBytesChunk> {
        self.side.read(reference, offset, max_len).await
    }

    /// Read all of `reference`, failing once it is larger than `max_bytes`.
    pub async fn read_all(
        &self,
        reference: &UiBytesRef,
        max_bytes: usize,
    ) -> ClientResult<bytes::Bytes> {
        let too_large = || codes::LIMIT_EXCEEDED.error("the bytes are larger than allowed");
        if reference
            .size_bytes
            .is_some_and(|size| size > max_bytes as u64)
        {
            return Err(too_large());
        }
        let step = lock(&self.state).limits.max_read_bytes;
        let mut out = Vec::new();
        loop {
            let chunk = self.side.read(reference, out.len() as u64, step).await?;
            out.extend_from_slice(&chunk.data);
            if out.len() > max_bytes {
                return Err(too_large());
            }
            if chunk.end {
                return Ok(bytes::Bytes::from(out));
            }
            if chunk.data.is_empty() {
                return Err(codes::BYTES_SOURCE_GONE
                    .error("the source answered with nothing before its end"));
            }
        }
    }

    /// Tell the Provider this reference is no longer needed. Returns at once;
    /// the release is delivered in the background, over a bytes connection
    /// opened for it when none is open, so an offer the Provider made with
    /// `revoke_on_release()` is withdrawn. After the client closed it does
    /// nothing.
    pub fn release(&self, reference: &UiBytesRef) {
        if self.side.closed.load(Ordering::SeqCst) {
            return;
        }
        let side = Arc::clone(&self.side);
        let ref_id = reference.ref_id.clone();
        self.runtime.spawn(async move {
            if let Ok(peer) = side.peer().await {
                peer.release_remote(&ref_id);
            }
        });
    }

    /// End the bytes connection now; the next read opens another. Mostly
    /// useful to a test.
    #[cfg(test)]
    pub async fn drop_bytes_connection(&self) {
        if let Some(peer) = lock(&self.side.route).peer.take() {
            peer.request_close(
                codes::PARTICIPANT_REPLACED.error("this participant was opened somewhere else"),
                codes::BYTES_CONNECTION_LOST.error("the connection was dropped"),
            );
        }
    }

    fn send(&self, command: Command) -> ClientResult<()> {
        self.commands.send(command).map_err(|_| closed())
    }
}

#[derive(Clone)]
struct SideRoute {
    url: Url,
    dialer: Arc<dyn Dialer>,
}

struct SideState {
    route: SideRoute,
    peer: Option<Arc<SidePeer>>,
}

/// The bytes connection of this client, opened when there is something to
/// read or the endpoint asks for it.
struct BytesConnections {
    route: Mutex<SideState>,
    opening: tokio::sync::Mutex<()>,
    changed: watch::Sender<()>,
    commands: mpsc::WeakUnboundedSender<Command>,
    participant_id: String,
    instance_id: String,
    table: BytesTable,
    state: Arc<Mutex<ClientState>>,
    closed: AtomicBool,
}

impl BytesConnections {
    fn change_route(&self, route: Option<SideRoute>) {
        let mut state = lock(&self.route);
        if let Some(route) = route {
            state.route = route;
        }
        if let Some(peer) = state.peer.take() {
            let error = codes::BYTES_CONNECTION_LOST.error("the bytes connection ended");
            peer.request_close(error.clone(), error);
        }
        self.changed.send_replace(());
    }

    fn stop(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.change_route(None);
    }

    async fn peer(&self) -> Result<Arc<SidePeer>, UiFailure> {
        let _opening = self.opening.lock().await;
        let (route, mut changed) = {
            let state = lock(&self.route);
            if self.closed.load(Ordering::SeqCst) {
                return Err(closed());
            }
            if let Some(peer) = state.peer.as_ref().filter(|peer| peer.is_open()) {
                return Ok(Arc::clone(peer));
            }
            (state.route.clone(), self.changed.subscribe())
        };
        let stale = || codes::BYTES_CONNECTION_LOST.error("the bytes route changed");
        let attempt = changed.clone();
        let peer = tokio::select! {
            biased;
            _ = changed.changed() => return Err(stale()),
            result = self.open(&route, attempt) => result?,
        };
        let mut state = lock(&self.route);
        if changed.has_changed().unwrap_or(true) {
            let error = stale();
            peer.request_close(error.clone(), error.clone());
            return Err(error);
        }
        state.peer = Some(Arc::clone(&peer));
        Ok(peer)
    }

    async fn open(
        &self,
        route: &SideRoute,
        attempt: watch::Receiver<()>,
    ) -> Result<Arc<SidePeer>, UiFailure> {
        let lost = || codes::BYTES_CONNECTION_LOST.error("cannot open a bytes connection");
        let url = &route.url;
        let mut endpoint = url
            .join(crate::reserved::SESSION_BYTES_SOCKET_PATH)
            .map_err(|_| lost())?;
        endpoint
            .set_scheme(if url.scheme() == "https" { "wss" } else { "ws" })
            .map_err(|_| lost())?;
        let destination = url.origin();
        let origin = destination.ascii_serialization();
        let limits = lock(&self.state).limits.clone();
        let max = limits.max_message_bytes;
        let deadline = tokio::time::Instant::now() + CONNECT_TIMEOUT;
        let stream = tokio::time::timeout_at(deadline, route.dialer.dial(&destination))
            .await
            .map_err(|_| lost())?
            .map_err(|error| match error {
                DialError::Transient(_) => lost(),
                DialError::Rejected(_) => {
                    let failure = dial_failure(&error);
                    if let Some(commands) = self.commands.upgrade() {
                        let _ = commands.send(Command::DialRejected(attempt, failure.clone()));
                    }
                    failure
                }
            })?;
        // Bytes connections do not negotiate WebSocket compression.
        let mut socket = tokio::time::timeout_at(
            deadline,
            crate::socket::connect(endpoint, stream, &origin, max, false),
        )
        .await
        .map_err(|_| lost())?
        .map_err(|_| lost())?;
        let hello = unordered(frame::Kind::Hello(wire::Hello {
            protocol: Some(wire::Contract::from(&crate::session_protocol::protocol())),
            participant_id: self.participant_id.clone(),
            instance_id: self.instance_id.clone(),
            role: Some(wire::hello::Role::Bytes(wire::hello::Bytes {})),
        }));
        tokio::time::timeout_at(deadline, write_frames(&mut socket, &[hello], max))
            .await
            .map_err(|_| lost())?
            .map_err(|_| lost())?;
        let (out, outgoing) = mpsc::unbounded_channel();
        let peer = SidePeer::new(self.table.clone(), &limits, out);
        tokio::spawn(run_side(socket, Arc::clone(&peer), outgoing, max));
        Ok(peer)
    }

    async fn read(
        &self,
        reference: &UiBytesRef,
        offset: u64,
        max_len: usize,
    ) -> Result<UiBytesChunk, UiFailure> {
        let max_len = max_len.min(lock(&self.state).limits.max_read_bytes);
        for attempt in 1..=6_u32 {
            match self.peer().await {
                Ok(peer) => match peer.read_remote(&reference.ref_id, offset, max_len).await {
                    Err(error) if error.code() == codes::BYTES_CONNECTION_LOST.code => {}
                    other => return other,
                },
                Err(error) if error.code() != codes::BYTES_CONNECTION_LOST.code => {
                    return Err(error);
                }
                Err(_) => {}
            }
            tokio::time::sleep(Duration::from_millis(100) * attempt).await;
        }
        Err(codes::BYTES_SOURCE_GONE.error("the bytes connection could not be kept open"))
    }
}

/// Run one bytes connection until either end closes it.
async fn run_side(
    mut socket: ClientSocket,
    peer: Arc<SidePeer>,
    mut outgoing: mpsc::UnboundedReceiver<Frame>,
    max_message: usize,
) {
    let mut closing = peer.subscribe_close();
    let pump = async {
        loop {
            tokio::select! {
                incoming = socket.recv() => match incoming {
                    Some(Ok(Incoming::Binary(bytes))) => {
                        let Ok(frames) = wire::decode_batch_with_limit(&bytes, max_message) else { break };
                        let mut closed = false;
                        for received in frames {
                            closed |= matches!(received.kind, Some(frame::Kind::Closed(_)));
                            peer.handle(received);
                        }
                        if closed {
                            break;
                        }
                    }
                    Some(Ok(Incoming::Control)) => {}
                    Some(Ok(Incoming::Text | Incoming::Close) | Err(_)) | None => break,
                },
                queued = outgoing.recv() => {
                    let Some(first) = queued else { break };
                    let mut frames = vec![first];
                    while let Ok(next) = outgoing.try_recv() {
                        frames.push(next);
                    }
                    if write_frames(&mut socket, &frames, max_message).await.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = tokio::time::timeout(CONNECT_TIMEOUT, socket.close()).await;
    };
    if peer.is_open() {
        tokio::select! {
            biased;
            _ = closing.changed() => {}
            () = pump => {}
        }
    }
    peer.close(codes::BYTES_CONNECTION_LOST.error("the bytes connection ended"));
}

struct PendingRequest {
    to_host: bool,
    progress: mpsc::UnboundedSender<Payload>,
    done: oneshot::Sender<ClientResult<Answer>>,
}

enum Flow {
    Continue,
    Reconnect,
    Close,
}

struct Actor {
    state: Arc<Mutex<ClientState>>,
    side: Arc<BytesConnections>,
    url: Url,
    dialer: Arc<dyn Dialer>,
    /// Where the session endpoint answers, relative to `url`.
    path: &'static str,
    compress: bool,
    participant_id: String,
    instance_id: String,
    role: UiParticipantRole,
    /// What the hello says of this client, handed to the Provider unread.
    hello: ClientHello,
    visibility: crate::UiParticipantVisibility,
    commands: mpsc::UnboundedReceiver<Command>,
    values: watch::Sender<ClientValues>,
    watched_values: watch::Sender<ClientValues>,
    connection: watch::Sender<ConnectionState>,
    metadata: watch::Sender<Option<crate::UiSessionMetadata>>,
    focus: watch::Sender<crate::UiFocusValues>,
    host_requests: watch::Sender<Vec<HostRequest>>,
    hosts: watch::Sender<Vec<crate::UiHostOffer>>,
    events: broadcast::Sender<ClientEvent>,
    up: OrderedSender,
    down: OrderedReceiver,
    /// When the dirty participant values go out; `None` while nothing waits.
    value_flush: Option<tokio::time::Instant>,
    watching: BTreeSet<String>,
    requests: BTreeMap<String, PendingRequest>,
    /// Requests the Provider opened to this client and it has not answered.
    provider_requests: BTreeSet<String>,
    /// Some welcome came before: a later one that says `restarted` means the
    /// endpoint lost what it held for this instance.
    welcomed_before: bool,
    /// Welcomed on the current connection: frames may be written directly.
    live: bool,
    /// Values received since the welcome, until the endpoint says synced.
    staging: Option<Staged>,
    /// Why the connection is closing for good, which is also what is in
    /// flight fails with; set once, by the first close.
    closing: Option<UiFailure>,
}

/// Both namespaces of values as a sync delivers them, before it ends.
#[derive(Default)]
struct Staged {
    shared: BTreeMap<String, ClientValue>,
    watched: BTreeMap<String, ClientValue>,
}

fn dial_failure(error: &DialError) -> UiFailure {
    codes::TCP_CONNECT_FAILED.error(format!("Connection failed: {error}"))
}

enum OpenFailure {
    Retry(UiFailure),
    Close(UiFailure),
}

impl From<UiFailure> for OpenFailure {
    fn from(error: UiFailure) -> Self {
        Self::Retry(error)
    }
}

type ClientSocket = Socket<crate::socket::ClientStream>;

/// Completes at `deadline`, never without one.
async fn until_deadline(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

impl Actor {
    fn limits(&self) -> SessionLimits {
        lock(&self.state).limits.clone()
    }

    async fn run(mut self) {
        let mut backoff = BACKOFF_FIRST;
        let mut first = true;
        'connections: loop {
            if !first {
                let _ = self.connection.send(ConnectionState::Reconnecting);
            }
            first = false;
            let open = Self::open(
                self.url.clone(),
                self.path,
                self.limits().max_message_bytes,
                self.compress,
                Arc::clone(&self.dialer),
            );
            tokio::pin!(open);
            let result = loop {
                tokio::select! {
                    biased;
                    command = self.commands.recv() => {
                        let Some(command) = command else { break 'connections };
                        match self.command(command, &mut Vec::new()) {
                            Flow::Close => break 'connections,
                            Flow::Reconnect => continue 'connections,
                            Flow::Continue => {}
                        }
                    }
                    result = &mut open => break result,
                }
            };
            let mut welcomed = false;
            let flow = match result {
                Ok(socket) => {
                    let flow = self.session(socket, &mut welcomed).await;
                    if matches!(flow, Flow::Continue) && self.staging.is_some() {
                        lock(&self.state).connection_failure = Some(codes::SESSION_SYNC_FAILED.error("The WebSocket opened but the AFUI session did not finish synchronizing",
                        ));
                    }
                    flow
                }
                Err(OpenFailure::Close(error)) => {
                    lock(&self.state).connection_failure = Some(error.clone());
                    self.close_with(error);
                    Flow::Close
                }
                Err(OpenFailure::Retry(error)) => {
                    lock(&self.state).connection_failure = Some(error);
                    Flow::Continue
                }
            };
            if matches!(flow, Flow::Close) {
                break;
            }
            self.side.change_route(None);
            self.live = false;
            self.staging = None;
            if welcomed {
                backoff = BACKOFF_FIRST;
            }
            if !self.idle(backoff).await {
                break;
            }
            backoff = (backoff * 2).min(BACKOFF_MAX);
        }
        self.finish();
    }

    /// End on a runtime of another session protocol. The reason is both the
    /// connection's close and its last connection failure.
    fn refuse_protocol(&mut self) {
        let failure = unrecognized_protocol();
        lock(&self.state).connection_failure = Some(failure.clone());
        self.close_with(failure);
    }

    fn close_with(&mut self, failure: UiFailure) {
        if self.closing.is_none() {
            self.closing = Some(failure);
        }
    }

    /// Report the close and fail what is in flight. Nothing said why when
    /// every handle was dropped: that is a close of this client's own.
    fn finish(&mut self) {
        self.side.stop();
        let failure = self.closing.take().unwrap_or_else(closed_locally);
        let _ = self
            .connection
            .send(ConnectionState::Closed(failure.clone()));
        for (_, pending) in std::mem::take(&mut self.requests) {
            let _ = pending.done.send(Err(failure.clone()));
        }
    }

    /// Wait out a backoff while still taking commands. `false` when the
    /// client was closed.
    async fn idle(&mut self, wait: Duration) -> bool {
        let sleep = tokio::time::sleep(wait);
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                () = &mut sleep => return true,
                command = self.commands.recv() => {
                    let Some(command) = command else { return false };
                    let mut out = Vec::new();
                    match self.command(command, &mut out) {
                        Flow::Close => return false,
                        // Asked to reconnect, or told of a new route: stop waiting out the backoff.
                        Flow::Reconnect => return true,
                        Flow::Continue => {}
                    }
                }
            }
        }
    }

    async fn open(
        url: Url,
        path: &'static str,
        max_message_bytes: usize,
        compress: bool,
        dialer: Arc<dyn Dialer>,
    ) -> Result<ClientSocket, OpenFailure> {
        let invalid = || codes::RUNTIME_URL_INVALID.error("Invalid session URL");
        let mut endpoint = url.join(path).map_err(|_| invalid())?;
        endpoint
            .set_scheme(if url.scheme() == "https" { "wss" } else { "ws" })
            .map_err(|_| invalid())?;
        let destination = url.origin();
        let origin = destination.ascii_serialization();
        let deadline = tokio::time::Instant::now() + CONNECT_TIMEOUT;
        let stream = tokio::time::timeout_at(deadline, dialer.dial(&destination))
            .await
            .map_err(|_| codes::TCP_CONNECT_TIMEOUT.error("TCP connection timed out"))?
            .map_err(|error| {
                let failure = dial_failure(&error);
                match error {
                    DialError::Transient(_) => OpenFailure::Retry(failure),
                    DialError::Rejected(_) => OpenFailure::Close(failure),
                }
            })?;
        tokio::time::timeout_at(
            deadline,
            crate::socket::connect(endpoint, stream, &origin, max_message_bytes, compress),
        )
        .await
        .map_err(|_| codes::WEBSOCKET_UPGRADE_TIMEOUT.error("WebSocket upgrade timed out"))?
        .map_err(|message| codes::WEBSOCKET_UPGRADE_FAILED.error(&message).into())
    }

    fn hello(&self) -> Frame {
        let participant = Some(wire::hello::Participant {
            last_received: self.down.last_received(),
            watch: self.watching.iter().cloned().collect(),
            window_key: String::new(),
            content: self.hello.content.clone(),
            caller: wire::hello::Caller::from(self.hello.caller) as i32,
        });
        let role = match &self.role {
            UiParticipantRole::Viewer {
                panel,
                locale,
                implements,
            } => wire::hello::Role::Viewer(wire::hello::Viewer {
                participant,
                panel: panel.clone().unwrap_or_default(),
                locale: locale.clone().unwrap_or_default(),
                implements: implements.as_ref().map(wire::Contract::from),
            }),
            UiParticipantRole::Host(offer) => wire::hello::Role::Host(wire::hello::Host {
                participant,
                offer: Some(wire::HostOffer::from(offer)),
            }),
        };
        unordered(frame::Kind::Hello(wire::Hello {
            protocol: Some(wire::Contract::from(&crate::session_protocol::protocol())),
            participant_id: self.participant_id.clone(),
            instance_id: self.instance_id.clone(),
            role: Some(role),
        }))
    }

    async fn session(&mut self, mut socket: ClientSocket, welcomed: &mut bool) -> Flow {
        let max = self.limits().max_message_bytes;
        if write_frames(&mut socket, &[self.hello()], max)
            .await
            .is_err()
        {
            lock(&self.state).connection_failure = Some(
                codes::SESSION_HELLO_FAILED
                    .error("Could not send the AFUI greeting over the WebSocket"),
            );
            return Flow::Continue;
        }
        self.live = false;
        self.staging = Some(Staged::default());
        let limits = self.limits();
        let mut interval = Duration::from_millis(u64::from(limits.keepalive_interval_ms));
        let mut timeout = Duration::from_millis(u64::from(limits.keepalive_timeout_ms));
        let mut tick = tokio::time::interval(Duration::from_millis(50));
        let mut last_sent = Instant::now();
        let mut last_received = Instant::now();
        let mut greeted = false;
        loop {
            let mut out: Vec<Frame> = Vec::new();
            let mut flow = Flow::Continue;
            tokio::select! {
                incoming = socket.recv() => match incoming {
                    Some(Ok(Incoming::Binary(bytes))) => {
                        last_received = Instant::now();
                        let Ok(frames) = wire::decode_batch_with_limit(&bytes, max) else {
                            if !greeted {
                                self.refuse_protocol();
                                return Flow::Close;
                            }
                            lock(&self.state).connection_failure = Some(codes::PROTOCOL_INVALID.error("the runtime sent a message that is not a batch of session frames",
                            ));
                            return Flow::Continue;
                        };
                        for received in frames {
                            // The runtime's first frame is its welcome, or the
                            // closing frame of a refusal. Anything else is a
                            // runtime of another session protocol.
                            if !greeted {
                                if !matches!(
                                    received.kind,
                                    Some(frame::Kind::Welcome(_) | frame::Kind::Closed(_))
                                ) {
                                    self.refuse_protocol();
                                    return Flow::Close;
                                }
                                greeted = true;
                            }
                            if let Some(frame::Kind::Welcome(welcome)) = &received.kind
                                && let Some(limits) = &welcome.limits
                            {
                                let limits = SessionLimits::from_wire(limits);
                                if limits.max_message_bytes > max {
                                    // The transport fixes its read limit at upgrade. Reconnect
                                    // before acknowledging any replay at the old limit.
                                    lock(&self.state).limits = limits;
                                    *welcomed = true;
                                    let _ = tokio::time::timeout(CONNECT_TIMEOUT, socket.close()).await;
                                    return Flow::Reconnect;
                                }
                            }
                            let was_live = self.live;
                            match self.frame(received, &mut out) {
                                Flow::Continue => {}
                                other => flow = other,
                            }
                            if !was_live && self.live {
                                *welcomed = true;
                                let limits = self.limits();
                                interval = Duration::from_millis(u64::from(limits.keepalive_interval_ms));
                                timeout = Duration::from_millis(u64::from(limits.keepalive_timeout_ms));
                            }
                        }
                    }
                    Some(Ok(Incoming::Control)) => last_received = Instant::now(),
                    Some(Ok(Incoming::Text | Incoming::Close) | Err(_)) | None => {
                        return Flow::Continue;
                    }
                },
                command = self.commands.recv() => {
                    let Some(command) = command else { return Flow::Close };
                    flow = self.command(command, &mut out);
                }
                () = until_deadline(self.value_flush) => {
                    self.value_flush = None;
                    self.flush_values(&mut out);
                }
                _ = tick.tick() => {
                    let now = Instant::now();
                    if now.duration_since(last_received) > timeout {
                        return Flow::Continue;
                    }
                    if self.live && now.duration_since(last_sent) >= interval {
                        out.push(unordered(frame::Kind::Ping(wire::Ping {})));
                    }
                }
            }
            if !out.is_empty() {
                if write_frames(&mut socket, &out, max).await.is_err() {
                    return Flow::Continue;
                }
                last_sent = Instant::now();
            }
            match flow {
                Flow::Continue => {}
                Flow::Reconnect => {
                    let _ = tokio::time::timeout(CONNECT_TIMEOUT, socket.close()).await;
                    return Flow::Reconnect;
                }
                Flow::Close => {
                    let _ = tokio::time::timeout(CONNECT_TIMEOUT, socket.close()).await;
                    return Flow::Close;
                }
            }
        }
    }

    /// One frame from the endpoint. Frames to send back are appended to `out`.
    fn frame(&mut self, received: Frame, out: &mut Vec<Frame>) -> Flow {
        let sequence = received.sequence;
        let Some(body) = received.kind else {
            return Flow::Continue;
        };
        match body {
            frame::Kind::Welcome(welcome) => return self.welcomed(welcome, out),
            frame::Kind::Synced(_) => {
                if let Some(staged) = self.staging.take() {
                    let _ = self.values.send(Arc::new(staged.shared));
                    let _ = self.watched_values.send(Arc::new(staged.watched));
                }
                lock(&self.state).connection_failure = None;
                let _ = self.connection.send(ConnectionState::Live);
            }
            frame::Kind::Value(value) => self.value(value),
            frame::Kind::Ping(_) => out.push(unordered(frame::Kind::Pong(wire::Pong {}))),
            frame::Kind::Focus(focus) => {
                if let Some(values) = wire::focus_from_wire(focus.values) {
                    self.focus.send_replace(values);
                }
            }
            frame::Kind::Hosts(hosts) => {
                self.hosts.send_replace(
                    hosts
                        .offers
                        .into_iter()
                        .map(crate::UiHostOffer::from)
                        .collect(),
                );
            }
            frame::Kind::BytesWanted(_) => {
                let side = Arc::clone(&self.side);
                tokio::spawn(async move {
                    let _ = side.peer().await;
                });
            }
            frame::Kind::Ack(ack) => self.up.ack(ack.sequence),
            frame::Kind::Rejected(rejected) => self.rejected(rejected),
            frame::Kind::Closed(closed) => {
                let error = UiFailure::from(closed.error.unwrap_or_default());
                if error.code() == codes::KEEPALIVE_TIMEOUT.code {
                    return Flow::Reconnect;
                }
                self.close_with(error);
                return Flow::Close;
            }
            ordered if sequence != 0 => {
                let incoming = Frame {
                    sequence,
                    kind: Some(ordered),
                };
                match self.down.receive(incoming) {
                    Received::Nothing => {}
                    Received::Whole(frame) => {
                        if let Some(body) = frame.kind {
                            self.ordered(body);
                        }
                    }
                    Received::TooLarge { .. } | Received::Invalid { .. } => {}
                }
                out.push(unordered(frame::Kind::Ack(wire::Ack {
                    sequence: self.down.last_received(),
                })));
            }
            _ => {}
        }
        Flow::Continue
    }

    fn welcomed(&mut self, welcome: wire::Welcome, out: &mut Vec<Frame>) -> Flow {
        let Ok(metadata) = welcome
            .metadata
            .map(crate::UiSessionMetadata::try_from)
            .transpose()
        else {
            self.close_with(
                codes::PROTOCOL_INVALID.error(
                    "the welcome describes the session in a shape this client does not read",
                ),
            );
            return Flow::Close;
        };
        if let Some(limits) = welcome.limits {
            let limits = SessionLimits::from_wire(&limits);
            self.up.set_limits(&limits);
            self.down.set_limits(&limits);
            lock(&self.state).limits = limits;
        }
        self.metadata.send_replace(metadata);
        if welcome.restarted && self.welcomed_before {
            self.started_over();
        }
        self.welcomed_before = true;
        // What the endpoint did not receive goes again, after everything it
        // needs to know this instance still holds: every value, which makes
        // whatever was waiting to be flushed go now.
        {
            let mut state = lock(&self.state);
            for (key, (version, payload)) in &state.values.held {
                out.push(value_frame(key, *version, payload.as_ref()));
            }
            state.values.dirty.clear();
        }
        // A watch set during the handshake missed the hello.
        out.push(unordered(frame::Kind::Watch(wire::Watch {
            keys: self.watching.iter().cloned().collect(),
        })));
        out.push(visibility_frame(self.visibility));
        out.push(unordered(frame::Kind::Synced(wire::Synced {})));
        let replay = self.up.replay_after(welcome.last_received);
        out.extend(replay);
        self.live = true;
        Flow::Continue
    }

    /// The endpoint lost what it held for this instance: it numbers its
    /// frames from the start, and no request open at either end will be
    /// answered. Each ends here with `ui_request_interrupted` and none is sent
    /// again, so nothing is asked or done twice.
    fn started_over(&mut self) {
        self.down.reset();
        self.up.discard(|kind| {
            matches!(
                kind,
                PushKind::RequestOpen | PushKind::Progress | PushKind::RequestSettle
            )
        });
        for (_, pending) in std::mem::take(&mut self.requests) {
            let _ = pending.done.send(Err(interrupted()));
        }
        for request_id in std::mem::take(&mut self.provider_requests) {
            let _ = self
                .events
                .send(ClientEvent::RequestCancelled { request_id });
        }
        self.host_requests.send_replace(Vec::new());
    }

    fn value(&mut self, value: wire::Value) {
        let apply = |map: &mut BTreeMap<String, ClientValue>| {
            if value.cleared {
                map.remove(&value.key);
            } else if let Some(payload) = value.payload.clone() {
                map.insert(
                    value.key.clone(),
                    ClientValue {
                        version: value.version,
                        payload,
                    },
                );
            }
        };
        if let Some(staged) = &mut self.staging {
            apply(if value.watched {
                &mut staged.watched
            } else {
                &mut staged.shared
            });
        } else {
            let target = if value.watched {
                &self.watched_values
            } else {
                &self.values
            };
            let mut next = (**target.borrow()).clone();
            apply(&mut next);
            let _ = target.send(Arc::new(next));
        }
    }

    fn rejected(&mut self, rejected: wire::Rejected) {
        let error = UiFailure::from(rejected.error.unwrap_or_default());
        let _ = self.events.send(ClientEvent::Rejected {
            error,
            sequence: rejected.sequence,
        });
    }

    fn ordered(&mut self, body: frame::Kind) {
        match body {
            frame::Kind::Message(message) => {
                let _ = self
                    .events
                    .send(ClientEvent::Message(message.payload.unwrap_or_default()));
            }
            frame::Kind::Restart(_) => {
                let _ = self.events.send(ClientEvent::Restart);
            }
            frame::Kind::Request(request) => match request.method {
                Some(wire::request::Method::Provider(provider)) => {
                    self.provider_requests.insert(request.request_id.clone());
                    let _ = self.events.send(ClientEvent::Request {
                        request_id: request.request_id,
                        payload: provider.payload.unwrap_or_default(),
                    });
                }
                Some(wire::request::Method::Host(wire::HostMethod {
                    method: Some(method),
                })) => {
                    self.host_requests.send_modify(|held| {
                        held.retain(|known| known.request_id != request.request_id);
                        held.push(HostRequest {
                            request_id: request.request_id,
                            method,
                        });
                    });
                }
                _ => {}
            },
            frame::Kind::RequestCancel(cancel) => {
                if self.provider_requests.remove(&cancel.request_id) {
                    let _ = self.events.send(ClientEvent::RequestCancelled {
                        request_id: cancel.request_id,
                    });
                } else {
                    self.host_requests.send_if_modified(|held| {
                        let before = held.len();
                        held.retain(|known| known.request_id != cancel.request_id);
                        held.len() != before
                    });
                }
            }
            frame::Kind::RequestProgress(progress) => {
                if let Some(pending) = self.requests.get(&progress.request_id) {
                    let _ = pending.progress.send(progress.payload.unwrap_or_default());
                }
            }
            frame::Kind::RequestResult(result) => {
                if let Some(pending) = self.requests.remove(&result.request_id) {
                    let answer = match result.outcome {
                        Some(wire::request_result::Outcome::Provider(answer)) => {
                            Ok(Answer::Provider(answer.payload.unwrap_or_default()))
                        }
                        Some(wire::request_result::Outcome::Host(answer)) => {
                            Ok(Answer::Host(answer))
                        }
                        Some(wire::request_result::Outcome::Error(error)) => Err(error.into()),
                        None => Err(mismatched()),
                    };
                    let _ = pending.done.send(answer);
                }
            }
            _ => {}
        }
    }

    /// The participant values written since the last flush, the latest of each key.
    ///
    /// The page kernel also holds a flush back while the browser's send buffer
    /// is full; here there is no such buffer to watch, because this task
    /// writes every batch itself and finishes the write before it takes the
    /// next command, so nothing piles up unseen behind it.
    fn flush_values(&mut self, out: &mut Vec<Frame>) {
        // Not welcomed: the welcome sends every value again.
        if !self.live {
            return;
        }
        let mut state = lock(&self.state);
        let values = &mut state.values;
        for key in std::mem::take(&mut values.dirty) {
            if let Some((version, payload)) = values.held.get(&key) {
                out.push(value_frame(&key, *version, payload.as_ref()));
            }
        }
    }

    /// Queue an ordered frame; it is written now only when the connection is
    /// live, and otherwise goes with the replay after the next welcome.
    fn push(
        &mut self,
        kind: PushKind,
        body: frame::Kind,
        out: &mut Vec<Frame>,
    ) -> ClientResult<()> {
        match self.up.push(kind, body) {
            Ok(PushOutcome::Queued(frames)) => {
                if self.live {
                    out.extend(frames);
                }
                Ok(())
            }
            Ok(PushOutcome::Restarted(frame)) => {
                if self.live {
                    out.push(*frame);
                }
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    fn command(&mut self, command: Command, out: &mut Vec<Frame>) -> Flow {
        match command {
            Command::ValuesChanged => {
                if self.value_flush.is_none() {
                    let interval = u64::from(self.limits().coalesce_interval_ms);
                    self.value_flush =
                        Some(tokio::time::Instant::now() + Duration::from_millis(interval));
                }
            }
            Command::Message { payload, reply } => {
                let result = self.push(
                    PushKind::Message,
                    frame::Kind::Message(wire::Message {
                        payload: Some(payload),
                    }),
                    out,
                );
                let _ = reply.send(result);
            }
            Command::Request {
                request_id,
                method,
                progress,
                done,
                reply,
            } => {
                let to_host = matches!(method, wire::request::Method::Host(_));
                let limits = self.limits();
                let limit = if to_host {
                    limits.max_host_requests
                } else {
                    limits.max_provider_requests
                };
                let open = self
                    .requests
                    .values()
                    .filter(|pending| pending.to_host == to_host)
                    .count();
                if open >= limit {
                    let _ =
                        reply.send(Err(codes::REQUESTS_FULL.error("too many requests are open")));
                    return Flow::Continue;
                }
                let result = self.push(
                    PushKind::RequestOpen,
                    frame::Kind::Request(wire::Request {
                        request_id: request_id.clone(),
                        method: Some(method),
                    }),
                    out,
                );
                if result.is_ok() {
                    self.requests.insert(
                        request_id,
                        PendingRequest {
                            to_host,
                            progress,
                            done,
                        },
                    );
                }
                let _ = reply.send(result);
            }
            Command::Cancel(request_id) => {
                if let Some(pending) = self.requests.remove(&request_id) {
                    let _ = pending.done.send(Err(
                        codes::REQUEST_CANCELLED.error("the request was cancelled")
                    ));
                    let _ = self.push(
                        PushKind::RequestSettle,
                        frame::Kind::RequestCancel(wire::RequestCancel { request_id }),
                        out,
                    );
                }
            }
            Command::Watch { keys, reply } => {
                self.watching = keys;
                // A watched value is only for a key this client watches.
                if let Some(staged) = &mut self.staging {
                    staged.watched.retain(|key, _| self.watching.contains(key));
                }
                if self
                    .watched_values
                    .borrow()
                    .keys()
                    .any(|key| !self.watching.contains(key))
                {
                    let mut next = (**self.watched_values.borrow()).clone();
                    next.retain(|key, _| self.watching.contains(key));
                    let _ = self.watched_values.send(Arc::new(next));
                }
                if self.live {
                    out.push(unordered(frame::Kind::Watch(wire::Watch {
                        keys: self.watching.iter().cloned().collect(),
                    })));
                }
                let _ = reply.send(Ok(()));
            }
            Command::Progress(progress) => {
                if self.provider_requests.contains(&progress.request_id) {
                    let _ = self.push(
                        PushKind::Progress,
                        frame::Kind::RequestProgress(progress),
                        out,
                    );
                }
            }
            Command::Finish(answer) => {
                if self.provider_requests.remove(&answer.request_id) {
                    let _ = self.push(
                        PushKind::RequestSettle,
                        frame::Kind::RequestResult(answer),
                        out,
                    );
                }
            }
            Command::AnswerHost(answer) => {
                let held = self.host_requests.send_if_modified(|held| {
                    let before = held.len();
                    held.retain(|known| known.request_id != answer.request_id);
                    held.len() != before
                });
                if held {
                    let _ = self.push(
                        PushKind::RequestSettle,
                        frame::Kind::RequestResult(answer),
                        out,
                    );
                }
            }
            Command::Visibility(visibility) => {
                self.visibility = visibility;
                if self.live {
                    out.push(visibility_frame(visibility));
                }
            }
            Command::PushFocus(values) => {
                if self.live {
                    out.push(unordered(frame::Kind::Focus(wire::Focus {
                        values: wire::focus_to_wire(&values),
                    })));
                }
            }
            Command::Reconnect => return Flow::Reconnect,
            Command::Retarget(url, dialer) => return self.retarget(url, dialer),
            Command::DialRejected(attempt, failure) => {
                if matches!(attempt.has_changed(), Ok(false)) {
                    lock(&self.state).connection_failure = Some(failure.clone());
                    self.close_with(failure);
                    return Flow::Close;
                }
            }
            Command::Close => {
                self.close_with(closed_locally());
                return Flow::Close;
            }
        }
        Flow::Continue
    }
    fn retarget(&mut self, url: Url, dialer: Option<Arc<dyn Dialer>>) -> Flow {
        lock(&self.state).connection_failure = None;
        self.url = url;
        if let Some(dialer) = dialer {
            self.dialer = dialer;
        }
        self.side.change_route(Some(SideRoute {
            url: self.url.clone(),
            dialer: Arc::clone(&self.dialer),
        }));
        Flow::Reconnect
    }
}

/// A JSON payload from a serializable value.
pub fn json_value<T: serde::Serialize>(value: &T) -> ClientResult<Payload> {
    serde_json::to_vec(value)
        .map(json_payload)
        .map_err(|_| codes::PAYLOAD_INVALID.error("the value is not JSON"))
}
