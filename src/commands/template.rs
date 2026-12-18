//! `afui template`: the view-template kind of pack, and the one verb that is
//! its own — `init`, which copies a template to start from.

use std::fs;

use agent_first_data::{
    ArgSpec, CliStop, Combination, CommandSpec, ProcessEmitter, ResolvedInvocation,
};
use serde_json::{Map, Value, json};

use crate::pack::{PackAddress, PackFiles, PackKind};
use crate::template::{COMMAND_TEMPLATES, TemplateError};

use super::pack::{self, PackNoun, Places};
use super::{domain_stop, domain_stop_at, io_error, run_domain};

pub(super) struct TemplateNoun;

fn failure(error: &TemplateError) -> String {
    format!("{}: {}", error.code, error.message)
}

impl PackNoun for TemplateNoun {
    const KIND: PackKind = PackKind::Template;
    const ERROR: &'static str = "template_error";
    const ADDRESS: &'static [(&'static str, &'static str, &'static str)] = &[(
        "template_slug",
        "TEMPLATE_SLUG",
        "Template pack directory slug",
    )];

    fn address(names: &[&str]) -> crate::Result<PackAddress> {
        PackAddress::template(names.first().copied().unwrap_or_default())
    }

    /// The template the pack makes, over the preset of its name as resolution
    /// assembles it.
    fn describe(address: &PackAddress, files: &PackFiles) -> Result<Map<String, Value>, String> {
        let name = address.names().first().map_or_default(String::as_str);
        let template = COMMAND_TEMPLATES
            .from_pack(name, files)
            .map_err(|error| failure(&error))?;
        let mut described = Map::new();
        described.insert("contract".into(), json!(template.contract()));
        described.insert("view".into(), json!(template.view_version().to_string()));
        Ok(described)
    }

    fn built_ins() -> Vec<Value> {
        COMMAND_TEMPLATES
            .presets()
            .filter_map(|name| {
                COMMAND_TEMPLATES
                    .preset(name)
                    .ok()
                    .map(|template| (name, template))
            })
            .map(|(name, template)| {
                json!({
                    "template_slug": name, "scope": "preset", "supported": true, "status": "ready",
                    "contract": template.contract(),
                    "view": template.view_version().to_string(),
                })
            })
            .collect()
    }
}

pub(super) fn commands() -> Vec<CommandSpec> {
    let mut commands = vec![
        CommandSpec::new(["template"])
            .about("Look at, make, and trust the templates `afui show` renders."),
        pack::command::<TemplateNoun>("init", "Copy a template into a new directory of your own.")
            .arg(
                ArgSpec::option("--from", "TEMPLATE")
                    .default("view")
                    .about("The template to start from"),
            )
            .arg(pack::scope_arg("Where the new template lives"))
            .combination(
                Combination::new("template-init")
                    .action("template_init")
                    .required(TemplateNoun::ADDRESS.iter().map(|(field, _, _)| *field))
                    .optional(["from", "scope"])
                    .output(super::output()),
            ),
    ];
    commands.extend(pack::commands::<TemplateNoun>());
    commands
}

pub(super) fn run_init(
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    let names = pack::read_address::<TemplateNoun>(invocation)?;
    let from = invocation.text("from")?.to_owned();
    let scope = pack::read_scope(invocation)?;
    let places = Places::here().map_err(|message| domain_stop(TemplateNoun::ERROR, &message))?;
    let address = pack::parse_address::<TemplateNoun>(&names)
        .map_err(|message| domain_stop(TemplateNoun::ERROR, &message))?;
    let source = COMMAND_TEMPLATES
        .resolve_with_safe_mode(&places.workspace, &from, false)
        .map_err(|error| domain_stop_at(&error.code, &error.message, error.path.as_deref()))?;
    run_domain(emitter, TemplateNoun::ERROR, || {
        let root = places.root(&address, scope);
        pack::create_root(&root)?;
        let mut files = Vec::new();
        for (file, text) in source.files() {
            fs::write(root.join(file), text).map_err(io_error)?;
            files.push(file);
        }
        Ok(json!({
            "code": "template_init", "template_slug": names[0], "scope": scope.as_str(), "from": from,
            "contract": source.contract(), "root": root, "files": files,
        }))
    })
}
