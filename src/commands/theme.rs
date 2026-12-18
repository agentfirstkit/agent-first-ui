use std::fmt::Write;

use agent_first_data::{
    ArgSpec, CliStop, Combination, CommandSpec, ProcessEmitter, ResolvedInvocation,
};
use serde_json::json;

use crate::theme::{Scheme, Theme, ThemeErrorKind, resolve_theme};

use super::{domain_stop, domain_stop_at, output};

fn file_arg() -> ArgSpec {
    ArgSpec::positional("file", 0, "FILE").about("A theme JSON document")
}

pub(super) fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new(["theme", "css"])
            .about("Generate the light and dark CSS variables of a theme, with its diagnostics.")
            .arg(file_arg())
            .combination(
                Combination::new("theme-css")
                    .action("theme_css")
                    .required(["file"])
                    .output(output()),
            ),
        CommandSpec::new(["theme", "resolve"])
            .about("Resolve a theme for one scheme into the JSON every renderer reads.")
            .arg(file_arg())
            .arg(
                ArgSpec::option_enum("--scheme", ["light", "dark"])
                    .value_name("SCHEME")
                    .default("light")
                    .about("The color scheme to resolve for"),
            )
            .combination(
                Combination::new("theme-resolve")
                    .action("theme_resolve")
                    .required(["file"])
                    .optional(["scheme"])
                    .output(output()),
            ),
    ]
}

fn read_theme(invocation: &ResolvedInvocation) -> Result<Theme, CliStop> {
    let path = invocation
        .optional_text("file")?
        .ok_or_else(|| domain_stop("theme_unreadable", "A theme file is required"))?;
    let text = std::fs::read_to_string(path).map_err(|error| {
        domain_stop(
            "theme_unreadable",
            &format!("Could not read the theme file {path}: {error}"),
        )
    })?;
    Theme::from_json(&text).map_err(|error| {
        let code = match error.kind {
            ThemeErrorKind::InvalidJson => "theme_invalid_json",
            ThemeErrorKind::InvalidTheme => "theme_invalid",
        };
        domain_stop_at(
            code,
            &error.to_string(),
            (!error.path.is_empty()).then_some(error.path.as_str()),
        )
    })
}

pub(super) fn run_css(
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    let theme = read_theme(invocation)?;
    let light = resolve_theme(&theme, Scheme::Light);
    let dark = resolve_theme(&theme, Scheme::Dark);
    let mut css = String::from(":root {\n  color-scheme: light dark;\n");
    for (token, value) in light.css_tokens() {
        let _ = writeln!(css, "  {token}: {value};");
    }
    css.push_str("}\n\n@media (prefers-color-scheme: dark) {\n  :root {\n");
    let light_tokens = light.css_tokens();
    for (token, value) in dark.css_tokens() {
        if light_tokens.get(&token) != Some(&value) {
            let _ = writeln!(css, "    {token}: {value};");
        }
    }
    css.push_str("  }\n}\n");
    Ok(emitter.finish_result(json!({
        "code": "theme_css_generated",
        "css": css,
        "diagnostics": {"light": light.diagnostics, "dark": dark.diagnostics},
    })))
}

pub(super) fn run_resolve(
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    let theme = read_theme(invocation)?;
    let scheme = match invocation.optional_text("scheme")? {
        Some("dark") => Scheme::Dark,
        _ => Scheme::Light,
    };
    Ok(emitter.finish_result(json!({
        "code": "theme_resolved",
        "theme": resolve_theme(&theme, scheme),
    })))
}
