//! A script owns payloads and a page directory; AFUI owns its session lifetime
//! and transport. The child receives no inherited environment or credential.
use crate as agent_first_ui;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use agent_first_data::{
    CliEmitter, CliStop, Combination, CommandSpec, ProcessEmitter, ResolvedInvocation,
    SourceChannel, SourcedArg,
};
use agent_first_ui::view::{
    ViewAction, ViewActionProgress, ViewActionReply, ViewEvent, ViewOptions, ViewRenderer,
};
use agent_first_ui::wire;
use agent_first_ui::{
    UiAudience, UiBytesGrowth, UiBytesOffer, UiBytesPolicy, UiBytesRef, UiBytesSource, UiExpiry,
    UiFailure, UiFailureClass, UiFocusValues, UiHost, UiIncoming, UiPagePolicy, UiPageScript,
    UiParticipantRequest, UiPayload, UiRenderer, UiRequest, UiRuntimeOptions, UiSession,
    UiSessionRuntime, UiSurfaceDeclaration,
};
use axum::Router;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::response::IntoResponse;
use base64::Engine as _;
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::ChildStdin;
use tokio::sync::mpsc;
use tokio_util::codec::{FramedRead, LinesCodec};

pub(super) const MAX_LINE_BYTES: usize = 1024 * 1024;
pub(super) const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) type ScriptResult<T> = Result<T, String>;

/// The launch configuration may carry credentials, so it has no argv channel.
fn request_argument() -> SourcedArg {
    SourcedArg::new(
        "--request",
        [SourceChannel::Env, SourceChannel::File, SourceChannel::Fd],
    )
    .about("JSON launch configuration")
}

pub(super) fn command() -> CommandSpec {
    let request = request_argument();
    CommandSpec::new(["session", "serve-script"])
        .about("Publish a script-owned surface: page directory and type declaration, with AFDATA JSONL on child stdin/stdout. The launch configuration must name the script protocol contract the script is written for, as event_protocol {\"version\":\"1.0\"}, and credentials belong only in environment_secret.")
        .sourced(&request)
        .combination(Combination::new("session-serve-script").action("session_serve_script")
            .group(request.group().required()).output(super::stream_output()))
}

/// What draws the surface: the script's own page, or View messages the script
/// sends, which a host may render natively.
#[derive(Deserialize, Default, Clone, Copy, PartialEq, Eq, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum Renderer {
    #[default]
    Page,
    View,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Launch {
    #[serde(rename = "event_protocol")]
    _event_protocol: Value,
    pub(super) provider_slug: String,
    pub(super) ui_kind_slug: String,
    #[serde(default)]
    pub(super) renderer: Renderer,
    /// Required for a page; absent for View.
    #[serde(default)]
    pub(super) page_directory_path: Option<PathBuf>,
    pub(super) declaration: UiSurfaceDeclaration,
    pub(super) context: String,
    pub(super) program_path: PathBuf,
    #[serde(default)]
    pub(super) arguments: Vec<String>,
    #[serde(default)]
    pub(super) environment_secret: BTreeMap<String, String>,
    #[serde(default)]
    pub(super) waits_for_decision: bool,
    /// Hold ordered messages for a participant that starts from nothing until the
    /// script hands it its full state with `start_participant`. A page's choice
    /// only: a View renderer gates every viewer itself.
    #[serde(default)]
    pub(super) gated: Option<bool>,
    /// What the script may offer as bytes. A page offers nothing without one;
    /// a View renderer's own image policy applies when it is absent.
    #[serde(default)]
    pub(super) bytes_policy: Option<BytesPolicy>,
}

fn validate_launch(launch: &Launch) -> Result<(), agent_first_data::SchemaViolation> {
    use agent_first_data::SchemaViolation;

    let error = |pointer, message| SchemaViolation::new("script_launch_invalid", pointer, message);
    crate::validate_slug("provider_slug", &launch.provider_slug)
        .map_err(|_| error("/provider_slug", "Expected a portable path slug"))?;
    crate::validate_slug("ui_kind_slug", &launch.ui_kind_slug)
        .map_err(|_| error("/ui_kind_slug", "Expected a portable path slug"))?;
    crate::context::validate(launch.context.clone())
        .map_err(|_| error("/context", "Invalid session context"))?;
    launch
        .declaration
        .validate()
        .map_err(|_| error("/declaration", "Invalid surface declaration"))?;
    if !launch.program_path.is_absolute() {
        return Err(error(
            "/program_path",
            "program_path must be absolute; no inherited PATH is searched",
        ));
    }
    if launch
        .environment_secret
        .iter()
        .any(|(name, value)| name.is_empty() || name.contains(['=', '\0']) || value.contains('\0'))
    {
        return Err(error(
            "/environment_secret",
            "invalid explicit child environment",
        ));
    }
    Ok(())
}

pub(crate) fn check_launch_schema(raw: &Value) -> agent_first_data::schema::Findings {
    use agent_first_data::SchemaViolation;

    (|| {
        let protocol = agent_first_ui::UiContract::from_declared(&raw["event_protocol"]);
        if !protocol.is_some_and(|requires| requires.unmet_by(&script_protocol()).is_ok()) {
            return Err(SchemaViolation::new(
                CODE_PROTOCOL_UNSUPPORTED,
                "/event_protocol",
                "Unsupported script protocol",
            ));
        }
        let launch = Launch::deserialize(raw).map_err(|_| {
            SchemaViolation::new(
                "script_launch_invalid",
                "",
                "Invalid script launch configuration",
            )
        })?;
        validate_launch(&launch)
    })()
    .err()
    .into_iter()
    .collect()
}

/// The launch configuration's `bytes_policy`: [`UiBytesPolicy`] as JSON.
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct BytesPolicy {
    max_bytes: u64,
    media_types: Vec<String>,
}

impl BytesPolicy {
    fn policy(self) -> UiBytesPolicy {
        UiBytesPolicy::new(self.max_bytes, self.media_types)
    }
}

pub(super) fn run(
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    let request = invocation.source("request")?;
    let result = (|| {
        let source = request
            .read_secret()
            .map_err(|_| "could not read the script launch configuration".to_owned())?;
        let raw: Value = serde_json::from_str(source.expose_secret())
            .map_err(|_| "invalid script launch configuration JSON".to_owned())?;
        // The version comes first: a script written for another protocol
        // would otherwise be refused one event at a time, long after it
        // started, for things that are not mistakes.
        let requires = agent_first_ui::UiContract::from_declared(&raw["event_protocol"]);
        let offered = script_protocol();
        match requires {
            None => return Err(StartFailure::Protocol(None)),
            Some(requires) => {
                if let Err(mismatch) = requires.unmet_by(&offered) {
                    return Err(StartFailure::Protocol(Some((requires, mismatch))));
                }
            }
        }
        let launch: Launch = crate::schema::decode_local_value(&raw, crate::schema::LAUNCH_ID)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|_| "could not start the script provider runtime".to_owned())?;
        runtime
            .block_on(serve(launch, emitter))
            .map_err(StartFailure::Failed)
    })();
    match result {
        Ok(result) => Ok(emitter.finish_result(result)),
        Err(StartFailure::Failed(message)) => {
            Err(super::domain_stop("script_provider_failed", &message))
        }
        Err(StartFailure::Protocol(judged)) => {
            let offered = script_protocol();
            let (message, requires, missing) = match judged {
                None => (
                    format!(
                        "the launch configuration declares no event_protocol contract; afui \
                         implements script protocol {}",
                        offered.version
                    ),
                    Value::Null,
                    json!([]),
                ),
                Some((requires, mismatch)) => (
                    format!(
                        "the script is written for script protocol {}; afui implements {}",
                        requires.version, offered.version
                    ),
                    requires.to_json(),
                    mismatch.missing_json(),
                ),
            };
            Err(
                match agent_first_data::json_error(CODE_PROTOCOL_UNSUPPORTED, &message)
                    .field("requires", requires)
                    .field("offered", offered.to_json())
                    .field("missing", missing)
                    .build()
                {
                    Ok(event) => CliStop::new(event, 1),
                    Err(_) => super::domain_stop(CODE_PROTOCOL_UNSUPPORTED, &message),
                },
            )
        }
    }
}

