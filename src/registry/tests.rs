#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;

use super::{
    ending::{ENDED_RECORD_RETENTION, write_ended_record},
    entry::read_entry,
    scan::{SCAN_SHARE_WINDOW, invalidate_scan, scan_sessions_in},
};
use crate::{Error, UiSessionMetadata, private_file::write_private};

use super::*;
use crate::UiSessionId;

/// An entry carries the session's access URL, which is its credential.
#[test]
fn debug_output_withholds_the_access_and_window_urls() {
    let entry = UiSessionEntry {
        session_id: "0123".to_owned(),
        provider_slug: "reviewer".to_owned(),
        ui_kind_slug: "case_review".to_owned(),
        declaration: None,
        subject: None,
        context: None,
        waits_for_decision: false,
        registration_id: "fixture".into(),
        endpoint: crate::UiSessionEndpoint::External {
            access_url_secret: "http://127.0.0.1:8080/canary-access/".to_owned(),
            window_url_secret: Some("http://127.0.0.1:8080/canary-window/".to_owned()),
        },
        announced_at_epoch_ms: 0,
        owner_pid: 1,
        last_input_epoch_ms: None,
        restored_from: None,
    };
    let printed = format!("{entry:?}");
    assert!(!printed.contains("canary"), "{printed}");
    assert!(printed.contains("reviewer"), "{printed}");
}

/// Announce with no restore claim.
fn publish(
    directory: Option<&Path>,
    metadata: &UiSessionMetadata,
    subject: Option<String>,
    waits_for_decision: bool,
    access_url: &str,
    window_url: Option<&str>,
) -> Result<RegistryHandle> {
    publish_in(
        directory,
        &session_entry(
            metadata,
            subject,
            waits_for_decision,
            access_url,
            window_url,
            None,
        )?,
    )
}

/// The listing, a direct link page and an announced upstream all read the
/// restore claim the session resolved once, so it is the same in each.
#[test]
fn a_session_entry_carries_the_restore_claim_it_is_given() {
    let metadata = metadata("reviewer", "case_review");
    let restored = session_entry(
        &metadata,
        None,
        false,
        "http://127.0.0.1:1/x/",
        None,
        Some("session_prev".to_owned()),
    )
    .unwrap();
    assert_eq!(restored.restored_from.as_deref(), Some("session_prev"));
    let fresh = session_entry(&metadata, None, false, "http://127.0.0.1:1/x/", None, None).unwrap();
    assert_eq!(fresh.restored_from, None);
    let directory = tempfile::tempdir().unwrap();
    let _handle = publish_in(Some(directory.path()), &restored).unwrap();
    let listed = find_session_in(directory.path(), metadata.session_id.as_str())
        .unwrap()
        .unwrap();
    assert_eq!(listed.restored_from.as_deref(), Some("session_prev"));
}

/// A change another process made is only seen once the shared scan lapses;
/// a test that stands in for one does not wait for that.
fn another_process_changed_the_registry(directory: &Path) {
    invalidate_scan(directory);
}

fn metadata(provider: &str, kind: &str) -> UiSessionMetadata {
    UiSessionMetadata {
        provider_slug: provider.to_owned(),
        ui_kind_slug: kind.to_owned(),
        declaration: None,
        view: None,
        session_id: UiSessionId::generate().unwrap(),
        context: None,
    }
}

/// Each test gets its own registry root so they cannot see each other.
fn isolated_root() -> (tempfile::TempDir, crate::launch::TestLaunchConfig) {
    let root = tempfile::tempdir().unwrap();
    // SAFETY: tests in this module are serialised by `TEST_LOCK`.
    let launch = unsafe { crate::launch::TestLaunchConfig::set(root.path()) };
    (root, launch)
}

use crate::ENV_LOCK as TEST_LOCK;

/// A stand-in for a Provider's session host: something actually listening.
fn listening() -> (std::net::TcpListener, String) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://{}/deadbeefdeadbeef/",
        listener.local_addr().unwrap()
    );
    (listener, url)
}

fn rewrite_subject(path: &Path, subject: Option<String>) {
    let mut entry = read_entry(path).unwrap();
    entry.subject = subject;
    write_private(path, &serde_json::to_vec(&entry).unwrap()).unwrap();
}

// Simulate a publisher crashing without running its cleanup.
fn create_lock(path: &Path) -> std::io::Result<fs::File> {
    let file = fs::File::create_new(path)?;
    file.try_lock()?;
    Ok(file)
}

fn hold_fixture_lock(entry_path: &Path) -> fs::File {
    create_lock(&entry_path.with_extension("lock")).unwrap()
}

fn entry_with_id(id: &str) -> UiSessionEntry {
    let mut metadata = metadata("reviewer", "console");
    metadata.session_id = UiSessionId(id.to_owned());
    session_entry(&metadata, None, false, "http://127.0.0.1:1/x/", None, None).unwrap()
}

