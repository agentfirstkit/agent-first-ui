//! Read-only queries against the View catalog bundled into this build.

use agent_first_data::{
    ArgSpec, CliStop, Combination, CommandSpec, ProcessEmitter, ResolvedInvocation,
};
use serde_json::json;

pub(super) fn commands() -> [CommandSpec; 2] {
    [
        CommandSpec::new(["view"]).about("Inspect the built-in View authoring contract."),
        CommandSpec::new(["view", "catalog"])
            .about("Read the bundled View catalog or a subtree, offline.")
            .arg(ArgSpec::positional("pointer", 0, "POINTER").about(
                "JSON Pointer into the catalog, such as /components/Button or /functions/format_string. Omit it for the full catalog",
            ))
            .combination(
                Combination::new("view-catalog")
                    .action("view_catalog")
                    .optional(["pointer"])
                    .output(super::output()),
            )
            .reference_note(
                "The result has code `view_catalog` and `catalog_version` from the bundled catalog’s `version` field (View major.minor). \
                 The `pointer` is empty for the root, and `value` is the JSON at that pointer, including null if present. \
                 Explore `/authored` (the messages a Provider writes), `/session` and `/renderer` (what the session and a renderer send), `/components`, `/functions`, and `/$defs`. Schema references are relative to the full catalog. \
                 An unresolved pointer reports `view_catalog_path_not_found` with the requested `path`.",
            ),
    ]
}

pub(super) fn run(
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    let pointer = invocation.optional_text("pointer")?.unwrap_or_default();
    let catalog = crate::view::afui_catalog_v1()
        .map_err(|error| super::domain_stop(error.code, &error.message))?;
    let value = catalog.pointer(pointer).ok_or_else(|| {
        super::domain_stop_at(
            "view_catalog_path_not_found",
            "The pointer does not resolve in the bundled View catalog.",
            Some(pointer),
        )
    })?;
    Ok(emitter.finish_result(json!({
        "code": "view_catalog",
        "catalog_version": catalog["version"],
        "pointer": pointer,
        "value": value,
    })))
}
