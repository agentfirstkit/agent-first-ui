//! The session protocol's messages, and the control protocol's in [`control`].
//!
//! The schemas are `spec/afui-session-v2/session.proto` and
//! `spec/afui-control-v1/control.proto`; `wire/session.rs` and `wire/control.rs`
//! are checked in and verified against them by `tests/wire_generated.rs`, so
//! building needs no `protoc`.
#![allow(clippy::all, missing_docs)]

use prost::Message as _;

include!("wire/session.rs");

/// The control protocol of a session server, carried in binary payloads over
/// the session protocol.
pub mod control {
    include!("wire/control.rs");
}

/// Largest batch the decoder accepts, the baseline limit a session may raise.
pub const MAX_BATCH_BYTES: usize = 1024 * 1024;

/// Failure to decode a batch.
#[derive(Debug)]
pub enum WireError {
    /// The batch is larger than the accepted limit.
    TooLarge { len: usize, limit: usize },
    /// The bytes are not a valid batch.
    Invalid(prost::DecodeError),
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WireError::TooLarge { len, limit } => {
                write!(
                    f,
                    "wire batch of {len} bytes exceeds the {limit} byte limit"
                )
            }
            WireError::Invalid(error) => write!(f, "invalid wire batch: {error}"),
        }
    }
}

impl std::error::Error for WireError {}

/// Encode frames as one batch, the content of one WebSocket binary message.
pub fn encode_batch(frames: &[Frame]) -> Vec<u8> {
    Batch {
        frames: frames.to_vec(),
    }
    .encode_to_vec()
}

/// Decode one batch. Unknown fields and unknown frame kinds are skipped.
pub fn decode_batch(bytes: &[u8]) -> Result<Vec<Frame>, WireError> {
    decode_batch_with_limit(bytes, MAX_BATCH_BYTES)
}

pub(crate) fn decode_batch_with_limit(bytes: &[u8], limit: usize) -> Result<Vec<Frame>, WireError> {
    if bytes.len() > limit {
        return Err(WireError::TooLarge {
            len: bytes.len(),
            limit,
        });
    }
    Batch::decode(bytes)
        .map(|batch| batch.frames)
        .map_err(WireError::Invalid)
}

// The library's own types as the protocols carry them, and back. Every shape
// the protocols own has its message; a value whose shape is not theirs is a
// `Payload`.

impl Payload {
    /// A JSON payload.
    pub fn json(value: &serde_json::Value) -> Self {
        Self {
            encoding: payload::Encoding::Json as i32,
            data: serde_json::to_vec(value).unwrap_or_default(),
        }
    }

    /// The JSON value this payload holds; `None` for bytes or for data that is
    /// not JSON.
    pub fn to_json(&self) -> Option<serde_json::Value> {
        if self.encoding == payload::Encoding::Binary as i32 {
            return None;
        }
        serde_json::from_slice(&self.data).ok()
    }
}

fn class_to_wire(class: crate::UiFailureClass) -> error::Class {
    use crate::UiFailureClass as Class;
    match class {
        Class::Invalid => error::Class::Invalid,
        Class::Denied => error::Class::Denied,
        Class::NotFound => error::Class::NotFound,
        Class::Conflict => error::Class::Conflict,
        Class::TooLarge => error::Class::TooLarge,
        Class::Internal => error::Class::Internal,
        Class::Unprocessable => error::Class::Unprocessable,
        Class::Unsupported => error::Class::Unsupported,
        Class::Unavailable => error::Class::Unavailable,
    }
}

fn class_from_wire(class: error::Class) -> crate::UiFailureClass {
    use crate::UiFailureClass as Class;
    match class {
        error::Class::Invalid => Class::Invalid,
        error::Class::Denied => Class::Denied,
        error::Class::NotFound => Class::NotFound,
        error::Class::Conflict => Class::Conflict,
        error::Class::TooLarge => Class::TooLarge,
        error::Class::Internal => Class::Internal,
        error::Class::Unprocessable => Class::Unprocessable,
        error::Class::Unsupported => Class::Unsupported,
        error::Class::Unavailable => Class::Unavailable,
    }
}

