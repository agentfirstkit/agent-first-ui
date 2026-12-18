use std::{fs, io, path::Path};

use agent_first_data::{AtomicWrite, CliStop, ProcessEmitter, ResolvedInvocation};
use serde_json::{Value, json};

use super::domain_stop;

/// Runs `api export`: writes `<directory>/openapi.json`, and reports it
/// through the emitter the program's entry built from the invocation's plan.
pub fn run_api_export(
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
    openapi: &Value,
) -> Result<u8, CliStop> {
    let directory = Path::new(invocation.text("directory")?);
    let force = invocation.flag("force")?;
    let path = directory.join("openapi.json");
    write_document(directory, &path, openapi, force)
        .map_err(|error| domain_stop("openapi_export_failed", &error.to_string()))?;
    Ok(emitter.finish_result(json!({
        "openapi_path": path.to_string_lossy().replace('\\', "/")
    })))
}

fn check_destination(path: &Path, force: bool) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_symlink() => Err(io::Error::other(format!(
            "{} is a symbolic link",
            path.display()
        ))),
        Ok(_) if !force => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "{} already exists. Pass --force to replace it.",
                path.display()
            ),
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn write_document(directory: &Path, path: &Path, openapi: &Value, force: bool) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    check_destination(path, force)?;
    let mut bytes = serde_json::to_vec_pretty(openapi)?;
    bytes.push(b'\n');
    let write = AtomicWrite::new(&bytes);
    let write = if force { write } else { write.new_only() };
    write.write(path).map_err(|error| {
        if error.target_exists() {
            return io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "{} already exists. Pass --force to replace it.",
                    path.display()
                ),
            );
        }
        let kind = error
            .source
            .as_ref()
            .map_or(io::ErrorKind::Other, io::Error::kind);
        io::Error::new(kind, error.to_string())
    })
}
