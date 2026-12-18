//! A template turns the data a caller has into the View a person is shown.
//!
//! A template is a directory: `template.json` names its contract and the View
//! version it is written for, `request.json.j2` renders the caller's data into a
//! [`ShowRequest`], and the optional files check the input, check what a person
//! submits, shape the result, and write the snapshot. What the template
//! renders then passes every check a hand-written request does, so a template
//! can do exactly what a caller writing View directly could.

use std::collections::BTreeMap;
use std::path::Path;

use minijinja::{AutoEscape, Environment, UndefinedBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::TemplateContract;
use crate::view::{ShowRequest, validate_messages_v1};

#[cfg(feature = "web")]
mod binding;
use crate::Outcome;
#[cfg(feature = "web")]
pub use binding::ActiveTemplate;
/// How a session started from a template ended with an action.
#[derive(Debug, Clone, PartialEq)]
pub struct ShowOutcome {
    /// The contract the template declared; a caller dispatches on it.
    pub contract: TemplateContract,
    /// The action that ended the session, as the page reported it.
    pub action: Value,
    /// What the template made of it: `result.json.j2` rendered with the data and the action,
    /// or the action's context when the template has none.
    pub result: Value,
}

/// What the caller learns of an action: the page's own names for it, in the protocol's casing.
fn action_view(action: &Value) -> Value {
    json!({
        "name": action.get("name").and_then(Value::as_str).unwrap_or_default(),
        "source_component_id": action.get("source_component_id"),
        "context": action.get("context").cloned().unwrap_or(Value::Null),
    })
}

pub fn show_result(outcome: Outcome<ShowOutcome>) -> Value {
    match outcome {
        Outcome::Completed(done) => json!({
            "code": "show_completed",
            "contract": done.contract,
            "action": action_view(&done.action),
            "result": done.result,
        }),
        Outcome::Closed => json!({"code": "show_closed"}),
        Outcome::Expired => json!({"code": "show_expired"}),
    }
}

/// The `view` version this build renders and validates, `major.minor`, as the catalog says it. A
/// template declares the version it is written for, and is held to this one.
#[must_use]
pub fn supported_view_version() -> crate::UiVersion {
    crate::view::catalog_version()
}

const MANIFEST: &str = "template.json";
const INPUT_SCHEMA: &str = "input.schema.json";
const REQUEST: &str = "request.json.j2";
const SUBMIT_SCHEMA: &str = "submit.schema.json.j2";
const RESULT: &str = "result.json.j2";
const SNAPSHOT: &str = "snapshot.html.j2";
const FILES: [&str; 6] = [
    MANIFEST,
    INPUT_SCHEMA,
    REQUEST,
    SUBMIT_SCHEMA,
    RESULT,
    SNAPSHOT,
];

/// Why a template could not be found, read or rendered.
///
/// `code` is stable and written for a caller to branch on: `template_*` for the
/// template itself, `data_invalid` for input it refuses, `view_*` for what it
/// rendered. Neither `message` nor `path` carries a value from the data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateError {
    pub code: String,
    pub message: String,
    /// A JSON Pointer to the part of the input or output at fault.
    pub path: Option<String>,
}

impl TemplateError {
    #[must_use]
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
            path: None,
        }
    }

    #[must_use]
    pub fn at(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }
}

impl std::fmt::Display for TemplateError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for TemplateError {}

