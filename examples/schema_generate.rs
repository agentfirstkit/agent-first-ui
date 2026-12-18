//! Regenerate or verify the published JSON Schema definitions.

use std::path::Path;

use serde_json::{Map, Value};

const TOOL_MANIFEST: &str = "tool-manifest-v1.schema.json";
const LAUNCH: &str = "afui-script-v1/launch-configuration.schema.json";
const DECLARATION_REF: &str = "#/$defs/UiSurfaceDeclaration";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let write = match std::env::args().nth(1).as_deref() {
        Some("--write") => true,
        Some("--check") => false,
        _ => return Err("pass --write or --check".into()),
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("spec");
    for schema in agent_first_ui::generated_schema_registry()?.schemas() {
        let name = schema
            .id()
            .strip_prefix("https://agentfirstkit.com/spec/agent-first-ui/")
            .ok_or("schema ID is outside the published spec directory")?;
        if name == TOOL_MANIFEST {
            sync_launch(&root.join(LAUNCH), schema.definition(), write)?;
        }
        let path = root.join(name);
        let text = format!("{}\n", serde_json::to_string_pretty(schema.definition())?);
        if write {
            std::fs::write(path, text)?;
        } else if std::fs::read_to_string(&path)? != text {
            return Err(format!("{} differs from its Rust definition", path.display()).into());
        }
    }
    Ok(())
}

/// The launch envelope has its own schema. Its declaration is shared with the tool manifest.
fn sync_launch(
    path: &Path,
    manifest: &Value,
    write: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut launch: Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    let reference = serde_json::json!({"$ref": DECLARATION_REF});
    let mut definitions = Map::new();
    collect_definitions(&reference, manifest, &mut definitions)?;
    let definitions = Value::Object(definitions);
    if write {
        launch["properties"]["declaration"] = reference;
        launch["$defs"] = definitions;
        std::fs::write(
            path,
            format!("{}\n", serde_json::to_string_pretty(&launch)?),
        )?;
    } else if launch["properties"]["declaration"] != reference || launch["$defs"] != definitions {
        return Err(format!(
            "{} differs from the generated declaration schema",
            path.display()
        )
        .into());
    }
    Ok(())
}

fn collect_definitions(
    node: &Value,
    manifest: &Value,
    definitions: &mut Map<String, Value>,
) -> Result<(), Box<dyn std::error::Error>> {
    match node {
        Value::Object(object) => {
            if let Some(reference) = object.get("$ref").and_then(Value::as_str) {
                let name = reference
                    .strip_prefix("#/$defs/")
                    .ok_or("expected a local definition reference")?;
                if !definitions.contains_key(name) {
                    let definition = manifest
                        .pointer(&reference[1..])
                        .ok_or_else(|| format!("missing schema definition {reference}"))?;
                    definitions.insert(name.to_owned(), definition.clone());
                    collect_definitions(definition, manifest, definitions)?;
                }
            }
            for value in object.values() {
                collect_definitions(value, manifest, definitions)?;
            }
        }
        Value::Array(array) => {
            for value in array {
                collect_definitions(value, manifest, definitions)?;
            }
        }
        _ => {}
    }
    Ok(())
}
