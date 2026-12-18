//! Discovery contract for a provider executable's `ui describe` subcommand.
//!
//! A tool declares here which surfaces it offers and how each is launched; a
//! host that launches tools reads the declaration and executes it. Both halves
//! live in this module: the parameter declarations and
//! [`ToolSurfaceEntry::launch_arguments`], which turns a person's parameter
//! selections into the arguments to launch with. A host calls it rather than
//! carrying its own reading of the flag templates, so every host launches a
//! tool the same way the tool's author tested it.

use crate::identifier::{validate_slug, validate_text};
use crate::{Error, Result, UiSessionMetadata, UiSurfaceDeclaration, UiVersion};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
};

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
pub struct ParameterChoice {
    pub label: String,
    #[serde(default)]
    pub value: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(untagged)]
pub enum FlagFormat {
    Single(String),
    Multiple(Vec<String>),
    Conditional {
        cases: Vec<FlagCase>,
        #[serde(default)]
        fallback: Vec<String>,
    },
}

/// The first case whose parameter selections match supplies the argument list.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
pub struct FlagCase {
    /// Every named parameter must match one of its listed effective values.
    pub when: std::collections::BTreeMap<String, Vec<serde_json::Value>>,
    pub args: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
pub struct LaunchParameter {
    pub label: String,
    #[serde(default)]
    pub flag: Option<FlagFormat>,
    #[serde(default)]
    pub default: Option<serde_json::Value>,
    #[serde(default)]
    pub allow_custom: Option<bool>,
    #[serde(default)]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub choices: Vec<ParameterChoice>,
}

/// Whether opening the surface only displays it or hands back a decision.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[schemars(with = "String")]
pub enum SurfaceShape {
    Decide,
    #[default]
    #[serde(other)]
    Watch,
}

/// One surface a tool offers: the business UI it is, how to launch it, and
/// the declaration the session it starts will carry.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, JsonSchema)]
pub struct ToolSurfaceEntry {
    /// The surface's `ui_kind_slug`: with the manifest's `provider_slug`, the same
    /// pair the session it starts registers under and its frontend overrides
    /// are found by.
    #[schemars(extend("format" = "slug"))]
    pub ui_kind_slug: String,
    pub title: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub shape: SurfaceShape,
    #[serde(default)]
    pub arguments: Vec<String>,
    #[serde(default)]
    pub parameters: BTreeMap<String, LaunchParameter>,
    /// The declaration the session carries: its render contract, panels and
    /// focus keys.
    pub declaration: UiSurfaceDeclaration,
}

/// The tool manifest version this build reads and writes.
pub const TOOL_MANIFEST_VERSION: UiVersion = UiVersion::new(1, 0);

/// Transports supported by every managed surface this tool declares.
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
pub struct HostedTransports {
    #[serde(default)]
    pub unix: bool,
}

/// What a tool's `ui describe` answers: the Provider it is and the surfaces
/// it offers.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, JsonSchema)]
pub struct ToolManifest {
    /// The manifest version the tool wrote, `major.minor`. A reader handles a
    /// manifest whose version its own satisfies.
    pub schema_version: UiVersion,
    /// The Provider every surface of the tool belongs to.
    #[schemars(extend("format" = "slug"))]
    pub provider_slug: String,
    #[serde(default)]
    pub tool_version: Option<String>,
    #[serde(default = "available")]
    pub available: bool,
    #[serde(default)]
    pub unavailable_reason: Option<String>,
    #[serde(default)]
    pub surfaces: Vec<ToolSurfaceEntry>,
    #[serde(default)]
    pub hosted_transports: HostedTransports,
}

const fn available() -> bool {
    true
}

impl ToolManifest {
    /// A manifest for `provider_slug`, available, offering no surface yet.
    #[must_use]
    pub fn new(provider_slug: impl Into<String>) -> Self {
        Self {
            schema_version: TOOL_MANIFEST_VERSION,
            provider_slug: provider_slug.into(),
            tool_version: None,
            available: available(),
            unavailable_reason: None,
            surfaces: Vec::new(),
            hosted_transports: HostedTransports::default(),
        }
    }

