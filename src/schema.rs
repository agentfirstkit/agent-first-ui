//! The offline AFUI document contracts.

use std::path::Path;
use std::sync::OnceLock;

use agent_first_data::schema::{Findings, Schema, SchemaRegistry, SchemaViolation};
use serde_json::Value;

pub(crate) const FRONTEND_ID: &str =
    "https://agentfirstkit.com/spec/agent-first-ui/frontend-manifest-v1.schema.json";

#[cfg(feature = "template")]
const TEMPLATE_ID: &str =
    "https://agentfirstkit.com/spec/agent-first-ui/template-manifest-v1.schema.json";
pub(crate) const CONFIG_ID: &str =
    "https://agentfirstkit.com/spec/agent-first-ui/config-v1.schema.json";
pub(crate) const THEME_ID: &str =
    "https://agentfirstkit.com/spec/agent-first-ui/theme-v1.schema.json";

#[cfg(all(feature = "web", feature = "cli"))]
pub(crate) const LAUNCH_ID: &str =
    "https://agentfirstkit.com/spec/agent-first-ui/afui-script-v1/launch-configuration.schema.json";

/// Compose the AFUI schemas available in this build with a tool's own registry.
pub fn schema_registry() -> Result<SchemaRegistry, SchemaViolation> {
    registry_from(false)
}

/// Schema generation entry point used by the published spec checker.
#[doc(hidden)]
pub fn generated_schema_registry() -> Result<SchemaRegistry, SchemaViolation> {
    registry_from(true)
}

fn registry_from(generate: bool) -> Result<SchemaRegistry, SchemaViolation> {
    let mut registry = SchemaRegistry::new().with(
        published::<crate::FrontendManifest>(
            generate,
            FRONTEND_ID,
            include_str!("../spec/frontend-manifest-v1.schema.json"),
        )?
        .matching_path(|path| named(path, "frontend.json"))
        .check(check_frontend),
    )?;
    #[cfg(feature = "template")]
    registry.register(
        published::<crate::template::TemplateManifest>(
            generate,
            TEMPLATE_ID,
            include_str!("../spec/template-manifest-v1.schema.json"),
        )?
        .matching_path(|path| named(path, "template.json"))
        .check(check_template),
    )?;
    {
        registry.register(
            published::<crate::UiSettings>(
                generate,
                CONFIG_ID,
                include_str!("../spec/config-v1.schema.json"),
            )?
            .path(".afui/config.json")?
            .path("afui/config.json")?
            .fingerprint(|value| has_any(value, &["attention", "browser_binary_path"]))
            .check(check_config),
        )?;
    }
    registry.register(
        published::<crate::theme::Theme>(
            generate,
            THEME_ID,
            include_str!("../spec/theme-v1.schema.json"),
        )?
        .matching_path(theme_path)
        .fingerprint(|value| {
            has_any(
                value,
                &[
                    "colors",
                    "font",
                    "density",
                    "text",
                    "space",
                    "shape",
                    "control",
                    "collection",
                    "form",
                ],
            )
        })
        .check(check_theme),
    )?;
    {
        registry.register(
            published::<crate::view::ShowRequest>(
                generate,
                "https://agentfirstkit.com/spec/agent-first-ui/show-request-v1.schema.json",
                include_str!("../spec/show-request-v1.schema.json"),
            )?
            .check(check_show),
        )?;
        registry.register(
            published::<Vec<serde_json::Map<String, Value>>>(
                generate,
                "https://agentfirstkit.com/spec/agent-first-ui/view-messages-v1.schema.json",
                include_str!("../spec/view-messages-v1.schema.json"),
            )?
            .fingerprint(view_messages)
            .check(|value| check_messages(value, "")),
        )?;
    }
    registry.register(
        published::<crate::tool_manifest::ToolManifest>(
            generate,
            "https://agentfirstkit.com/spec/agent-first-ui/tool-manifest-v1.schema.json",
            include_str!("../spec/tool-manifest-v1.schema.json"),
        )?
        .check(check_tool),
    )?;
    #[cfg(all(feature = "web", feature = "cli"))]
    if !generate {
        registry.register(
            Schema::from_json(include_str!(
                "../spec/afui-script-v1/launch-configuration.schema.json"
            ))?
            .check(crate::commands::check_launch_schema),
        )?;
    }
    Ok(registry)
}