#[test]
fn a_session_id_of_any_shape_is_found() {
    let directory = tempfile::tempdir().unwrap();
    let id = "reviewer/会话-7";
    let entry = entry_with_id(id);
    let handle = publish_in(Some(directory.path()), &entry).unwrap();
    assert_eq!(find_session_in(directory.path(), id).unwrap(), Some(entry));
    let key = file_key(id);
    assert_eq!(key.len(), 64);
    assert!(key.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let mut names: Vec<_> = fs::read_dir(directory.path())
        .unwrap()
        .map(|item| item.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, [format!("{key}.json"), format!("{key}.lock")]);
    handle.set_ending(SessionEnding::Closed);
    drop(handle);
    assert_eq!(
        session_ending_in(directory.path(), id),
        Some(SessionEnding::Closed)
    );
}

#[test]
fn an_id_with_forbidden_characters_is_not_looked_up() {
    let directory = tempfile::tempdir().unwrap();
    for id in ["", "a b", "a\nb"] {
        let path = entry_path(directory.path(), id);
        let _lock = hold_fixture_lock(&path);
        fs::write(&path, serde_json::to_vec(&entry_with_id(id)).unwrap()).unwrap();
        write_ended_record(
            &path.with_extension("ended"),
            id,
            "fixture",
            SessionEnding::Closed,
        )
        .unwrap();
        assert_eq!(find_session_in(directory.path(), id).unwrap(), None);
        assert_eq!(session_ending_in(directory.path(), id), None);
    }
}

#[test]
fn an_entry_filed_under_the_wrong_key_is_left_alone() {
    let directory = tempfile::tempdir().unwrap();
    let path = entry_path(directory.path(), "inspector");
    let entry = entry_with_id("reviewer");
    fs::write(&path, serde_json::to_vec(&entry).unwrap()).unwrap();
    assert!(list_sessions_in(directory.path()).unwrap().is_empty());
    assert_eq!(
        find_session_in(directory.path(), "inspector").unwrap(),
        None
    );
    assert!(path.is_file());
    let ending = path.with_extension("ended");
    assert!(!ending.exists());
    write_ended_record(&ending, &entry.session_id, "fixture", SessionEnding::Closed).unwrap();
    assert_eq!(session_ending_in(directory.path(), "inspector"), None);
}

#[test]
fn an_entry_without_an_announcement_time_is_unconfirmed() {
    let directory = tempfile::tempdir().unwrap();
    let id = "reviewer";
    let path = entry_path(directory.path(), id);
    let mut entry = serde_json::to_value(entry_with_id(id)).unwrap();
    entry
        .as_object_mut()
        .unwrap()
        .remove("announced_at_epoch_ms")
        .unwrap();
    fs::write(&path, serde_json::to_vec(&entry).unwrap()).unwrap();
    assert!(list_sessions_in(directory.path()).unwrap().is_empty());
    let scan = scan_sessions_in(directory.path()).unwrap();
    assert!(scan.unconfirmed_keys.contains(&file_key(id)));
    assert!(path.is_file());
}

#[test]
fn recording_input_keeps_the_announcement_time() {
    let directory = tempfile::tempdir().unwrap();
    let id = "reviewer";
    let mut entry = entry_with_id(id);
    entry.announced_at_epoch_ms = 1_000;
    let _handle = publish_in(Some(directory.path()), &entry).unwrap();
    let path = entry_path(directory.path(), id);
    let before = read_entry(&path).unwrap();
    assert_eq!(before.announced_at_epoch_ms, 1_000);
    _handle.input_recorder().record(2_000).unwrap();
    let after = read_entry(&path).unwrap();
    assert_eq!(after.last_input_epoch_ms, Some(2_000));
    assert_eq!(after.announced_at_epoch_ms, before.announced_at_epoch_ms);
}

#[test]
fn concurrent_publication_and_listing_preserve_a_complete_live_entry() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _root = isolated_root();
    let metadata = metadata("reviewer", "case_review");
    let (_host, url) = listening();
    let padding = "x".repeat(32 * 1024);
    let handle = publish(
        None,
        &metadata,
        Some(format!("revision 0: {padding}")),
        true,
        &url,
        None,
    )
    .unwrap();
    let directory = sessions_directory().unwrap();
    let path = entry_path(&directory, metadata.session_id.as_str());
    let start = std::sync::Barrier::new(2);

    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            start.wait();
            for revision in 1..=128 {
                rewrite_subject(&path, Some(format!("revision {revision}: {padding}")));
            }
        });
        start.wait();
        for _ in 0..128 {
            let entry = find_session(metadata.session_id.as_str())
                .unwrap()
                .expect("publishing another revision must not hide a live session");
            assert_eq!(entry.endpoint.logical_url_secret().unwrap(), url);
            assert!(entry.waits_for_decision);
            assert!(entry.subject.unwrap().starts_with("revision "));
            let bytes = fs::read(&path).expect("listing must not remove the live entry");
            let complete: UiSessionEntry = serde_json::from_slice(&bytes)
                .expect("a concurrent reader must see a complete JSON record");
            assert_eq!(complete.session_id, metadata.session_id.as_str());
            assert_eq!(complete.endpoint.logical_url_secret().unwrap(), url);
        }
        writer.join().unwrap();
    });

    assert!(
        find_session(metadata.session_id.as_str())
            .unwrap()
            .is_some()
    );
    handle.input_recorder().record(7).unwrap();
    let listed = list_sessions_in(&directory).unwrap();
    assert_eq!(listed[0].subject, Some(format!("revision 128: {padding}")));
    assert_eq!(listed[0].last_input_epoch_ms, Some(7));
    assert!(path.with_extension("lock").is_file());
    drop(handle);
}