impl From<&crate::UiFailure> for Error {
    fn from(failure: &crate::UiFailure) -> Self {
        Self {
            code: failure.code().to_owned(),
            message: failure.message().to_owned(),
            hint: failure.hint().unwrap_or_default().to_owned(),
            retryable: failure.is_retryable(),
            class: class_to_wire(failure.class()) as i32,
            details: failure.details().map(Payload::json),
            retry_after_ms: failure.retry_after_ms().unwrap_or(0),
        }
    }
}

impl From<Error> for crate::UiFailure {
    /// A class this build does not know reads as `internal`; details that are
    /// not JSON are not details.
    fn from(error: Error) -> Self {
        let class = class_from_wire(error.class());
        let mut failure = Self::new(error.code, error.message)
            .with_retryable(error.retryable)
            .with_class(class);
        if !error.hint.is_empty() {
            failure = failure.with_hint(error.hint);
        }
        if let Some(details) = error.details.as_ref().and_then(Payload::to_json) {
            failure = failure.with_details(details);
        }
        if error.retry_after_ms != 0 {
            failure = failure.with_retry_after_ms(error.retry_after_ms);
        }
        failure
    }
}

impl From<crate::UiFocusDisposition> for Disposition {
    fn from(disposition: crate::UiFocusDisposition) -> Self {
        match disposition {
            crate::UiFocusDisposition::Default => Self::Default,
            crate::UiFocusDisposition::New => Self::New,
            crate::UiFocusDisposition::Background => Self::Background,
        }
    }
}

impl From<Disposition> for crate::UiFocusDisposition {
    fn from(disposition: Disposition) -> Self {
        match disposition {
            Disposition::Default => Self::Default,
            Disposition::New => Self::New,
            Disposition::Background => Self::Background,
        }
    }
}

/// A focus disposition as the wire carries it; a number this build does not
/// know is `Default`, so a newer sender is answered normally.
pub(crate) fn disposition(number: i32) -> crate::UiFocusDisposition {
    Disposition::try_from(number).unwrap_or_default().into()
}

/// A dispositions declaration as the wire carries it.
pub(crate) fn dispositions_to_wire(
    declared: &crate::UiFocusDispositions,
) -> std::collections::BTreeMap<String, DispositionSet> {
    declared
        .iter()
        .map(|(key, set)| {
            let dispositions = set
                .iter()
                .map(|disposition| Disposition::from(*disposition) as i32)
                .collect();
            (key.to_owned(), DispositionSet { dispositions })
        })
        .collect()
}

/// A dispositions declaration off the wire.
pub(crate) fn dispositions_from_wire(
    declared: std::collections::BTreeMap<String, DispositionSet>,
) -> crate::UiFocusDispositions {
    declared
        .into_iter()
        .fold(crate::UiFocusDispositions::default(), |all, (key, set)| {
            all.with(key, set.dispositions.into_iter().map(disposition))
        })
}

impl host_method::Method {
    /// The method's name: the name of its field in `HostMethod`, which is what
    /// a host declares in its hello.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Focus(_) => "focus",
            Self::OpenExternal(_) => "open_external",
        }
    }
}

impl FocusRequest {
    /// The focus values, each read as JSON; `None` when one is not.
    pub fn focus_values(&self) -> Option<crate::UiFocusValues> {
        focus_from_wire(self.values.clone())
    }
}

impl HostResult {
    /// The answer to a `focus` request: whether the host took focus.
    pub fn focus(accepted: bool) -> Self {
        Self {
            method: Some(host_result::Method::Focus(FocusResult { accepted })),
        }
    }

    /// The answer to an `open_external` request: the URL was handed on.
    pub fn open_external() -> Self {
        Self {
            method: Some(host_result::Method::OpenExternal(OpenExternalResult {})),
        }
    }
}

impl From<&crate::UiHostOffer> for HostOffer {
    fn from(offer: &crate::UiHostOffer) -> Self {
        Self {
            focus: offer.focus.as_ref().map(|focus| FocusOffer {
                dispositions: dispositions_to_wire(focus),
            }),
            open_external: offer.open_external.then_some(OpenExternalOffer {}),
        }
    }
}

