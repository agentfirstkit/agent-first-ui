use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use super::{
    SessionEnding, UiSessionEntry,
    ending::registration_ending,
    file_key,
    scan::{Scan, scan_sessions_in},
    sessions_directory,
};

/// A change since the watcher's last successful registry snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SessionChange {
    /// A newly visible entry, including every entry in the initial snapshot.
    Announced(UiSessionEntry),
    /// Only a changed subject, decision-wait flag or last-input time produces this event.
    Updated(UiSessionEntry),
    /// A session whose registry entry is gone, or whose announcement lock was released.
    /// A session that a poll only failed to confirm is not ended. `ending` is
    /// `Withdrawn` when no ending record can be read.
    Ended {
        registration_id: String,
        session_id: String,
        ending: SessionEnding,
    },
}

/// Poll the same live registry as [`crate::list_sessions`], yielding only changes.
///
/// The first poll is immediate and announces every existing entry in listing
/// order. Later polls wait `interval` after the previous snapshot; zero is
/// clamped to one millisecond. Directory scans and ending-record reads run
/// together off the async executor.
/// A failed scan retains the last successful snapshot and retries after the
/// interval.
/// The same holds for one entry: a session whose file is still there but that
/// a poll could not read or whose lock it could not check keeps its last state.
/// Drop the stream to stop polling. A poll already running may finish.
///
/// Context is immutable session identity, not a mutable watch signal. Updates
/// compare only `subject`, `waits_for_decision`, and `last_input_epoch_ms`. Consumers
/// may filter the opaque context themselves and remember ids to match later `Ended`
/// events. Polling cannot observe a session created and ended between two snapshots.
/// Requires a Tokio runtime while polled; the CLI defaults to 500 ms.
pub fn watch_sessions(interval: Duration) -> impl futures_util::Stream<Item = SessionChange> {
    watch_sessions_in(sessions_directory().unwrap_or_default(), interval)
}

/// [`watch_sessions`] over the registry in `directory`.
pub fn watch_sessions_in(
    directory: PathBuf,
    interval: Duration,
) -> impl futures_util::Stream<Item = SessionChange> {
    struct Watch {
        directory: PathBuf,
        interval: Duration,
        first: bool,
        previous: BTreeMap<String, UiSessionEntry>,
        pending: VecDeque<SessionChange>,
    }
    futures_util::stream::unfold(
        Watch {
            directory,
            interval: interval.max(Duration::from_millis(1)),
            first: true,
            previous: BTreeMap::new(),
            pending: VecDeque::new(),
        },
        |mut watch| async move {
            loop {
                if let Some(change) = watch.pending.pop_front() {
                    return Some((change, watch));
                }
                if !watch.first {
                    tokio::time::sleep(watch.interval).await;
                }
                watch.first = false;
                let directory = watch.directory.clone();
                let previous: Vec<_> = watch
                    .previous
                    .values()
                    .map(|entry| (entry.session_id.clone(), entry.registration_id.clone()))
                    .collect();
                let Ok(Ok((scan, endings))) =
                    tokio::task::spawn_blocking(move || poll(&directory, &previous)).await
                else {
                    continue;
                };
                let mut current = BTreeMap::new();
                for entry in scan.live.iter().cloned() {
                    let change = match watch.previous.get(&entry.session_id) {
                        None => Some(SessionChange::Announced(entry.clone())),
                        Some(previous) if previous.registration_id != entry.registration_id => {
                            watch.pending.push_back(SessionChange::Ended {
                                session_id: previous.session_id.clone(),
                                registration_id: previous.registration_id.clone(),
                                ending: SessionEnding::Withdrawn,
                            });
                            Some(SessionChange::Announced(entry.clone()))
                        }
                        Some(previous)
                            if previous.subject != entry.subject
                                || previous.waits_for_decision != entry.waits_for_decision
                                || previous.last_input_epoch_ms != entry.last_input_epoch_ms =>
                        {
                            Some(SessionChange::Updated(entry.clone()))
                        }
                        Some(_) => None,
                    };
                    if let Some(change) = change {
                        watch.pending.push_back(change);
                    }
                    current.insert(entry.session_id.clone(), entry);
                }
                for (session_id, entry) in &watch.previous {
                    if current.contains_key(session_id) {
                        continue;
                    }
                    // A session this pass could not confirm has not ended: its
                    // file is still there. Keep what was last seen, so a slow
                    // probe does not read as an ending and a re-announcement.
                    if scan.unconfirmed_keys.contains(&file_key(session_id)) {
                        current.insert(session_id.clone(), entry.clone());
                    } else {
                        let ending = endings
                            .get(session_id)
                            .copied()
                            .unwrap_or(SessionEnding::Withdrawn);
                        watch.pending.push_back(SessionChange::Ended {
                            session_id: session_id.clone(),
                            registration_id: entry.registration_id.clone(),
                            ending,
                        });
                    }
                }
                watch.previous = current;
            }
        },
    )
}

/// Take a snapshot and read the endings of previously seen sessions confirmed gone.
fn poll(
    directory: &Path,
    previous: &[(String, String)],
) -> crate::Result<(Arc<Scan>, BTreeMap<String, SessionEnding>)> {
    let scan = scan_sessions_in(directory)?;
    let live: HashSet<_> = scan
        .live
        .iter()
        .map(|entry| entry.session_id.as_str())
        .collect();
    let mut endings = BTreeMap::new();
    for (id, registration_id) in previous {
        if !live.contains(id.as_str()) && !scan.unconfirmed_keys.contains(&file_key(id)) {
            let ending = registration_ending(directory, id, registration_id)
                .unwrap_or(SessionEnding::Withdrawn);
            endings.insert(id.clone(), ending);
        }
    }
    Ok((scan, endings))
}
