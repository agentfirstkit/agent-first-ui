use std::{fs, path::Path, time::Duration};

use serde::{Deserialize, Serialize};

use super::entry_path;
use crate::{
    Error, Result,
    private_file::{atomic_io_error, create_private},
};

/// Why a registered session left the registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SessionEnding {
    /// A person submitted the session's result.
    Completed,
    /// The session was explicitly ended: the served End control, a window
    /// closed by a person, or `afui session close`.
    Closed,
    /// The session's attention window lapsed with nobody acting on it.
    Expired,
    /// The session ended with an error.
    Failed,
    /// The provider withdrew the session without an outcome, or left no record.
    Withdrawn,
    /// The announcing process went away without withdrawing its entry.
    Abandoned,
    /// A value written by a newer version.
    #[serde(other)]
    Unknown,
}

/// The record `<file_key>.ended` holds. Readers ignore fields they do not know.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct EndedRecord {
    registration_id: String,
    session_id: String,
    ending: SessionEnding,
    ended_at_epoch_ms: u64,
}

/// How long an ending record is kept after its session left the registry.
pub(super) const ENDED_RECORD_RETENTION: Duration = Duration::from_hours(24);

pub(super) fn write_ended_record(
    path: &Path,
    session_id: &str,
    registration_id: &str,
    ending: SessionEnding,
) -> Result<()> {
    let record = EndedRecord {
        registration_id: registration_id.to_owned(),
        session_id: session_id.to_owned(),
        ending,
        ended_at_epoch_ms: crate::clock::epoch_millis(),
    };
    let body = serde_json::to_vec(&record)
        .map_err(|error| Error::Io(std::io::Error::other(error.to_string())))?;
    match create_private(path, &body) {
        Ok(()) => Ok(()),
        // The first record owns the ending, including when two scanners race.
        Err(error) if error.target_exists() => Ok(()),
        // An installed record serves its purpose for the lifetime of this machine.
        Err(error) if error.commit_uncertain() => Ok(()),
        Err(error) => Err(atomic_io_error(error)),
    }
}

fn read_ended_record(path: &Path) -> Option<EndedRecord> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// How a session that is no longer listed ended, if its record is still kept.
pub fn session_ending_in(directory: &Path, session_id: &str) -> Option<SessionEnding> {
    if !crate::identifier::is_key(session_id) {
        return None;
    }
    let record = read_ended_record(&entry_path(directory, session_id).with_extension("ended"))?;
    (record.session_id == session_id).then_some(record.ending)
}

pub(super) fn registration_ending(
    directory: &Path,
    session_id: &str,
    registration_id: &str,
) -> Option<SessionEnding> {
    let record = read_ended_record(&entry_path(directory, session_id).with_extension("ended"))?;
    (record.session_id == session_id && record.registration_id == registration_id)
        .then_some(record.ending)
}

/// Remove ending records older than [`ENDED_RECORD_RETENTION`].
pub(super) fn prune_ended_record(path: &Path) {
    let expired = fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|age| age > ENDED_RECORD_RETENTION);
    if expired {
        let _ignored = fs::remove_file(path);
    }
}
