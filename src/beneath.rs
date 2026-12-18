//! Files beneath a directory, reached without leaving it.
//!
//! A path names a place only until something renames, replaces or links over
//! one of its components. So every open here goes through a directory handle
//! that is already open, one name at a time, and never through a symlink: what
//! was checked is what is read. Serving a page's file and reading a trusted
//! pack both stand on it.

use std::fs::File;
use std::io;
use std::path::Path;

use walkdir::OpenOptions;
use walkdir::cursor::Dir;
#[cfg(unix)]
use walkdir::os::unix::OpenOptionsExt;
#[cfg(windows)]
use walkdir::os::windows::OpenOptionsExt;

/// The directory `name` inside `directory`, never reached through a symlink.
pub(crate) fn open_dir(directory: &Dir, name: &Path) -> io::Result<Dir> {
    let child = directory.open_dir_with(name, &without_following())?;
    // Windows opens a link as the link itself instead of refusing it, so the
    // object that actually opened is the one checked.
    if !child.self_metadata()?.file_type().is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    Ok(child)
}

/// `name` inside `directory`, opened for reading and never through a symlink.
///
/// The caller checks that the handle is a regular file before reading it. On
/// Unix the open does not block, so a FIFO or device standing where a file was
/// expected cannot hold it up before that check rejects it.
pub(crate) fn open_file(directory: &Dir, name: &Path) -> io::Result<File> {
    directory.open_file_with(name, &without_following())
}

fn without_following() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    options
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::io::Read;

    use super::*;

    #[test]
    fn a_file_opens_and_reads_as_itself() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("style.css"), b"body {}").unwrap();
        let mut file = open_file(&Dir::open(root.path()).unwrap(), Path::new("style.css")).unwrap();
        assert!(file.metadata().unwrap().is_file());
        let mut text = String::new();
        file.read_to_string(&mut text).unwrap();
        assert_eq!(text, "body {}");
    }

    /// A name that is a link by the time it is opened is never read through,
    /// whatever it points at: a listing that saw a file is not taken on trust.
    #[test]
    fn a_link_where_a_file_was_is_not_followed() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret"), b"outside").unwrap();
        link_file(
            &outside.path().join("secret"),
            &root.path().join("style.css"),
        );
        // Unix refuses the open; Windows opens the link itself, which is not
        // a file. Either way the outside bytes are never read.
        if let Ok(file) = open_file(&Dir::open(root.path()).unwrap(), Path::new("style.css")) {
            assert!(!file.metadata().unwrap().is_file());
        }
    }

    #[cfg(feature = "web")]
    #[test]
    fn a_directory_opens_as_itself() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("assets")).unwrap();
        std::fs::write(root.path().join("assets").join("style.css"), b"body {}").unwrap();
        let assets = open_dir(&Dir::open(root.path()).unwrap(), Path::new("assets")).unwrap();
        assert!(open_file(&assets, Path::new("style.css")).is_ok());
    }

    #[cfg(feature = "web")]
    #[test]
    fn a_link_where_a_directory_was_is_not_followed() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        link_dir(outside.path(), &root.path().join("assets"));
        assert!(open_dir(&Dir::open(root.path()).unwrap(), Path::new("assets")).is_err());
    }

    #[cfg(unix)]
    fn link_file(target: &Path, link: &Path) {
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    #[cfg(all(unix, feature = "web"))]
    fn link_dir(target: &Path, link: &Path) {
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    #[cfg(windows)]
    fn link_file(target: &Path, link: &Path) {
        std::os::windows::fs::symlink_file(target, link).unwrap();
    }

    #[cfg(all(windows, feature = "web"))]
    fn link_dir(target: &Path, link: &Path) {
        std::os::windows::fs::symlink_dir(target, link).unwrap();
    }
}
