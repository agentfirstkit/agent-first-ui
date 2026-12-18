//! Offline content commands. Only the command catalog includes question templates.
use crate::{
    TemplateContract,
    template::{ShowSnapshot, Template, TemplateError},
};
use agent_first_data::{
    CliStop, ProcessEmitter, ResolvedInvocation, SourceChannel, SourcedArg,
    cli_invocation_invalid_event,
};
use serde_json::{Value, json};

/// A verb's own failure: an error event under `code`, exit 1.
pub(crate) fn domain_stop(code: &str, message: &str) -> CliStop {
    domain_stop_at(code, message, None)
}

/// [`domain_stop`] naming the path in the input the failure is about.
pub(crate) fn domain_stop_at(code: &str, message: &str, path: Option<&str>) -> CliStop {
    let mut error = agent_first_data::json_error(code, message);
    if let Some(path) = path {
        error = error.field("path", json!(path));
    }
    let event = error
        .build()
        .unwrap_or_else(|error| cli_invocation_invalid_event(&error.to_string()));
    CliStop::new(event, 1)
}

fn expected_contract(invocation: &ResolvedInvocation) -> Result<Option<TemplateContract>, CliStop> {
    if !invocation.declares("expect_contract_name") {
        return Ok(None);
    }
    let name = invocation.text("expect_contract_name")?;
    crate::validate_key("contract", name)
        .map_err(|error| domain_stop("template_contract_invalid", &error.to_string()))?;
    let version = invocation
        .text("expect_contract_version")?
        .parse()
        .map_err(|error: String| domain_stop("template_contract_invalid", &error.to_string()))?;
    Ok(Some(TemplateContract {
        name: name.to_owned(),
        version,
    }))
}

fn input(
    invocation: &ResolvedInvocation,
) -> Result<(Template, Value, Option<TemplateContract>), CliStop> {
    let text = invocation
        .source("data")?
        .read()
        .map_err(|_| domain_stop("data_invalid", "the data could not be read"))?;
    let data = serde_json::from_str(&text)
        .map_err(|_| domain_stop("data_invalid", "the data is not valid JSON"))?;
    let expected = expected_contract(invocation)?;
    let template = template_of(invocation)?.map_err(|error| template_failure(&error))?;
    Ok((template, data, expected))
}

/// Render an invocation directly to the caller's output stream, without delivery.
pub fn render(
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    let (template, data, expected) = input(invocation)?;
    if let Some(expected) = &expected {
        template
            .check_contract(expected)
            .map_err(|error| template_failure(&error))?;
    }
    let request = template
        .render(data)
        .map_err(|error| template_failure(&error))?;
    let mut line = request.as_data().to_string();
    line.push('\n');
    let _settled_by_the_entry = emitter.write_raw(line.as_bytes());
    Ok(0)
}

/// Prepare a template and its result contract before delivery.
pub fn prepare_show(invocation: &ResolvedInvocation) -> Result<ShowSnapshot, CliStop> {
    let (template, data, expected) = input(invocation)?;
    Ok(ShowSnapshot {
        rendered: template
            .prepare(data, expected.as_ref())
            .map_err(|error| template_failure(&error))?,
        edits: Default::default(),
    })
}

/// The template data operand, `--data` and its source options.
pub fn data_argument() -> SourcedArg {
    SourcedArg::new(
        "--data",
        [
            SourceChannel::Argv,
            SourceChannel::Env,
            SourceChannel::File,
            SourceChannel::Fd,
        ],
    )
    .value_name("JSON")
    .about("The template's input as JSON")
}

fn template_failure(error: &TemplateError) -> CliStop {
    domain_stop_at(&error.code, &error.message, error.path.as_deref())
}

/// The template the invocation names: the directory it was handed, or the name resolved through
/// the workspace, the global configuration and the presets.
///
/// The outer error is the program's own binding being wrong; the inner is the
/// caller's template not resolving.
fn template_of(
    invocation: &ResolvedInvocation,
) -> Result<Result<Template, TemplateError>, CliStop> {
    if invocation.declares("template_dir") {
        return Ok(Template::from_dir(std::path::Path::new(
            invocation.text("template_dir")?,
        )));
    }
    let name = invocation.text("template_slug")?;
    let safe_mode = invocation.flag("safe_mode")?;
    Ok(std::env::current_dir()
        .map_err(|_| {
            TemplateError::new(
                "template_invalid",
                "the working directory could not be read",
            )
        })
        .and_then(|workspace| {
            crate::template::COMMAND_TEMPLATES.resolve_with_safe_mode(&workspace, name, safe_mode)
        }))
}