impl From<HostOffer> for crate::UiHostOffer {
    fn from(offer: HostOffer) -> Self {
        Self {
            focus: offer
                .focus
                .map(|focus| dispositions_from_wire(focus.dispositions)),
            open_external: offer.open_external.is_some(),
        }
    }
}

/// Focus values as the wire carries them: each value a JSON payload.
pub(crate) fn focus_to_wire(
    values: &crate::UiFocusValues,
) -> std::collections::BTreeMap<String, Payload> {
    values
        .iter()
        .map(|(key, value)| (key.clone(), Payload::json(value)))
        .collect()
}

/// Focus values off the wire; `None` when one of them is not JSON.
pub(crate) fn focus_from_wire(
    values: std::collections::BTreeMap<String, Payload>,
) -> Option<crate::UiFocusValues> {
    values
        .into_iter()
        .map(|(key, payload)| payload.to_json().map(|value| (key, value)))
        .collect()
}

impl From<hello::Caller> for crate::operations::UiCallerKind {
    fn from(caller: hello::Caller) -> Self {
        match caller {
            hello::Caller::Person => Self::Person,
            hello::Caller::Program => Self::Program,
        }
    }
}

impl From<crate::operations::UiCallerKind> for hello::Caller {
    fn from(caller: crate::operations::UiCallerKind) -> Self {
        match caller {
            crate::operations::UiCallerKind::Person => Self::Person,
            crate::operations::UiCallerKind::Program => Self::Program,
        }
    }
}

impl From<visibility::State> for crate::UiParticipantVisibility {
    fn from(state: visibility::State) -> Self {
        match state {
            visibility::State::Unknown => Self::Unknown,
            visibility::State::Visible => Self::Visible,
            visibility::State::Hidden => Self::Hidden,
        }
    }
}

impl From<crate::UiParticipantVisibility> for visibility::State {
    fn from(state: crate::UiParticipantVisibility) -> Self {
        match state {
            crate::UiParticipantVisibility::Unknown => Self::Unknown,
            crate::UiParticipantVisibility::Visible => Self::Visible,
            crate::UiParticipantVisibility::Hidden => Self::Hidden,
        }
    }
}

impl From<&crate::UiContract> for Contract {
    fn from(contract: &crate::UiContract) -> Self {
        Self {
            version: contract.version.to_string(),
            extensions: contract
                .extensions
                .iter()
                .map(|(name, version)| (name.clone(), version.to_string()))
                .collect(),
        }
    }
}

/// Why a frame's contents are not what this protocol says they are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireShapeError(pub &'static str);

impl std::fmt::Display for WireShapeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.0)
    }
}

impl std::error::Error for WireShapeError {}

impl TryFrom<Contract> for crate::UiContract {
    type Error = WireShapeError;

    fn try_from(contract: Contract) -> Result<Self, Self::Error> {
        const NOT_A_CONTRACT: WireShapeError =
            WireShapeError("a contract version is not written major.minor");
        let mut read = Self::new(contract.version.parse().map_err(|_| NOT_A_CONTRACT)?);
        for (name, version) in contract.extensions {
            read.extensions
                .insert(name, version.parse().map_err(|_| NOT_A_CONTRACT)?);
        }
        read.validate()
            .map_err(|_| WireShapeError("an extension name is not a valid opaque key"))?;
        Ok(read)
    }
}

impl From<&crate::UiViewMetadata> for ViewMetadata {
    fn from(view: &crate::UiViewMetadata) -> Self {
        Self {
            labels: view.labels.clone(),
            assets: view
                .assets
                .iter()
                .map(|(name, reference)| (name.clone(), BytesRef::from(reference)))
                .collect(),
        }
    }
}

impl From<&crate::UiBytesRef> for BytesRef {
    fn from(reference: &crate::UiBytesRef) -> Self {
        Self {
            ref_id: reference.ref_id.clone(),
            media_type: reference.media_type.clone(),
            size_bytes: reference.size_bytes.unwrap_or_default(),
            url: reference.url.clone().unwrap_or_default(),
        }
    }
}

