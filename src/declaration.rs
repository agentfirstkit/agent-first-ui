//! Provider-owned type contracts. AFUI carries references without fetching schemas.

use crate::identifier::{validate_key, validate_text};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};

/// A tab-scoped selection map with provider-prefixed keys and opaque values.
pub type UiFocusValues = std::collections::BTreeMap<String, serde_json::Value>;

/// How a request for focus asks to be opened.
///
/// `Default` is the host's ordinary way and the only value every host
/// honours; `New` opens in its own retained place and goes there; `Background`
/// opens in its own retained place and leaves the current focus alone. On the
/// wire it is the session protocol's `Disposition`.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum UiFocusDisposition {
    #[default]
    Default,
    New,
    Background,
}

impl UiFocusDisposition {
    /// The word the page kernel and the documentation use.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::New => "new",
            Self::Background => "background",
        }
    }
}

/// What a host can distinguish, per focus key: the dispositions other than
/// `Default`, which every host honours and which is never listed. A key that
/// is not listed has only `Default`. Hosts declare it in their hello; the
/// runtime announces each host offer to every renderer.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct UiFocusDispositions(
    std::collections::BTreeMap<String, std::collections::BTreeSet<UiFocusDisposition>>,
);

impl UiFocusDispositions {
    /// Declare that `key` can be opened with each of `dispositions`.
    /// `Default` is implicit and ignored.
    pub fn with(
        mut self,
        key: impl Into<String>,
        dispositions: impl IntoIterator<Item = UiFocusDisposition>,
    ) -> Self {
        let set: std::collections::BTreeSet<_> = dispositions
            .into_iter()
            .filter(|disposition| *disposition != UiFocusDisposition::Default)
            .collect();
        if !set.is_empty() {
            self.0.entry(key.into()).or_default().extend(set);
        }
        self
    }

    /// Each key with the dispositions it was declared with beyond `Default`.
    pub fn iter(
        &self,
    ) -> impl Iterator<Item = (&str, &std::collections::BTreeSet<UiFocusDisposition>)> {
        self.0.iter().map(|(key, set)| (key.as_str(), set))
    }

    /// The dispositions beyond `Default` that every one of `keys` offers: the
    /// intersection, so an action naming several keys is offered only what all
    /// of them can honour. No keys offer nothing.
    pub fn offered<'a>(
        &self,
        keys: impl IntoIterator<Item = &'a str>,
    ) -> std::collections::BTreeSet<UiFocusDisposition> {
        let mut keys = keys.into_iter();
        let Some(first) = keys.next() else {
            return Default::default();
        };
        let mut offered = self.0.get(first).cloned().unwrap_or_default();
        for key in keys {
            let own = self.0.get(key);
            offered.retain(|disposition| own.is_some_and(|own| own.contains(disposition)));
        }
        offered.remove(&UiFocusDisposition::Default);
        offered
    }

    /// Whether `disposition` may be asked for all of `keys`.
    pub fn allows<'a>(
        &self,
        disposition: UiFocusDisposition,
        keys: impl IntoIterator<Item = &'a str>,
    ) -> bool {
        disposition == UiFocusDisposition::Default || self.offered(keys).contains(&disposition)
    }
}

/// What one host can answer.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct UiHostOffer {
    /// Answers focus requests and can open them in these ways.
    pub focus: Option<UiFocusDispositions>,
    /// Answers open-external requests.
    pub open_external: bool,
}

impl UiHostOffer {
    /// Answer focus requests with the given dispositions.
    #[must_use]
    pub fn with_focus(mut self, dispositions: UiFocusDispositions) -> Self {
        self.focus = Some(dispositions);
        self
    }

    /// Answer open-external requests.
    #[must_use]
    pub fn with_open_external(mut self) -> Self {
        self.open_external = true;
        self
    }

    /// Whether this host can open a focus request this way for every key.
    #[must_use]
    pub fn opens<'a>(
        &self,
        disposition: UiFocusDisposition,
        keys: impl IntoIterator<Item = &'a str>,
    ) -> bool {
        self.focus
            .as_ref()
            .is_some_and(|offer| offer.allows(disposition, keys))
    }
}

