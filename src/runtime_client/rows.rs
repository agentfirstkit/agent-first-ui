//! A window onto a long remote sequence, for native hosts.
//!
//! The Rust counterpart of the page kernel's `runtime.rows`, with the same
//! flow and the same rules: register the key before fetching, remember the
//! topic revision, refetch only the shown range when it changes, send the
//! hashes of rows already held, abandon a request whose range was scrolled
//! past, and bound how many rows stay in memory. It knows nothing about the
//! wire format of a fetch: the host gives it a function that turns its own
//! contract into [`RowsPage`]. It draws nothing; a native host has its own
//! list control.

pub use crate::rows::*;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::{ClientResult, ClientValues, UiRuntimeClient};

const RETRY_AFTER: Duration = Duration::from_secs(1);

/// A source for retained topics that invalidate visible rows. Registration
/// and subscription happen together so a concurrent update cannot be lost.
pub trait RowsTopics: Send + Sync {
    fn subscribe_rows(&self, key: &str) -> ClientResult<RowsSubscription>;
}

/// The subscription owns the key until its last sequence is dropped.
pub struct RowsSubscription {
    values: watch::Receiver<ClientValues>,
    lease: Box<dyn Send + Sync>,
}

impl RowsSubscription {
    pub fn new(values: watch::Receiver<ClientValues>, lease: impl Send + Sync + 'static) -> Self {
        Self {
            values,
            lease: Box::new(lease),
        }
    }
}

impl RowsTopics for UiRuntimeClient {
    fn subscribe_rows(&self, key: &str) -> ClientResult<RowsSubscription> {
        let lease = self.watch_key(key)?;
        Ok(RowsSubscription::new(
            self.subscribe_watched_values(),
            lease,
        ))
    }
}

pub struct RowsStore<V> {
    client: Arc<dyn RowsTopics>,
    fetch: RowsFetch<V>,
    options: RowsOptions,
}

struct Shared<V> {
    state: Mutex<RowCache<V>>,
    changes: watch::Sender<SequenceChange>,
}

impl<V> Shared<V> {
    fn state(&self) -> std::sync::MutexGuard<'_, RowCache<V>> {
        crate::lock(&self.state)
    }

    fn changed(&self, reset: bool) {
        self.changes.send_modify(|change| {
            change.generation += 1;
            if reset {
                change.resets += 1;
            }
        });
    }
}

/// One open sequence. Dropping it stops its task and withdraws its watch.
pub struct Sequence<V> {
    shared: Arc<Shared<V>>,
    need: watch::Sender<Vec<(u64, u32)>>,
    task: JoinHandle<()>,
    _watch: Option<Box<dyn Send + Sync>>,
}

impl<V: Clone + Send + Sync + 'static> RowsStore<V> {
    pub fn new(
        client: &(impl RowsTopics + Clone + 'static),
        fetch: RowsFetch<V>,
        options: RowsOptions,
    ) -> Self {
        Self {
            client: Arc::new(client.clone()),
            fetch,
            options,
        }
    }

    /// Open a sequence. With `watch`, the key is registered *before* the task
    /// starts, so a change between registering and the first fetch is seen by
    /// the topic and not missed. Nothing is fetched until [`Sequence::need`].
    pub fn open(&self, key: &str, watch: bool) -> ClientResult<Sequence<V>> {
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|_| crate::codes::RUNTIME_MISSING.error("a Tokio runtime is required"))?;
        let (topics, handle) = if watch {
            let RowsSubscription { values, lease } = self.client.subscribe_rows(key)?;
            (Some(values), Some(lease))
        } else {
            (None, None)
        };
        let shared = Arc::new(Shared {
            state: Mutex::new(RowCache::default()),
            changes: watch::channel(SequenceChange::default()).0,
        });
        let (need, need_rx) = watch::channel(Vec::new());
        let task = runtime.spawn(run(
            Arc::clone(&shared),
            Arc::clone(&self.fetch),
            self.options,
            key.to_owned(),
            topics,
            need_rx,
        ));
        Ok(Sequence {
            shared,
            need,
            task,
            _watch: handle,
        })
    }
}

