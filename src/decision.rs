//! The half of a decide page a frontend cannot write.
//!
//! A template declares what a control is *for* — `data-<provider>-decision="approve"`
//! — and the Provider decides what that does. Keeping the two apart is what
//! lets a person replace the entire page and still not be able to make a
//! button labelled "approve" do something else. Two things give that, and
//! nothing else is needed for it:
//!
//! - **A frontend cannot carry script.** The pack file-name rule refuses a
//!   script file and the markup guard refuses script hiding in markup, so the
//!   only code on the page is what the Provider put there under the session's
//!   nonce.
//! - **The declaration-to-request mapping lives in that nonce-protected
//!   script.** The Provider declares it here, server-side; the page kernel —
//!   AFUI's own code, spliced into the Provider's nonce'd runtime — binds it
//!   with `afui.decide(client, binding)`. A page can choose which declarations
//!   it carries and where, never what one does.
//!
//! An answer travels as a request on the session's runtime, the same channel
//! every other request from a page uses, and the Provider turns it into the
//! session's one typed outcome. The rules every decide page needs live in the
//! kernel once: match the declaration exactly, bind an unrecognised
//! declaration to nothing, let one answer be in flight at a time and none after
//! one is accepted, disable every control the moment one is pressed, and show
//! the Provider's pending words while it is in flight.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

use crate::{Error, Result};

/// The `data-*` key the kernel writes on `<body>` while a decision is in
/// flight, carrying the declaration that was pressed: `data-afui-decision-pending`.
///
/// Fixed rather than configurable: it exists so a page's own stylesheet, and a
/// test driving a real browser, can see that something is happening. A name
/// per Provider would be one more thing for each of them to invent and for a
/// replacement frontend to get wrong.
pub const DECISION_PENDING_DATASET_KEY: &str = "afuiDecisionPending";

/// One declaration a page may carry, and the request it sends.
#[derive(Debug, Clone, Serialize)]
struct Decision {
    payload: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending_text: Option<String>,
}

/// A decide page's controls, declared by the Provider: the declarations a page
/// may carry and the request each one sends.
///
/// ```no_run
/// use agent_first_ui::UiDecisions;
///
/// # fn example() -> agent_first_ui::Result<()> {
/// let decisions = UiDecisions::new("data-reviewer-decision")?
///     .with_status_attribute("data-reviewer-decision-status")?
///     .with_decision("approve", &"approve")?
///     .with_pending_text("approve", "Approving…")?
///     .with_decision("refuse", &"refuse")?
///     .with_pending_text("refuse", "Refusing…")?;
/// // In the Provider's nonce'd script, after the kernel:
/// let script = format!(
///     "const client = afui.connect({{}});\nafui.decide(client, {});",
///     decisions.binding()
/// );
/// # let _ = script;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Serialize)]
pub struct UiDecisions {
    attribute: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    status_attribute: Option<String>,
    decisions: BTreeMap<String, Decision>,
}

impl UiDecisions {
    /// Declarations carried by one attribute.
    ///
    /// The name reaches a CSS selector and an attribute lookup in the kernel,
    /// so it is checked here rather than trusted: an attribute name that could
    /// carry a quote or a bracket could carry a selector.
    pub fn new(attribute: impl Into<String>) -> Result<Self> {
        let attribute = attribute.into();
        validate_attribute_name("decision attribute", &attribute)?;
        Ok(Self {
            attribute,
            status_attribute: None,
            decisions: BTreeMap::new(),
        })
    }

    /// Where the kernel writes the pending words, for a page that shows them.
    ///
    /// Optional: a page with nowhere to put a status line still disables its
    /// controls and still answers once.
    pub fn with_status_attribute(mut self, attribute: impl Into<String>) -> Result<Self> {
        let attribute = attribute.into();
        validate_attribute_name("decision status attribute", &attribute)?;
        self.status_attribute = Some(attribute);
        Ok(self)
    }

    /// One declaration and the request payload it sends: the Provider's own
    /// value, which the Provider reads back as the answer.
    pub fn with_decision(
        mut self,
        declared: impl Into<String>,
        payload: &impl Serialize,
    ) -> Result<Self> {
        let declared = declared.into();
        validate_declaration(&declared)?;
        let payload = serde_json::to_value(payload).map_err(|error| Error::InvalidDecision {
            field: "decision payload",
            value: declared.clone(),
            rule: if error.is_data() {
                "is not representable as JSON"
            } else {
                "could not be serialized"
            },
        })?;
        self.decisions.insert(
            declared,
            Decision {
                payload,
                pending_text: None,
            },
        );
        Ok(self)
    }

    /// What the status line says while this decision is in flight.
    ///
    /// Supplied by the Provider, in the Provider's own words. AFUI carries no
    /// default here and never will: "Approving…" and "Sending payment…" are
    /// the same moment in two domains, and a library that guessed between them
    /// would be writing someone else's product copy.
    pub fn with_pending_text(mut self, declared: &str, text: impl Into<String>) -> Result<Self> {
        let decision = self
            .decisions
            .get_mut(declared)
            .ok_or_else(|| Error::InvalidDecision {
                field: "decision",
                value: declared.to_owned(),
                rule: "was never declared with `with_decision`",
            })?;
        decision.pending_text = Some(text.into());
        Ok(self)
    }

    /// The attribute a template declares its controls with.
    #[must_use]
    pub fn attribute(&self) -> &str {
        &self.attribute
    }