/// Why a script did not start or did not finish.
enum StartFailure {
    Failed(String),
    /// The launch configuration names no script protocol contract, or one
    /// afui does not satisfy: what it requires and what is lacking.
    Protocol(
        Option<(
            agent_first_ui::UiContract,
            agent_first_ui::UiContractMismatch,
        )>,
    ),
}

impl From<String> for StartFailure {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl From<&str> for StartFailure {
    fn from(message: &str) -> Self {
        Self::Failed(message.to_owned())
    }
}

/// The script protocol this afui implements: the events, their fields and
/// their order, as `skills/agent-first-ui/references/surfaces.md` describes
/// them. A script says in its launch configuration which contract it was
/// written for, so a mismatch is refused once, at the start, with both
/// contracts and what is lacking.
const SCRIPT_PROTOCOL: agent_first_ui::UiVersion = agent_first_ui::UiVersion::new(1, 0);

fn script_protocol() -> agent_first_ui::UiContract {
    agent_first_ui::UiContract::new(SCRIPT_PROTOCOL)
}

/// The launch configuration's `event_protocol` is not satisfied by afui.
const CODE_PROTOCOL_UNSUPPORTED: &str = "script_protocol_unsupported";

struct WatchTask(tokio::task::JoinHandle<()>);
impl Drop for WatchTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// An object with exactly one key, the name of what it chooses, and that
/// choice's body: how the script protocol writes every closed choice (an
/// audience, a host method, a bytes source).
fn one_of<'a>(value: &'a Value, what: &str) -> Result<(&'a str, &'a Value), Fault> {
    value
        .as_object()
        .filter(|choice| choice.len() == 1)
        .and_then(|choice| choice.iter().next())
        .map(|(name, body)| (name.as_str(), body))
        .ok_or_else(|| Fault::invalid(&format!("{what} is an object with exactly one key")))
}

/// A string field an event needs, not empty.
fn text<'a>(body: &'a Value, field: &str, event: &str) -> Result<&'a str, Fault> {
    body[field]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Fault::invalid(&format!("a {event} event needs a {field} string")))
}

/// Whom a value or a message is for, as [`UiAudience`] has it: absent for
/// every participant, or one of `{"all":{}}`, `{"watching":{"key":K}}` and
/// `{"participant":{"participant_id":V}}`. Every command that addresses participants names
/// them this one way.
fn audience(body: &Value) -> Result<UiAudience, Fault> {
    let Some(audience) = body.get("audience").filter(|audience| !audience.is_null()) else {
        return Ok(UiAudience::All);
    };
    match one_of(audience, "an audience")? {
        ("all", _) => Ok(UiAudience::All),
        ("watching", chosen) => Ok(UiAudience::Watching(
            text(chosen, "key", "watching audience")?.to_owned(),
        )),
        ("participant", chosen) => Ok(UiAudience::Participant(
            text(chosen, "participant_id", "participant audience")?.to_owned(),
        )),
        (other, _) => Err(Fault::invalid(&format!("there is no audience {other:?}"))),
    }
}

/// The identity a script gave the next of its own requests, reads or offers:
/// each kind's numbers go up, so one is never mistaken for an earlier one.
fn rising_id(body: &Value, field: &str, last: u64) -> Result<u64, Fault> {
    let id = body[field]
        .as_u64()
        .filter(|id| (1..=MAX_REQUEST_ID).contains(id))
        .ok_or_else(|| {
            Fault::invalid(&format!("{field} is a number from 1 to 9007199254740991"))
        })?;
    if id <= last {
        return Err(Fault::Refused {
            code: CODE_ID_NOT_INCREASING.to_owned(),
            message: format!("{field} {id} does not follow {last}"),
        });
    }
    Ok(id)
}

/// The number of something the script opened earlier: one it never opened is
/// refused, and one already ended is `None`, since its end crossed the event.
fn opened_id(body: &Value, field: &str, last: u64) -> Result<u64, Fault> {
    let id = body[field]
        .as_u64()
        .filter(|id| *id >= 1)
        .ok_or_else(|| Fault::invalid(&format!("{field} is a number from 1")))?;
    if id > last {
        return Err(Fault::Refused {
            code: CODE_REQUEST_UNKNOWN.to_owned(),
            message: format!("{field} {id} was never opened"),
        });
    }
    Ok(id)
}

/// What the session runtime said to something an event asked of it. Only a
/// closed session ends the script's session; anything else is the event's.
fn runtime_refusal(error: agent_first_ui::Error) -> Fault {
    match error {
        agent_first_ui::Error::SessionRuntimeClosed => Fault::Fatal(error.to_string()),
        agent_first_ui::Error::SessionRuntimeRefused { code, message } => {
            Fault::Refused { code, message }
        }
        other => Fault::Refused {
            code: other.kind().as_str().to_owned(),
            message: other.to_string(),
        },
    }
}

/// A session runtime failure in the one error shape, for an event that has an
/// answer to carry it.
fn runtime_failure(error: agent_first_ui::Error) -> UiFailure {
    use agent_first_ui::UiErrorKind;
    let kind = error.kind();
    if matches!(error, agent_first_ui::Error::SessionRuntimeBlobsDisabled) {
        return UiFailure::new(kind.as_str(), error.to_string())
            .with_class(UiFailureClass::Unsupported);
    }
    let failure = match error {
        agent_first_ui::Error::SessionRuntimeRefused { code, message } => {
            UiFailure::new(code, message)
        }
        other => UiFailure::new(kind.as_str(), other.to_string()),
    };
    match kind {
        UiErrorKind::RuntimeBusy => failure
            .with_class(UiFailureClass::Unavailable)
            .with_retryable(true),
        UiErrorKind::RuntimeClosed => failure.with_class(UiFailureClass::Unavailable),
        UiErrorKind::RuntimeParticipantUnknown => failure.with_class(UiFailureClass::NotFound),
        UiErrorKind::RuntimeFrameTooLarge | UiErrorKind::RuntimeBlob => {
            failure.with_class(UiFailureClass::TooLarge)
        }
        _ => failure,
    }
}

fn decode_base64(body: &Value, event: &str) -> Result<Vec<u8>, Fault> {
    body["data_base64"]
        .as_str()
        .and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok())
        .ok_or_else(|| Fault::invalid(&format!("a {event} needs data_base64, standard base64")))
}

fn payload_json(payload: &UiPayload) -> Value {
    match payload {
        UiPayload::Json(value) => value.clone(),
        UiPayload::Binary(_) => Value::Null,
    }
}

pub(super) async fn send_to_script(input: &mut ChildStdin, payload: Value) -> ScriptResult<()> {
    write_script_input(input, payload)
        .await
        .map_err(|error| error.to_string())
}

