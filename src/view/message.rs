//! The messages of the view protocol as typed values.
//!
//! What a message may be is the catalog's to say, in a table for each producer: `authored` for
//! what a Provider writes, `session` for what the session sends a renderer, and `renderer` for
//! what a renderer sends back. Reading a message here picks its kind, holds it to the shape its
//! table gives that kind, and keeps what the rest of the crate acts on. A message a Provider sends
//! and a report a renderer sends are judged by the same check. A field the catalog does not name
//! is ignored, which is the transport's forward compatibility.

use super::ViewViolation;
use super::schema::Catalog;
use serde_json::Value;

fn fault(code: &'static str, path: &str, message: &str) -> ViewViolation {
    ViewViolation {
        code,
        path: path.to_owned(),
        message: message.to_owned(),
    }
}

/// The kind a message names, read from the one key that is a kind, and its body.
fn single_kind<'a, K: AsRef<str>>(
    message: &'a Value,
    kinds: &[K],
    base: &str,
) -> Result<(&'a str, &'a Value), ViewViolation> {
    let mut named = message.as_object().into_iter().flat_map(|object| {
        kinds
            .iter()
            .filter_map(|kind| object.get_key_value(kind.as_ref()))
    });
    match (named.next(), named.next()) {
        (Some((kind, body)), None) => Ok((kind.as_str(), body)),
        (None, _) => Err(fault(
            "view_message_invalid",
            base,
            "The message is none of the kinds the protocol defines",
        )),
        _ => Err(fault(
            "view_message_invalid",
            base,
            "The message names more than one kind",
        )),
    }
}

/// A message the Provider sends the renderer.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ProviderMessage {
    UpdateComponents,
    UpdateDataModel,
    UpdateView,
    Replace,
}

impl ProviderMessage {
    /// Read `message`, which stands at `base` in the stream it came in, and hold it to the shape
    /// the catalog's `authored` table gives its kind.
    pub(crate) fn parse(
        catalog: &Catalog,
        message: &Value,
        base: &str,
    ) -> Result<Self, ViewViolation> {
        let (kind, body) = single_kind(message, catalog.authored_kinds(), base)?;
        if kind == "replace" {
            check_operations(catalog, body, &format!("{base}/{kind}"))?;
        }
        catalog.check_at(&format!("/authored/{kind}"), message, base)?;
        Ok(match kind {
            "update_components" => Self::UpdateComponents,
            "update_data_model" => Self::UpdateDataModel,
            "update_view" => Self::UpdateView,
            "replace" => Self::Replace,
            _ => {
                return Err(fault(
                    "view_catalog_invalid",
                    base,
                    "The catalog names a message kind this build does not apply",
                ));
            }
        })
    }
}

/// The rule of a replacement judged before its shape, so that it is refused by its own code:
/// what it carries are operations on the view, never another replacement.
fn check_operations(catalog: &Catalog, body: &Value, at: &str) -> Result<(), ViewViolation> {
    for (index, inner) in body["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let inner_at = format!("{at}/messages/{index}");
        if single_kind(inner, catalog.authored_kinds(), &inner_at)?.0 == "replace" {
            return Err(fault(
                "view_message_invalid",
                &inner_at,
                "A replacement carries only operations on the view",
            ));
        }
    }
    Ok(())
}

/// The kinds of the ordered messages a renderer sends: the entries of the catalog's `renderer`
/// table that are messages, as against the body of an action's request.
const REPORTS: [&str; 2] = ["edit", "fault"];

/// Holds a renderer's ordered message to the shape the catalog's `renderer` table gives `kind`,
/// and reads its body.
fn read_report<T: serde::de::DeserializeOwned>(
    catalog: &Catalog,
    kind: &str,
    message: &Value,
) -> Result<T, ViewViolation> {
    let (named, body) = single_kind(message, &REPORTS, "")?;
    if named != kind {
        return Err(fault(
            "view_message_invalid",
            "",
            "The message is not the kind it was read as",
        ));
    }
    catalog.check_at(&format!("/renderer/{kind}"), message, "")?;
    // What the catalog admits, the type holds, short of a whole number past what it counts to.
    T::deserialize(body).map_err(|_| {
        fault(
            "view_value_invalid",
            &format!("/{kind}"),
            "A number is beyond what the protocol counts to",
        )
    })
}