fn published<T: schemars::JsonSchema>(
    generate: bool,
    id: &str,
    embedded: &str,
) -> Result<Schema, SchemaViolation> {
    if generate {
        Schema::of::<T>(id)
    } else {
        Schema::from_json(embedded)
    }
}

fn named(path: &Path, name: &str) -> bool {
    path.file_name().is_some_and(|file| file == name)
}

fn has_any(value: &Value, keys: &[&str]) -> bool {
    keys.iter().any(|key| value.get(key).is_some())
}

fn typed<T: serde::de::DeserializeOwned>(value: &Value) -> Result<T, SchemaViolation> {
    T::deserialize(value)
        .map_err(|_| SchemaViolation::new("schema_decode_failed", "", "Document cannot be decoded"))
}

fn check_frontend(value: &Value) -> Findings {
    (|| {
        let frontend: crate::FrontendManifest = typed(value)?;
        crate::validate_key("frontend_id", &frontend.frontend_id).map_err(|_| {
            SchemaViolation::new(
                "frontend_id_invalid",
                "/frontend_id",
                "Expected an opaque protocol key",
            )
        })
    })()
    .err()
    .into_iter()
    .collect()
}

fn check_tool(value: &Value) -> Findings {
    (|| {
        let manifest: crate::tool_manifest::ToolManifest = typed(value)?;
        manifest.validate().map_err(|_| {
            SchemaViolation::new(
                "tool_manifest_invalid",
                "",
                "Invalid tool manifest version, slug, or surface declaration",
            )
        })
    })()
    .err()
    .into_iter()
    .collect()
}

#[cfg(feature = "template")]
fn check_template(value: &Value) -> Findings {
    use crate::template::supported_view_version;

    let mut findings = Vec::new();
    if !value["contract"]["name"]
        .as_str()
        .is_some_and(|name| crate::validate_key("contract", name).is_ok())
    {
        findings.push(SchemaViolation::new(
            "template_contract_invalid",
            "/contract/name",
            "Expected an opaque contract name",
        ));
    }
    if !value["view"]
        .as_str()
        .and_then(|version| version.parse().ok())
        .is_some_and(|version| supported_view_version().satisfies(version))
    {
        findings.push(SchemaViolation::new(
            "view_version_unsupported",
            "/view",
            "Unsupported View version",
        ));
    }
    findings
}

fn check_config(value: &Value) -> Findings {
    (|| {
        let config: crate::UiSettings = typed(value)?;
        if config.browser_binary_path.is_some_and(|path| {
            path.as_os_str().is_empty() || path.to_string_lossy().contains('\0')
        }) {
            return Err(SchemaViolation::new(
                "config_path_invalid",
                "/browser_binary_path",
                "Expected a nonempty browser path without NUL",
            ));
        }
        Ok(())
    })()
    .err()
    .into_iter()
    .collect()
}

fn theme_path(path: &Path) -> bool {
    named(path, "theme.json")
        || path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with(".theme.json"))
        || (path
            .extension()
            .is_some_and(|extension| extension == "json")
            && path.parent().is_some_and(|parent| named(parent, "themes")))
}

fn check_theme(value: &Value) -> Findings {
    use crate::theme::{RoleKind, role_kind};

    let mut findings = Vec::new();
    for scheme in ["light", "dark"] {
        for (group, kind) in [
            ("opaque", RoleKind::Opaque),
            ("overlays", RoleKind::Overlay),
        ] {
            let prefix = format!("/colors/pins/{scheme}/{group}");
            if let Some(pins) = value.pointer(&prefix).and_then(Value::as_object) {
                for role in pins.keys().filter(|role| role_kind(role) != Some(kind)) {
                    let role = role.replace('~', "~0").replace('/', "~1");
                    findings.push(SchemaViolation::new(
                        "theme_role_invalid",
                        format!("{prefix}/{role}"),
                        "Unknown color role or wrong role group",
                    ));
                }
            }
        }
    }
    findings
}