async fn write_script_input(input: &mut ChildStdin, payload: Value) -> std::io::Result<()> {
    // This is authenticated provider IPC, not diagnostic output: domain values
    // must reach the script intact. CLI/log output uses the redacting emitter.
    let event = agent_first_data::json_progress(payload)
        .build()
        .into_value();
    let mut bytes = serde_json::to_vec(&event)
        .map_err(|_| std::io::Error::other("script input could not be encoded"))?;
    if bytes.len() > MAX_LINE_BYTES {
        return Err(std::io::Error::other(
            "script input exceeds the JSONL line limit",
        ));
    }
    bytes.push(b'\n');
    tokio::time::timeout(WRITE_TIMEOUT, async {
        input.write_all(&bytes).await?;
        input.flush().await
    })
    .await
    .map_err(|_| std::io::Error::other("script stopped reading its input"))?
    .map_err(|error| std::io::Error::new(error.kind(), "script input pipe closed"))
}

fn page_router(root: &Path) -> ScriptResult<Router> {
    let policy = UiBytesPolicy::new(
        4 * 1024 * 1024,
        [
            "text/html; charset=utf-8",
            "text/css; charset=utf-8",
            "text/javascript; charset=utf-8",
            "application/json",
            "image/png",
            "image/jpeg",
            "image/svg+xml",
            "font/woff2",
        ],
    );
    if policy.read(root, Path::new("index.html")).is_none() {
        return Err("page directory needs a bounded, regular index.html".into());
    }
    let root = root.to_owned();
    Ok(Router::new().fallback(move |request: Request| {
        let root = root.clone();
        let policy = policy.clone();
        async move {
            if request.method() != Method::GET {
                return StatusCode::METHOD_NOT_ALLOWED.into_response();
            }
            let path = request.uri().path().trim_start_matches('/');
            if path == "runtime.js" {
                return policy.respond(
                    "text/javascript; charset=utf-8",
                    agent_first_ui::page_kernel_source().as_bytes().to_vec(),
                );
            }
            let path = if path.is_empty() { "index.html" } else { path };
            let relative = Path::new(path);
            let media_type = match relative.extension().and_then(|part| part.to_str()) {
                Some("html") => "text/html; charset=utf-8",
                Some("css") => "text/css; charset=utf-8",
                Some("js") => "text/javascript; charset=utf-8",
                Some("json") => "application/json",
                Some("png") => "image/png",
                Some("jpg" | "jpeg") => "image/jpeg",
                Some("svg") => "image/svg+xml",
                Some("woff2") => "font/woff2",
                _ => return StatusCode::NOT_FOUND.into_response(),
            };
            policy.respond_with_file(&root, relative, media_type)
        }
    }))
}

/// What one script event came to: refused on its own, or the end of the session.
///
/// A mistake in a single event is the script's to correct, so it is refused
/// through a `log` event and the session goes on. Only what makes the stream
/// itself untrustworthy (undecodable JSON, a line over the limit, a stderr
/// write, a failed pipe) or the session unusable ends it.
enum Fault {
    /// Refused alone, under one of the script host's codes or the session
    /// runtime's own code for what it would not do.
    Refused {
        code: String,
        message: String,
    },
    Fatal(String),
}

impl Fault {
    fn invalid(message: &str) -> Self {
        Self::Refused {
            code: CODE_EVENT_INVALID.to_owned(),
            message: message.to_owned(),
        }
    }
}

impl From<String> for Fault {
    fn from(message: String) -> Self {
        Self::Fatal(message)
    }
}

impl From<&str> for Fault {
    fn from(message: &str) -> Self {
        Self::Fatal(message.to_owned())
    }
}

/// The script's event named something this renderer has no such event for.
const CODE_EVENT_UNKNOWN: &str = "script_event_unknown";
/// The script's event was missing something it needs, or held something wrong.
const CODE_EVENT_INVALID: &str = "script_event_invalid";
/// A request, read or offer of the script's own whose number did not go up.
const CODE_ID_NOT_INCREASING: &str = "script_id_not_increasing";
/// An answer to a request the script was never given, or an event naming a
/// request, read or offer of its own it never opened.
const CODE_REQUEST_UNKNOWN: &str = "script_request_unknown";

/// How many requests to hosts, requests to participants and byte reads a script may
/// hold open at once, each kind on its own.
const MAX_OPEN_SCRIPT_REQUESTS: usize = 32;

/// The largest request identity either side may use: the largest integer every
/// JSON reader holds exactly, so a script in any language can echo it back.
const MAX_REQUEST_ID: u64 = (1 << 53) - 1;

/// What the renderer decides about a script: which events draw the surface and
/// which events bring back what the people looking at it did. Everything else
/// about serving a script is the same under either.
enum Drawn {
    /// `value`, `message`, `start_participant` and `participant_request` out; `request`,
    /// `message`, `watched` and the participant request's answers in.
    Page,
    /// `view` out, `action`, `edit`, `fault` and `view_rejected` in.
    View(ViewRenderer),
}

/// Something a participant did that the script hears of.
enum Heard {
    Page(UiIncoming),
    View(ViewEvent),
}

impl Drawn {
    async fn hear(&self, runtime: &UiSessionRuntime) -> ScriptResult<Option<Heard>> {
        match self {
            Self::Page => Ok(runtime
                .recv()
                .await
                .map_err(|error| error.to_string())?
                .map(Heard::Page)),
            Self::View(renderer) => Ok(renderer
                .recv()
                .await
                .map_err(|error| error.to_string())?
                .map(Heard::View)),
        }
    }
}

/// What a participant asked that the script has not yet answered.
enum Pending {
    Request(UiRequest),
    Action(ViewAction),
}

impl Pending {
    fn subscribe_cancellation(&self) -> tokio::sync::watch::Receiver<bool> {
        match self {
            Self::Request(request) => request.subscribe_cancellation(),
            Self::Action(action) => action.subscribe_cancellation(),
        }
    }

    fn progress(&self, body: &Value) -> ScriptResult<()> {
        match self {
            Self::Request(request) => request
                .progress(&body["payload"])
                .map_err(|error| error.to_string()),
            Self::Action(action) => {
                let update: ViewActionProgress =
                    serde_json::from_value(body["payload"].clone()).unwrap_or_default();
                action.progress(&update).map_err(|error| error.to_string())
            }
        }
    }

    async fn answer(self, body: &Value) -> ScriptResult<()> {
        match self {
            Self::Request(request) => request
                .finish_before_session_end(&body["payload"])
                .await
                .map_err(|error| error.to_string()),
            Self::Action(action) => {
                let reply: ViewActionReply =
                    serde_json::from_value(body["payload"].clone()).unwrap_or_default();
                action
                    .accept_with(&reply)
                    .map_err(|error| error.to_string())
            }
        }
    }

    async fn refuse(self, failure: UiFailure) -> ScriptResult<()> {
        match self {
            Self::Request(request) => request.fail(failure).map_err(|error| error.to_string()),
            Self::Action(action) => action
                .reject(failure)
                .await
                .map_err(|error| error.to_string()),
        }
    }
}

