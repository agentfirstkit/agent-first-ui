//! Where live sessions announce themselves, so something else can find them.
//!
//! A session lives inside whichever process created it — a review, a terminal
//! window, an inspection panel. Nothing could see across those
//! processes, so a person had no way to ask "what is waiting for me?" and the
//! `afui` CLI had nothing to schedule.
//!
//! Each active session writes one small file here and removes it when it ends.
//! That file holds the session's URL, and the URL holds its credential — so the
//! directory is created private to the user, every entry is written `0600`, and
//! the field is `_secret`-suffixed the way AFDATA requires. This is a private
//! handoff between one person's own processes, never a broadcast: it is not
//! emitted to stdout, and an agent reading a Provider's events still never sees
//! a credential.
//!
//! Entries outlive crashes. A reader prunes a record once its announcement lock
//! is gone or can be acquired.
//!
//! A session that leaves the registry also leaves a small `<file_key>.ended` record
//! saying why, kept for a day, so a watcher that saw the entry disappear can
//! still tell a person's decision from a provider that simply vanished.

use std::path::{Path, PathBuf};

use crate::{Result, global_afui_root};

mod ending;
mod entry;
mod publication;
mod scan;
mod watch;

pub use ending::{SessionEnding, session_ending_in};
pub use entry::{UiSessionEndpoint, UiSessionEntry};
pub use scan::{find_session, find_session_in, list_sessions, list_sessions_in};
pub use watch::{SessionChange, watch_sessions, watch_sessions_in};

pub(crate) use entry::{endpoint_url, session_entry};
pub(crate) use publication::{InputRecorder, RegistryHandle, publish_in, unpublished};

#[cfg(test)]
mod tests;

/// The registry selected by the launch file or the machine-wide configuration.
pub fn sessions_directory() -> Result<PathBuf> {
    crate::UiLaunchFile::from_env()?
        .and_then(|launch| launch.sessions_directory_path)
        .map_or_else(global_sessions_directory, Ok)
}

/// The registry under the machine-wide configuration directory.
pub fn global_sessions_directory() -> Result<PathBuf> {
    Ok(global_afui_root()?.join("sessions"))
}

fn resolve_directory(directory: Option<&Path>) -> Result<PathBuf> {
    directory.map_or_else(sessions_directory, |path| Ok(path.to_owned()))
}

/// The shared filename stem for a session's private files. Hashing the
/// opaque ID gives every valid ID a single portable path segment.
pub(crate) fn file_key(session_id: &str) -> String {
    blake3::hash(session_id.as_bytes()).to_hex().to_string()
}

/// Where the entry of `session_id` lives in `directory`.
pub(crate) fn entry_path(directory: &Path, session_id: &str) -> PathBuf {
    directory.join(format!("{}.json", file_key(session_id)))
}