/// What a template may be called: a slug, because the name is a
/// directory and a path segment before it is anything else.
fn template_address(template_slug: &str) -> Result<crate::pack::PackAddress, TemplateError> {
    crate::pack::PackAddress::template(template_slug).map_err(|_| {
        TemplateError::new(
            "template_name_invalid",
            "a template name must be a valid path slug",
        )
    })
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct TemplateManifest {
    pub(crate) contract: TemplateContract,
    pub(crate) view: crate::UiVersion,
}

/// A loaded template.
#[derive(Debug, Clone)]
pub struct Template {
    template_slug: Option<String>,
    contract: TemplateContract,
    view_version: crate::UiVersion,
    files: BTreeMap<&'static str, String>,
}

/// A pack failure, as a template reports it.
fn pack_failure(error: &crate::Error) -> TemplateError {
    TemplateError::new("template_invalid", error.to_string())
}

impl Template {
    /// Read the template in `path` as it is, trusted or not: every file is
    /// read the way a pack is, so a symlink is refused here too.
    pub fn from_dir(path: &Path) -> Result<Self, TemplateError> {
        if !path.is_dir() {
            return Err(TemplateError::new(
                "template_not_found",
                "there is no template in that directory",
            ));
        }
        let files = crate::pack::PackFiles::read(path).map_err(|error| pack_failure(&error))?;
        let template_slug = path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| agent_first_data::is_valid_slug(name));
        Self::from_files(template_slug, Self::overlay(Some(&files), BTreeMap::new())?)
    }

    /// The template a pack of this name makes, assembled as resolution
    /// assembles it: the pack's files over the preset of the name, if any.
    pub fn from_pack(
        template_slug: &str,
        files: &crate::pack::PackFiles,
    ) -> Result<Self, TemplateError> {
        DEFAULT_TEMPLATES.from_pack(template_slug, files)
    }

    /// A pack's files over the built-in ones: each file the pack supplies
    /// stands in for the built-in of that name, and the rest are the built-in's.
    fn overlay(
        pack: Option<&crate::pack::PackFiles>,
        mut files: BTreeMap<&'static str, String>,
    ) -> Result<BTreeMap<&'static str, String>, TemplateError> {
        let Some(pack) = pack else {
            return Ok(files);
        };
        for name in FILES {
            if let Some(bytes) = pack.get(name).map_err(|error| pack_failure(&error))? {
                let text = String::from_utf8(bytes.to_vec()).map_err(|_| {
                    TemplateError::new("template_invalid", format!("{name} is not UTF-8"))
                })?;
                files.insert(name, text);
            }
        }
        Ok(files)
    }

    /// The template called `name`, as a [trusted directory pack](crate::pack)
    /// over the preset of that name.
    ///
    /// The pack is the workspace's `.afui/templates/<name>` once trusted, else
    /// the global configuration's `templates/<name>`; files are never mixed
    /// between those two. Each file the pack supplies stands in for the
    /// preset's file of that name and a file it leaves out is the preset's: the
    /// same per-file overlay a frontend has. A workspace template nobody has
    /// enabled, or that changed since, does nothing; when nothing else supplies
    /// the name, that is said as `template_untrusted`.
    pub fn resolve(workspace_root: &Path, template_slug: &str) -> Result<Self, TemplateError> {
        Self::resolve_with_safe_mode(workspace_root, template_slug, false)
    }

    /// Use only built-in presets when safe mode is enabled.
    pub fn resolve_with_safe_mode(
        workspace_root: &Path,
        template_slug: &str,
        safe_mode: bool,
    ) -> Result<Self, TemplateError> {
        DEFAULT_TEMPLATES.resolve_with_safe_mode(workspace_root, template_slug, safe_mode)
    }

    /// One of the templates built into this build, by name.
    pub fn preset(template_slug: &str) -> Result<Self, TemplateError> {
        DEFAULT_TEMPLATES.preset(template_slug)
    }

    /// The built-in presets available to every embedder.
    #[must_use]
    pub fn presets() -> &'static [&'static str] {
        &["view"]
    }

    fn from_files(
        template_slug: Option<&str>,
        files: BTreeMap<&'static str, String>,
    ) -> Result<Self, TemplateError> {
        let invalid = |message: &str| TemplateError::new("template_invalid", message);
        let manifest = files
            .get(MANIFEST)
            .ok_or_else(|| invalid("template.json is missing"))?;
        let manifest = crate::schema::decode_template_manifest(manifest.as_bytes())?;
        let contract = manifest.contract;
        let version = manifest.view;
        if !files.contains_key(REQUEST) {
            return Err(invalid("request.json.j2 is missing"));
        }
        if let Some(text) = files.get(INPUT_SCHEMA)
            && serde_json::from_str::<Value>(text).is_err()
        {
            return Err(invalid("input.schema.json is not valid JSON"));
        }
        Ok(Self {
            template_slug: template_slug.map(str::to_owned),
            contract,
            view_version: version,
            files,
        })
    }

    /// The contract this template declares: what it takes and what it gives back.
    #[must_use]
    pub fn contract(&self) -> &TemplateContract {
        &self.contract
    }

    /// The View version the template is written for.
    #[must_use]
    pub fn view_version(&self) -> crate::UiVersion {
        self.view_version
    }

    /// Every file of the template, by name.
    pub fn files(&self) -> impl Iterator<Item = (&'static str, &str)> {
        self.files.iter().map(|(name, text)| (*name, text.as_str()))
    }

    pub(crate) fn file(&self, name: &str) -> Option<&str> {
        self.files.get(name).map(String::as_str)
    }

    /// Check `data` against the input schema, or require an object when there is none.
    fn check_input(&self, data: &Value) -> Result<(), TemplateError> {
        let Some(text) = self.file(INPUT_SCHEMA) else {
            return if data.is_object() {
                Ok(())
            } else {
                Err(TemplateError::new(
                    "data_invalid",
                    "the data must be a JSON object",
                ))
            };
        };
        let schema = agent_first_data::Schema::standalone(text).map_err(|_| {
            TemplateError::new(
                "template_invalid",
                "input.schema.json is not a valid schema",
            )
        })?;
        schema.validate_instance(data).map_err(|findings| {
            let Some(finding) = findings.first() else {
                return TemplateError::new(
                    "data_invalid",
                    "the data does not satisfy the input schema",
                );
            };
            let code = if finding.code == "schema_definition_invalid" {
                "template_invalid"
            } else {
                "data_invalid"
            };
            TemplateError::new(code, &finding.message).at(&finding.pointer)
        })
    }

    /// Render a template file with `context`. Every `{{ x }}` is written as a JSON value.
    pub(crate) fn render_json(&self, name: &str, context: &Value) -> Result<Value, TemplateError> {
        let source = self.file(name).ok_or_else(|| {
            TemplateError::new("template_render_failed", format!("{name} is missing"))
        })?;
        let mut environment = Environment::new();
        environment.set_undefined_behavior(UndefinedBehavior::Strict);
        // `{{ x }}` is always one complete JSON value, so the data cannot add structure.
        environment.set_auto_escape_callback(|_| AutoEscape::Json);
        let rendered = environment
            .render_str(source, to_minijinja(context))
            .map_err(|_| {
                TemplateError::new(
                    "template_render_failed",
                    format!("{name} could not be rendered"),
                )
            })?;
        serde_json::from_str(&rendered).map_err(|_| {
            TemplateError::new(
                "template_render_failed",
                format!("{name} did not render to JSON"),
            )
        })
    }

    /// Render `data` into the request a person is shown, checked the way a
    /// request written by hand is.
    pub fn render(&self, data: Value) -> Result<ShowRequest, TemplateError> {
        self.check_input(&data)?;
        let rendered = self.render_json(REQUEST, &data)?;
        let request: ShowRequest = serde_json::from_value(rendered).map_err(|_| {
            TemplateError::new(
                "template_render_failed",
                "request.json.j2 did not render to a request with messages",
            )
        })?;
        let encoded_len = serde_json::to_vec(&request).map_or(usize::MAX, |bytes| bytes.len());
        let schema_fault = |fault: crate::view::ViewViolation| {
            TemplateError::new(fault.code, fault.message).at(format!("/messages{}", fault.path))
        };
        if let Err(reason) = request.validate(encoded_len) {
            // A message of another version is best told where, by the schema.
            if reason == "message_version_invalid"
                && let Err(fault) = validate_messages_v1(&request.messages)
            {
                return Err(schema_fault(fault));
            }
            return Err(TemplateError::new(
                &format!("view_{reason}"),
                "the rendered request is not valid",
            ));
        }
        validate_messages_v1(&request.messages).map_err(schema_fault)?;
        Ok(request)
    }
}