/// The loop's own numbering, what is waiting on the script, and what the
/// script is waiting on.
struct Exchange {
    pending: BTreeMap<u64, PendingRequest>,
    /// The script's host requests, each running as its own task.
    host_calls: tokio::task::JoinSet<(u64, Result<Value, UiFailure>)>,
    /// The host requests still open, by the script's number. A cancel removes
    /// its entry and aborts the task, which withdraws the request; an answer
    /// whose entry is gone crossed the cancel and is dropped.
    open_host: BTreeMap<u64, tokio::task::AbortHandle>,
    last_host_id: u64,
    next_request: u64,
    /// What the script's requests to participants, its byte reads and its offers
    /// answer, in the order each produced it.
    answers: mpsc::UnboundedSender<Answer>,
    /// The tasks following a request to a participant or a byte read.
    following: tokio::task::JoinSet<()>,
    /// The requests to participants still open, by the script's number. Removing an
    /// entry drops the sender, which withdraws the request.
    open_participant: BTreeMap<u64, tokio::sync::oneshot::Sender<()>>,
    last_participant_id: u64,
    /// The byte reads still open, by the script's number.
    open_reads: BTreeMap<u64, tokio::task::AbortHandle>,
    last_read_id: u64,
    /// The script's offers, by its number. Removing one withdraws it.
    offers: BTreeMap<u64, Offered>,
    last_offer_id: u64,
}

type PendingRequest = (Pending, WatchTask);

/// One answer a task following the script's request, read or offer produced.
enum Answer {
    /// A `participant_progress`, or the `participant_result` that ends the request.
    Participant { id: u64, event: Value, last: bool },
    /// The `bytes_chunk` that ends a read.
    Read { id: u64, event: Value },
    /// A reader released an offer made with `revoke_on_release`.
    Revoked { offer_id: u64 },
}

/// Bytes the script offers, and what keeps them so.
struct Offered {
    _offer: Arc<UiBytesOffer>,
    /// The writing end, for a growing source.
    growth: Option<UiBytesGrowth>,
    /// Waits for the reader's release of an offer revoked on release.
    _revoked: Option<WatchTask>,
}

/// Where the bytes of an offer come from, as the script wrote it.
enum OfferSource {
    Memory(Vec<u8>),
    File(PathBuf),
    Growing { sequential: bool },
}

/// Follow a request to a participant to its end: each progress update, then its
/// result. When the script withdraws it, the participant is told and nothing more
/// is said of it.
async fn follow_participant_request(
    id: u64,
    mut request: UiParticipantRequest,
    mut withdrawn: tokio::sync::oneshot::Receiver<()>,
    answers: mpsc::UnboundedSender<Answer>,
) {
    loop {
        tokio::select! {
            progress = request.recv_progress() => match progress {
                Some(progress) => {
                    let event = json!({"event":"participant_progress", "request_id":id, "payload":payload_json(&progress)});
                    let _gone = answers.send(Answer::Participant { id, event, last: false });
                }
                None => break,
            },
            _withdrawn = &mut withdrawn => {
                request.cancel();
                return;
            }
        }
    }
    let event = match request.result_raw().await {
        Ok(payload) => {
            json!({"event":"participant_result", "request_id":id, "payload":payload_json(&payload)})
        }
        Err(error) => {
            json!({"event":"participant_result", "request_id":id, "error":failure_json(&error)})
        }
    };
    let _gone = answers.send(Answer::Participant {
        id,
        event,
        last: true,
    });
}