    /// Check that this build reads the manifest's version, that the
    /// `provider_slug` and every `ui_kind_slug` are slugs, each `ui_kind_slug` named
    /// once, every title is text, and every declaration is valid.
    pub fn validate(&self) -> Result<()> {
        if !TOOL_MANIFEST_VERSION.satisfies(self.schema_version) {
            return Err(Error::ContractUnsupported {
                contract: "tool_manifest",
                requires: self.schema_version,
                implemented: TOOL_MANIFEST_VERSION,
            });
        }
        validate_slug("provider_slug", &self.provider_slug)?;
        let mut kinds = BTreeSet::new();
        for surface in &self.surfaces {
            validate_slug("ui_kind_slug", &surface.ui_kind_slug)?;
            if !kinds.insert(&surface.ui_kind_slug) {
                return Err(Error::Duplicate {
                    field: "ui_kind_slug",
                    value: surface.ui_kind_slug.clone(),
                });
            }
            validate_text("surface_title", &surface.title)?;
            surface.declaration.validate()?;
        }
        Ok(())
    }

    /// The surface a session started from this tool is, checked against what
    /// the manifest declared for it.
    ///
    /// A host calls this when a session it launched from the manifest appears
    /// in the registry. The session's `(provider_slug, ui_kind_slug)` has to name a
    /// surface of this manifest, the pair its frontend overrides are found by
    /// too, and the session's declaration has to be the one declared: the
    /// render contract the host chose a renderer by and the panels it offered
    /// are then the ones the session carries.
    pub fn surface_for(&self, session: &UiSessionMetadata) -> Result<&ToolSurfaceEntry> {
        if session.provider_slug != self.provider_slug {
            return Err(Error::Undeclared {
                field: "provider_slug",
                value: session.provider_slug.clone(),
            });
        }
        let surface = self
            .surfaces
            .iter()
            .find(|surface| surface.ui_kind_slug == session.ui_kind_slug)
            .ok_or_else(|| Error::Undeclared {
                field: "ui_kind_slug",
                value: session.ui_kind_slug.clone(),
            })?;
        if session.declaration.as_ref() != Some(&surface.declaration) {
            return Err(Error::DeclarationMismatch {
                provider_slug: session.provider_slug.clone(),
                ui_kind_slug: session.ui_kind_slug.clone(),
            });
        }
        Ok(surface)
    }

    pub fn write_stdout(
        &self,
    ) -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.validate()?;
        let mut stdout = std::io::stdout().lock();
        serde_json::to_writer(&mut stdout, self)?;
        stdout.write_all(b"\n")?;
        stdout.flush()?;
        Ok(())
    }
}

/// The placeholder a flag template substitutes the parameter's value for.
const VALUE: &str = "{value}";