/// The role a connection takes in its hello: the role a native client connects
/// with, and the one the session lists it under.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiParticipantRole {
    /// A connection that shows one panel of the session: the declared panel it
    /// names, or `None` for the declaration's default panel, and the locale it
    /// shows the person, a BCP 47 tag, or `None` when it does not say. What a
    /// renderer formats for the person is formatted in that locale, and a
    /// Provider may read it to word its own content.
    Viewer {
        panel: Option<String>,
        locale: Option<String>,
        implements: Option<crate::UiContract>,
    },
    /// The application that owns the session's place on screen: it pushes
    /// focus and answers the host requests it offers. A host request whose
    /// method no listed host offers ends with `ui_request_unsupported`.
    Host(UiHostOffer),
}

impl UiParticipantRole {
    /// A viewer of the declaration's default panel.
    #[must_use]
    pub fn viewer() -> Self {
        Self::Viewer {
            panel: None,
            locale: None,
            implements: None,
        }
    }

    /// A host that answers no host request.
    #[must_use]
    pub fn host() -> Self {
        Self::Host(UiHostOffer::default())
    }

    /// Whether this is the host surface.
    #[must_use]
    pub fn is_host(&self) -> bool {
        matches!(self, Self::Host(_))
    }
}

/// The identity of one session.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UiSessionId(pub(crate) String);

impl UiSessionId {
    /// The bytes of randomness a session id is generated from; it is written
    /// as twice as many lowercase hex digits.
    #[cfg(feature = "web")]
    pub(crate) const TOKEN_BYTES: usize = 16;

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for UiSessionId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// What a session says about itself: in the registry, and in the welcome of
/// every connection to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiSessionMetadata {
    pub provider_slug: String,
    pub ui_kind_slug: String,
    /// Provider-owned renderer and focus contract.
    pub declaration: Option<UiSurfaceDeclaration>,
    /// Provider labels and assets for View renderers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<crate::UiViewMetadata>,
    pub session_id: UiSessionId,
    /// Opaque, non-secret launcher label. AFUI never parses its contents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
}

/// A surface type's instance cardinality within one host context.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum UiSurfaceCardinality {
    /// One live session per type, addressed by type and panel.
    Singleton,
    /// Each session is addressed by its own surface ID.
    #[default]
    Multiple,
}

/// What a host needs to draw a session and route its focus: the render
/// contract, the panels, and the focus keys each reads and requests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct UiSurfaceDeclaration {
    /// The render contract's name, such as `afui.view` or `inspector.table`.
    pub contract: String,
    /// The version and extensions a renderer must implement.
    pub requires: crate::UiContract,
    #[serde(default)]
    pub cardinality: UiSurfaceCardinality,
    #[schemars(extend("format" = "opaque-key"))]
    pub default_panel: String,
    pub panels: Vec<UiPanelDeclaration>,
    /// Schema references by name. AFUI carries them and never fetches them.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub schemas: std::collections::BTreeMap<String, String>,
}

/// One independently mountable view of the session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct UiPanelDeclaration {
    #[schemars(extend("format" = "opaque-key"))]
    pub id: String,
    pub title: String,
    /// Opaque focus keys this panel reads. Use `namespace:name` to avoid collisions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(schema_with = "focus_keys_schema")]
    pub reads_focus: Vec<String>,
    /// Opaque focus keys this panel may request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(schema_with = "focus_keys_schema")]
    pub requests_focus: Vec<String>,
}

fn focus_keys_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({
        "type": "array",
        "maxItems": MAX_FOCUS_KEYS,
        "uniqueItems": true,
        "items": {"type": "string", "format": "opaque-key"}
    })
}

/// The most focus keys one panel may read, and the most it may request.
const MAX_FOCUS_KEYS: usize = 128;

impl UiSurfaceDeclaration {
    /// Find an explicitly named panel.
    pub fn panel(&self, id: &str) -> Option<&UiPanelDeclaration> {
        self.panels.iter().find(|panel| panel.id == id)
    }

    /// Validate the declaration's own shape: the render contract and the
    /// schema references are bounded text, panel ids are opaque keys declared
    /// once, the default panel is one of them, and focus keys are opaque
    /// keys. Schema contents and domain vocabulary remain Provider-owned.
    pub fn validate(&self) -> Result<()> {
        validate_text("contract", &self.contract)?;
        self.requires.validate()?;
        for (name, reference) in &self.schemas {
            validate_text("schema_name", name)?;
            validate_text("schema_reference", reference)?;
        }
        let mut ids = std::collections::HashSet::new();
        for panel in &self.panels {
            validate_key("panel_id", &panel.id)?;
            if !ids.insert(&panel.id) {
                return Err(Error::Duplicate {
                    field: "panel_id",
                    value: panel.id.clone(),
                });
            }
            validate_text("panel_title", &panel.title)?;
            panel.validate_focus()?;
        }
        if self.panel(&self.default_panel).is_none() {
            return Err(Error::Undeclared {
                field: "default_panel",
                value: self.default_panel.clone(),
            });
        }
        Ok(())
    }
}

