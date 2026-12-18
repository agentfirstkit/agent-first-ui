use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::{
    SessionEnding, UiSessionEntry,
    ending::{prune_ended_record, write_ended_record},
    entry::read_entry,
    entry_path, file_key, sessions_directory,
};
use crate::{Error, Result, lock};

/// Every live session this user owns, with ended entries removed.
pub fn list_sessions() -> Result<Vec<UiSessionEntry>> {
    list_sessions_in(&sessions_directory()?)
}

/// Every live session registered in `directory`, with ended entries
/// removed. The supplied path keys the shared scan. A missing directory has
/// no sessions or cached scan. Other directory read failures are returned.
pub fn list_sessions_in(directory: &Path) -> Result<Vec<UiSessionEntry>> {
    scan_sessions_in(directory).map(|scan| scan.live.clone())
}

/// One pass over the registry: the sessions it confirmed, and those whose
/// file is still there but that this pass could not confirm either way.
#[derive(Default)]
pub(super) struct Scan {
    pub(super) live: Vec<UiSessionEntry>,
    /// Filename stems of entries whose identity or liveness could not be read.
    pub(super) unconfirmed_keys: BTreeSet<String>,
}

/// How long a pass over a directory is reused by the next caller in this
/// process. Short enough to sit below the usual poll cadence, so no caller
/// sees meaningfully stale data, yet long enough that callers polling the same
/// directory independently share one walk instead of each making their own.
pub(super) const SCAN_SHARE_WINDOW: Duration = Duration::from_millis(150);

/// How often a directory's expired ending records are looked for. A record
/// outlives its retention by at most this much, which nobody can observe, and
/// an ordinary pass skips every ending record without touching it.
const ENDED_PRUNE_INTERVAL: Duration = Duration::from_secs(60);

/// What this process knows about one registry directory between scans.
#[derive(Default)]
struct DirectoryCache {
    /// Bumped by every write this process makes to the directory, so a pass
    /// that began before the write is never shared after it.
    writes: AtomicU64,
    scans: Mutex<DirectoryScans>,
}

#[derive(Default)]
struct DirectoryScans {
    shared: Option<SharedScan>,
    last_prune: Option<Instant>,
}

struct SharedScan {
    taken: Instant,
    writes: u64,
    scan: Arc<Scan>,
}

/// Each supplied path owns a cache until a walk finds the directory missing.
type DirectoryCaches = HashMap<PathBuf, Arc<DirectoryCache>>;

fn directory_caches() -> &'static Mutex<DirectoryCaches> {
    static CACHES: OnceLock<Mutex<DirectoryCaches>> = OnceLock::new();
    CACHES.get_or_init(Default::default)
}

fn directory_cache(directory: &Path) -> Arc<DirectoryCache> {
    let mut caches = lock(directory_caches());
    caches.entry(directory.to_owned()).or_default().clone()
}

/// Note that this process changed `directory`, so the next scan reads it
/// afresh. A directory never scanned has nothing to invalidate.
pub(super) fn invalidate_scan(directory: &Path) {
    let found = lock(directory_caches()).get(directory).cloned();
    if let Some(cache) = found {
        cache.writes.fetch_add(1, Ordering::SeqCst);
    }
}

/// A pass keyed by the supplied path, shared with callers that asked within
/// [`SCAN_SHARE_WINDOW`] unless this process wrote to the directory since.
/// Callers arriving during a walk wait for it and share its result.
/// A missing directory evicts its cache. Other read errors propagate.
pub(super) fn scan_sessions_in(directory: &Path) -> Result<Arc<Scan>> {
    let cache = directory_cache(directory);
    let mut scans = lock(&cache.scans);
    let writes = cache.writes.load(Ordering::SeqCst);
    if let Some(shared) = &scans.shared
        && shared.writes == writes
        && shared.taken.elapsed() < SCAN_SHARE_WINDOW
    {
        return Ok(shared.scan.clone());
    }
    let prune = scans
        .last_prune
        .is_none_or(|last| last.elapsed() >= ENDED_PRUNE_INTERVAL);
    let Some(scan) = walk_sessions_in(directory, prune)? else {
        drop(scans);
        let mut caches = lock(directory_caches());
        if caches
            .get(directory)
            .is_some_and(|current| Arc::ptr_eq(current, &cache))
        {
            caches.remove(directory);
        }
        return Ok(Arc::new(Scan::default()));
    };
    let scan = Arc::new(scan);
    if prune {
        scans.last_prune = Some(Instant::now());
    }
    scans.shared = Some(SharedScan {
        taken: Instant::now(),
        writes,
        scan: scan.clone(),
    });
    Ok(scan)
}

