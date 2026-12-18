//! `afui frontend`: the frontend kind of pack, and the one verb that is its
//! own — `init`, which starts a frontend a person can read.

use std::fs;

use agent_first_data::{
    ArgSpec, CliStop, Combination, CommandSpec, ProcessEmitter, ResolvedInvocation,
};
use serde_json::{Map, Value, json};

use crate::pack::{PackAddress, PackFiles, PackKind};
use crate::{FrontendManifest, validate_key};

use super::pack::{self, PackNoun, Places};
use super::{io_error, run_domain};

pub(super) struct FrontendNoun;

impl PackNoun for FrontendNoun {
    const KIND: PackKind = PackKind::Frontend;
    const ERROR: &'static str = "frontend_error";
    const ADDRESS: &'static [(&'static str, &'static str, &'static str)] = &[
        (
            "provider_slug",
            "PROVIDER_SLUG",
            "Provider pack directory slug",
        ),
        (
            "ui_kind_slug",
            "UI_KIND_SLUG",
            "UI kind pack directory slug",
        ),
    ];

    fn address(names: &[&str]) -> crate::Result<PackAddress> {
        PackAddress::frontend(
            names.first().copied().unwrap_or_default(),
            names.get(1).copied().unwrap_or_default(),
        )
    }

    fn describe(_address: &PackAddress, files: &PackFiles) -> Result<Map<String, Value>, String> {
        let manifest = files
            .get(PackKind::Frontend.manifest_file())
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "the frontend has no frontend.json".to_owned())?;
        let manifest = crate::frontend::parse_frontend_manifest(manifest)
            .map_err(|error| error.to_string())?;
        let mut described = Map::new();
        described.insert("frontend_id".into(), json!(manifest.frontend_id));
        described.insert("ui_api_version".into(), json!(manifest.ui_api_version));
        Ok(described)
    }
}

pub(super) fn commands() -> Vec<CommandSpec> {
    let mut commands = vec![
        CommandSpec::new(["frontend"])
            .about("Scaffold, check, and trust Provider frontend replacements."),
        pack::command::<FrontendNoun>("init", "Create a frontend directory and manifest.")
            .arg(
                ArgSpec::option("--frontend-id", "FRONTEND_ID")
                    .about("Stable identifier for this frontend implementation"),
            )
            .arg(
                ArgSpec::option("--ui-api-version", "VERSION")
                    .default("1.0")
                    .about("The Provider UI API version the frontend is written for, major.minor"),
            )
            .arg(pack::scope_arg("Where the new frontend lives"))
            .combination(
                Combination::new("frontend-init")
                    .action("frontend_init")
                    .required(["provider_slug", "ui_kind_slug", "frontend_id"])
                    .optional(["scope", "ui_api_version"])
                    .output(super::output()),
            ),
    ];
    commands.extend(pack::commands::<FrontendNoun>());
    commands
}

/// The name a Provider looks a frontend's stylesheet up under. One name across
/// the kit, because a person authoring a frontend should not have to learn a
/// different one per Provider.
const STYLESHEET_NAME: &str = "style.css";

/// What a new frontend starts as, rather than an empty directory whose first
/// render always fails.
///
/// It says the two things this directory cannot tell you by looking at it:
/// which parts of the page's appearance a replacement is taking on, and which
/// parts it cannot lose. There are no rules in it, because a rule here would
/// be AFUI having an opinion about a page it has never seen.
const STYLESHEET_STARTER: &str = "\
/* This file replaces the Provider's own stylesheet, in full, as soon as this
 * frontend is trusted (`afui frontend enable`). Anything the page looked like
 * because of a rule the Provider wrote is now yours to write.
 *
 * What a replacement never loses is the floor: AFUI serves `__afui/base.css`
 * itself, under the page's own session, and this file cannot remove it. The
 * palette, the reset, the focus ring, `[hidden]`, the in-flight look of a
 * disabled control and the inset that clears a phone's edges are already
 * there. Retune any of it by redeclaring the property:
 *
 *     :root {
 *       --afui-accent: #7a3cff;
 *       --afui-space-page: 1.5rem;
 *     }
 *
 * For the complete list of properties, see “The floor your page stands on”:
 * https://github.com/agentfirstkit/agent-first-ui/blob/main/docs/providers.md#the-floor-your-page-stands-on
 * Use a `prefers-color-scheme` query to set scheme-specific values.
 *
 * The templates go in `templates/`, under the names the Provider looks them
 * up by. You do not have to guess which elements the page must carry: render
 * it once and the failure names every hook that is missing, all of them
 * together.
 */
";

pub(super) fn run_init(
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    let names = pack::read_address::<FrontendNoun>(invocation)?;
    let scope = pack::read_scope(invocation)?;
    let frontend_id = invocation.text("frontend_id")?.to_owned();
    let ui_api_version = invocation
        .optional_text("ui_api_version")?
        .unwrap_or("1.0")
        .to_owned();
    run_domain(emitter, FrontendNoun::ERROR, || {
        let places = Places::here()?;
        let address = pack::parse_address::<FrontendNoun>(&names)?;
        validate_key("frontend_id", &frontend_id).map_err(|error| error.to_string())?;
        let ui_api_version: crate::UiVersion = ui_api_version
            .parse()
            .map_err(|_| format!("ui_api_version {ui_api_version:?} is not written major.minor"))?;
        let root = places.root(&address, scope);
        pack::create_root(&root)?;
        fs::create_dir_all(root.join("templates")).map_err(io_error)?;
        fs::create_dir_all(root.join("assets")).map_err(io_error)?;
        let manifest = FrontendManifest {
            frontend_id,
            ui_api_version,
        };
        let mut bytes = serde_json::to_vec_pretty(&manifest).map_err(|error| error.to_string())?;
        bytes.push(b'\n');
        fs::write(root.join(PackKind::Frontend.manifest_file()), bytes).map_err(io_error)?;
        let stylesheet = root.join(STYLESHEET_NAME);
        fs::write(&stylesheet, STYLESHEET_STARTER).map_err(io_error)?;
        Ok(json!({
            "code": "frontend_init",
            "base_style_path": crate::BASE_STYLE_PATH,
            "frontend_id": manifest.frontend_id,
            "root": root,
            "provider_slug": names[0],
            "scope": scope.as_str(),
            "stylesheet": stylesheet,
            "ui_api_version": manifest.ui_api_version,
            "ui_kind_slug": names[1],
        }))
    })
}