impl<V: Clone> Sequence<V> {
    pub fn count(&self) -> Option<u64> {
        self.shared.state().count()
    }

    pub fn revision(&self) -> Option<u64> {
        self.shared.state().revision()
    }

    pub fn get(&self, index: u64) -> Option<V> {
        self.shared.state().get(index).cloned()
    }

    /// The payload of the key's most recent topic.
    pub fn topic(&self) -> Option<Value> {
        self.shared.state().topic().cloned()
    }

    /// Declare what is shown now, replacing the previous declaration.
    pub fn need(&self, ranges: Vec<(u64, u32)>) {
        self.need.send_replace(ranges);
    }

    pub fn changes(&self) -> watch::Receiver<SequenceChange> {
        self.shared.changes.subscribe()
    }
}

impl<V> Drop for Sequence<V> {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn take_topic<V>(shared: &Shared<V>, key: &str, topics: &ClientValues) {
    let Some(topic) = topics.get(key) else {
        return;
    };
    let Ok(payload) = serde_json::from_slice::<Value>(&topic.payload.data) else {
        return;
    };
    let payload_changed = shared.state().observe(topic.version, payload);
    if payload_changed {
        shared.changed(false);
    }
}

type InFlight<V> = (
    Pin<Box<dyn Future<Output = ClientResult<RowsPage<V>>> + Send>>,
    u64,
    u32,
);

async fn run<V: Clone + Send + Sync + 'static>(
    shared: Arc<Shared<V>>,
    fetch: RowsFetch<V>,
    options: RowsOptions,
    key: String,
    mut topics: Option<watch::Receiver<ClientValues>>,
    mut need: watch::Receiver<Vec<(u64, u32)>>,
) {
    let mut in_flight: Option<InFlight<V>> = None;
    let mut retry_at: Option<Instant> = None;
    if let Some(receiver) = topics.as_mut() {
        let current = receiver.borrow_and_update().clone();
        take_topic(&shared, &key, &current);
    }
    loop {
        if in_flight.is_none() && retry_at.is_none() {
            let needed = need.borrow().clone();
            if let Some(request) = shared.state().request(&key, &needed, options.chunk) {
                let (first, count) = (request.first, request.count);
                in_flight = Some((fetch(request), first, count));
            }
        }
        tokio::select! {
            changed = need.changed() => {
                if changed.is_err() { return; }
                let needed = need.borrow_and_update().clone();
                if let Some((_, first, count)) = &in_flight
                    && !overlaps(*first, *count, &needed)
                {
                    // Dropping the future is the cancellation.
                    in_flight = None;
                }
            }
            changed = async {
                match topics.as_mut() {
                    Some(receiver) => receiver.changed().await,
                    None => std::future::pending().await,
                }
            } => {
                if changed.is_err() {
                    topics = None;
                    continue;
                }
                if let Some(receiver) = topics.as_mut() {
                    let current = receiver.borrow_and_update().clone();
                    take_topic(&shared, &key, &current);
                }
            }
            result = async {
                match in_flight.as_mut() {
                    Some((future, _, _)) => future.as_mut().await,
                    None => std::future::pending().await,
                }
            } => {
                in_flight = None;
                match result {
                    Ok(page) => {
                        let needed = need.borrow().clone();
                        let (progress,reset)=shared.state().accept(page,&needed,options.keep);
                        shared.changed(reset);
                        if !progress {
                            // A reply that settled nothing would be asked for
                            // again at once; wait instead.
                            retry_at = Some(Instant::now() + RETRY_AFTER);
                        }
                    }
                    Err(_) => retry_at = Some(Instant::now() + RETRY_AFTER),
                }
            }
            () = async {
                match retry_at {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => {
                retry_at = None;
            }
        }
    }
}