#[test]
fn malformed_registry_entries_are_left_in_place() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _root = isolated_root();
    let directory = sessions_directory().unwrap();
    fs::create_dir_all(&directory).unwrap();
    let partial = directory.join("partial.json");
    let missing_fields = directory.join("missing-fields.json");
    let partial_body = br#"{"session_id":"incomplete""#;
    let missing_fields_body = br#"{"session_id":"missing-fields"}"#;
    fs::write(&partial, partial_body).unwrap();
    fs::write(&missing_fields, missing_fields_body).unwrap();

    let entries = list_sessions().unwrap();
    assert!(
        entries.iter().all(|entry| {
            entry.session_id != "incomplete" && entry.session_id != "missing-fields"
        })
    );
    assert_eq!(fs::read(&partial).unwrap(), partial_body);
    assert_eq!(fs::read(&missing_fields).unwrap(), missing_fields_body);
}

#[test]
fn failed_publication_leaves_the_target_and_no_temporary_credentials() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("occupied.json");
    fs::create_dir(&target).unwrap();
    let sentinel = target.join("keep.txt");
    fs::write(&sentinel, b"existing target contents").unwrap();
    let before = fs::read_dir(root.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<std::collections::BTreeSet<_>>();

    assert!(matches!(
        write_private(&target, b"temporary-credential-canary"),
        Err(Error::Io(_))
    ));

    assert!(target.is_dir());
    assert_eq!(fs::read(&sentinel).unwrap(), b"existing target contents");
    let after = fs::read_dir(root.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        after, before,
        "failed publication must remove its temporary file"
    );
}

#[test]
fn a_published_session_is_visible_then_disappears_when_it_ends() {
    let directory = tempfile::tempdir().unwrap();
    let metadata = metadata("inspector", "table_inspect");
    let (host, url) = listening();
    drop(host);

    let handle = publish(
        Some(directory.path()),
        &metadata,
        Some("public.orders".to_owned()),
        true,
        &url,
        None,
    )
    .unwrap();
    let listed = list_sessions_in(directory.path()).unwrap();
    assert_eq!(listed.len(), 1, "listing does not require a listener");
    let mine = &listed[0];
    assert_eq!(mine.provider_slug, "inspector");
    assert_eq!(mine.ui_kind_slug, "table_inspect");
    assert_eq!(mine.subject.as_deref(), Some("public.orders"));
    assert_eq!(mine.endpoint.logical_url_secret().unwrap(), url);
    assert_eq!(mine.owner_pid, std::process::id());
    assert!(mine.waits_for_decision);

    let path = entry_path(directory.path(), &mine.session_id);
    let lock_path = path.with_extension("lock");
    assert!(path.is_file());
    assert!(lock_path.is_file());
    drop(handle);
    assert!(!path.exists());
    assert!(!lock_path.exists());
    assert!(list_sessions_in(directory.path()).unwrap().is_empty());
}

#[test]
fn stopping_the_host_withdraws_its_announcement_when_the_handle_drops() {
    let directory = tempfile::tempdir().unwrap();
    let metadata = metadata("reviewer", "case_review");
    let (host, url) = listening();
    let handle = publish(Some(directory.path()), &metadata, None, false, &url, None).unwrap();
    let id = metadata.session_id.as_str();
    drop(host);
    assert!(find_session_in(directory.path(), id).unwrap().is_some());
    drop(handle);
    assert!(find_session_in(directory.path(), id).unwrap().is_none());
}

