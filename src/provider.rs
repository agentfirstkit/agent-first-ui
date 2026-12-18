//! A host attaches participants to a provider and owns the lifetime of the
//! registration. In-process users pass these types directly. A local process
//! can use the bounded record codec on a private stream supplied by its host.
use crate::{
    Outcome, UiAudience, UiFailure, UiFocusDisposition, UiFocusValues, UiParticipant,
    UiParticipantVisibility, UiSurfaceDeclaration, UiVersion, codes,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::io::{self, Read, Write};

pub const VERSION: UiVersion = UiVersion::new(1, 0);
pub const MAX_RECORD_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_READ_BYTES: usize = 256 * 1024;

/// Issued by the launcher. A registration is scoped to the launch context.
/// The host, not a provider, chooses the private socket and the registration id.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Host {
    pub version: UiVersion,
    pub node_slug: String,
    pub registration_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Document {
    #[serde(default)]
    pub waits_for_decision: bool,
    pub provider_slug: String,
    pub ui_kind_slug: String,
    pub declaration: UiSurfaceDeclaration,
    /// Schema catalog as returned by UiExposedOperations::session_document.
    pub catalog: Value,
    #[serde(default)]
    pub view: Option<crate::UiViewMetadata>,
}

impl Document {
    pub fn validate(&self) -> crate::Result<()> {
        crate::validate_slug("provider_slug", &self.provider_slug)?;
        crate::validate_slug("ui_kind_slug", &self.ui_kind_slug)?;
        self.declaration.validate()
    }
}

/// The host verifies this claim against its own live launch record before
/// accepting any document or routing any calls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registration {
    pub version: UiVersion,
    pub registration_id: String,
    pub context: String,
}

impl Host {
    pub fn registration(&self, context: &str) -> crate::Result<Registration> {
        crate::validate_slug("node_slug", &self.node_slug)?;
        crate::validate_key("registration_id", &self.registration_id)?;
        crate::validate_key("context", context)?;
        if !self.version.satisfies(VERSION) {
            return Err(crate::Error::TransportUnsupported);
        }
        Ok(Registration {
            version: VERSION,
            registration_id: self.registration_id.clone(),
            context: context.to_owned(),
        })
    }
}

/// Content is application data. Byte ranges travel independently of snapshots.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Payload {
    Json(Value),
    Binary(bytes::Bytes),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub revision: u64,
    pub values: std::collections::BTreeMap<String, Payload>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Input {
    Attach {
        participant: UiParticipant,
    },
    Detach {
        participant_id: String,
    },
    Watch {
        participant_id: String,
        keys: Vec<String>,
    },
    Presentation {
        participant_id: String,
        visibility: UiParticipantVisibility,
    },
    Focus {
        participant_id: String,
        values: UiFocusValues,
    },
    SetValue {
        participant_id: String,
        key: String,
        value: Option<Payload>,
    },
    Message {
        participant_id: String,
        payload: Payload,
    },
    Request {
        participant_id: String,
        request_id: String,
        payload: Payload,
    },
    Answer {
        participant_id: String,
        request_id: String,
        result: Result<Payload, UiFailure>,
    },
    Read {
        participant_id: String,
        request_id: String,
        ref_id: String,
        offset: u64,
        limit: usize,
    },
    Cancel {
        participant_id: String,
        request_id: String,
    },
    Release {
        participant_id: String,
        ref_id: String,
    },
    ReadResult {
        participant_id: String,
        request_id: String,
        result: Result<Chunk, UiFailure>,
    },
    Close,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chunk {
    pub data: Vec<u8>,
    pub end: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    Read {
        participant_id: String,
        request_id: String,
        ref_id: String,
        offset: u64,
        limit: usize,
    },
    Release {
        participant_id: String,
        ref_id: String,
    },
    Snapshot {
        participant_id: String,
        state: State,
    },
    Update {
        audience: UiAudience,
        key: String,
        revision: u64,
        value: Option<Payload>,
    },
    Message {
        audience: UiAudience,
        payload: Payload,
    },
    Focus {
        participant_id: String,
        request_id: String,
        disposition: UiFocusDisposition,
        values: UiFocusValues,
    },
    Request {
        participant_id: String,
        request_id: String,
        payload: Payload,
    },
    Cancel {
        participant_id: String,
        request_id: String,
    },
    Progress {
        participant_id: String,
        request_id: String,
        payload: Payload,
    },
    Answer {
        participant_id: String,
        request_id: String,
        result: Result<Payload, UiFailure>,
    },
    Chunk {
        participant_id: String,
        request_id: String,
        data: Vec<u8>,
        end: bool,
    },
    End {
        outcome: Outcome<Value>,
    },
}

/// A provider may finish a synchronous call in place or retain a clone of
/// the event sink while its adapter drives pending I/O.
pub type Emit = std::sync::Arc<dyn Fn(Event) -> Result<(), UiFailure> + Send + Sync>;

pub trait Provider: Send + Sync {
    fn document(&self) -> &Document;
    fn handle(&self, input: Input, emit: Emit) -> Result<(), UiFailure>;
}

/// The same read bound applies before any provider allocates a response.
pub fn read_limit(limit: usize) -> Result<usize, UiFailure> {
    if limit == 0 || limit > MAX_READ_BYTES {
        return Err(codes::BYTES_RANGE_INVALID.error("invalid provider read size"));
    }
    Ok(limit)
}

fn invalid_record() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid provider record")
}