/// What a person changed, as a renderer reports it ahead of whatever the person does next:
/// `#/renderer/edit`.
#[derive(Debug, serde::Deserialize)]
pub(crate) struct EditReport {
    /// Where in the view's data model the person put `value`.
    pub(crate) path: String,
    pub(crate) value: Value,
    /// The last write of the Provider's the renderer had applied when the person made the edit.
    pub(crate) revision: u64,
    /// This edit's place among the viewer's own, counted up from one by the page.
    pub(crate) number: u64,
}

impl EditReport {
    pub(crate) fn parse(catalog: &Catalog, message: &Value) -> Result<Self, ViewViolation> {
        read_report(catalog, "edit", message)
    }

    /// The path of the edit a message reports, if it names one: what the person is told about
    /// when the rest of the report is unusable.
    #[cfg(any(test, all(feature = "web", feature = "template")))]
    pub(crate) fn path_of(message: &Value) -> Option<&str> {
        message.get("edit")?.get("path")?.as_str()
    }
}

/// What a renderer reports of itself, `#/renderer/fault`: a condition it met while reading or
/// drawing the view. It travels like an edit, as one ordered message, after every edit the person
/// made before it.
#[derive(Debug, serde::Deserialize)]
pub(crate) struct FaultReport {
    /// Whether the renderer can no longer show the view. After a fatal fault it shows only a
    /// notice and ignores everything the session sends.
    pub(crate) fatal: bool,
    /// One of `#/$defs/FaultCode`.
    pub(crate) code: String,
    /// A JSON Pointer to the place the renderer found it, in the message or replacement it was
    /// reading; empty when it concerns no place.
    pub(crate) path: String,
    pub(crate) message: String,
}

impl FaultReport {
    pub(crate) fn parse(catalog: &Catalog, message: &Value) -> Result<Self, ViewViolation> {
        read_report(catalog, "fault", message)
    }

    /// Whether a message that is not a readable fault report at least says the fault was fatal.
    pub(crate) fn said_fatal(message: &Value) -> bool {
        message
            .get("fault")
            .and_then(|body| body.get("fatal"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }
}

/// What a renderer reports when a person acts on a component: the action itself, which is the whole
/// of a request's body, `#/renderer/action`. Reading it is where its shape is judged.
pub(super) fn read_action<'a>(
    catalog: &Catalog,
    body: &'a Value,
) -> Result<&'a Value, ViewViolation> {
    catalog.check_at("/renderer/action", body, "")?;
    Ok(body)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use serde_json::json;