/// A lock check that fails with an I/O error leaves the last state intact.
#[cfg(unix)]
#[test]
fn a_watcher_does_not_end_a_session_its_poll_could_not_confirm() {
    use futures_util::StreamExt;
    use std::time::Duration;

    let directory = tempfile::tempdir().unwrap();
    let metadata = metadata("reviewer", "case_review");
    let (host, url) = listening();
    let handle = publish(Some(directory.path()), &metadata, None, false, &url, None).unwrap();
    let id = metadata.session_id.as_str();
    let path = entry_path(directory.path(), id);
    let lock_path = path.with_extension("lock");
    let saved_lock = path.with_extension("saved");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let changes = watch_sessions_in(directory.path().to_owned(), Duration::from_millis(5));
        tokio::pin!(changes);
        let first = tokio::time::timeout(Duration::from_secs(3), changes.next()).await;
        let Ok(Some(SessionChange::Announced(first))) = first else {
            panic!("expected announcement")
        };
        let registration_id = first.registration_id;

        fs::rename(&lock_path, &saved_lock).unwrap();
        std::os::unix::fs::symlink(&lock_path, &lock_path).unwrap();
        assert!(find_session_in(directory.path(), id).unwrap().is_none());
        assert!(path.is_file());
        assert!(fs::symlink_metadata(&lock_path).unwrap().is_symlink());
        let quiet = tokio::time::timeout(Duration::from_millis(200), changes.next()).await;
        assert!(
            quiet.is_err(),
            "an unconfirmed session must not change: {quiet:?}"
        );

        fs::rename(&saved_lock, &lock_path).unwrap();
        drop(host);
        drop(handle);
        let ended = tokio::time::timeout(Duration::from_secs(3), changes.next()).await;
        assert_eq!(
            ended,
            Ok(Some(SessionChange::Ended {
                registration_id,
                session_id: id.to_owned(),
                ending: SessionEnding::Withdrawn,
            }))
        );
    });
}

type Watch = std::pin::Pin<Box<dyn futures_util::Stream<Item = SessionChange> + Send>>;

