//! Files and directories that hold local credentials or private configuration.

#[cfg(feature = "web")]
use std::fs;
use std::path::Path;

use agent_first_data::{AtomicError, AtomicWrite};

use crate::{Error, Result};

/// Write a complete, private file atomically in its own directory.
///
/// The temporary file has its final permissions before holding a credential.
/// Its unique name permits concurrent writers and failed installs clean it up.
pub(crate) fn write_private(path: &Path, body: &[u8]) -> Result<()> {
    replace_private(path, body).map_err(atomic_io_error)
}

fn private_write(body: &[u8]) -> AtomicWrite<'_> {
    let write = AtomicWrite::new(body);
    #[cfg(unix)]
    let write = write.mode(0o600);
    write
}

pub(crate) fn replace_private(path: &Path, body: &[u8]) -> std::result::Result<(), AtomicError> {
    private_write(body).write(path)
}

#[cfg(feature = "web")]
pub(crate) fn create_private(path: &Path, body: &[u8]) -> std::result::Result<(), AtomicError> {
    private_write(body).new_only().write(path)
}

pub(crate) fn atomic_io_error(error: AtomicError) -> Error {
    let kind = error
        .source
        .as_ref()
        .map_or(std::io::ErrorKind::Other, std::io::Error::kind);
    Error::Io(std::io::Error::new(kind, error.to_string()))
}

#[cfg(feature = "web")]
pub(crate) fn ensure_private_directory(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path).map_err(Error::Io)?;
    restrict_to_owner(path, 0o700)
}

#[cfg(unix)]
#[cfg(feature = "web")]
fn restrict_to_owner(path: &Path, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).map_err(Error::Io)
}

#[cfg(not(unix))]
#[cfg(feature = "web")]
fn restrict_to_owner(_path: &Path, _mode: u32) -> Result<()> {
    // Windows inherits the user profile's ACL, which is already owner-only.
    Ok(())
}