    fn catalog() -> &'static Catalog {
        super::super::validate::afui_catalog().unwrap()
    }

    /// The samples of every message, by who produces it, that a renderer and a session in any
    /// language check themselves against.
    fn samples() -> Value {
        serde_json::from_str(include_str!(
            "../../spec/afui-view-v1/conformance/protocol/messages.json"
        ))
        .unwrap()
    }

    fn refused(sample: &Value, fault: &ViewViolation) {
        assert_eq!(
            (fault.code, fault.path.as_str()),
            (
                sample["code"].as_str().unwrap(),
                sample["path"].as_str().unwrap()
            ),
            "{sample}"
        );
    }

    #[test]
    fn what_a_provider_writes_is_held_to_the_authored_table() {
        let samples = samples();
        let accepted = samples["authored"]["accepted"].as_array().unwrap();
        assert!(!accepted.is_empty());
        for message in accepted {
            ProviderMessage::parse(catalog(), message, "")
                .unwrap_or_else(|fault| panic!("{message}: {fault}"));
        }
        let refusals = samples["authored"]["refused"].as_array().unwrap();
        assert!(!refusals.is_empty());
        for sample in refusals {
            let fault = ProviderMessage::parse(catalog(), &sample["message"], "").unwrap_err();
            refused(sample, &fault);
        }
    }

    /// Every frame a session case says a viewer is handed or receives.
    fn session_frames(samples: &Value) -> Vec<Value> {
        let mut frames = Vec::new();
        for group in ["handover", "edits_refused"] {
            let cases = samples[group].as_array().unwrap();
            assert!(!cases.is_empty(), "{group}");
            for case in cases {
                for step in case["steps"].as_array().unwrap() {
                    frames.extend(step.get("frame").cloned());
                    frames.extend(step["frames"].as_array().into_iter().flatten().cloned());
                }
            }
        }
        frames
    }

    #[test]
    fn what_the_session_sends_is_held_to_the_session_table() {
        let document = super::super::validate::afui_catalog_v1().unwrap();
        let kinds: Vec<&String> = document["session"].as_object().unwrap().keys().collect();
        let frames = session_frames(&samples());
        for kind in ["replace", "update_data_model", "edits_refused"] {
            assert!(
                frames.iter().any(|frame| frame.get(kind).is_some()),
                "no sample of {kind}"
            );
        }
        for frame in &frames {
            let (kind, _) = single_kind(frame, &kinds, "").unwrap();
            catalog()
                .check_at(&format!("/session/{kind}"), frame, "")
                .unwrap_or_else(|fault| panic!("{frame}: {fault}"));
        }
        // What the session adds is the session's: an author's message lacks it.
        let unstamped = json!({"replace":{"messages":[]}});
        let fault = catalog()
            .check_at("/session/replace", &unstamped, "")
            .unwrap_err();
        assert_eq!(fault.path, "/replace/revision");
    }

    #[test]
    fn a_view_message_names_one_of_the_kinds_a_provider_sends() {
        for kind in [
            "callRendererFunction",
            "agentFunctionResponse",
            "rendererFunctionResponse",
            "callAgentFunction",
            "edits_refused",
            "edit",
        ] {
            let fault =
                ProviderMessage::parse(catalog(), &json!({kind: {"functionCallId":"c"}}), "/0")
                    .unwrap_err();
            assert_eq!(
                (fault.code, fault.path.as_str()),
                ("view_message_invalid", "/0"),
                "{kind}"
            );
        }
    }

    fn read(kind: &str, message: &Value) -> Result<(), ViewViolation> {
        match kind {
            "edit" => EditReport::parse(catalog(), message).map(|_| ()),
            "fault" => FaultReport::parse(catalog(), message).map(|_| ()),
            "action" => read_action(catalog(), message).map(|_| ()),
            other => panic!("no reading of {other}"),
        }
    }

    #[test]
    fn what_a_renderer_sends_is_held_to_the_renderer_table() {
        let samples = samples();
        let accepted = samples["renderer"]["accepted"].as_array().unwrap();
        for kind in ["edit", "fault", "action"] {
            assert!(
                accepted.iter().any(|sample| sample["kind"] == kind),
                "{kind}"
            );
        }
        for sample in accepted {
            read(sample["kind"].as_str().unwrap(), &sample["message"])
                .unwrap_or_else(|fault| panic!("{sample}: {fault}"));
        }
        for sample in samples["renderer"]["refused"].as_array().unwrap() {
            let fault = read(sample["kind"].as_str().unwrap(), &sample["message"]).unwrap_err();
            refused(sample, &fault);
        }
    }

    #[test]
    fn a_report_is_read_into_what_the_session_acts_on() {
        let edit = EditReport::parse(
            catalog(),
            &json!({"edit":{"path":"/a","value":null,"revision":3,"number":4}}),
        )
        .unwrap();
        assert_eq!(
            (edit.path.as_str(), &edit.value, edit.revision, edit.number),
            ("/a", &Value::Null, 3, 4)
        );
        let report = json!({"fault":{"fatal":true,"code":"view_validation_failed","path":"/messages/0","message":"m"}});
        let read = FaultReport::parse(catalog(), &report).unwrap();
        assert!(read.fatal);
        assert_eq!(
            (
                read.code.as_str(),
                read.path.as_str(),
                read.message.as_str()
            ),
            ("view_validation_failed", "/messages/0", "m")
        );
        let body = json!({"name":"save","source_component_id":"save","timestamp":"2026-11-28T10:00:00Z","context":{}});
        assert_eq!(read_action(catalog(), &body).unwrap(), &body);
        // A number the catalog admits but no counter holds is refused where it is.
        let huge = json!({"edit":{"path":"/a","value":1,"revision":1e30,"number":1}});
        let fault = EditReport::parse(catalog(), &huge).unwrap_err();
        assert_eq!(
            (fault.code, fault.path.as_str()),
            ("view_value_invalid", "/edit")
        );
        // What cannot be read still says, where it can, what the session needs to answer it.
        let mut garbled = report.clone();
        garbled["fault"]["code"] = json!(7);
        assert!(FaultReport::parse(catalog(), &garbled).is_err());
        assert!(FaultReport::said_fatal(&garbled));
        assert!(!FaultReport::said_fatal(&json!({"fault":{"fatal":"yes"}})));
        assert_eq!(
            EditReport::path_of(&json!({"edit":{"path":"/form/note"}})),
            Some("/form/note")
        );
    }
}