fn watch(directory: &Path) -> Watch {
    Box::pin(watch_sessions_in(
        directory.to_owned(),
        std::time::Duration::from_millis(5),
    ))
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

async fn next_change(changes: &mut Watch) -> SessionChange {
    use futures_util::StreamExt;
    tokio::time::timeout(std::time::Duration::from_secs(3), changes.next())
        .await
        .expect("a change arrives")
        .expect("the stream stays open")
}

#[test]
fn a_session_ended_with_a_reason_reports_that_reason_and_keeps_only_its_record() {
    for ending in [
        SessionEnding::Closed,
        SessionEnding::Completed,
        SessionEnding::Expired,
    ] {
        let directory = tempfile::tempdir().unwrap();
        let metadata = metadata("reviewer", "case_review");
        let (_host, url) = listening();
        let handle = publish(Some(directory.path()), &metadata, None, false, &url, None).unwrap();
        let id = metadata.session_id.as_str().to_owned();
        block_on(async {
            let mut changes = watch(directory.path());
            let SessionChange::Announced(first) = next_change(&mut changes).await else {
                panic!("expected announcement")
            };
            let registration_id = first.registration_id;
            handle.set_ending(ending);
            drop(handle);
            assert_eq!(
                next_change(&mut changes).await,
                SessionChange::Ended {
                    registration_id,
                    session_id: id.clone(),
                    ending
                }
            );
        });
        let mut names: Vec<_> = fs::read_dir(directory.path())
            .unwrap()
            .map(|item| item.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [format!("{}.ended", file_key(metadata.session_id.as_str()))]
        );
    }
}

#[test]
fn dropping_a_session_without_a_reason_withdraws_it() {
    let directory = tempfile::tempdir().unwrap();
    let metadata = metadata("reviewer", "case_review");
    let (_host, url) = listening();
    let handle = publish(Some(directory.path()), &metadata, None, false, &url, None).unwrap();
    drop(handle);
    assert_eq!(
        session_ending_in(directory.path(), metadata.session_id.as_str()),
        Some(SessionEnding::Withdrawn)
    );
}

/// Announce an entry by hand so the test, not a handle, owns the lock.
fn announce_by_hand(directory: &Path, metadata: &UiSessionMetadata) -> (PathBuf, fs::File) {
    let entry = session_entry(metadata, None, false, "http://127.0.0.1:1/x/", None, None).unwrap();
    let path = entry_path(directory, &entry.session_id);
    let lock = create_lock(&path.with_extension("lock")).unwrap();
    fs::write(&path, serde_json::to_vec(&entry).unwrap()).unwrap();
    (path, lock)
}

#[test]
fn an_announcer_that_vanishes_leaves_an_abandoned_record() {
    let directory = tempfile::tempdir().unwrap();
    let metadata = metadata("reviewer", "case_review");
    let id = metadata.session_id.as_str().to_owned();
    let (path, lock) = announce_by_hand(directory.path(), &metadata);
    block_on(async {
        let mut changes = watch(directory.path());
        let SessionChange::Announced(first) = next_change(&mut changes).await else {
            panic!("expected announcement")
        };
        let registration_id = first.registration_id;
        drop(lock);
        assert_eq!(
            next_change(&mut changes).await,
            SessionChange::Ended {
                registration_id,
                session_id: id,
                ending: SessionEnding::Abandoned
            }
        );
    });
    assert!(!path.exists());
    assert!(!path.with_extension("lock").exists());
    assert_eq!(
        session_ending_in(directory.path(), metadata.session_id.as_str()),
        Some(SessionEnding::Abandoned)
    );
    assert!(
        fs::read_to_string(path.with_extension("ended"))
            .unwrap()
            .contains("\"abandoned\"")
    );
}

#[test]
fn an_existing_ending_record_is_never_replaced() {
    let directory = tempfile::tempdir().unwrap();
    let session_id = UiSessionId::generate().unwrap();
    let id = session_id.as_str();
    let path = entry_path(directory.path(), id).with_extension("ended");
    write_ended_record(&path, id, "fixture", SessionEnding::Closed).unwrap();
    write_ended_record(&path, id, "fixture", SessionEnding::Abandoned).unwrap();
    assert_eq!(
        session_ending_in(directory.path(), id),
        Some(SessionEnding::Closed)
    );
}

#[test]
fn an_abandoned_entry_keeps_the_ending_its_announcer_recorded() {
    let directory = tempfile::tempdir().unwrap();
    let metadata = metadata("reviewer", "console");
    let id = metadata.session_id.as_str();
    let entry = session_entry(&metadata, None, false, "http://127.0.0.1:1/x/", None, None).unwrap();
    let path = entry_path(directory.path(), id);
    fs::write(&path, serde_json::to_vec(&entry).unwrap()).unwrap();
    write_ended_record(
        &path.with_extension("ended"),
        id,
        "fixture",
        SessionEnding::Closed,
    )
    .unwrap();
    assert!(list_sessions_in(directory.path()).unwrap().is_empty());
    assert!(!path.exists());
    assert_eq!(
        session_ending_in(directory.path(), id),
        Some(SessionEnding::Closed)
    );
}

#[test]
fn a_reader_does_not_overwrite_an_earlier_ending_with_abandoned() {
    let directory = tempfile::tempdir().unwrap();
    let metadata = metadata("reviewer", "case_review");
    let id = metadata.session_id.as_str();
    let (path, lock) = announce_by_hand(directory.path(), &metadata);
    write_ended_record(
        &path.with_extension("ended"),
        id,
        "fixture",
        SessionEnding::Closed,
    )
    .unwrap();
    drop(lock);
    assert!(list_sessions_in(directory.path()).unwrap().is_empty());
    assert_eq!(
        session_ending_in(directory.path(), id),
        Some(SessionEnding::Closed)
    );
}

#[test]
fn one_reader_pruning_a_leftover_does_not_hide_the_ending_from_others() {
    let directory = tempfile::tempdir().unwrap();
    let metadata = metadata("reviewer", "case_review");
    let id = metadata.session_id.as_str().to_owned();
    let (_path, lock) = announce_by_hand(directory.path(), &metadata);
    block_on(async {
        let mut changes = watch(directory.path());
        let SessionChange::Announced(first) = next_change(&mut changes).await else {
            panic!("expected announcement")
        };
        let registration_id = first.registration_id;
        drop(lock);
        another_process_changed_the_registry(directory.path());
        assert!(list_sessions_in(directory.path()).unwrap().is_empty());
        assert_eq!(
            session_ending_in(directory.path(), &id),
            Some(SessionEnding::Abandoned)
        );
        assert_eq!(
            next_change(&mut changes).await,
            SessionChange::Ended {
                registration_id,
                session_id: id,
                ending: SessionEnding::Abandoned
            }
        );
    });
}

#[test]
fn expired_ending_records_are_pruned_and_fresh_ones_kept() {
    let directory = tempfile::tempdir().unwrap();
    let old = entry_path(directory.path(), "old").with_extension("ended");
    let fresh = entry_path(directory.path(), "fresh").with_extension("ended");
    write_ended_record(&old, "old", "fixture", SessionEnding::Closed).unwrap();
    write_ended_record(&fresh, "fresh", "fixture", SessionEnding::Closed).unwrap();
    let aged = std::time::SystemTime::now() - ENDED_RECORD_RETENTION * 2;
    fs::File::options()
        .write(true)
        .open(&old)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(aged))
        .unwrap();
    assert!(list_sessions_in(directory.path()).unwrap().is_empty());
    assert!(!old.exists());
    assert!(fresh.exists());
}