fn view_messages(value: &Value) -> bool {
    value.as_array().is_some_and(|messages| {
        messages.iter().any(|message| {
            [
                "update_components",
                "update_data_model",
                "update_view",
                "replace",
            ]
            .iter()
            .any(|key| message.get(key).is_some())
        })
    })
}

fn check_show(value: &Value) -> Findings {
    let request: crate::view::ShowRequest = match typed(value) {
        Ok(request) => request,
        Err(error) => return vec![error],
    };
    if let Err(code) = request.validate(value.to_string().len()) {
        return vec![SchemaViolation::new(code, "", "Invalid show request")];
    }
    check_messages(&value["messages"], "/messages")
}

fn check_messages(value: &Value, prefix: &str) -> Findings {
    let Some(messages) = value.as_array() else {
        return vec![SchemaViolation::new(
            "view_messages_invalid",
            prefix,
            "Expected an array of View messages",
        )];
    };
    crate::view::validate_messages_v1(messages)
        .err()
        .map(|error| {
            SchemaViolation::new(error.code, format!("{prefix}{}", error.path), error.message)
        })
        .into_iter()
        .collect()
}

pub(crate) fn cached_registry() -> Result<&'static SchemaRegistry, SchemaViolation> {
    static REGISTRY: OnceLock<Result<SchemaRegistry, SchemaViolation>> = OnceLock::new();
    REGISTRY
        .get_or_init(schema_registry)
        .as_ref()
        .map_err(Clone::clone)
}

pub(crate) fn selected(id: &str) -> Result<&'static Schema, SchemaViolation> {
    cached_registry()?.validator_for(id).ok_or_else(|| {
        SchemaViolation::new(
            "schema_unknown",
            "/$schema",
            "Missing AFUI schema registration",
        )
    })
}

#[derive(Debug)]
pub(crate) enum LocalDecodeError {
    Json(serde_json::Error),
    Findings(Findings),
}

pub(crate) fn decode_local<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
    id: &str,
) -> Result<T, LocalDecodeError> {
    let value = serde_json::from_slice(bytes).map_err(LocalDecodeError::Json)?;
    let schema = selected(id).map_err(|finding| LocalDecodeError::Findings(vec![finding]))?;
    schema.decode(&value).map_err(LocalDecodeError::Findings)
}

#[cfg(all(feature = "web", feature = "cli"))]
pub(crate) fn decode_local_value<T: serde::de::DeserializeOwned>(
    value: &Value,
    id: &str,
) -> Result<T, String> {
    selected(id)
        .map_err(|error| error.to_string())?
        .decode(value)
        .map_err(|findings| {
            findings
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ")
        })
}

#[cfg(feature = "template")]
pub(crate) fn decode_template_manifest(
    bytes: &[u8],
) -> Result<crate::template::TemplateManifest, crate::template::TemplateError> {
    use crate::template::TemplateError;

    let invalid = |message: &str| TemplateError::new("template_invalid", message);
    let value: Value =
        serde_json::from_slice(bytes).map_err(|_| invalid("template.json is not valid JSON"))?;
    selected(TEMPLATE_ID)
        .map_err(|error| TemplateError::new(&error.code, error.message).at(error.pointer))?
        .decode(&value)
        .map_err(|findings| {
            findings.first().map_or_else(
                || invalid("Invalid template document"),
                |finding| TemplateError::new(&finding.code, &finding.message).at(&finding.pointer),
            )
        })
}

#[cfg(test)]
#[allow(clippy::panic)]
mod local_decode_tests {
    #[test]
    fn local_decode_preserves_all_findings_and_pointers() {
        let source = br#"{"frontend_id":42,"ui_api_version":"invalid","extra":true}"#;
        let error = crate::frontend::parse_frontend_manifest(source)
            .expect_err("invalid frontend manifest");
        assert_eq!(error.kind().as_str(), "frontend_unreadable");
        let crate::Error::PackManifest { findings, .. } = error else {
            panic!("expected schema findings");
        };
        assert!(findings.len() >= 2, "{findings:?}");
        assert!(
            findings
                .iter()
                .all(|finding| finding.pointer.starts_with('/'))
        );
    }
}