impl ToolSurfaceEntry {
    /// The arguments that launch this surface with `selections`: its own
    /// `arguments`, then each parameter's, in parameter-name order. The host
    /// appends them to the tool's command and its Provider-wide arguments.
    ///
    /// A parameter's effective value is its selection, or else its default;
    /// one with neither, `null` or `false` adds nothing. A value that is not a
    /// string is written as JSON (`true`, `3`). With the flag:
    ///
    /// - none: the value alone, unless the value is `true`, which with no flag
    ///   has nothing to switch on;
    /// - a single template with `{value}`: the template with the value put in;
    /// - a single template without it: the template, then the value, or the
    ///   template alone when the value is `true` or empty;
    /// - several templates: each, with the value put in;
    /// - conditional: the `args` of the first case each of whose `when`
    ///   parameters has an effective value among those listed (no effective
    ///   value counts as `null`), or else `fallback`, each with the value put
    ///   in.
    ///
    /// An empty string adds nothing except to a single template without
    /// `{value}`. A selection naming no declared parameter is refused.
    pub fn launch_arguments(
        &self,
        selections: &BTreeMap<String, serde_json::Value>,
    ) -> Result<Vec<String>> {
        if let Some(name) = selections
            .keys()
            .find(|name| !self.parameters.contains_key(*name))
        {
            return Err(Error::Undeclared {
                field: "parameter",
                value: name.clone(),
            });
        }
        let effective = |name: &str| {
            selections
                .get(name)
                .or_else(|| self.parameters.get(name)?.default.as_ref())
        };
        let mut argv = self.arguments.clone();
        for (name, parameter) in &self.parameters {
            let value = match effective(name) {
                None | Some(serde_json::Value::Null | serde_json::Value::Bool(false)) => continue,
                Some(value) => value,
            };
            let switch = *value == serde_json::Value::Bool(true);
            let text = match value {
                serde_json::Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            let put = |template: &String| template.replace(VALUE, &text);
            match &parameter.flag {
                Some(FlagFormat::Single(template)) if !template.contains(VALUE) => {
                    argv.push(template.clone());
                    if !switch && !text.is_empty() {
                        argv.push(text);
                    }
                }
                _ if text.is_empty() => {}
                None if switch => {}
                None => argv.push(text),
                Some(FlagFormat::Single(template)) => argv.push(put(template)),
                Some(FlagFormat::Multiple(templates)) => argv.extend(templates.iter().map(put)),
                Some(FlagFormat::Conditional { cases, fallback }) => {
                    let case = cases.iter().find(|case| {
                        case.when.iter().all(|(other, allowed)| {
                            let have = effective(other).unwrap_or(&serde_json::Value::Null);
                            allowed.contains(have)
                        })
                    });
                    let templates = case.map_or(fallback, |case| &case.args);
                    argv.extend(templates.iter().map(put));
                }
            }
        }
        Ok(argv)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn transport_support_is_explicit_and_extensible() {
        let mut value = serde_json::to_value(ToolManifest::new("reviewer")).unwrap();
        value.as_object_mut().unwrap().remove("hosted_transports");
        assert!(
            !serde_json::from_value::<ToolManifest>(value.clone())
                .unwrap()
                .hosted_transports
                .unix
        );
        value["hosted_transports"] = serde_json::json!({"unix": true, "future": true});
        assert!(
            serde_json::from_value::<ToolManifest>(value)
                .unwrap()
                .hosted_transports
                .unix
        );
    }

    fn manifest() -> ToolManifest {
        serde_json::from_value(json!({
            "schema_version": "1.0",
            "provider_slug": "inspector",
            "surfaces": [{
                "ui_kind_slug": "review", "title": "Review", "shape": "future", "extra": 42,
                "declaration": {"contract": "afui.view", "requires": {"version": "1.0"},
                    "default_panel": "queue", "panels": [{"id": "queue", "title": "Queue"}]}
            }],
            "future": true
        }))
        .unwrap()
    }

    #[test]
    fn a_manifest_names_its_provider_and_each_surface_once() {
        let mut manifest = manifest();
        assert_eq!(manifest.surfaces[0].shape, SurfaceShape::Watch);
        assert!(manifest.available);
        manifest.validate().unwrap();
        manifest.surfaces.push(manifest.surfaces[0].clone());
        assert!(matches!(
            manifest.validate(),
            Err(Error::Duplicate {
                field: "ui_kind_slug",
                ..
            })
        ));
        manifest.surfaces.pop();
        manifest.surfaces[0].title.clear();
        assert!(matches!(
            manifest.validate(),
            Err(Error::InvalidText {
                field: "surface_title",
                ..
            })
        ));
        let mut manifest = self::manifest();
        manifest.surfaces[0].ui_kind_slug = "Bad Review".into();
        assert!(matches!(
            manifest.validate(),
            Err(Error::InvalidSlug {
                field: "ui_kind_slug",
                ..
            })
        ));
        let mut manifest = self::manifest();
        manifest.provider_slug = "../inspector".into();
        assert!(matches!(
            manifest.validate(),
            Err(Error::InvalidSlug {
                field: "provider_slug",
                ..
            })
        ));
    }

    #[test]
    fn a_manifest_is_read_by_a_build_whose_version_satisfies_its_own() {
        let mut manifest = manifest();
        manifest.schema_version = UiVersion::new(1, 1);
        assert!(matches!(
            manifest.validate(),
            Err(Error::ContractUnsupported {
                contract: "tool_manifest",
                ..
            })
        ));
        assert!(
            serde_json::from_value::<ToolManifest>(
                json!({"schema_version": 1, "provider_slug": "a"})
            )
            .is_err()
        );
        let written = serde_json::to_value(ToolManifest::new("inspector")).unwrap();
        assert_eq!(written["schema_version"], "1.0");
    }

    fn session(provider_slug: &str, ui_kind_slug: &str) -> UiSessionMetadata {
        UiSessionMetadata {
            provider_slug: provider_slug.into(),
            ui_kind_slug: ui_kind_slug.into(),
            declaration: Some(manifest().surfaces[0].declaration.clone()),
            view: None,
            session_id: crate::UiSessionId("0".repeat(32)),
            context: None,
        }
    }

    #[test]
    fn a_session_is_the_surface_its_provider_and_ui_kind_name_with_the_declared_declaration() {
        let manifest = manifest();
        assert_eq!(
            manifest
                .surface_for(&session("inspector", "review"))
                .unwrap()
                .ui_kind_slug,
            "review"
        );
        assert!(matches!(
            manifest.surface_for(&session("console", "review")),
            Err(Error::Undeclared {
                field: "provider_slug",
                ..
            })
        ));
        assert!(matches!(
            manifest.surface_for(&session("inspector", "audit")),
            Err(Error::Undeclared {
                field: "ui_kind_slug",
                ..
            })
        ));
        let mut other = session("inspector", "review");
        if let Some(declaration) = other.declaration.as_mut() {
            declaration.contract = "inspector.table".into();
        }
        assert!(matches!(
            manifest.surface_for(&other),
            Err(Error::DeclarationMismatch { .. })
        ));
        other.declaration = None;
        assert!(matches!(
            manifest.surface_for(&other),
            Err(Error::DeclarationMismatch { .. })
        ));
    }

    fn parameter(flag: Option<FlagFormat>, default: Option<Value>) -> LaunchParameter {
        LaunchParameter {
            label: "Parameter".into(),
            flag,
            default,
            allow_custom: None,
            placeholder: None,
            choices: Vec::new(),
        }
    }

    fn entry(parameters: Vec<(&str, LaunchParameter)>) -> ToolSurfaceEntry {
        let mut entry = manifest().surfaces.remove(0);
        entry.arguments = vec!["ui".into(), "review".into()];
        entry.parameters = parameters
            .into_iter()
            .map(|(name, parameter)| (name.to_owned(), parameter))
            .collect();
        entry
    }

    fn launch(entry: &ToolSurfaceEntry, selections: Value) -> Vec<String> {
        let selections: BTreeMap<String, Value> = serde_json::from_value(selections).unwrap();
        let argv = entry.launch_arguments(&selections).unwrap();
        assert_eq!(argv[..2], ["ui", "review"]);
        argv[2..].to_vec()
    }

    fn single(template: &str) -> Option<FlagFormat> {
        Some(FlagFormat::Single(template.into()))
    }

    #[test]
    fn the_effective_value_is_the_selection_or_else_the_default() {
        let entry = entry(vec![(
            "limit",
            parameter(single("--limit"), Some(json!(10))),
        )]);
        assert_eq!(launch(&entry, json!({})), ["--limit", "10"]);
        assert_eq!(launch(&entry, json!({"limit": 3})), ["--limit", "3"]);
        let entry = self::entry(vec![("limit", parameter(single("--limit"), None))]);
        assert!(launch(&entry, json!({})).is_empty());
    }

    #[test]
    fn null_and_false_add_nothing_and_true_adds_the_flag_alone() {
        let entry = entry(vec![
            ("all", parameter(single("--all"), Some(json!(true)))),
            ("bare", parameter(None, Some(json!(true)))),
        ]);
        assert_eq!(launch(&entry, json!({})), ["--all"]);
        assert!(launch(&entry, json!({"all": false})).is_empty());
        assert!(launch(&entry, json!({"all": null})).is_empty());
    }

    #[test]
    fn a_single_template_puts_the_value_in_or_is_followed_by_it() {
        let entry = entry(vec![
            ("a_format", parameter(single("--format={value}"), None)),
            ("b_title", parameter(single("--title"), None)),
        ]);
        assert_eq!(
            launch(&entry, json!({"a_format": "json", "b_title": "Q3 plan"})),
            ["--format=json", "--title", "Q3 plan"]
        );
        assert_eq!(launch(&entry, json!({"b_title": ""})), ["--title"]);
        assert!(launch(&entry, json!({"a_format": ""})).is_empty());
        assert_eq!(
            launch(&entry, json!({"a_format": {"rows": 2}})),
            [r#"--format={"rows":2}"#]
        );
    }

    #[test]
    fn several_templates_each_take_the_value() {
        let entry = entry(vec![(
            "scope",
            parameter(
                Some(FlagFormat::Multiple(vec![
                    "--scope".into(),
                    "{value}".into(),
                    "--label=scope-{value}".into(),
                ])),
                None,
            ),
        )]);
        assert_eq!(
            launch(&entry, json!({"scope": "inbox"})),
            ["--scope", "inbox", "--label=scope-inbox"]
        );
        assert!(launch(&entry, json!({"scope": ""})).is_empty());
    }

    #[test]
    fn a_conditional_flag_takes_the_first_matching_case_or_the_fallback() {
        let conditional = FlagFormat::Conditional {
            cases: vec![
                FlagCase {
                    when: [("mode".to_owned(), vec![json!("remote")])].into(),
                    args: vec!["--remote".into(), "{value}".into()],
                },
                FlagCase {
                    when: [
                        ("mode".to_owned(), vec![json!("local"), Value::Null]),
                        ("verbose".to_owned(), vec![json!(true)]),
                    ]
                    .into(),
                    args: vec!["--path={value}".into(), "--verbose".into()],
                },
            ],
            fallback: vec!["--path={value}".into()],
        };
        let entry = entry(vec![
            ("mode", parameter(None, None)),
            ("target", parameter(Some(conditional), None)),
            ("verbose", parameter(None, Some(json!(false)))),
        ]);
        assert_eq!(
            launch(&entry, json!({"mode": "remote", "target": "host"})),
            ["remote", "--remote", "host"]
        );
        assert_eq!(
            launch(&entry, json!({"target": "a", "verbose": true})),
            ["--path=a", "--verbose"]
        );
        assert_eq!(launch(&entry, json!({"target": "a"})), ["--path=a"]);
    }

    #[test]
    fn no_flag_passes_the_bare_value_and_a_selection_must_be_declared() {
        let entry = entry(vec![("file", parameter(None, None))]);
        assert_eq!(launch(&entry, json!({"file": "a.txt"})), ["a.txt"]);
        assert_eq!(launch(&entry, json!({"file": 7})), ["7"]);
        assert!(launch(&entry, json!({"file": ""})).is_empty());
        let selections = [("other".to_owned(), json!("x"))].into();
        assert!(matches!(
            entry.launch_arguments(&selections),
            Err(Error::Undeclared {
                field: "parameter",
                ..
            })
        ));
    }
}