#[test]
fn a_missing_directory_lists_nothing() {
    let root = tempfile::tempdir().unwrap();
    assert!(
        list_sessions_in(&root.path().join("sessions"))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_path_that_is_not_a_directory_is_an_error() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("sessions");
    fs::write(&path, b"").unwrap();
    assert!(matches!(list_sessions_in(&path), Err(Error::Io(_))));
}

#[test]
fn a_directory_recreated_after_removal_is_read_afresh() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("sessions");
    let first = metadata("reviewer", "console");
    let handle = publish(
        Some(&path),
        &first,
        None,
        false,
        "http://127.0.0.1:1/x/",
        None,
    )
    .unwrap();
    assert_eq!(
        list_sessions_in(&path).unwrap()[0].session_id,
        first.session_id.as_str()
    );
    drop(handle);
    fs::remove_dir_all(&path).unwrap();
    assert!(list_sessions_in(&path).unwrap().is_empty());
    fs::create_dir(&path).unwrap();
    let second = metadata("inspector", "console");
    // An independent publisher cannot invalidate this process's shared scan.
    let (_entry, _lock) = announce_by_hand(&path, &second);
    assert_eq!(
        list_sessions_in(&path).unwrap()[0].session_id,
        second.session_id.as_str()
    );
}

#[cfg(unix)]
#[test]
fn an_unreadable_directory_ends_nothing() {
    use futures_util::StreamExt;
    use tokio::time::timeout;

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("sessions");
    let saved = root.path().join("saved");
    let metadata = metadata("reviewer", "console");
    let handle = publish(
        Some(&path),
        &metadata,
        None,
        false,
        "http://127.0.0.1:1/x/",
        None,
    )
    .unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut changes = watch(&path);
        let SessionChange::Announced(first) = next_change(&mut changes).await else {
            panic!("expected announcement")
        };
        let registration_id = first.registration_id;
        fs::rename(&path, &saved).unwrap();
        fs::write(&path, b"").unwrap();
        let quiet = SCAN_SHARE_WINDOW * 2;
        assert!(timeout(quiet, changes.next()).await.is_err());
        // Timing out next() can leave its blocking scan in flight. Drain
        // the single worker before the two-step restoration makes the path
        // briefly absent, which would legitimately end the session.
        tokio::task::spawn_blocking(|| ()).await.unwrap();
        fs::remove_file(&path).unwrap();
        fs::rename(&saved, &path).unwrap();
        assert!(timeout(quiet, changes.next()).await.is_err());
        drop(handle);
        assert_eq!(
            next_change(&mut changes).await,
            SessionChange::Ended {
                registration_id,
                session_id: metadata.session_id.as_str().to_owned(),
                ending: SessionEnding::Withdrawn,
            }
        );
        assert!(timeout(quiet, changes.next()).await.is_err());
    });
}

#[test]
fn scans_of_one_directory_share_a_pass_until_this_process_writes() {
    let directory = tempfile::tempdir().unwrap();
    let first = scan_sessions_in(directory.path()).unwrap();
    let second = scan_sessions_in(directory.path()).unwrap();
    assert!(std::sync::Arc::ptr_eq(&first, &second));
    // A change by another process is seen only after the window lapses.
    let foreign = metadata("reviewer", "case_review");
    let (_path, _lock) = announce_by_hand(directory.path(), &foreign);
    assert!(list_sessions_in(directory.path()).unwrap().is_empty());
    std::thread::sleep(SCAN_SHARE_WINDOW + std::time::Duration::from_millis(50));
    assert_eq!(list_sessions_in(directory.path()).unwrap().len(), 1);
    // This process's own announcement is visible at once, and so is its end.
    let handle = publish(
        Some(directory.path()),
        &metadata("inspector", "case_review"),
        None,
        false,
        "http://127.0.0.1:1/a",
        None,
    )
    .unwrap();
    assert_eq!(list_sessions_in(directory.path()).unwrap().len(), 2);
    drop(handle);
    assert_eq!(list_sessions_in(directory.path()).unwrap().len(), 1);
}

#[test]
fn an_unknown_ending_reads_as_unknown() {
    let directory = tempfile::tempdir().unwrap();
    let id = "f".repeat(32);
    fs::write(
        entry_path(directory.path(), &id).with_extension("ended"),
        format!(
            r#"{{"session_id":"{id}","registration_id":"fixture","ending":"teleported","ended_at_epoch_ms":1,"extra":true}}"#
        ),
    )
    .unwrap();
    // This ID has no ending record.
    assert_eq!(session_ending_in(directory.path(), "future"), None);
    assert_eq!(
        session_ending_in(directory.path(), &id),
        Some(SessionEnding::Unknown)
    );
}