/// Apply one `progress` event the script wrote.
async fn apply_event(
    body: &Value,
    drawn: &Drawn,
    runtime: &Arc<UiSessionRuntime>,
    input: &mut ChildStdin,
    exchange: &mut Exchange,
    active: &agent_first_ui::ActiveUiSession<()>,
) -> Result<(), Fault> {
    match (body["event"].as_str(), drawn) {
        (Some("value"), Drawn::Page) => {
            let key = text(body, "key", "value")?;
            let payload = body
                .get("payload")
                .ok_or_else(|| Fault::invalid("value requires a payload"))?;
            runtime
                .publish_value(audience(body)?, key, payload)
                .map_err(runtime_refusal)?;
        }
        (Some("value_clear"), Drawn::Page) => {
            let key = text(body, "key", "value_clear")?;
            runtime
                .clear_value(audience(body)?, key)
                .map_err(runtime_refusal)?;
        }
        (Some("message"), Drawn::Page) => {
            let to = audience(body)?;
            runtime
                .send_message(to, &body["payload"])
                .map_err(runtime_refusal)?;
        }
        (Some("start_participant"), Drawn::Page) => {
            let participant = text(body, "participant_id", "start_participant")?;
            runtime
                .start_participant(participant, &body["payload"])
                .map_err(runtime_refusal)?;
        }
        (Some("participant_request"), Drawn::Page) => {
            let id = rising_id(body, "request_id", exchange.last_participant_id)?;
            let participant = text(body, "participant_id", "participant_request")?;
            let timeout_ms =
                body["timeout_ms"]
                    .as_u64()
                    .filter(|ms| *ms >= 1)
                    .ok_or(Fault::invalid(
                        "a participant request needs a timeout_ms of at least 1",
                    ))?;
            if exchange.open_participant.len() >= MAX_OPEN_SCRIPT_REQUESTS {
                return Err(Fault::Fatal(
                    "too many open script participant requests".into(),
                ));
            }
            exchange.last_participant_id = id;
            let payload = UiPayload::Json(body["payload"].clone());
            match runtime.request_raw(participant, &payload, Duration::from_millis(timeout_ms)) {
                Ok(request) => {
                    let (withdraw, withdrawn) = tokio::sync::oneshot::channel();
                    exchange.open_participant.insert(id, withdraw);
                    exchange.following.spawn(follow_participant_request(
                        id,
                        request,
                        withdrawn,
                        exchange.answers.clone(),
                    ));
                }
                Err(error) => {
                    let failure = runtime_failure(error);
                    send_to_script(
                        input,
                        json!({"event":"participant_result", "request_id":id, "error":failure_json(&failure)}),
                    )
                    .await?;
                }
            }
        }
        (Some("participant_cancel"), Drawn::Page) => {
            let id = opened_id(body, "request_id", exchange.last_participant_id)?;
            // Dropping the sender withdraws the request; one already answered
            // is gone, its answer crossed the cancel.
            exchange.open_participant.remove(&id);
        }
        (Some("bytes_offer"), _) => {
            let id = rising_id(body, "offer_id", exchange.last_offer_id)?;
            let media_type = text(body, "media_type", "bytes_offer")?;
            let source = match one_of(&body["source"], "a bytes source")? {
                ("memory", chosen) => OfferSource::Memory(decode_base64(chosen, "memory source")?),
                ("file", chosen) => {
                    let path = PathBuf::from(text(chosen, "path", "file source")?);
                    if !path.is_absolute() || path.file_name().is_none() {
                        return Err(Fault::invalid("a file source's path is absolute"));
                    }
                    OfferSource::File(path)
                }
                ("growing", chosen) => OfferSource::Growing {
                    sequential: chosen["sequential"].as_bool().unwrap_or(false),
                },
                (other, _) => {
                    return Err(Fault::invalid(&format!(
                        "there is no bytes source {other:?}"
                    )));
                }
            };
            let revoke_on_release = match body.get("revoke_on_release") {
                None | Some(Value::Null) => false,
                Some(revoke) => revoke
                    .as_bool()
                    .ok_or(Fault::invalid("revoke_on_release is a boolean"))?,
            };
            exchange.last_offer_id = id;
            let mut growth = None;
            let offered = match source {
                OfferSource::Memory(data) => {
                    runtime.offer_bytes(UiBytesSource::Memory(data.into()), media_type)
                }
                OfferSource::File(path) => {
                    let (root, name) = (
                        path.parent().unwrap_or(Path::new("/")),
                        path.file_name().map_or(Path::new(""), Path::new),
                    );
                    runtime.offer_file(root, name, media_type)
                }
                OfferSource::Growing { sequential } => {
                    let (source, writer) = UiBytesSource::growing(sequential);
                    growth = Some(writer);
                    runtime.offer_bytes(source, media_type)
                }
            };
            let event = match offered {
                Ok(offer) => {
                    let offer = if revoke_on_release {
                        offer.revoke_on_release()
                    } else {
                        offer
                    };
                    let reference = offer.reference();
                    let offer = Arc::new(offer);
                    let revoked = revoke_on_release.then(|| {
                        let held = Arc::clone(&offer);
                        let answers = exchange.answers.clone();
                        WatchTask(tokio::spawn(async move {
                            held.revoked().await;
                            let _gone = answers.send(Answer::Revoked { offer_id: id });
                        }))
                    });
                    exchange.offers.insert(
                        id,
                        Offered {
                            _offer: offer,
                            growth,
                            _revoked: revoked,
                        },
                    );
                    json!({"event":"bytes_offered", "offer_id":id, "reference":reference})
                }
                Err(error) => {
                    let failure = runtime_failure(error);
                    json!({"event":"bytes_offered", "offer_id":id, "error":failure_json(&failure)})
                }
            };
            send_to_script(input, event).await?;
        }
        (Some(kind @ ("bytes_append" | "bytes_finish")), _) => {
            let id = opened_id(body, "offer_id", exchange.last_offer_id)?;
            let data = if kind == "bytes_append" {
                Some(decode_base64(body, kind)?)
            } else {
                None
            };
            // An offer already withdrawn or released is gone; what the script
            // adds to it now changes nothing.
            if let Some(offered) = exchange.offers.get(&id) {
                let growth = offered
                    .growth
                    .as_ref()
                    .ok_or(Fault::invalid("only a growing source takes more bytes"))?;
                match data {
                    Some(data) => growth.append(&data),
                    None => growth.finish(),
                }
            }
        }
        (Some("bytes_withdraw"), _) => {
            let id = opened_id(body, "offer_id", exchange.last_offer_id)?;
            exchange.offers.remove(&id);
        }
        (Some("bytes_read"), _) => {
            let id = rising_id(body, "read_id", exchange.last_read_id)?;
            let participant = text(body, "participant_id", "bytes_read")?.to_owned();
            let reference = UiBytesRef {
                ref_id: text(body, "ref_id", "bytes_read")?.to_owned(),
                media_type: String::new(),
                size_bytes: None,
                url: None,
            };
            let offset = body["offset"]
                .as_u64()
                .ok_or(Fault::invalid("a bytes_read needs a numeric offset"))?;
            let max_len = body["max_len"]
                .as_u64()
                .filter(|len| *len >= 1)
                .and_then(|len| usize::try_from(len).ok())
                .ok_or(Fault::invalid("a bytes_read needs a max_len of at least 1"))?;
            if exchange.open_reads.len() >= MAX_OPEN_SCRIPT_REQUESTS {
                return Err(Fault::Fatal("too many open script byte reads".into()));
            }
            exchange.last_read_id = id;
            let runtime = Arc::clone(runtime);
            let answers = exchange.answers.clone();
            let read = exchange.following.spawn(async move {
                let event = match runtime
                    .read_bytes(&participant, &reference, offset, max_len)
                    .await
                {
                    Ok(chunk) => json!({"event":"bytes_chunk", "read_id":id,
                        "data_base64":base64::engine::general_purpose::STANDARD.encode(&chunk.data),
                        "end":chunk.end}),
                    Err(error) => json!({"event":"bytes_chunk", "read_id":id,
                        "error":failure_json(&error)}),
                };
                let _gone = answers.send(Answer::Read { id, event });
            });
            exchange.open_reads.insert(id, read);
        }
        (Some("bytes_read_cancel"), _) => {
            let id = opened_id(body, "read_id", exchange.last_read_id)?;
            if let Some(read) = exchange.open_reads.remove(&id) {
                read.abort();
            }
        }
        (Some("bytes_release"), _) => {
            let participant = text(body, "participant_id", "bytes_release")?;
            let reference = UiBytesRef {
                ref_id: text(body, "ref_id", "bytes_release")?.to_owned(),
                media_type: String::new(),
                size_bytes: None,
                url: None,
            };
            runtime.release_bytes(participant, &reference);
        }
        (Some("view"), Drawn::View(renderer)) => {
            let messages = body["messages"]
                .as_array()
                .ok_or(Fault::invalid("a view event needs a messages array"))?;
            let panel = match body.get("panel") {
                None | Some(Value::Null) => renderer.default_panel(),
                Some(panel) => panel
                    .as_str()
                    .ok_or(Fault::invalid("a view event names its panel with a string"))?,
            };
            // An invalid batch, or one for a panel the session does not declare, is the script's
            // mistake to correct; the view keeps what it showed.
            if let Err(error) = renderer.send(panel, messages) {
                send_to_script(
                    input,
                    json!({"event":"view_rejected", "message":error.to_string()}),
                )
                .await?;
            }
        }
        (Some(kind @ ("request_progress" | "request_result" | "request_error")), _) => {
            let id = body["request_id"].as_u64().ok_or(Fault::invalid(
                "a request answer needs a numeric request_id",
            ))?;
            if id == 0 || id > exchange.next_request {
                return Err(Fault::Refused {
                    code: CODE_REQUEST_UNKNOWN.to_owned(),
                    message: format!("request {id} was never given to the script"),
                });
            }
            // A request that was cancelled or already answered is gone; what
            // the script says of it now changes nothing.
            if kind == "request_progress" {
                if let Some((pending, _watch)) = exchange.pending.get(&id) {
                    pending.progress(body)?;
                }
            } else if let Some((pending, _watch)) = exchange.pending.remove(&id) {
                if kind == "request_result" {
                    pending.answer(body).await?;
                } else {
                    pending.refuse(failure(&body["error"])?).await?;
                }
            }
        }
        (Some("session_waiting"), _) => {
            let waiting = body["waits_for_decision"].as_bool().ok_or(Fault::invalid(
                "a session_waiting event needs a boolean waits_for_decision",
            ))?;
            active
                .set_waits_for_decision(waiting)
                .map_err(|_| Fault::Refused {
                    code: "session_waiting_update_failed".to_owned(),
                    message: "Could not publish the session waiting state".to_owned(),
                })?;
        }
        (Some("host_request"), _) => {
            let id = rising_id(body, "request_id", exchange.last_host_id)?;
            let method = host_method(&body["method"])?;
            if exchange.open_host.len() >= MAX_OPEN_SCRIPT_REQUESTS {
                return Err(Fault::Fatal("too many open script host requests".into()));
            }
            exchange.last_host_id = id;
            let runtime = Arc::clone(runtime);
            let call = exchange.host_calls.spawn(async move {
                let name = method.method.as_ref().map_or("", |method| method.name());
                let result = runtime.request_host(method).await;
                (id, result.and_then(|result| host_result_json(name, result)))
            });
            exchange.open_host.insert(id, call);
        }
        (Some("host_cancel"), _) => {
            let id = opened_id(body, "request_id", exchange.last_host_id)?;
            // A request already answered is gone: its answer crossed the cancel.
            if let Some(call) = exchange.open_host.remove(&id) {
                call.abort();
            }
        }
        (other, _) => {
            return Err(Fault::Refused {
                code: CODE_EVENT_UNKNOWN.to_owned(),
                message: format!(
                    "this script's renderer has no event {}",
                    other.unwrap_or("(unnamed)")
                ),
            });
        }
    }
    Ok(())
}

