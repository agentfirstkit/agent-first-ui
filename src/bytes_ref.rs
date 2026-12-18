//! The one way bytes are referred to.
//!
//! A Provider's offer, a viewer's offer (a chosen file's `ref`), and a view's
//! `asset:<name>` all name bytes by this reference: the offer's id, its media
//! type, its length when known, and — for an offer of known length a session
//! makes — the session-relative address an element loads it from.

use serde::{Deserialize, Serialize};

/// A reference to bytes that can be put in any payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct UiBytesRef {
    pub ref_id: String,
    pub media_type: String,
    #[serde(default)]
    pub size_bytes: Option<u64>,
    /// A session-relative address for an element to load; only for bytes of a
    /// known length that a Provider offered.
    #[serde(default)]
    pub url: Option<String>,
}