impl From<BytesRef> for crate::UiBytesRef {
    fn from(reference: BytesRef) -> Self {
        Self {
            ref_id: reference.ref_id,
            media_type: reference.media_type,
            size_bytes: Some(reference.size_bytes),
            url: Some(reference.url).filter(|url| !url.is_empty()),
        }
    }
}

impl From<ViewMetadata> for crate::UiViewMetadata {
    fn from(view: ViewMetadata) -> Self {
        Self {
            labels: view.labels,
            assets: view
                .assets
                .into_iter()
                .map(|(name, reference)| (name, reference.into()))
                .collect(),
        }
    }
}

impl From<&crate::UiSurfaceDeclaration> for SurfaceDeclaration {
    fn from(declaration: &crate::UiSurfaceDeclaration) -> Self {
        Self {
            contract: declaration.contract.clone(),
            requires: Some(Contract::from(&declaration.requires)),
            cardinality: match declaration.cardinality {
                crate::UiSurfaceCardinality::Multiple => surface_declaration::Cardinality::Multiple,
                crate::UiSurfaceCardinality::Singleton => {
                    surface_declaration::Cardinality::Singleton
                }
            } as i32,
            default_panel: declaration.default_panel.clone(),
            panels: declaration
                .panels
                .iter()
                .map(|panel| surface_declaration::Panel {
                    id: panel.id.clone(),
                    title: panel.title.clone(),
                    reads_focus: panel.reads_focus.clone(),
                    requests_focus: panel.requests_focus.clone(),
                })
                .collect(),
            schemas: declaration.schemas.clone(),
        }
    }
}

impl TryFrom<SurfaceDeclaration> for crate::UiSurfaceDeclaration {
    type Error = WireShapeError;

    fn try_from(declaration: SurfaceDeclaration) -> Result<Self, Self::Error> {
        Ok(Self {
            cardinality: match declaration.cardinality() {
                surface_declaration::Cardinality::Multiple => crate::UiSurfaceCardinality::Multiple,
                surface_declaration::Cardinality::Singleton => {
                    crate::UiSurfaceCardinality::Singleton
                }
            },
            contract: declaration.contract,
            requires: declaration
                .requires
                .ok_or(WireShapeError(
                    "surface declaration names no contract requirements",
                ))?
                .try_into()?,
            default_panel: declaration.default_panel,
            panels: declaration
                .panels
                .into_iter()
                .map(|panel| crate::UiPanelDeclaration {
                    id: panel.id,
                    title: panel.title,
                    reads_focus: panel.reads_focus,
                    requests_focus: panel.requests_focus,
                })
                .collect(),
            schemas: declaration.schemas,
        })
    }
}

impl From<&crate::UiSessionMetadata> for SessionMetadata {
    fn from(metadata: &crate::UiSessionMetadata) -> Self {
        Self {
            provider_slug: metadata.provider_slug.clone(),
            ui_kind_slug: metadata.ui_kind_slug.clone(),
            session_id: metadata.session_id.as_str().to_owned(),
            declaration: metadata.declaration.as_ref().map(SurfaceDeclaration::from),
            view: metadata.view.as_ref().map(ViewMetadata::from),
            context: metadata.context.clone().unwrap_or_default(),
        }
    }
}

impl TryFrom<SessionMetadata> for crate::UiSessionMetadata {
    type Error = WireShapeError;

    fn try_from(metadata: SessionMetadata) -> Result<Self, Self::Error> {
        Ok(Self {
            provider_slug: metadata.provider_slug,
            ui_kind_slug: metadata.ui_kind_slug,
            session_id: crate::UiSessionId(metadata.session_id),
            declaration: metadata.declaration.map(TryInto::try_into).transpose()?,
            view: metadata.view.map(Into::into),
            context: (!metadata.context.is_empty()).then_some(metadata.context),
        })
    }
}