/// Walk the directory. `prune` also removes expired ending records; without it
/// they are skipped unread.
fn walk_sessions_in(directory: &Path, prune: bool) -> Result<Option<Scan>> {
    let items = match fs::read_dir(directory) {
        Ok(items) => items,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Error::Io(error)),
    };
    let mut scan = Scan::default();
    for item in items {
        let path = item.map_err(Error::Io)?.path();
        if path.extension().is_some_and(|ext| ext == "lock")
            && path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|key| key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            if matches!(path.with_extension("json").try_exists(), Ok(false)) {
                let _ = crate::file_lease::Lease::acquire(&path, false);
            }
            continue;
        }
        if path
            .extension()
            .is_some_and(|extension| extension == "ended")
        {
            if prune {
                prune_ended_record(&path);
            }
            continue;
        }
        if path.extension().is_none_or(|extension| extension != "json") {
            continue;
        }
        let Some(key) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        // Only check a lock or reclaim a file after its contents confirm its identity.
        let Some(entry) = read_entry(&path).filter(|entry| file_key(&entry.session_id) == key)
        else {
            scan.unconfirmed_keys.insert(key.to_owned());
            continue;
        };
        match liveness(&path, &entry) {
            Liveness::Live => scan.live.push(entry),
            Liveness::Unconfirmed => {
                scan.unconfirmed_keys.insert(key.to_owned());
            }
            Liveness::Ended => {}
        }
    }
    let entries = &mut scan.live;
    // The order things happened, which is the order a person remembers them
    // in. The identity tuple only breaks ties, so two sessions announced in the
    // same millisecond still come back in one stable order rather than
    // swapping places between polls.
    entries.sort_by(|left, right| {
        (
            left.announced_at_epoch_ms,
            &left.provider_slug,
            &left.ui_kind_slug,
            &left.session_id,
        )
            .cmp(&(
                right.announced_at_epoch_ms,
                &right.provider_slug,
                &right.ui_kind_slug,
                &right.session_id,
            ))
    });
    Ok(Some(scan))
}

/// One live session by id, or `None` when it is not running.
pub fn find_session(session_id: &str) -> Result<Option<UiSessionEntry>> {
    find_session_in(&sessions_directory()?, session_id)
}

/// One live session by id from the registry in `directory`.
///
/// The file key derived from the session ID locates its entry and announcement lock.
pub fn find_session_in(directory: &Path, session_id: &str) -> Result<Option<UiSessionEntry>> {
    if !crate::identifier::is_key(session_id) {
        return Ok(None);
    }
    let path = entry_path(directory, session_id);
    let Some(entry) = read_entry(&path).filter(|entry| entry.session_id == session_id) else {
        return Ok(None);
    };
    Ok(matches!(liveness(&path, &entry), Liveness::Live).then_some(entry))
}

/// What a listing can establish about one entry's announcement lock.
enum Liveness {
    Live,
    Ended,
    Unconfirmed,
}

/// Leave an `abandoned` record for an entry whose announcer vanished.
/// Create-only installation preserves any earlier recorded ending.
fn record_abandoned(path: &Path, entry: &UiSessionEntry) {
    let ended_path = path.with_extension("ended");
    let _ignored = write_ended_record(
        &ended_path,
        &entry.session_id,
        &entry.registration_id,
        SessionEnding::Abandoned,
    );
}

/// Check the sidecar lock and prune a record when its announcement has ended.
fn liveness(path: &Path, expected: &UiSessionEntry) -> Liveness {
    let _guard = match crate::file_lease::Lease::acquire(&path.with_extension("lock"), true) {
        Ok(Some(lease)) => lease,
        Ok(None) => return Liveness::Live,
        Err(_) => return Liveness::Unconfirmed,
    };
    // The first read may precede another scanner or a replacement publisher.
    // Keep exclusive ownership through the ending and both removals.
    if !read_entry(path).is_some_and(|current| {
        current.registration_id == expected.registration_id
            && current.session_id == expected.session_id
    }) {
        return Liveness::Unconfirmed;
    }
    record_abandoned(path, expected);
    let _ignored = fs::remove_file(path);
    Liveness::Ended
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::registry::{ending::ENDED_RECORD_RETENTION, session_ending_in};

    #[test]
    fn ending_records_are_pruned_once_per_interval_and_skipped_otherwise() {
        let directory = tempfile::tempdir().unwrap();
        let aged = std::time::SystemTime::now() - ENDED_RECORD_RETENTION * 2;
        let age = |path: &Path| {
            fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_times(fs::FileTimes::new().set_modified(aged))
                .unwrap();
        };
        let (first_id, second_id) = ("1".repeat(32), "2".repeat(32));
        let first = entry_path(directory.path(), &first_id).with_extension("ended");
        write_ended_record(&first, &first_id, "fixture", SessionEnding::Closed).unwrap();
        age(&first);
        list_sessions_in(directory.path()).unwrap();
        assert!(!first.exists());
        // A second expired record is left alone until the interval passes.
        let second = entry_path(directory.path(), &second_id).with_extension("ended");
        write_ended_record(&second, &second_id, "fixture", SessionEnding::Closed).unwrap();
        age(&second);
        invalidate_scan(directory.path());
        list_sessions_in(directory.path()).unwrap();
        assert!(second.exists());
        assert_eq!(
            session_ending_in(directory.path(), &second_id),
            Some(SessionEnding::Closed)
        );
        // Once the interval has passed the next pass removes it.
        let cache = directory_cache(directory.path());
        crate::lock(&cache.scans).last_prune =
            std::time::Instant::now().checked_sub(ENDED_PRUNE_INTERVAL);
        invalidate_scan(directory.path());
        list_sessions_in(directory.path()).unwrap();
        assert!(!second.exists());
    }
}