struct Record(Vec<u8>);

impl Write for Record {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > MAX_RECORD_BYTES - self.0.len() {
            return Err(invalid_record());
        }
        self.0.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Encode before writing to keep oversized records off the stream.
pub fn encode<T: Serialize>(message: &T) -> io::Result<Vec<u8>> {
    let mut record = Record(Vec::new());
    serde_json::to_writer(&mut record, message).map_err(|_| invalid_record())?;
    Ok(record.0)
}

pub fn write_record<T: Serialize>(mut writer: impl Write, message: &T) -> io::Result<()> {
    let bytes = encode(message)?;
    writer.write_all(&(bytes.len() as u32).to_be_bytes())?;
    writer.write_all(&bytes)?;
    writer.flush()
}

pub fn record_size(prefix: [u8; 4]) -> io::Result<usize> {
    let size = u32::from_be_bytes(prefix) as usize;
    if !(1..=MAX_RECORD_BYTES).contains(&size) {
        return Err(invalid_record());
    }
    Ok(size)
}

pub fn read_record<T: DeserializeOwned>(mut reader: impl Read) -> io::Result<T> {
    let mut prefix = [0; 4];
    reader.read_exact(&mut prefix)?;
    let mut bytes = vec![0; record_size(prefix)?];
    reader.read_exact(&mut bytes)?;
    serde_json::from_slice(&bytes).map_err(|_| invalid_record())
}

#[cfg(unix)]
pub mod unix;

/// Verify the launch before a provider discloses its document. Registration
/// and admission each receive an explicit answer. EOF is a terminal error.
pub fn register<S: Read + Write>(
    stream: &mut S,
    claim: &Registration,
    document: &Document,
) -> Result<(), UiFailure> {
    document
        .validate()
        .map_err(|_| codes::PROTOCOL_INVALID.error("invalid provider declaration"))?;
    write_record(&mut *stream, claim).map_err(disconnected)?;
    read_record::<Result<(), UiFailure>>(&mut *stream).map_err(disconnected)??;
    write_record(&mut *stream, document).map_err(disconnected)?;
    read_record::<Result<(), UiFailure>>(stream).map_err(disconnected)?
}

fn disconnected(_: io::Error) -> UiFailure {
    codes::REQUEST_INTERRUPTED.error("the provider registration was interrupted")
}

/// Authorize an incoming registration against the host's launch state.
/// The reservation is dropped on any subsequent error, including a lost
/// acknowledgment. Successful admission returns the live registration guard.
pub fn accept<S: Read + Write, R, G>(
    stream: &mut S,
    reserve: impl FnOnce(Registration) -> Result<R, UiFailure>,
    admit: impl FnOnce(R, Document) -> Result<G, UiFailure>,
) -> Result<G, UiFailure> {
    let claim: Registration = read_record(&mut *stream).map_err(disconnected)?;
    let reservation = if VERSION.satisfies(claim.version) {
        reserve(claim)
    } else {
        Err(codes::PROTOCOL_UNSUPPORTED.error("unsupported provider version"))
    };
    write_record(&mut *stream, &reservation.as_ref().map(|_| ())).map_err(disconnected)?;
    let reservation = reservation?;
    let document: Document = read_record(&mut *stream).map_err(disconnected)?;
    let guard = document
        .validate()
        .map_err(|_| codes::PROTOCOL_INVALID.error("invalid provider declaration"))
        .and_then(|()| admit(reservation, document));
    write_record(stream, &guard.as_ref().map(|_| ())).map_err(disconnected)?;
    guard
}

/// Dispatch on a host-owned binding. A provider can return a request-scoped
/// failure without ending the binding or exposing it to other participants.
pub fn dispatch(provider: &dyn Provider, input: Input, emit: Emit) -> Result<(), UiFailure> {
    let target = match &input {
        Input::Read {
            participant_id,
            request_id,
            ..
        }
        | Input::Request {
            participant_id,
            request_id,
            ..
        } => Some((participant_id.clone(), request_id.clone())),
        _ => None,
    };
    let result = if let Input::Read { limit, .. } = &input {
        read_limit(*limit).map(|_| ())
    } else {
        Ok(())
    };
    match (
        target,
        result.and_then(|()| provider.handle(input, emit.clone())),
    ) {
        (Some((participant_id, request_id)), Err(error)) => emit(Event::Answer {
            participant_id,
            request_id,
            result: Err(error),
        }),
        (_, result) => result,
    }
}

pub(crate) fn random_ref() -> Result<String, UiFailure> {
    let mut raw = [0_u8; 16];
    getrandom::fill(&mut raw)
        .map_err(|_| codes::RANDOM_UNAVAILABLE.error("no randomness for a reference"))?;
    Ok(format!("b{:032x}", u128::from_be_bytes(raw)))
}

/// Offers are scoped to a participant. Detaching removes all grants without
/// interrupting a read that already owns its reader.
#[derive(Default)]
pub struct Offers {
    entries: std::sync::Mutex<
        std::collections::HashMap<(String, String), std::sync::Arc<crate::UiBytesReader>>,
    >,
}

impl Offers {
    pub fn offer(
        &self,
        participant_id: &str,
        source: crate::UiBytesSource,
        media_type: String,
    ) -> Result<crate::UiBytesRef, UiFailure> {
        let reader = source.open()?;
        let reference = crate::UiBytesRef {
            ref_id: random_ref()?,
            media_type,
            size_bytes: reader.length(),
            url: None,
        };
        crate::lock(&self.entries).insert(
            (participant_id.to_owned(), reference.ref_id.clone()),
            std::sync::Arc::new(reader),
        );
        Ok(reference)
    }

    pub fn reader(
        &self,
        participant_id: &str,
        ref_id: &str,
    ) -> Result<std::sync::Arc<crate::UiBytesReader>, UiFailure> {
        crate::lock(&self.entries)
            .get(&(participant_id.to_owned(), ref_id.to_owned()))
            .cloned()
            .ok_or_else(|| codes::BYTES_NOT_FOUND.error("no such reference"))
    }

    pub fn release(&self, participant_id: &str, ref_id: &str) {
        crate::lock(&self.entries).remove(&(participant_id.to_owned(), ref_id.to_owned()));
    }

    pub fn detach(&self, participant_id: &str) {
        crate::lock(&self.entries).retain(|(owner, _), _| owner != participant_id);
    }
}

mod operations;
pub use operations::{OperationProvider, Publication, Work};
