//! Shared checks for launcher-owned Unix socket directories and nodes.
use std::io;
use std::os::unix::{
    fs::{FileTypeExt, MetadataExt},
    net::SocketAddr,
};
use std::path::{Path, PathBuf};

pub(crate) fn uid() -> u32 {
    // SAFETY: geteuid takes no arguments.
    unsafe { libc::geteuid() }
}

pub(crate) fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

pub(crate) fn directory(path: &Path) -> io::Result<()> {
    let meta = path.symlink_metadata()?;
    if !meta.is_dir() || meta.uid() != uid() || meta.mode() & 0o7777 != 0o700 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "expected a private 0700 socket directory",
        ));
    }
    Ok(())
}

pub(crate) fn socket_path(root: &Path, node_slug: &str) -> io::Result<PathBuf> {
    if !agent_first_data::is_valid_slug(node_slug) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    directory(root)?;
    let path = root.join(node_slug);
    SocketAddr::from_pathname(&path)?;
    Ok(path)
}

pub(crate) fn identity(path: &Path) -> io::Result<(u64, u64)> {
    let meta = path.symlink_metadata()?;
    if !meta.file_type().is_socket() || meta.uid() != uid() {
        return Err(denied());
    }
    Ok((meta.dev(), meta.ino()))
}