/// Write a refused event's diagnostic where the script's own `log` events go.
fn log_refusal<W: std::io::Write>(
    emitter: &mut CliEmitter<W>,
    code: &str,
    message: &str,
) -> ScriptResult<()> {
    emitter
        .emit(
            agent_first_data::json_log(json!({"level":"warn", "code":code, "message":message}))
                .build(),
        )
        .map_err(|error| error.to_string())
}

async fn serve<W: std::io::Write>(
    mut launch: Launch,
    emitter: &mut CliEmitter<W>,
) -> ScriptResult<Value> {
    if launch.renderer == Renderer::View && launch.gated.is_some() {
        return Err("a View script's renderer gates every viewer itself; leave gated out".into());
    }
    let root = match (&launch.renderer, &launch.page_directory_path) {
        (Renderer::Page, Some(path)) => {
            std::fs::canonicalize(path).map_err(|_| "page directory cannot be opened")?
        }
        (Renderer::Page, None) => return Err("a page script needs page_directory_path".into()),
        (Renderer::View, Some(_)) => {
            return Err("a View script has no page_directory_path".into());
        }
        (Renderer::View, None) => {
            std::env::current_dir().map_err(|_| "the working directory is unavailable")?
        }
    };
    let failed = |error: agent_first_ui::Error| error.to_string();
    let mut session = UiSession::<()>::new(&launch.provider_slug, &launch.ui_kind_slug)
        .map_err(failed)?
        .with_context(&launch.context)
        .map_err(failed)?
        .with_declaration(launch.declaration.clone())
        .map_err(failed)?;
    if launch.waits_for_decision {
        session = session.awaiting_person();
    }
    // What differs: the session's renderer, and the events that map onto it.
    let bytes_policy = launch.bytes_policy.take().map(BytesPolicy::policy);
    let (session, runtime, renderer, drawn) = match launch.renderer {
        Renderer::Page => {
            let router = page_router(&root)?;
            let policy = UiPagePolicy::new(UiPageScript::SameOrigin)
                .allow_runtime()
                .allow_images()
                .allow_fonts()
                .allow_inline_styles()
                .into_security_policy();
            let options = UiRuntimeOptions {
                gated: launch.gated.unwrap_or(false),
                bytes_policy,
                ..UiRuntimeOptions::default()
            };
            let (session, runtime) = session
                .with_security_policy(policy)
                .with_runtime_options(options)
                .map_err(failed)?;
            (
                session,
                Arc::new(runtime),
                UiRenderer::Page(router),
                Drawn::Page,
            )
        }
        Renderer::View => {
            if let Some(panel) = launch.declaration.panel(&launch.declaration.default_panel) {
                session = session.with_subject(panel.title.clone());
            }
            let mut options = ViewRenderer::runtime_options();
            if let Some(policy) = bytes_policy {
                options.bytes_policy = Some(policy);
            }
            let (session, runtime) = session.with_runtime_options(options).map_err(failed)?;
            let runtime = Arc::new(runtime);
            let renderer =
                ViewRenderer::new(&session, Arc::clone(&runtime), ViewOptions::default())
                    .map_err(failed)?;
            (
                session,
                runtime,
                UiRenderer::View(renderer.clone()),
                Drawn::View(renderer),
            )
        }
    };
    serve_with(launch, emitter, root, session, runtime, renderer, drawn).await
}

fn participant_json(participant: &agent_first_ui::UiParticipant) -> Value {
    use agent_first_ui::{UiParticipantRole, operations::UiCallerKind};
    let role = match &participant.role {
        UiParticipantRole::Viewer {
            panel,
            locale,
            implements,
        } => {
            let mut fields = serde_json::Map::new();
            if let Some(panel) = panel {
                fields.insert("panel".into(), json!(panel));
            }
            if let Some(locale) = locale {
                fields.insert("locale".into(), json!(locale));
            }
            if let Some(implements) = implements {
                fields.insert("implements".into(), json!(implements));
            }
            json!({"viewer": fields})
        }
        UiParticipantRole::Host(offer) => {
            let mut fields = serde_json::Map::new();
            if let Some(focus) = &offer.focus {
                let dispositions = focus
                    .iter()
                    .map(|(key, options)| {
                        (
                            key,
                            options
                                .iter()
                                .map(|option| option.as_str())
                                .collect::<Vec<_>>(),
                        )
                    })
                    .collect::<BTreeMap<_, _>>();
                fields.insert("focus".into(), json!({"dispositions": dispositions}));
            }
            if offer.open_external {
                fields.insert("open_external".into(), json!({}));
            }
            json!({"host": fields})
        }
    };
    json!({
        "participant_id": participant.id, "role": role, "remote": participant.remote,
        "connected": participant.connected, "visibility": participant.visibility,
        "caller": match participant.caller {
            UiCallerKind::Person => "person",
            UiCallerKind::Program => "program",
        },
        "content": participant.content,
    })
}