impl From<&crate::UiSnapshot> for control::Snapshot {
    fn from(snapshot: &crate::UiSnapshot) -> Self {
        Self {
            taken_epoch_ms: snapshot.taken_epoch_ms,
            declaration: snapshot.declaration.as_ref().map(SurfaceDeclaration::from),
            data: snapshot.data.as_ref().map(Payload::json),
            view: snapshot
                .view
                .as_ref()
                .map(|view| control::snapshot::Document {
                    media_type: view.media_type.clone(),
                    content: view.content.clone(),
                }),
            restore: snapshot
                .restore
                .as_ref()
                .map(|restore| control::snapshot::Restore {
                    state: restore.state.as_ref().map(Payload::json),
                    relaunch: restore.relaunch.as_ref().map(|relaunch| {
                        control::snapshot::Relaunch {
                            argv: relaunch.argv.clone(),
                            cwd: relaunch.cwd.clone(),
                        }
                    }),
                }),
        }
    }
}

impl TryFrom<control::Snapshot> for crate::UiSnapshot {
    type Error = WireShapeError;

    fn try_from(snapshot: control::Snapshot) -> Result<Self, Self::Error> {
        Ok(Self {
            taken_epoch_ms: snapshot.taken_epoch_ms,
            declaration: snapshot.declaration.map(TryInto::try_into).transpose()?,
            data: snapshot.data.as_ref().and_then(Payload::to_json),
            view: snapshot.view.map(|view| crate::UiSnapshotDocument {
                media_type: view.media_type,
                content: view.content,
            }),
            restore: snapshot.restore.map(|restore| crate::RestoreConfig {
                state: restore.state.as_ref().and_then(Payload::to_json),
                relaunch: restore.relaunch.map(|relaunch| crate::Relaunch {
                    argv: relaunch.argv,
                    cwd: relaunch.cwd,
                }),
            }),
        })
    }
}

fn payload_text(payload: &Option<Payload>) -> String {
    match payload {
        None => "-".to_owned(),
        Some(payload) if payload.encoding == payload::Encoding::Binary as i32 => {
            format!("binary({} bytes)", payload.data.len())
        }
        Some(payload) => String::from_utf8_lossy(&payload.data).into_owned(),
    }
}

/// One line per frame, for logs and test failures. A JSON payload is printed
/// as it is, a binary payload as its length.
pub fn describe(bytes: &[u8]) -> String {
    let frames = match decode_batch(bytes) {
        Ok(frames) => frames,
        Err(error) => return error.to_string(),
    };
    frames
        .iter()
        .map(|frame| {
            let body = match &frame.kind {
                None => "unknown".to_owned(),
                Some(frame::Kind::Value(v)) => format!(
                    "value key={} version={} cleared={} payload={}",
                    v.key,
                    v.version,
                    v.cleared,
                    payload_text(&v.payload)
                ),
                Some(frame::Kind::Message(m)) => {
                    format!("message payload={}", payload_text(&m.payload))
                }
                Some(frame::Kind::Request(r)) => match &r.method {
                    Some(request::Method::Provider(provider)) => format!(
                        "request id={} provider payload={}",
                        r.request_id,
                        payload_text(&provider.payload)
                    ),
                    Some(request::Method::Host(host)) => format!(
                        "request id={} host {}",
                        r.request_id,
                        host.method
                            .as_ref()
                            .map_or("unknown", host_method::Method::name)
                    ),
                    None => format!("request id={} unknown", r.request_id),
                },
                Some(frame::Kind::RequestProgress(r)) => {
                    format!(
                        "request_progress id={} payload={}",
                        r.request_id,
                        payload_text(&r.payload)
                    )
                }
                Some(frame::Kind::RequestResult(r)) => match &r.outcome {
                    Some(request_result::Outcome::Provider(provider)) => format!(
                        "request_result id={} payload={}",
                        r.request_id,
                        payload_text(&provider.payload)
                    ),
                    other => format!("request_result id={} {other:?}", r.request_id),
                },
                Some(other) => format!("{other:?}"),
            };
            format!("seq={} {body}", frame.sequence)
        })
        .collect::<Vec<_>>()
        .join("\n")
}
