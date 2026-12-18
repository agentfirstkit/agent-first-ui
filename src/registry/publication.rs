use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};

use super::{
    SessionEnding, UiSessionEntry, ending::write_ended_record, entry_path, resolve_directory,
    scan::invalidate_scan,
};
use crate::{
    Error, Result, lock,
    private_file::{atomic_io_error, ensure_private_directory, replace_private},
};

/// Holds the announcement lock and withdraws the entry on drop.
pub(crate) struct RegistryHandle {
    published: Option<Arc<PublishedEntry>>,
}

struct PublishedEntry {
    path: PathBuf,
    ended_path: PathBuf,
    session_id: String,
    registration_id: String,
    ending: Mutex<Option<SessionEnding>>,
    // Declared last: fields drop after `Drop::drop`, so the lock is released
    // only once the ending record is written and the files are gone.
    _lock: crate::file_lease::Lease,
}

pub(crate) fn unpublished() -> RegistryHandle {
    RegistryHandle { published: None }
}

// Serialize entry rewrites and withdrawal within the announcing process.
// Only the announcement lock holder rewrites entries. Scanners remove them
// and write endings, so an in-process lock covers the whole read-modify-write.
static ENTRY_UPDATE: Mutex<()> = Mutex::new(());

/// Activity may arrive after withdrawal. Never reopen a new session by ID.
#[derive(Default, Clone)]
pub(crate) struct InputRecorder(Weak<PublishedEntry>);

impl InputRecorder {
    pub(crate) fn record(&self, time: u64) -> Result<()> {
        if let Some(entry) = self.0.upgrade() {
            update_entry(&entry, |entry| entry.last_input_epoch_ms = Some(time))?;
        }
        Ok(())
    }
}

impl RegistryHandle {
    pub(crate) fn input_recorder(&self) -> InputRecorder {
        InputRecorder(
            self.published
                .as_ref()
                .map(Arc::downgrade)
                .unwrap_or_default(),
        )
    }

    pub(crate) fn set_waits_for_decision(&self, waiting: bool) -> Result<()> {
        if let Some(published) = &self.published {
            update_entry(published, |entry| entry.waits_for_decision = waiting)?;
        }
        Ok(())
    }

    /// Record how the session ended; written when the handle drops.
    pub(crate) fn set_ending(&self, ending: SessionEnding) {
        if let Some(published) = &self.published {
            *lock(&published.ending) = Some(ending);
        }
    }
}

impl Drop for PublishedEntry {
    fn drop(&mut self) {
        let _update = lock(&ENTRY_UPDATE);
        if !super::entry::read_entry(&self.path)
            .is_some_and(|entry| entry.registration_id == self.registration_id)
        {
            return;
        }
        let ending = (*lock(&self.ending)).unwrap_or(if std::thread::panicking() {
            SessionEnding::Failed
        } else {
            SessionEnding::Withdrawn
        });
        // A failed write does not stop the cleanup below.
        let _ignored = write_ended_record(
            &self.ended_path,
            &self.session_id,
            &self.registration_id,
            ending,
        );
        let _ignored = fs::remove_file(&self.path);
        if let Some(directory) = self.path.parent() {
            invalidate_scan(directory);
        }
    }
}

/// Announce `entry` in `directory` when supplied, else in the machine-wide
/// sessions directory, locking before writing. Fails when it cannot.
///
/// Whether a failure matters is the caller's call, because callers are not in
/// the same position. A session with a window or a URL of its own still works
/// when this fails; it is only invisible to `afui host list`. A `hosted`
/// delivery or an announced upstream has nothing else — the listing *is* the
/// delivery — so a failure that went unmentioned would leave a Provider
/// waiting on a session nobody can find.
pub(crate) fn publish_in(
    directory: Option<&Path>,
    entry: &UiSessionEntry,
) -> Result<RegistryHandle> {
    let directory = resolve_directory(directory)?;
    ensure_private_directory(&directory)?;
    let path = entry_path(&directory, &entry.session_id);
    let body = serde_json::to_vec_pretty(entry)
        .map_err(|error| Error::Io(std::io::Error::other(error.to_string())))?;
    let lock_path = path.with_extension("lock");
    let lock = crate::file_lease::Lease::claim(&lock_path).map_err(Error::Io)?;
    match replace_private(&path, &body) {
        Ok(()) => {}
        // An installed entry is live while this process holds its lock.
        Err(error) if error.commit_uncertain() => {}
        Err(error) => {
            return Err(atomic_io_error(error));
        }
    }
    // A previous instance may have left an ending under the same session ID.
    let _ = fs::remove_file(path.with_extension("ended"));
    invalidate_scan(&directory);
    Ok(RegistryHandle {
        published: Some(Arc::new(PublishedEntry {
            registration_id: entry.registration_id.clone(),
            ended_path: path.with_extension("ended"),
            session_id: entry.session_id.clone(),
            ending: Mutex::new(None),
            path,
            _lock: lock,
        })),
    })
}

fn update_entry(
    published: &PublishedEntry,
    update: impl FnOnce(&mut UiSessionEntry),
) -> Result<()> {
    let path = &published.path;
    let _guard = lock(&ENTRY_UPDATE);
    if !path.is_file() {
        return Ok(());
    }
    let mut entry: UiSessionEntry = serde_json::from_slice(&fs::read(path).map_err(Error::Io)?)
        .map_err(|e| Error::Io(std::io::Error::other(e.to_string())))?;
    if entry.registration_id != published.registration_id {
        return Ok(());
    }
    let before = entry.clone();
    update(&mut entry);
    if entry == before {
        return Ok(());
    }
    let body = serde_json::to_vec_pretty(&entry)
        .map_err(|e| Error::Io(std::io::Error::other(e.to_string())))?;
    match replace_private(path, &body) {
        Ok(()) => {}
        Err(error) if error.commit_uncertain() => {}
        Err(error) => return Err(atomic_io_error(error)),
    }
    if let Some(directory) = path.parent() {
        invalidate_scan(directory);
    }
    Ok(())
}
