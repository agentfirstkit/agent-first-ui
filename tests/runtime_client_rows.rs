//! The native rows store against a real runtime, scenario for scenario the
//! same as the page kernel's `runtime.rows`.

#![cfg(feature = "web")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/launch.rs"]
mod launch;

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_first_ui::UiFailure;
use agent_first_ui::runtime_client::rows::{
    FetchedRow, RowsFetch, RowsOptions, RowsPage, RowsRequest, RowsStore, Sequence,
};
use agent_first_ui::runtime_client::{ConnectionState, UiRuntimeClient};
use agent_first_ui::{UiAudience, UiExpiry, UiHost, UiSession, UiSessionRuntime};
use axum::Router;
use serde_json::{Value, json};
use tokio::sync::watch;

type Runtime = UiSessionRuntime;

async fn until<T: Clone>(receiver: &mut watch::Receiver<T>, check: impl Fn(&T) -> bool) -> T {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let value = receiver.borrow_and_update().clone();
            if check(&value) {
                return value;
            }
            receiver.changed().await.unwrap();
        }
    })
    .await
    .expect("update arrives")
}

async fn eventually(description: &str, check: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "never happened: {description}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn keys(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

struct Fixture {
    runtime: Runtime,
    client: UiRuntimeClient,
    _active: agent_first_ui::ActiveUiSession<()>,
    _host: UiHost,
}

async fn fixture() -> Fixture {
    let host = UiHost::bind_local().await.unwrap();
    let (session, runtime) = UiSession::<()>::new("inspector", "rows")
        .unwrap()
        .with_runtime()
        .unwrap();
    let active = host
        .attach(session, Router::new(), UiExpiry::Never)
        .unwrap();
    let client = UiRuntimeClient::connect(
        active.access_url(),
        "rows-client",
        agent_first_ui::UiParticipantRole::viewer(),
    )
    .unwrap();
    until(&mut client.subscribe_connection(), |state| {
        *state == ConnectionState::Live
    })
    .await;
    Fixture {
        runtime,
        client,
        _active: active,
        _host: host,
    }
}

impl Fixture {
    async fn union_is(&self, expected: &[&str]) {
        let expected = keys(expected);
        until(&mut self.runtime.subscribe_watched(), |union| {
            **union == expected
        })
        .await;
    }

    /// Publish a topic once the key is in the union.
    async fn topic(&self, key: &str, payload: Value) {
        self.union_contains(key).await;
        self.runtime
            .publish_value(UiAudience::Watching(key.to_owned()), key, &payload)
            .unwrap();
    }

    async fn union_contains(&self, key: &str) {
        until(&mut self.runtime.subscribe_watched(), |union| {
            union.contains(key)
        })
        .await;
    }
}

/// A page for `request`, every row carrying a value unless `known` says the
/// caller already holds it.
fn page(request: &RowsRequest, revision: u64, count: u64, skip_known: bool) -> RowsPage<String> {
    RowsPage {
        revision,
        count,
        rows: (0..u64::from(request.count))
            .map(|offset| {
                let index = request.first + offset;
                let known = request.known_hashes[offset as usize] != 0;
                FetchedRow {
                    index,
                    hash: index + 1,
                    value: (!(skip_known && known)).then(|| format!("row-{index}")),
                }
            })
            .collect(),
        next: None,
    }
}

type Log = Arc<Mutex<Vec<RowsRequest>>>;

fn recording(
    inner: impl Fn(
        RowsRequest,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = Result<RowsPage<String>, UiFailure>> + Send>,
    > + Send
    + Sync
    + 'static,
) -> (RowsFetch<String>, Log) {
    let log: Log = Arc::default();
    let seen = Arc::clone(&log);
    let fetch: RowsFetch<String> = Arc::new(move |request| {
        seen.lock().unwrap().push(request.clone());
        inner(request)
    });
    (fetch, log)
}

fn plain(revision: u64, count: u64) -> RowsFetch<String> {
    recording(move |request| Box::pin(async move { Ok(page(&request, revision, count, false)) })).0
}

fn held(sequence: &Sequence<String>, upto: u64) -> usize {
    (0..upto)
        .filter(|index| sequence.get(*index).is_some())
        .count()
}

#[tokio::test]
async fn native_rows_follow_the_page_kernel_flow() {
    tokio::time::timeout(Duration::from_secs(120), scenarios())
        .await
        .expect("rows scenarios complete");
}

async fn scenarios() {
    let config = tempfile::tempdir().unwrap();
    let old_config = std::env::var_os("AFUI_LAUNCH_FILE");
    // This test binary has one test; the temporary root keeps its registry private.
    unsafe {
        std::env::set_var("AFUI_LAUNCH_FILE", launch::configuration(config.path()));
    }
    registered_before_fetching().await;
    chunks_one_at_a_time().await;
    continues_from_next().await;
    topic_revisions_drive_refetching().await;
    a_topic_refreshes_the_count_of_a_sequence_holding_no_rows().await;
    a_new_reply_revision_resets().await;
    a_disjoint_need_cancels_the_request().await;
    only_keep_rows_are_held().await;
    an_unwatched_sequence_never_registers().await;
    dropping_a_sequence_stops_everything().await;
    a_failed_fetch_is_retried().await;
    unsafe {
        match old_config {
            Some(value) => std::env::set_var("AFUI_LAUNCH_FILE", value),
            None => std::env::remove_var("AFUI_LAUNCH_FILE"),
        }
    }
}

async fn registered_before_fetching() {
    let fx = fixture().await;
    let (fetch, log) =
        recording(|request| Box::pin(async move { Ok(page(&request, 1, 500, false)) }));
    let store = RowsStore::new(&fx.client, fetch, RowsOptions::default());
    let _sequence = store.open("item-1", true).unwrap();
    fx.union_is(&["item-1"]).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(log.lock().unwrap().is_empty(), "opening must not fetch");
}

async fn chunks_one_at_a_time() {
    let fx = fixture().await;
    let running = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let (gauge, peak) = (Arc::clone(&running), Arc::clone(&most));
    let (fetch, log) = recording(move |request| {
        let (gauge, peak) = (Arc::clone(&gauge), Arc::clone(&peak));
        Box::pin(async move {
            let now = gauge.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(20)).await;
            gauge.fetch_sub(1, Ordering::SeqCst);
            Ok(page(&request, 1, 500, false))
        })
    });
    let store = RowsStore::new(&fx.client, fetch, RowsOptions::default());
    let sequence = store.open("item-1", false).unwrap();
    sequence.need(vec![(0, 500)]);
    eventually("all 500 rows", || sequence.get(499).is_some()).await;
    let asked: Vec<(u64, u32)> = log
        .lock()
        .unwrap()
        .iter()
        .map(|request| (request.first, request.count))
        .collect();
    assert_eq!(asked, [(0, 200), (200, 200), (400, 100)]);
    assert_eq!(most.load(Ordering::SeqCst), 1);
    assert_eq!(sequence.count(), Some(500));
    assert_eq!(sequence.revision(), Some(1));
}

async fn continues_from_next() {
    let fx = fixture().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let (fetch, log) = recording(move |request| {
        let first_call = calls.fetch_add(1, Ordering::SeqCst) == 0;
        Box::pin(async move {
            let mut reply = page(&request, 1, 500, false);
            if first_call {
                reply.rows.truncate(50);
                reply.next = Some(50);
            }
            Ok(reply)
        })
    });
    let store = RowsStore::new(&fx.client, fetch, RowsOptions::default());
    let sequence = store.open("item-1", false).unwrap();
    sequence.need(vec![(0, 100)]);
    eventually("row 99", || sequence.get(99).is_some()).await;
    assert_eq!(log.lock().unwrap()[1].first, 50);
}

async fn topic_revisions_drive_refetching() {
    let fx = fixture().await;
    let (fetch, log) =
        recording(|request| Box::pin(async move { Ok(page(&request, 1, 300, true)) }));
    let store = RowsStore::new(&fx.client, fetch, RowsOptions::default());
    let sequence = store.open("item-1", true).unwrap();
    sequence.need(vec![(0, 3)]);
    eventually("first rows", || sequence.get(2).is_some()).await;
    let settled = log.lock().unwrap().len();

    // A new topic revision refetches the shown range with the hashes held.
    fx.topic("item-1", json!({"v": 1})).await;
    eventually("refetch after topic", || {
        log.lock().unwrap().len() > settled
    })
    .await;
    let request = log.lock().unwrap().last().unwrap().clone();
    assert_eq!(request.known_hashes, [1, 2, 3]);
    assert_eq!(sequence.get(1).as_deref(), Some("row-1"));
    assert_eq!(sequence.topic(), Some(json!({"v": 1})));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let after_topic = log.lock().unwrap().len();

    // The same revision, delivered again after a reconnect, fetches nothing.
    let mut connection = fx.client.subscribe_connection();
    fx.client.reconnect().unwrap();
    until(&mut connection, |state| {
        *state == ConnectionState::Reconnecting
    })
    .await;
    until(&mut connection, |state| *state == ConnectionState::Live).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(log.lock().unwrap().len(), after_topic);

    // A different revision does.
    fx.topic("item-1", json!({"v": 2})).await;
    eventually("refetch after the next topic", || {
        log.lock().unwrap().len() > after_topic
    })
    .await;
}

async fn a_topic_refreshes_the_count_of_a_sequence_holding_no_rows() {
    let fx = fixture().await;
    let size = Arc::new(AtomicU64::new(0));
    let revision = Arc::new(AtomicU64::new(1));
    let (current, revision_now) = (Arc::clone(&size), Arc::clone(&revision));
    let (fetch, log) = recording(move |request| {
        let count = current.load(Ordering::SeqCst);
        let revision = revision_now.load(Ordering::SeqCst);
        Box::pin(async move {
            let mut reply = page(&request, revision, count, false);
            reply.rows.retain(|row| row.index < count);
            Ok(reply)
        })
    });
    let store = RowsStore::new(&fx.client, fetch, RowsOptions::default());
    let sequence = store.open("empty", true).unwrap();
    sequence.need(vec![(0, 1)]);
    eventually("the empty count", || sequence.count() == Some(0)).await;
    let settled = log.lock().unwrap().len();

    // The sequence grows from nothing: no held row is stale, yet the count moves.
    size.store(3, Ordering::SeqCst);
    revision.store(2, Ordering::SeqCst);
    fx.topic("empty", json!({"live": true})).await;
    eventually("the new count", || sequence.count() == Some(3)).await;
    assert!(log.lock().unwrap().len() > settled);
    assert_eq!(log.lock().unwrap().last().unwrap().count, 1);
}

async fn a_new_reply_revision_resets() {
    let fx = fixture().await;
    let revision = Arc::new(AtomicU64::new(1));
    let stall = Arc::new(AtomicBool::new(false));
    let (current, stalled) = (Arc::clone(&revision), Arc::clone(&stall));
    let (fetch, _log) = recording(move |request| {
        let revision = current.load(Ordering::SeqCst);
        let stalled = stalled.load(Ordering::SeqCst);
        Box::pin(async move {
            if stalled && request.first > 0 {
                std::future::pending::<()>().await;
            }
            let mut reply = page(&request, revision, 5, false);
            if revision > 1 {
                reply.rows.truncate(2);
                for row in &mut reply.rows {
                    row.value = Some(format!("r{revision}-{}", row.index));
                }
            }
            Ok(reply)
        })
    });
    let store = RowsStore::new(&fx.client, fetch, RowsOptions::default());
    let sequence = store.open("item-1", true).unwrap();
    let mut changes = sequence.changes();
    sequence.need(vec![(0, 5)]);
    eventually("old rows", || sequence.get(4).is_some()).await;
    assert_eq!(changes.borrow_and_update().resets, 0);

    revision.store(2, Ordering::SeqCst);
    stall.store(true, Ordering::SeqCst);
    fx.topic("item-1", json!({"v": 1})).await;
    let change = until(&mut changes, |change| change.resets == 1).await;
    assert_eq!(change.resets, 1);
    assert_eq!(sequence.revision(), Some(2));
    assert_eq!(sequence.get(0).as_deref(), Some("r2-0"));
    assert!(
        sequence.get(4).is_none(),
        "a row of the old revision survived"
    );
}

async fn a_disjoint_need_cancels_the_request() {
    let fx = fixture().await;
    struct Flag(Arc<AtomicBool>);
    impl Drop for Flag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let abandoned = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&abandoned);
    let (fetch, log) = recording(move |request| {
        let flag = Arc::clone(&flag);
        Box::pin(async move {
            if request.first == 0 {
                let _guard = Flag(flag);
                std::future::pending::<()>().await;
            }
            Ok(page(&request, 1, 10_000, false))
        })
    });
    let store = RowsStore::new(&fx.client, fetch, RowsOptions::default());
    let sequence = store.open("item-1", false).unwrap();
    sequence.need(vec![(0, 100)]);
    eventually("first request", || !log.lock().unwrap().is_empty()).await;
    sequence.need(vec![(0, 50)]);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !abandoned.load(Ordering::SeqCst),
        "an overlapping range keeps its request"
    );
    sequence.need(vec![(5000, 100)]);
    eventually("old request dropped", || abandoned.load(Ordering::SeqCst)).await;
    eventually("new range", || sequence.get(5000).is_some()).await;
    assert!(sequence.get(0).is_none());
}