#[test]
fn a_registry_path_that_is_a_file_refuses_publication() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let (root, _launch_config) = isolated_root();
    let blocked = root.path().join("sessions");
    fs::write(&blocked, "blocked").unwrap();
    let (_host, url) = listening();
    let metadata = metadata("reviewer", "case_review");
    assert!(publish(None, &metadata, None, false, &url, None).is_err());
    assert_eq!(fs::read_to_string(blocked).unwrap(), "blocked");
}

#[test]
fn an_upstream_whose_announcer_died_stops_being_listed_though_its_host_answers() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _root = isolated_root();
    // An upstream can still be listening when its announcer releases its lock.
    let (host, url) = listening();

    let directory = sessions_directory().unwrap();
    fs::create_dir_all(&directory).unwrap();
    let mut entry = UiSessionEntry {
        session_id: String::new(),
        provider_slug: "remote".to_owned(),
        ui_kind_slug: "takeover".to_owned(),
        declaration: None,
        subject: None,
        context: None,
        waits_for_decision: false,
        registration_id: "fixture".into(),
        endpoint: crate::UiSessionEndpoint::External {
            access_url_secret: format!("{url}?handoff_secret=deadbeef"),
            window_url_secret: None,
        },
        announced_at_epoch_ms: 0,
        owner_pid: std::process::id(),
        last_input_epoch_ms: None,
        restored_from: None,
    };
    for with_lock in [true, false] {
        entry.session_id = UiSessionId::generate().unwrap().as_str().to_owned();
        let path = entry_path(&directory, &entry.session_id);
        if with_lock {
            let lock = hold_fixture_lock(&path);
            fs::write(&path, serde_json::to_vec(&entry).unwrap()).unwrap();
            assert!(
                find_session_in(&directory, &entry.session_id)
                    .unwrap()
                    .is_some()
            );
            drop(lock);
        } else {
            fs::write(&path, serde_json::to_vec(&entry).unwrap()).unwrap();
        }
        another_process_changed_the_registry(&directory);
        assert!(
            list_sessions_in(&directory)
                .unwrap()
                .iter()
                .all(|listed| { listed.session_id != entry.session_id })
        );
        assert!(!path.exists());
        assert!(!path.with_extension("lock").exists());
    }
    drop(host);
}

#[cfg(unix)]
#[test]
fn entries_are_readable_only_by_their_owner() {
    use std::os::unix::fs::PermissionsExt;
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let _root = isolated_root();
    let (host, url) = listening();
    let published = metadata("console", "terminal");
    let handle = publish(None, &published, None, false, &url, None);
    let directory = sessions_directory().unwrap();
    // The URL carries a credential, so neither the file nor the directory
    // that lists it may be readable by anyone else.
    assert_eq!(
        fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
        0o700
    );
    // This session's own entry, not every file in the directory: every
    // session in this binary announces itself here, so a sweep of the
    // directory would be reading half-written neighbours rather than
    // checking a fact.
    let path = entry_path(&directory, published.session_id.as_str());
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600,
        "{path:?}"
    );
    // Replacing an older entry must install a private inode even when the
    // previous file was accidentally made readable by other users.
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    rewrite_subject(&path, Some("revised".to_owned()));
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600,
        "republishing must restore owner-only access"
    );
    assert_eq!(
        read_entry(&path)
            .unwrap()
            .endpoint
            .logical_url_secret()
            .unwrap(),
        url
    );
    drop(handle);
    drop(host);
}

#[test]
fn a_sessions_directory_override_keeps_sessions_out_of_the_machine_wide_registry() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let (root, _launch_config) = isolated_root();
    let own = tempfile::tempdir().unwrap();
    let (host, url) = listening();

    let global_metadata = metadata("reviewer", "global");
    let global = entry_path(
        &sessions_directory().unwrap(),
        global_metadata.session_id.as_str(),
    );
    let _global_handle = publish(None, &global_metadata, None, false, &url, None).unwrap();
    // SAFETY: tests in this module are serialised by `TEST_LOCK`.
    let launch = crate::UiLaunchFile {
        config_directory_path: Some(root.path().to_owned()),
        sessions_directory_path: Some(own.path().to_owned()),
        ..Default::default()
    }
    .write_temporary()
    .unwrap();
    unsafe { std::env::set_var(crate::LAUNCH_FILE_ENV, launch.path()) };
    let own_metadata = metadata("reviewer", "own");
    let own_path = entry_path(
        &sessions_directory().unwrap(),
        own_metadata.session_id.as_str(),
    );
    let _own_handle = publish(None, &own_metadata, None, false, &url, None).unwrap();
    let in_own = list_sessions().unwrap();
    // SAFETY: as above.
    unsafe { std::env::set_var(crate::LAUNCH_FILE_ENV, root.path().join("test-launch.json")) };

    assert_eq!(own_path.parent().unwrap(), own.path());
    assert_eq!(
        global.parent().unwrap(),
        global_sessions_directory().unwrap()
    );
    let own_kinds: Vec<_> = list_sessions_in(own.path())
        .unwrap()
        .into_iter()
        .filter(|entry| entry.provider_slug == "reviewer")
        .map(|entry| entry.ui_kind_slug)
        .collect();
    let global_kinds: Vec<_> = list_sessions_in(&global_sessions_directory().unwrap())
        .unwrap()
        .into_iter()
        .filter(|entry| entry.provider_slug == "reviewer")
        .map(|entry| entry.ui_kind_slug)
        .collect();
    assert_eq!(own_kinds, ["own"]);
    assert_eq!(global_kinds, ["global"]);
    // Other tests announce sessions while the variable is set; only this one's count.
    let in_own: Vec<_> = in_own
        .into_iter()
        .filter(|entry| entry.provider_slug == "reviewer")
        .collect();
    assert_eq!(in_own.len(), 1);
    assert_eq!(in_own[0].ui_kind_slug, "own");
    let id = read_entry(&own_path).unwrap().session_id;
    assert!(find_session_in(own.path(), &id).unwrap().is_some());
    assert!(find_session(&id).unwrap().is_none());
    assert!(
        list_sessions_in(&own.path().join("missing"))
            .unwrap()
            .is_empty()
    );
    drop(host);
}