    /// Every declaration, in a stable order: what a page must carry, for
    /// [`crate::UiPageBuilder::requires_attribute_values`].
    pub fn declarations(&self) -> impl Iterator<Item = &str> {
        self.decisions.keys().map(String::as_str)
    }

    /// The binding the kernel's `afui.decide(client, binding)` takes, as a
    /// JavaScript literal safe inside the Provider's nonce'd `<script>`.
    ///
    /// Data, not source: the behaviour is the kernel's, and this carries only
    /// the Provider's attribute names, payloads and words.
    #[must_use]
    pub fn binding(&self) -> String {
        json_for_script(self)
    }

    /// The declaration a request from the page answers with: the one whose
    /// declared payload the request carries, exactly. A request carrying
    /// anything else is not a decision and is refused, so the Provider decides
    /// only what it declared.
    #[cfg(feature = "web")]
    pub fn decision(
        &self,
        request: &crate::UiRequest,
    ) -> std::result::Result<&str, crate::UiFailure> {
        let refused = || {
            crate::codes::DECISION_UNDECLARED
                .error("the request is not one of the page's declared decisions")
        };
        let crate::UiPayload::Json(payload) = request.payload_raw()? else {
            return Err(refused());
        };
        self.decisions
            .iter()
            .find(|(_, decision)| decision.payload == payload)
            .map(|(declared, _)| declared.as_str())
            .ok_or_else(refused)
    }
}

/// A JSON literal safe to embed inside a `<script>` element.
///
/// `</script>` inside a string literal ends the element as far as the HTML
/// parser is concerned, whatever JavaScript thinks — so `<` never survives as
/// itself. The line and paragraph separators go the same way: they are legal
/// JSON and were illegal in a JavaScript string literal for most of the
/// language's life.
fn json_for_script(value: &impl Serialize) -> String {
    let json = serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned());
    json.replace('<', "\\u003c")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// An HTML attribute name a selector can carry safely.
fn validate_attribute_name(field: &'static str, value: &str) -> Result<()> {
    let acceptable = !value.is_empty()
        && value.starts_with(|c: char| c.is_ascii_lowercase())
        && value
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !value.ends_with('-');
    if acceptable {
        Ok(())
    } else {
        Err(Error::InvalidDecision {
            field,
            value: value.to_owned(),
            rule: "must be lowercase ASCII letters, digits and `-`, starting with a letter and \
                   not ending in `-`",
        })
    }
}

/// A declaration value, which a template writes by hand and the kernel
/// compares exactly.
fn validate_declaration(value: &str) -> Result<()> {
    let acceptable = !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if acceptable {
        Ok(())
    } else {
        Err(Error::InvalidDecision {
            field: "decision",
            value: value.to_owned(),
            rule: "must be non-empty ASCII letters, digits, `-` and `_`",
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn decisions() -> UiDecisions {
        UiDecisions::new("data-reviewer-decision")
            .unwrap()
            .with_status_attribute("data-reviewer-decision-status")
            .unwrap()
            .with_decision("approve", &serde_json::json!({"answer": "approve"}))
            .unwrap()
            .with_pending_text("approve", "Approving…")
            .unwrap()
            .with_decision("refuse", &serde_json::json!({"answer": "refuse"}))
            .unwrap()
    }

    #[test]
    fn the_binding_carries_the_providers_own_attribute_payloads_and_words() {
        let binding: Value = serde_json::from_str(&decisions().binding()).unwrap();
        assert_eq!(binding["attribute"], "data-reviewer-decision");
        assert_eq!(binding["status_attribute"], "data-reviewer-decision-status");
        assert_eq!(
            binding["decisions"]["approve"]["payload"],
            serde_json::json!({"answer": "approve"})
        );
        assert_eq!(
            binding["decisions"]["approve"]["pending_text"],
            "Approving…"
        );
        // AFUI supplies no domain words: a decision with none the Provider
        // gave leaves the status line alone rather than inventing English.
        assert!(binding["decisions"]["refuse"].get("pending_text").is_none());
    }

    /// The one way a JSON literal escapes a `<script>` element.
    #[test]
    fn a_value_containing_a_closing_script_tag_cannot_end_the_element() {
        let binding = UiDecisions::new("data-reviewer-decision")
            .unwrap()
            .with_decision("approve", &"approve")
            .unwrap()
            .with_pending_text("approve", "</script><script>alert(1)</script>")
            .unwrap()
            .binding();
        assert!(!binding.contains("</script>"), "{binding}");
        assert!(binding.contains("\\u003c/script"), "{binding}");
    }

    #[test]
    fn an_attribute_name_that_could_carry_a_selector_is_refused() {
        for name in [
            "data-x\"]",
            "Data-X",
            "data x",
            "",
            "data-",
            "data-x[y]",
            "1-data",
        ] {
            assert!(UiDecisions::new(name).is_err(), "{name} was accepted");
        }
        assert!(UiDecisions::new("data-reviewer-decision").is_ok());
    }

    #[test]
    fn text_for_a_decision_that_was_never_declared_is_refused() {
        let error = UiDecisions::new("data-reviewer-decision")
            .unwrap()
            .with_decision("approve", &"approve")
            .unwrap()
            .with_pending_text("approv", "typo")
            .unwrap_err();
        assert!(matches!(error, Error::InvalidDecision { .. }), "{error}");
        assert!(error.to_string().contains("never declared"), "{error}");
    }

    #[test]
    fn the_declarations_are_readable_as_a_page_contract() {
        let declarations: Vec<_> = decisions().declarations().map(str::to_owned).collect();
        assert_eq!(declarations, ["approve", "refuse"]);
    }
}