type PresetFiles = &'static [(&'static str, &'static str)];

/// A fixed set of templates supplied by a command or host. Resolution always
/// uses the caller's set, regardless of other features linked into the process.
pub struct TemplateCatalog(&'static [(&'static str, PresetFiles)]);

const VIEW: PresetFiles = &[
    (MANIFEST, include_str!("templates/view/template.json")),
    (
        INPUT_SCHEMA,
        include_str!("templates/view/input.schema.json"),
    ),
    (REQUEST, include_str!("templates/view/request.json.j2")),
];
const DEFAULT_TEMPLATES: TemplateCatalog = TemplateCatalog(&[("view", VIEW)]);

/// Presets explicitly selected by the standalone command.
#[cfg(feature = "cli")]
pub const COMMAND_TEMPLATES: TemplateCatalog = TemplateCatalog(&[
    ("view", VIEW),
    (
        "ask",
        &[
            (MANIFEST, include_str!("templates/ask/template.json")),
            (
                INPUT_SCHEMA,
                include_str!("templates/ask/input.schema.json"),
            ),
            (REQUEST, include_str!("templates/ask/request.json.j2")),
            (
                SUBMIT_SCHEMA,
                include_str!("templates/ask/submit.schema.json.j2"),
            ),
            (RESULT, include_str!("templates/ask/result.json.j2")),
            (SNAPSHOT, include_str!("templates/ask/snapshot.html.j2")),
        ],
    ),
]);