impl UiPanelDeclaration {
    fn validate_focus(&self) -> Result<()> {
        for (field, keys) in [
            ("reads_focus", &self.reads_focus),
            ("requests_focus", &self.requests_focus),
        ] {
            if keys.len() > MAX_FOCUS_KEYS {
                return Err(Error::TooMany {
                    field,
                    limit: MAX_FOCUS_KEYS,
                });
            }
            let mut seen = std::collections::HashSet::new();
            for key in keys {
                validate_key("focus_key", key)?;
                if !seen.insert(key) {
                    return Err(Error::Duplicate {
                        field: "focus_key",
                        value: key.clone(),
                    });
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declaration() -> UiSurfaceDeclaration {
        UiSurfaceDeclaration {
            contract: "inspector.table".into(),
            requires: crate::UiContract::new(crate::UiVersion::new(1, 0)),
            cardinality: crate::UiSurfaceCardinality::Multiple,
            schemas: [("state".to_string(), "schema/state.json".to_string())].into(),
            default_panel: "console".into(),
            panels: vec![crate::UiPanelDeclaration {
                id: "console".into(),
                title: "Console".into(),
                reads_focus: vec!["inspector:item".into()],
                requests_focus: vec!["inspector:item".into()],
            }],
        }
    }

    #[test]
    fn cardinality_defaults_to_multiple_and_round_trips_singleton() {
        let mut wire = serde_json::to_value(declaration()).unwrap();
        wire.as_object_mut().unwrap().remove("cardinality");
        wire["future_field"] = true.into();
        let decoded: UiSurfaceDeclaration = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(decoded.cardinality, UiSurfaceCardinality::Multiple);

        wire["cardinality"] = "singleton".into();
        let decoded: UiSurfaceDeclaration = serde_json::from_value(wire).unwrap();
        assert_eq!(decoded.cardinality, UiSurfaceCardinality::Singleton);
        assert_eq!(
            serde_json::to_value(decoded).unwrap()["cardinality"],
            "singleton"
        );
    }

    #[test]
    fn contracts_check_focus_keys_as_opaque_keys() {
        declaration().validate().unwrap();
        let mut contract = declaration();
        contract.panels[0].reads_focus = vec!["item".into(), "urn:org:item".into()];
        contract.validate().unwrap();
        for key in ["", "two items", "item\u{0085}", &"x".repeat(257)] {
            let mut contract = declaration();
            contract.panels[0].reads_focus = vec![key.into()];
            assert!(
                matches!(
                    contract.validate(),
                    Err(Error::InvalidKey {
                        field: "focus_key",
                        ..
                    })
                ),
                "{key}"
            );
        }
        let mut contract = declaration();
        contract.panels[0].reads_focus.push("inspector:item".into());
        assert!(matches!(
            contract.validate(),
            Err(Error::Duplicate {
                field: "focus_key",
                ..
            })
        ));
        contract = declaration();
        contract.panels[0].requests_focus = (0..=MAX_FOCUS_KEYS)
            .map(|index| format!("inspector:item{index}"))
            .collect();
        assert!(matches!(
            contract.validate(),
            Err(Error::TooMany {
                field: "requests_focus",
                limit: MAX_FOCUS_KEYS
            })
        ));
        contract = declaration();
        contract
            .requires
            .extensions
            .insert("bad key".into(), crate::UiVersion::new(1, 0));
        assert!(matches!(
            contract.validate(),
            Err(Error::InvalidKey {
                field: "extension",
                ..
            })
        ));
        contract = declaration();
        contract.panels[0].title = "Line\nbreak".into();
        assert!(matches!(
            contract.validate(),
            Err(Error::InvalidText {
                field: "panel_title",
                ..
            })
        ));
        contract = declaration();
        contract.panels[0].id = "Console invalid".into();
        assert!(matches!(
            contract.validate(),
            Err(Error::InvalidKey {
                field: "panel_id",
                ..
            })
        ));
        contract = declaration();
        contract.default_panel = "elsewhere".into();
        assert!(matches!(
            contract.validate(),
            Err(Error::Undeclared {
                field: "default_panel",
                ..
            })
        ));
    }
}