async fn serve_with<W: std::io::Write>(
    launch: Launch,
    emitter: &mut CliEmitter<W>,
    root: PathBuf,
    session: UiSession<()>,
    runtime: Arc<UiSessionRuntime>,
    renderer: UiRenderer,
    drawn: Drawn,
) -> ScriptResult<Value> {
    let mut focus = runtime.subscribe_focus();
    let mut participants = runtime.subscribe_participants();
    let mut participant_values = runtime.subscribe_participant_values();
    // A page's script publishes a watched value when its key starts being
    // watched; a View renderer publishes its own.
    let page = matches!(drawn, Drawn::Page);
    let mut watched = runtime.subscribe_watched();
    let host = UiHost::from_env()
        .await
        .map_err(|error| error.to_string())?;
    let active = host
        .attach(session, renderer, UiExpiry::Never)
        .map_err(|error| error.to_string())?;
    let metadata = active.metadata().clone();
    let mut child = tokio::process::Command::new(&launch.program_path)
        .args(&launch.arguments)
        .env_clear()
        .envs(&launch.environment_secret)
        .current_dir(&root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| "could not launch the script program")?;
    let mut input = child.stdin.take().ok_or("script stdin is unavailable")?;
    let output = child.stdout.take().ok_or("script stdout is unavailable")?;
    let mut diagnostics = child.stderr.take().ok_or("script stderr is unavailable")?;
    let mut lines = FramedRead::new(output, LinesCodec::new_with_max_length(MAX_LINE_BYTES));
    let (answers_sender, mut answers) = mpsc::unbounded_channel();
    let mut exchange = Exchange {
        pending: BTreeMap::new(),
        host_calls: tokio::task::JoinSet::new(),
        open_host: BTreeMap::new(),
        last_host_id: 0,
        next_request: 0,
        answers: answers_sender,
        following: tokio::task::JoinSet::new(),
        open_participant: BTreeMap::new(),
        last_participant_id: 0,
        open_reads: BTreeMap::new(),
        last_read_id: 0,
        offers: BTreeMap::new(),
        last_offer_id: 0,
    };
    let (cancelled, mut cancellations) = mpsc::channel(32);
    let end = active.wait_or_lapse(std::future::pending());
    tokio::pin!(end);
    let mut diagnostics_open = true;
    let outcome = async {
    emitter
        .emit(
            agent_first_data::json_progress(
                json!({"phase":"serving", "session_id":metadata.session_id,
        "renderer":match drawn { Drawn::Page => "page", Drawn::View(_) => "view" },
        "event_protocol":script_protocol().to_json(),
        "provider_slug":metadata.provider_slug, "ui_kind_slug":metadata.ui_kind_slug, "context":metadata.context,
        "declaration":metadata.declaration}),
            )
            .build(),
        )
        .map_err(|error| error.to_string())?;
    let initial = async {
        let initial_focus = focus.borrow_and_update().clone();
        write_script_input(&mut input, json!({"event":"focus", "values":initial_focus})).await?;
        if page {
            let keys = watched.borrow_and_update().clone();
            write_script_input(&mut input, json!({"event":"watched", "keys":keys.as_ref()})).await?;
        }
        Ok::<(), std::io::Error>(())
    }.await;
    let closing_input = match initial {
        Ok(()) => false,
        // A provider can exit before reading the initial snapshot. Its stdout
        // and exit status still determine the outcome.
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => true,
        Err(error) => return Err(error.to_string()),
    };
    let close_deadline = tokio::time::Instant::now() + WRITE_TIMEOUT;
    loop {
        tokio::select! {
            () = tokio::time::sleep_until(close_deadline), if closing_input => {
                return Err("script input pipe closed".into());
            }
            line = lines.next() => {
                let Some(line) = line else {
                    let status = tokio::time::timeout(WRITE_TIMEOUT, child.wait()).await
                        .map_err(|_| "script closed stdout without exiting")?.map_err(|_| "script exit status is unavailable")?;
                    if !status.success() { return Err("script process exited unsuccessfully".into()); }
                    return Ok(json!({"code":"script_ended", "session_id":metadata.session_id}));
                };
                let line = line.map_err(|_| "script JSONL line exceeds its bound or is not UTF-8")?;
                let event: Value = serde_json::from_str(&line).map_err(|_| "script emitted invalid JSON")?;
                agent_first_data::validate_protocol_event(&event, true).map_err(|_| "script emitted an invalid AFDATA event")?;
                match event["kind"].as_str() {
                    Some("log") => emitter.emit_validated_value(event).map_err(|error| error.to_string())?,
                    Some("result") => return Ok(json!({"code":"script_completed", "session_id":metadata.session_id, "response":event["result"]})),
                    Some("error") => return Err("script reported a terminal error".into()),
                    Some("progress") => {
                        match apply_event(&event["progress"], &drawn, &runtime, &mut input, &mut exchange, &active).await {
                            Ok(()) => {}
                            Err(Fault::Refused { code, message }) => log_refusal(emitter, &code, &message)?,
                            Err(Fault::Fatal(message)) => return Err(message),
                        }
                    }
                    _ => return Err("unsupported script event kind".into()),
                }
            }
            heard = drawn.hear(&runtime) => {
                let Some(heard) = heard? else { return Ok(json!({"code":"script_closed", "session_id":metadata.session_id})); };
                let asked = match heard {
                    Heard::Page(UiIncoming::Request(request)) => {
                        let payload = match request.payload_raw() {
                            Ok(payload) => payload_json(&payload),
                            Err(failure) => { let _refused = request.fail(failure); continue; }
                        };
                        Some((Pending::Request(request), "request", payload))
                    }
                    Heard::Page(UiIncoming::Message(message)) => {
                        let payload = message.payload_raw().map_or(Value::Null, |payload| payload_json(&payload));
                        send_to_script(&mut input, json!({"event":"message", "participant_id":message.participant_id(), "payload":payload})).await?;
                        None
                    }
                    Heard::Page(UiIncoming::ParticipantRefused(refusal))
                    | Heard::View(ViewEvent::ParticipantRefused(refusal)) => {
                        send_to_script(&mut input, json!({"event":"participant_refused", "participant_id":refusal.participant_id, "error":failure_json(&refusal.error)})).await?;
                        None
                    }
                    Heard::Page(UiIncoming::ParticipantRestarted { participant_id }) => {
                        send_to_script(&mut input, json!({"event":"participant_restarted", "participant_id":participant_id})).await?;
                        None
                    }
                    Heard::Page(UiIncoming::ParticipantFellBehind { participant_id }) => {
                        send_to_script(&mut input, json!({"event":"participant_fell_behind", "participant_id":participant_id})).await?;
                        None
                    }
                    Heard::View(ViewEvent::Action(action)) => {
                        let payload = json!({"payload":action.payload(), "panel":action.panel(), "data_model":action.data_model()});
                        Some((Pending::Action(action), "action", payload))
                    }
                    Heard::View(ViewEvent::Fault(fault)) => {
                        send_to_script(&mut input, json!({"event":"fault", "participant_id":fault.participant_id, "panel":fault.panel, "fatal":fault.fatal, "code":fault.code, "path":fault.path, "message":fault.message})).await?;
                        None
                    }
                    Heard::View(ViewEvent::Edit { participant_id, panel, path, value }) => {
                        send_to_script(&mut input, json!({"event":"edit", "participant_id":participant_id, "panel":panel, "path":path, "value":value})).await?;
                        None
                    }
                };
                if let Some((pending, event_name, payload)) = asked {
                    exchange.next_request = exchange.next_request.checked_add(1).filter(|id| *id <= MAX_REQUEST_ID).ok_or("script request identities exhausted")?;
                    let id = exchange.next_request;
                    let mut cancellation = pending.subscribe_cancellation();
                    let sender = cancelled.clone();
                    let watcher = WatchTask(tokio::spawn(async move {
                        if *cancellation.borrow() || (cancellation.changed().await.is_ok() && *cancellation.borrow()) { let _gone = sender.send(id).await; }
                    }));
                    let participant_id = match &pending {
                        Pending::Request(request) => request.participant_id().to_owned(),
                        Pending::Action(action) => action.participant_id().to_owned(),
                    };
                    let event = match event_name {
                        "request" => json!({"event":"request", "request_id":id, "participant_id":participant_id, "payload":payload}),
                        _ => json!({"event":"action", "request_id":id, "participant_id":participant_id,
                            "payload":payload["payload"], "data_model":payload["data_model"]}),
                    };
                    send_to_script(&mut input, event).await?;
                    exchange.pending.insert(id, (pending, watcher));
                }
            }
            changed = participants.changed() => {
                changed.map_err(|_| "participant channel closed")?;
                let roster = participants.borrow_and_update().clone();
                let listed: Vec<Value> = roster.values().map(participant_json).collect();
                send_to_script(&mut input, json!({"event":"participants", "participants":listed})).await?;
            }
            changed = participant_values.changed() => {
                changed.map_err(|_| "participant value channel closed")?;
                let held = participant_values.borrow_and_update().clone();
                let values: BTreeMap<&String, Vec<Value>> = held.iter().map(|(key, entries)| (key, entries.iter().map(|entry| json!({"participant_id":entry.participant_id, "version":entry.version, "payload":payload_json(&entry.payload)})).collect())).collect();
                send_to_script(&mut input, json!({"event":"participant_values", "values":values})).await?;
            }
            changed = watched.changed(), if page => {
                changed.map_err(|_| "watched key channel closed")?;
                let keys = watched.borrow_and_update().clone();
                send_to_script(&mut input, json!({"event":"watched", "keys":keys.as_ref()})).await?;
            }
            Some(answer) = answers.recv() => {
                // What the script withdrew, or what ended already, is not
                // spoken of again.
                let event = match answer {
                    Answer::Participant { id, event, last } => {
                        let open = if last { exchange.open_participant.remove(&id).is_some() } else { exchange.open_participant.contains_key(&id) };
                        open.then_some(event)
                    }
                    Answer::Read { id, event } => exchange.open_reads.remove(&id).map(|_| event),
                    Answer::Revoked { offer_id } => exchange.offers.remove(&offer_id).map(|_| json!({"event":"bytes_revoked", "offer_id":offer_id})),
                };
                if let Some(event) = event { send_to_script(&mut input, event).await?; }
            }
            Some(_followed) = exchange.following.join_next(), if !exchange.following.is_empty() => {}
            changed = focus.changed() => {
                changed.map_err(|_| "focus channel closed")?;
                let values = focus.borrow_and_update().clone();
                send_to_script(&mut input, json!({"event":"focus", "values":values})).await?;
            }
            Some(id) = cancellations.recv() => {
                if exchange.pending.remove(&id).is_some() { send_to_script(&mut input, json!({"event":"cancel", "request_id":id})).await?; }
            }
            Some(completed) = exchange.host_calls.join_next() => {
                // A withdrawn request's task ends cancelled, or with an answer
                // that crossed the cancel; the script hears of neither.
                let (id, result) = match completed {
                    Ok(completed) => completed,
                    Err(error) if error.is_cancelled() => continue,
                    Err(_) => return Err("script host request task failed".into()),
                };
                if exchange.open_host.remove(&id).is_none() { continue; }
                let response = match result {
                    Ok(result) => json!({"event":"host_result", "request_id":id, "result":result}),
                    Err(error) => json!({"event":"host_result", "request_id":id, "error":failure_json(&error)}),
                };
                send_to_script(&mut input, response).await?;
            }
            diagnostic = diagnostics.read_u8(), if diagnostics_open => {
                match diagnostic {
                    Ok(_) => return Err("script wrote to stderr; emit AFDATA log or error events on stdout instead".into()),
                    Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                        // stdout owns process completion; disable this EOF branch.
                        diagnostics_open = false;
                    }
                    Err(_) => return Err("script diagnostic pipe failed".into()),
                }
            }
            ended = &mut end => {
                ended.map_err(|error| error.to_string())?;
                return Ok(json!({"code":"script_closed", "session_id":metadata.session_id}));
            }
            signal = tokio::signal::ctrl_c() => {
                signal.map_err(|_| "interrupt handler failed")?;
                return Ok(json!({"code":"script_interrupted", "session_id":metadata.session_id}));
            }
        }
    }
    }.await;
    // Every exit revokes the surface and reaps the child, including protocol
    // errors, an explicit close, and a script that emits a terminal result.
    exchange.host_calls.abort_all();
    exchange.following.abort_all();
    drop(exchange.pending);
    drop(exchange.offers);
    if child
        .try_wait()
        .map_err(|_| "script exit status is unavailable")?
        .is_none()
    {
        child
            .kill()
            .await
            .map_err(|_| "could not stop the script process")?;
    }
    child
        .wait()
        .await
        .map_err(|_| "could not reap the script process")?;
    if outcome.is_ok() && diagnostics_open {
        match tokio::time::timeout(WRITE_TIMEOUT, diagnostics.read_u8()).await {
            Ok(Err(error)) if error.kind() == std::io::ErrorKind::UnexpectedEof => {}
            Ok(Ok(_)) => {
                return Err(
                    "script wrote to stderr; emit AFDATA log or error events on stdout instead"
                        .into(),
                );
            }
            _ => return Err("script diagnostic pipe did not close cleanly".into()),
        }
    }
    outcome
}