impl TemplateCatalog {
    fn files(&self, slug: &str) -> Option<BTreeMap<&'static str, String>> {
        let (_, files) = self.0.iter().find(|(id, _)| *id == slug)?;
        Some(
            files
                .iter()
                .map(|(file, text)| (*file, (*text).to_owned()))
                .collect(),
        )
    }

    pub fn presets(&self) -> impl Iterator<Item = &'static str> {
        self.0.iter().map(|(id, _)| *id)
    }

    pub fn preset(&self, template_slug: &str) -> Result<Template, TemplateError> {
        let files = self.files(template_slug).ok_or_else(|| {
            TemplateError::new(
                "template_not_found",
                format!("there is no preset template named {template_slug}"),
            )
        })?;
        Template::from_files(Some(template_slug), files)
    }

    pub fn from_pack(
        &self,
        template_slug: &str,
        files: &crate::pack::PackFiles,
    ) -> Result<Template, TemplateError> {
        template_address(template_slug)?;
        Template::from_files(
            Some(template_slug),
            Template::overlay(Some(files), self.files(template_slug).unwrap_or_default())?,
        )
    }

    pub fn resolve_with_safe_mode(
        &self,
        workspace_root: &Path,
        template_slug: &str,
        safe_mode: bool,
    ) -> Result<Template, TemplateError> {
        let address = template_address(template_slug)?;
        let config_root = crate::global_afui_root().map_err(|error| pack_failure(&error))?;
        let resolution =
            crate::pack::resolve_pack(&address, workspace_root, &config_root, safe_mode)
                .map_err(|error| pack_failure(&error))?;
        let preset = self.files(template_slug);
        if resolution.pack.is_none() && preset.is_none() {
            return Err(match resolution.untrusted {
                Some(_) => TemplateError::new(
                    "template_untrusted",
                    format!(
                        "the workspace template {template_slug} is not enabled, or changed since it was"
                    ),
                ),
                None => TemplateError::new(
                    "template_not_found",
                    format!("there is no template named {template_slug}"),
                ),
            });
        }
        Template::from_files(
            Some(template_slug),
            Template::overlay(
                resolution.pack.as_ref().map(crate::pack::UiPack::files),
                preset.unwrap_or_default(),
            )?,
        )
    }
}