async fn only_keep_rows_are_held() {
    let fx = fixture().await;
    let store = RowsStore::new(
        &fx.client,
        plain(1, 10_000),
        RowsOptions {
            chunk: 100,
            keep: 250,
        },
    );
    let sequence = store.open("item-1", false).unwrap();
    for start in [0, 1000, 2000] {
        sequence.need(vec![(start, 100)]);
        eventually("window", || sequence.get(start + 99).is_some()).await;
    }
    assert!(held(&sequence, 10_000) <= 250);
    assert!(sequence.get(2050).is_some());
    assert!(sequence.get(10).is_none(), "the farthest rows go first");
    assert!(sequence.get(1050).is_some());
}

async fn an_unwatched_sequence_never_registers() {
    let fx = fixture().await;
    let store = RowsStore::new(&fx.client, plain(1, 10), RowsOptions::default());
    let sequence = store.open("item-1", false).unwrap();
    sequence.need(vec![(0, 5)]);
    eventually("rows", || sequence.get(4).is_some()).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(fx.runtime.subscribe_watched().borrow().is_empty());
}

async fn dropping_a_sequence_stops_everything() {
    let fx = fixture().await;
    struct Flag(Arc<AtomicBool>);
    impl Drop for Flag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let abandoned = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&abandoned);
    let (fetch, log) = recording(move |_request| {
        let flag = Arc::clone(&flag);
        Box::pin(async move {
            let _guard = Flag(flag);
            std::future::pending::<()>().await;
            unreachable!()
        })
    });
    let store = RowsStore::new(&fx.client, fetch, RowsOptions::default());
    let sequence = store.open("item-1", true).unwrap();
    fx.union_is(&["item-1"]).await;
    sequence.need(vec![(0, 10)]);
    eventually("request in flight", || !log.lock().unwrap().is_empty()).await;
    drop(sequence);
    fx.union_is(&[]).await;
    eventually("request abandoned", || abandoned.load(Ordering::SeqCst)).await;
}

