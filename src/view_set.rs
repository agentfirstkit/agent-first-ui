//! Provider presentation metadata for View sessions.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Provider labels and assets shared by every renderer of a View session.
/// Each renderer supplies localized defaults for labels the Provider leaves out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct UiViewMetadata {
    /// Label key, one of the View catalog's `labels`, to the Provider's words
    /// for it. Empty when the Provider overrides none.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    /// The session's assets: each name a URL property may reference as
    /// `asset:<name>`, and the byte offer it is. Empty when there are none.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub assets: BTreeMap<String, crate::UiBytesRef>,
}