#[test]
fn an_explicit_directory_wins_over_the_environment_and_the_default() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let (root, _launch_config) = isolated_root();
    let named = tempfile::tempdir().unwrap();
    let environment = tempfile::tempdir().unwrap();
    let (host, url) = listening();
    // SAFETY: tests in this module are serialised by `TEST_LOCK`.
    let launch = crate::UiLaunchFile {
        config_directory_path: Some(root.path().to_owned()),
        sessions_directory_path: Some(environment.path().to_owned()),
        ..Default::default()
    }
    .write_temporary()
    .unwrap();
    unsafe { std::env::set_var(crate::LAUNCH_FILE_ENV, launch.path()) };
    let handle = publish(
        Some(named.path()),
        &metadata("reviewer", "named"),
        None,
        false,
        &url,
        None,
    )
    .unwrap();
    let in_named = list_sessions_in(named.path()).unwrap();
    handle.input_recorder().record(7).unwrap();
    let after = list_sessions_in(named.path()).unwrap();
    let in_environment = list_sessions().unwrap();
    // SAFETY: as above.
    unsafe { std::env::set_var(crate::LAUNCH_FILE_ENV, root.path().join("test-launch.json")) };
    assert_eq!(in_named.len(), 1);
    assert_eq!(after[0].last_input_epoch_ms, Some(7));
    assert!(
        in_environment
            .iter()
            .all(|entry| entry.ui_kind_slug != "named")
    );
    assert!(
        list_sessions_in(&global_sessions_directory().unwrap())
            .unwrap()
            .is_empty()
    );
    drop(handle);
    drop(host);
}

#[test]
fn a_late_withdrawal_and_input_do_not_replace_the_new_instance() {
    let dir = tempfile::tempdir().unwrap();
    let first = entry_with_id("review");
    let old = publish_in(Some(dir.path()), &first).unwrap();
    let recorder = old.input_recorder();
    let path = entry_path(dir.path(), "review");
    fs::rename(path.with_extension("lock"), path.with_extension("old")).unwrap();
    let replacement = entry_with_id("review");
    let current = publish_in(Some(dir.path()), &replacement).unwrap();
    old.set_waits_for_decision(true).unwrap();
    recorder.record(42).unwrap();
    drop(old);
    recorder.record(43).unwrap();
    assert_eq!(
        find_session_in(dir.path(), "review").unwrap(),
        Some(replacement)
    );
    assert_eq!(session_ending_in(dir.path(), "review"), None);
    drop(current);
}

#[test]
fn damaged_leases_and_missing_announcements_do_not_reserve_an_id() {
    let dir = tempfile::tempdir().unwrap();
    let entry = entry_with_id("reviewer");
    let path = entry_path(dir.path(), "reviewer");
    let lock = path.with_extension("lock");
    for payload in [vec![], vec![1; 500]] {
        fs::write(&lock, &payload).unwrap();
        invalidate_scan(dir.path());
        list_sessions_in(dir.path()).unwrap();
        assert!(!lock.exists());
        fs::write(&lock, &payload).unwrap();
        let live = publish_in(Some(dir.path()), &entry).unwrap();
        assert!(publish_in(Some(dir.path()), &entry).is_err());
        fs::remove_file(&path).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                invalidate_scan(dir.path());
                list_sessions_in(dir.path()).unwrap();
            });
        });
        assert!(lock.exists());
        drop(live);
        assert!(!lock.exists());
    }
}