async fn a_failed_fetch_is_retried() {
    let fx = fixture().await;
    let attempts = Arc::new(AtomicUsize::new(0));
    // Any error will do.
    let failure = UiFailure::new("ui_limit_exceeded", "a fetch the runtime refused");
    let (fetch, log) = recording(move |request| {
        let failure = failure.clone();
        let first = attempts.fetch_add(1, Ordering::SeqCst) == 0;
        Box::pin(async move {
            if first {
                return Err(failure.clone());
            }
            Ok(page(&request, 1, 5, false))
        })
    });
    let store = RowsStore::new(&fx.client, fetch, RowsOptions::default());
    let sequence = store.open("item-1", false).unwrap();
    sequence.need(vec![(0, 5)]);
    eventually("retry succeeds", || sequence.get(0).is_some()).await;
    assert!(log.lock().unwrap().len() >= 2);
}

#[tokio::test]
async fn embedded_topics_follow_the_sequence_lifetime() {
    use agent_first_ui::runtime_client::{
        ClientValue, ClientValues,
        rows::{RowsSubscription, RowsTopics},
    };
    use agent_first_ui::wire::Payload;
    #[derive(Clone)]
    struct Topics(watch::Sender<ClientValues>, Arc<()>);
    impl RowsTopics for Topics {
        fn subscribe_rows(&self, key: &str) -> Result<RowsSubscription, UiFailure> {
            assert_eq!(key, "inbox");
            Ok(RowsSubscription::new(self.0.subscribe(), self.1.clone()))
        }
    }
    let topics = Topics(watch::channel(ClientValues::default()).0, Arc::new(()));
    let store = RowsStore::<String>::new(
        &topics,
        Arc::new(|_| panic!("no range requested")),
        RowsOptions::default(),
    );
    let plain = store.open("unwatched", false).unwrap();
    let count = Arc::strong_count(&topics.1);
    let rows = store.open("inbox", true).unwrap();
    assert_eq!(Arc::strong_count(&topics.1), count + 1);
    topics.0.send_replace(Arc::new(
        [(
            "inbox".into(),
            ClientValue {
                version: 1,
                payload: Payload {
                    encoding: 0,
                    data: b"42".to_vec(),
                },
            },
        )]
        .into(),
    ));
    eventually("initial topic", || rows.topic() == Some(json!(42))).await;
    assert!(plain.topic().is_none());
    drop(rows);
    assert_eq!(Arc::strong_count(&topics.1), count);
}
