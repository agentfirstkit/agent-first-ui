//! Shared facts about a provider, its viewers and its result.
use crate::{UiParticipantRole, UiParticipantVisibility, operations::UiCallerKind};
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};

/// One participant of a session.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UiParticipant {
    /// The identity the participant connected under. Not a credential.
    pub id: String,
    /// The role its latest hello took.
    pub role: UiParticipantRole,
    /// Whether this participant reached the session by a path that cannot open
    /// things on this machine.
    pub remote: bool,
    /// Whether the participant says it is driven by a person or program.
    pub caller: UiCallerKind,
    /// Provider-owned JSON content of the latest hello. AFUI reads no members.
    pub content: Value,
    /// Whether the participant has a connection now. A participant that dropped keeps its
    /// place, listed as not connected, until its grace period runs out.
    pub connected: bool,
    /// Reported surface visibility. Disconnected participants are always unknown.
    pub visibility: UiParticipantVisibility,
}

impl UiParticipant {
    /// Whether this participant is connected and its surface is visible.
    #[must_use]
    pub fn is_actively_visible(&self) -> bool {
        self.connected && self.visibility == UiParticipantVisibility::Visible
    }
}

/// Every current participant, by identity.
pub type UiParticipants = Arc<BTreeMap<String, UiParticipant>>;

/// How long a participant without a connection keeps its place.
pub const DEFAULT_UI_PARTICIPANT_GRACE: std::time::Duration = std::time::Duration::from_secs(30);

/// Who a downlink send reaches.
///
/// For a value, the audience also picks its namespace: `All` and `Participant`
/// publish a shared value, `Watching` publishes a watched value. A shared key
/// keeps one of `All` or `Participant` for the session's life; a watched key is its
/// own namespace, so `Watching("state")` and `All` with key `"state"` are two
/// different values.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiAudience {
    /// Every participant.
    All,
    /// Every participant currently watching this key.
    Watching(String),
    /// One participant, by identity.
    Participant(String),
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome<T> {
    Completed(T),
    Closed,
    Expired,
}

impl<T> Outcome<T> {
    /// The one word for how this ended: `completed`, `closed`, or `expired`.
    ///
    /// A Provider almost always has a richer word of its own for the completed
    /// case — what the person actually decided — and should use it. What this
    /// is for is the other two, which carry no domain meaning at all and which
    /// every Provider would otherwise spell for itself: whether a person
    /// closing a window reads back as `closed`, `window_closed`, or
    /// `cancelled` is not a decision anyone benefits from making twice.
    #[must_use]
    pub fn ending(&self) -> &'static str {
        match self {
            Self::Completed(_) => "completed",
            Self::Closed => "closed",
            Self::Expired => "expired",
        }
    }
}