/// A JSON value as the template engine sees it. Numbers are converted by hand: with arbitrary
/// precision on, handing the engine a JSON number directly would render it as a wrapper object.
fn to_minijinja(value: &Value) -> minijinja::Value {
    match value {
        Value::Null => minijinja::Value::from(()),
        Value::Bool(flag) => minijinja::Value::from(*flag),
        Value::Number(number) => number
            .as_i64()
            .map(minijinja::Value::from)
            .or_else(|| number.as_u64().map(minijinja::Value::from))
            .or_else(|| number.as_f64().map(minijinja::Value::from))
            .unwrap_or_else(|| minijinja::Value::from(number.to_string())),
        Value::String(text) => minijinja::Value::from(text.as_str()),
        Value::Array(items) => items.iter().map(to_minijinja).collect(),
        Value::Object(map) => minijinja::Value::from(
            map.iter()
                .map(|(key, item)| (key.clone(), to_minijinja(item)))
                .collect::<BTreeMap<String, minijinja::Value>>(),
        ),
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct RenderedTemplate {
    #[serde(skip_serializing_if = "Option::is_none")]
    template_slug: Option<String>,
    contract: TemplateContract,
    data: Value,
    pub request: ShowRequest,
    submit_schema: Option<Value>,
    result_source: Option<String>,
    snapshot_source: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ShowSnapshot {
    pub rendered: RenderedTemplate,
    /// What a person had changed when the session was snapshotted, by panel, so that a
    /// session started again from it shows what they had entered.
    pub edits: BTreeMap<String, Vec<ShowEdit>>,
}

/// One change a person made: a value at a data-model path.
#[derive(Clone, Serialize, Deserialize)]
pub struct ShowEdit {
    /// The place in the panel's data model, as a JSON Pointer.
    pub path: String,
    pub value: Value,
}

impl RenderedTemplate {
    pub fn kind(&self) -> &str {
        self.template_slug.as_deref().unwrap_or("show")
    }

    /// Validate an action against the exact schema captured when rendering.
    pub fn submit(&self, action: &Value) -> Result<ShowOutcome, TemplateError> {
        if let Some(schema) = &self.submit_schema {
            check_submission(schema, action)
                .map_err(|message| TemplateError::new("submit_invalid", message))?;
        }
        let template = self.binding_template();
        Ok(ShowOutcome {
            contract: self.contract.clone(),
            action: action.clone(),
            result: template.render_result(&self.data, action)?,
        })
    }

    fn binding_template(&self) -> Template {
        let mut files = BTreeMap::new();
        if let Some(source) = &self.result_source {
            files.insert(RESULT, source.clone());
        }
        if let Some(source) = &self.snapshot_source {
            files.insert(SNAPSHOT, source.clone());
        }
        Template {
            template_slug: self.template_slug.clone(),
            contract: self.contract.clone(),
            view_version: supported_view_version(),
            files,
        }
    }

    #[must_use]
    pub fn contract(&self) -> &TemplateContract {
        &self.contract
    }
}

impl Template {
    pub fn prepare(
        &self,
        data: Value,
        expect_contract: Option<&TemplateContract>,
    ) -> Result<RenderedTemplate, TemplateError> {
        if let Some(expected) = expect_contract {
            self.check_contract(expected)?;
        }
        let request = self.render(data.clone())?;
        let submit_schema = self
            .file(SUBMIT_SCHEMA)
            .map(|_| self.render_json(SUBMIT_SCHEMA, &data))
            .transpose()?;
        Ok(RenderedTemplate {
            template_slug: self.template_slug.clone(),
            contract: self.contract.clone(),
            data,
            request,
            submit_schema,
            result_source: self.file(RESULT).map(str::to_owned),
            snapshot_source: self.file(SNAPSHOT).map(str::to_owned),
        })
    }

    /// Whether this template serves a caller written for `expected`.
    pub fn check_contract(&self, expected: &TemplateContract) -> Result<(), TemplateError> {
        if self.contract.satisfies(expected) {
            return Ok(());
        }
        Err(TemplateError::new(
            "template_contract_mismatch",
            format!(
                "the template declares {}, which does not serve a caller written for {expected}",
                self.contract
            ),
        ))
    }

    /// Judge a submitted `action` (its `name` and `context`) against the template's submit schema
    /// for `data`. A template without one accepts everything. The refusal names where, never what.
    pub fn check_submission(&self, data: &Value, action: &Value) -> Result<(), TemplateError> {
        if self.file(SUBMIT_SCHEMA).is_none() {
            return Ok(());
        }
        let schema = self.render_json(SUBMIT_SCHEMA, data)?;
        check_submission(&schema, action)
            .map_err(|message| TemplateError::new("submit_invalid", message))
    }

    /// What the template makes of `action` for the caller: `result.json.j2` rendered with the data
    /// and the action, or the action's context when there is none.
    pub fn render_result(&self, data: &Value, action: &Value) -> Result<Value, TemplateError> {
        if self.file(RESULT).is_none() {
            return Ok(action.get("context").cloned().unwrap_or(Value::Null));
        }
        self.render_json(RESULT, &json!({"data": data, "action": action}))
    }

    /// The snapshot body for `data`, and for the `action` that ended the session once there is one.
    pub fn render_snapshot(
        &self,
        data: &Value,
        action: Option<&Value>,
    ) -> Result<Option<String>, TemplateError> {
        if self.file(SNAPSHOT).is_none() {
            return Ok(None);
        }
        let mut context = json!({"data": data});
        if let Some(action) = action {
            context["action"] = action.clone();
        }
        self.render_html(SNAPSHOT, &context).map(Some)
    }

    /// Render a template file as HTML, escaping what the data puts in it.
    pub(crate) fn render_html(&self, name: &str, context: &Value) -> Result<String, TemplateError> {
        let source = self.file(name).ok_or_else(|| {
            TemplateError::new("template_render_failed", format!("{name} is missing"))
        })?;
        let mut environment = Environment::new();
        environment.set_undefined_behavior(UndefinedBehavior::Strict);
        environment.set_auto_escape_callback(|_| AutoEscape::Html);
        environment
            .render_str(source, to_minijinja(context))
            .map_err(|_| {
                TemplateError::new(
                    "template_render_failed",
                    format!("{name} could not be rendered"),
                )
            })
    }
}

/// Whether the submitted action, as `{name, context}`, satisfies the template's schema.
/// The refusal names where, never what was there.
fn check_submission(schema: &Value, action: &Value) -> Result<(), String> {
    let schema = agent_first_data::Schema::standalone_value(schema.clone())
        .map_err(|_| "the template's submit schema is not a valid schema".to_owned())?;
    let submitted = json!({
        "name": action.get("name").cloned().unwrap_or(Value::Null),
        "context": action.get("context").cloned().unwrap_or(Value::Null),
    });
    schema
        .validate_instance(&submitted)
        .map_err(|findings| match findings.first() {
            Some(finding) if finding.code == "schema_definition_invalid" => {
                "the template's submit schema is not a valid schema".to_owned()
            }
            Some(finding) => format!(
                "the submitted action does not satisfy the template at {}",
                finding.pointer
            ),
            None => "the submitted action does not satisfy the template".to_owned(),
        })
}

fn record_edit(kept: &mut Vec<ShowEdit>, path: String, value: Value) {
    const KEPT_EDITS: usize = 1024;
    let below = format!("{path}/");
    kept.retain(|earlier| earlier.path != path && !earlier.path.starts_with(&below));
    kept.push(ShowEdit { path, value });
    if kept.len() > KEPT_EDITS {
        kept.remove(0);
    }
}
impl ShowSnapshot {
    pub fn record_edits(&mut self, panel: &str, edits: &[crate::view::ViewEdit]) {
        let kept = self.edits.entry(panel.to_owned()).or_default();
        for edit in edits {
            record_edit(kept, edit.path().to_owned(), edit.value().clone());
        }
    }
}