/// A host request's `method` as the script wrote it: an object with exactly one
/// key, the host method's name, whose value is that method's body in the shape
/// of the session protocol's message for it.
fn host_method(method: &Value) -> Result<wire::HostMethod, Fault> {
    let (name, body) = one_of(method, "a host request's method")?;
    let method = match name {
        "focus" => {
            let values: UiFocusValues = serde_json::from_value(body["values"].clone())
                .map_err(|_| Fault::invalid("a focus host request needs a values map"))?;
            let panel = match body.get("panel") {
                None | Some(Value::Null) => String::new(),
                Some(panel) => panel
                    .as_str()
                    .ok_or(Fault::invalid(
                        "a focus host request names its panel with a string",
                    ))?
                    .to_owned(),
            };
            wire::host_method::Method::Focus(wire::FocusRequest {
                values: wire::focus_to_wire(&values),
                panel,
                disposition: wire::Disposition::Default as i32,
            })
        }
        "open_external" => wire::host_method::Method::OpenExternal(wire::OpenExternalRequest {
            url: body["url"]
                .as_str()
                .ok_or(Fault::invalid(
                    "an open_external host request needs a url string",
                ))?
                .to_owned(),
        }),
        other => {
            return Err(Fault::invalid(&format!(
                "there is no host method {other:?}"
            )));
        }
    };
    Ok(wire::HostMethod {
        method: Some(method),
    })
}

/// A host's answer as the script protocol carries it: an object with one key,
/// the method's name, whose value is that method's result. An answer in the
/// shape of another method is the host's mistake, not an answer.
fn host_result_json(asked: &str, result: wire::HostResult) -> Result<Value, UiFailure> {
    let (name, body) = match result.method {
        Some(wire::host_result::Method::Focus(focus)) => {
            ("focus", json!({"accepted": focus.accepted}))
        }
        Some(wire::host_result::Method::OpenExternal(wire::OpenExternalResult {})) => {
            ("open_external", json!({}))
        }
        None => ("", Value::Null),
    };
    if name != asked {
        return Err(crate::codes::PROTOCOL_INVALID.error(format!(
            "the host answered a {asked} request with another method's result"
        )));
    }
    Ok(json!({ name: body }))
}

/// A request error as the script protocol carries it: the session protocol's
/// `Error`, every field of it.
fn failure_json(error: &UiFailure) -> Value {
    let mut out = json!({
        "code": error.code(),
        "message": error.message(),
        "retryable": error.is_retryable(),
        "class": error.class().as_str(),
    });
    if let Some(hint) = error.hint() {
        out["hint"] = json!(hint);
    }
    if let Some(details) = error.details() {
        out["details"] = details.clone();
    }
    if let Some(retry_after_ms) = error.retry_after_ms() {
        out["retry_after_ms"] = json!(retry_after_ms);
    }
    out
}

/// The error a script answered a request with.
fn failure(error: &Value) -> Result<UiFailure, Fault> {
    let text = |name: &str| {
        error[name]
            .as_str()
            .filter(|value| !value.is_empty())
            .ok_or(Fault::invalid(
                "a script request error needs a code and a message",
            ))
    };
    let mut failure = UiFailure::new(text("code")?, text("message")?)
        .with_retryable(error["retryable"].as_bool().unwrap_or(false));
    if let Some(class) = error.get("class") {
        let class = class
            .as_str()
            .and_then(agent_first_ui::UiFailureClass::parse)
            .ok_or(Fault::invalid(
                "a script request error's class is not one of AFUI's",
            ))?;
        failure = failure.with_class(class);
    }
    if let Some(hint) = error["hint"].as_str().filter(|hint| !hint.is_empty()) {
        failure = failure.with_hint(hint);
    }
    if let Some(details) = error.get("details").filter(|details| !details.is_null()) {
        failure = failure.with_details(details.clone());
    }
    if let Some(retry_after_ms) = error["retry_after_ms"].as_u64().filter(|ms| *ms > 0) {
        failure = failure.with_retry_after_ms(retry_after_ms);
    }
    Ok(failure)
}
