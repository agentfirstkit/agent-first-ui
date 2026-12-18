//! The AFUI catalog and the judgement of a message stream against it.

use super::{message, schema, state};
use serde_json::Value;

/// A rule a view message broke: the stable word naming the rule, where it broke, and what was
/// wrong. Never the value that broke it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewViolation {
    /// The stable word naming the rule, for example `view_property_unknown`.
    pub code: &'static str,
    /// The JSON Pointer of the place, from the start of the stream or message that was checked.
    pub path: String,
    /// What is wrong there.
    pub message: String,
}

impl std::fmt::Display for ViewViolation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} ({}) at {}",
            self.message, self.code, self.path
        )
    }
}

impl std::error::Error for ViewViolation {}

/// The catalog a session validates against: the AFUI catalog, the only one there is, read once.
pub(super) fn afui_catalog() -> Result<&'static schema::Catalog, ViewViolation> {
    static CATALOG: std::sync::OnceLock<Result<schema::Catalog, ViewViolation>> =
        std::sync::OnceLock::new();
    CATALOG
        .get_or_init(|| {
            schema::Catalog::parse(&afui_catalog_v1()?).map_err(|reason| ViewViolation {
                code: "view_catalog_invalid",
                path: String::new(),
                message: format!("The catalog cannot be used: {reason}"),
            })
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// Judges the messages against the catalog: each message, with everything a replacement
/// carries, against the shape the catalog gives it.
pub(super) fn validate_resolved(
    catalog: &schema::Catalog,
    messages: &[Value],
) -> Result<(), ViewViolation> {
    for (i, message) in messages.iter().enumerate() {
        message::ProviderMessage::parse(catalog, message, &format!("/{i}"))?;
    }
    validate_data_models(messages)
}

/// Checks the content of one message.
pub(super) fn validate_frame(
    catalog: &schema::Catalog,
    frame: &Value,
    base: &str,
) -> Result<(), ViewViolation> {
    message::ProviderMessage::parse(catalog, frame, base).map(|_| ())
}

/// The messages of a stream with the replacements opened up: each operation with the path it
/// stands at.
fn operations(messages: &[Value]) -> Vec<(String, &Value)> {
    let mut found = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        match message
            .get("replace")
            .and_then(|body| body["messages"].as_array())
        {
            Some(inner) => found.extend(
                inner
                    .iter()
                    .enumerate()
                    .map(|(j, op)| (format!("/{index}/replace/messages/{j}"), op)),
            ),
            None => found.push((format!("/{index}"), message)),
        }
    }
    found
}

pub(crate) fn validate_data_models(messages: &[Value]) -> Result<(), ViewViolation> {
    use agent_first_data::{lint_field_value, lint_value};

    let options = agent_first_data::LintOptions::default();
    for (at, message) in operations(messages) {
        let Some(body) = message.get("update_data_model") else {
            continue;
        };
        let target = body["path"].as_str().unwrap_or("");
        let Some(value) = body.get("value") else {
            continue;
        };
        let findings = if let Some((_, segment)) = target.rsplit_once('/') {
            let key = segment.replace("~1", "/").replace("~0", "~");
            lint_field_value(&key, value, options)
        } else {
            lint_value(value, options)
        };
        let finding = findings.into_iter().next();
        if let Some(finding) = finding {
            return Err(ViewViolation {
                code: "view_data_model_invalid",
                path: format!("{at}/update_data_model/value{target}{}", finding.pointer),
                message: format!("{}: {}", finding.rule_id, finding.message),
            });
        }
    }
    Ok(())
}

/// Validates a complete view message stream using the AFUI catalog, as the stream of one view
/// that starts empty. A replacement in it must be whole.
pub fn validate_messages_v1(messages: &[Value]) -> Result<(), ViewViolation> {
    validate_resolved(afui_catalog()?, messages)?;
    // A stream may also be incremental fragments. A fragment can only validate sort state once
    // the model it sorts is there, so a message that cannot be applied is left to its own check.
    let mut view = state::Applier::new(state::ViewState::default());
    for message in messages {
        let _ = view.apply(message);
    }
    view.state().validate_table_sorts().map_err(|mut fault| {
        fault.path = format!("/dataModel{}", fault.path);
        fault
    })
}

/// A rule a view input broke, as the error a caller gets back.
#[cfg(all(feature = "web", feature = "template"))]
pub(super) fn view_invalid(fault: ViewViolation) -> crate::Error {
    crate::Error::ViewInvalid {
        code: fault.code.to_owned(),
        message: if fault.path.is_empty() {
            fault.message
        } else {
            format!("{} at {}", fault.message, fault.path)
        },
    }
}

/// The AFUI catalog: one self-contained file this crate maintains itself, loaded as it is.
pub fn afui_catalog_v1() -> Result<Value, ViewViolation> {
    serde_json::from_str(include_str!("../../spec/afui-view-v1/catalog.json")).map_err(|_| {
        ViewViolation {
            code: "view_catalog_invalid",
            path: String::new(),
            message: "Bundled catalog is invalid".to_owned(),
        }
    })
}

/// The `view` version this build draws and validates against, `major.minor`, as the catalog
/// file says it. It is the one place the version is written; the requirement a session makes,
/// what the web renderer declares it implements, and the version a template is held to all come
/// from here.
/// A catalog whose version cannot be read is reported as `0.0`, which no
/// renderer implements and no template is written for.
#[must_use]
pub fn catalog_version() -> crate::UiVersion {
    static VERSION: std::sync::OnceLock<crate::UiVersion> = std::sync::OnceLock::new();
    *VERSION.get_or_init(|| {
        afui_catalog_v1()
            .ok()
            .and_then(|catalog| catalog["version"].as_str()?.parse().ok())
            .unwrap_or(crate::UiVersion::new(0, 0))
    })
}

/// The catalog is written in a subset of JSON Schema draft 2020-12, with two formats of its own.
/// A standard validator that knows those formats must reach the same verdict on every message
/// the crate judges, so the catalog can be handed to any implementation as it is.
#[cfg(all(test, feature = "template"))]
#[allow(clippy::unwrap_used, clippy::panic)]
mod dialect {
    use super::*;

    /// A standard validator of the catalog's schema at `root`, such as `#/$defs/AuthoredMessage`.
    fn standard_at(root: &str) -> jsonschema::Validator {
        let mut document = afui_catalog_v1().unwrap();
        document["$ref"] = Value::String(root.to_owned());
        jsonschema::options()
            .should_validate_formats(true)
            .with_format("opaque-key", |text: &str| {
                crate::validate_key("component", text).is_ok()
            })
            .with_format("literal-key", |text: &str| {
                !text.starts_with('@') || text.starts_with("@@")
            })
            .build(&document)
            .unwrap()
    }

    fn standard() -> jsonschema::Validator {
        standard_at("#/$defs/AuthoredMessage")
    }

    /// Every message a conformance case sends a renderer.
    fn fixture_messages() -> Vec<(String, Value)> {
        let cases = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("spec/afui-view-v1/conformance/renderer/kept");
        let mut found = Vec::new();
        let mut entries: Vec<_> = std::fs::read_dir(cases).unwrap().flatten().collect();
        entries.sort_by_key(std::fs::DirEntry::path);
        for entry in entries {
            let case: Value =
                serde_json::from_str(&std::fs::read_to_string(entry.path()).unwrap()).unwrap();
            for (index, step) in case["steps"].as_array().into_iter().flatten().enumerate() {
                if step["op"] == "receive" && step.get("payload").is_some() {
                    found.push((
                        format!("{}#{index}", case["id"].as_str().unwrap_or_default()),
                        step["payload"].clone(),
                    ));
                }
            }
        }
        found
    }

    #[test]
    fn a_standard_validator_agrees_with_the_catalog_check() {
        // What a conformance case hands a renderer is what a session sends: `#/session`.
        let catalog = afui_catalog().unwrap();
        let document = afui_catalog_v1().unwrap();
        let kinds: Vec<&String> = document["session"].as_object().unwrap().keys().collect();
        let ours_of = |message: &Value| -> Option<String> {
            let named: Vec<&&String> = kinds
                .iter()
                .filter(|kind| message.get(kind.as_str()).is_some())
                .collect();
            match named.as_slice() {
                [kind] => catalog
                    .check_at(&format!("/session/{kind}"), message, "")
                    .err()
                    .map(|fault| fault.to_string()),
                _ => Some("names no single kind".to_owned()),
            }
        };
        let standard = standard_at("#/$defs/SessionMessage");
        let messages = fixture_messages();
        assert!(messages.len() > 100, "{}", messages.len());
        let mut disagreements = Vec::new();
        for (name, message) in &messages {
            let ours = ours_of(message);
            let theirs = standard
                .iter_errors(message)
                .next()
                .map(|error| error.to_string());
            if ours.is_some() != theirs.is_some() {
                disagreements.push(format!("{name}: crate {ours:?}, standard {theirs:?}"));
            }
        }
        assert!(disagreements.is_empty(), "{}", disagreements.join("\n"));
        // Agreement means something only if both refuse some of them.
        let refused = messages
            .iter()
            .filter(|(_, message)| ours_of(message).is_some())
            .count();
        assert!(refused >= 10, "{refused}");
    }

    #[test]
    fn the_catalog_formats_and_kinds_mean_the_same_to_a_standard_validator() {
        let catalog = afui_catalog().unwrap();
        let standard = standard();
        let text = |id: &str, text: Value| serde_json::json!({"update_components":{"components":[{"id":id,"component":"Text","text":text}]}});
        let replace = |messages: Value| serde_json::json!({"replace":{"messages":messages}});
        let refused = [
            text("Bad ID", Value::from("x")),
            text("root", serde_json::json!({"@path":"/a","@unknown":1})),
            replace(serde_json::json!([replace(serde_json::json!([]))])),
            serde_json::json!({"update_data_model":{"value":1},"update_view":{}}),
            serde_json::json!({"update_view":{"primary_action":""}}),
            serde_json::json!({"update_data_model":{"path":"/a"}}),
        ];
        for message in &refused {
            assert!(validate_frame(catalog, message, "").is_err(), "{message}");
            assert!(!standard.is_valid(message), "{message}");
        }
        let accepted = [
            text("Root", Value::from("x")),
            replace(serde_json::json!([{"update_view":{"content":["root"]}}])),
            serde_json::json!({"update_data_model":{"value":{"@@at":1}},"future_field":1}),
            // `null` is a literal value: a condition tests whether a path is unset with it.
            serde_json::json!({"update_components":{"components":[{"id":"root","component":"Text","text":"x",
                "visible":{"@call":"not","args":{"value":{"@call":"eq","args":{"left":{"@path":"/a"},"right":null}}}}}]}}),
        ];
        for message in &accepted {
            validate_frame(catalog, message, "").unwrap();
            assert!(standard.is_valid(message), "{message}");
        }
    }

    /// The message samples of every producer: a standard validator reads each with the union of
    /// its table and comes to the crate's verdict.
    #[test]
    fn a_standard_validator_reads_every_producers_messages_as_the_crate_does() {
        let samples: Value = serde_json::from_str(include_str!(
            "../../spec/afui-view-v1/conformance/protocol/messages.json"
        ))
        .unwrap();
        let authored = standard();
        for message in samples["authored"]["accepted"].as_array().unwrap() {
            assert!(authored.is_valid(message), "{message}");
        }
        for sample in samples["authored"]["refused"].as_array().unwrap() {
            assert!(!authored.is_valid(&sample["message"]), "{sample}");
        }
        let session = standard_at("#/$defs/SessionMessage");
        let mut frames = 0;
        for group in ["handover", "edits_refused"] {
            for case in samples[group].as_array().unwrap() {
                for step in case["steps"].as_array().unwrap() {
                    let given = step.get("frame").into_iter();
                    for frame in given.chain(step["frames"].as_array().into_iter().flatten()) {
                        frames += 1;
                        assert!(session.is_valid(frame), "{frame}");
                    }
                }
            }
        }
        assert!(frames > 0);
        // The session's additions are its own: the Provider's message without them is not one.
        assert!(!session.is_valid(&serde_json::json!({"replace":{"messages":[]}})));
        assert!(!session.is_valid(&serde_json::json!({"update_data_model":{"value":{}}})));
        let reports = standard_at("#/$defs/RendererMessage");
        let action = standard_at("#/renderer/action");
        let judge = |sample: &Value| match sample["kind"].as_str() {
            Some("action") => action.is_valid(&sample["message"]),
            _ => reports.is_valid(&sample["message"]),
        };
        for sample in samples["renderer"]["accepted"].as_array().unwrap() {
            assert!(judge(sample), "{sample}");
        }
        for sample in samples["renderer"]["refused"].as_array().unwrap() {
            assert!(!judge(sample), "{sample}");
        }
    }
}
