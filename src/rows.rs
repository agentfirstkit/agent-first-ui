//! Transport-independent cache for visible ranges of remote sequences.
use serde_json::Value;
use std::{collections::BTreeMap, future::Future, pin::Pin, sync::Arc};
/// One request for a run of rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowsRequest {
    pub key: String,
    pub first: u64,
    pub count: u32,
    /// The hash of the row held at `first + i`, or 0 when none is held.
    pub known_hashes: Vec<u64>,
}

/// One row of a reply. `value: None` means its hash did not change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedRow<V> {
    pub index: u64,
    pub hash: u64,
    pub value: Option<V>,
}

/// A reply. `next` says where to continue when the reply ended early.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowsPage<V> {
    pub revision: u64,
    pub count: u64,
    pub rows: Vec<FetchedRow<V>>,
    pub next: Option<u64>,
}

pub type RowsFetch<V> = Arc<
    dyn Fn(
            RowsRequest,
        ) -> Pin<Box<dyn Future<Output = Result<RowsPage<V>, crate::UiFailure>> + Send>>
        + Send
        + Sync,
>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowsOptions {
    /// Most rows requested at once.
    pub chunk: u32,
    /// Most rows held per sequence.
    pub keep: usize,
}

impl Default for RowsOptions {
    fn default() -> Self {
        Self {
            chunk: 200,
            keep: 2000,
        }
    }
}

/// Bumped whenever rows, the row count or the topic payload changed.
/// `resets` is bumped as well when everything held was discarded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SequenceChange {
    pub generation: u64,
    pub resets: u64,
}

struct Held<V> {
    hash: u64,
    value: V,
    stale: bool,
}

pub struct RowCache<V> {
    rows: BTreeMap<u64, Held<V>>,
    count: Option<u64>,
    revision: Option<u64>,
    topic: Option<Value>,
    topic_revision: Option<u64>,
    /// A topic revision arrived and no reply has been folded in since, so the
    /// count may be out of date even when no held row is stale.
    count_stale: bool,
}

pub fn overlaps(first: u64, count: u32, ranges: &[(u64, u32)]) -> bool {
    ranges.iter().any(|(start, length)| {
        *start < first.saturating_add(u64::from(count))
            && first < start.saturating_add(u64::from(*length))
    })
}

/// The first missing or stale position in what is shown, and how far the run
/// from there may go.
fn next_wanted<V>(state: &RowCache<V>, needed: &[(u64, u32)], chunk: u32) -> Option<(u64, u32)> {
    for (first, length) in needed {
        let mut end = first.saturating_add(u64::from(*length));
        if let Some(count) = state.count {
            end = end.min(count);
        }
        for index in *first..end {
            if state.rows.get(&index).is_none_or(|held| held.stale) {
                let run = u64::from(chunk).min(end - index);
                return Some((index, u32::try_from(run).unwrap_or(chunk)));
            }
        }
    }
    // Nothing shown is missing or stale, but the sequence may have grown from
    // nothing, or shrunk to it: ask for one row to learn the new count.
    if state.count_stale
        && let Some((first, _)) = needed.first()
    {
        return Some((*first, 1));
    }
    None
}

fn distance(index: u64, needed: &[(u64, u32)]) -> u64 {
    needed
        .iter()
        .map(|(first, length)| {
            if index < *first {
                first - index
            } else if index >= first.saturating_add(u64::from(*length)) {
                index - (first.saturating_add(u64::from(*length)).saturating_sub(1))
            } else {
                0
            }
        })
        .min()
        .unwrap_or(u64::MAX)
}

fn evict<V>(state: &mut RowCache<V>, needed: &[(u64, u32)], keep: usize) {
    if state.rows.len() <= keep {
        return;
    }
    let mut order: Vec<u64> = state.rows.keys().copied().collect();
    order.sort_by_key(|index| std::cmp::Reverse(distance(*index, needed)));
    for index in order {
        if state.rows.len() <= keep {
            break;
        }
        state.rows.remove(&index);
    }
}

impl<V> Default for RowCache<V> {
    fn default() -> Self {
        Self {
            rows: BTreeMap::new(),
            count: None,
            revision: None,
            topic: None,
            topic_revision: None,
            count_stale: false,
        }
    }
}
impl<V> RowCache<V> {
    pub fn get(&self, index: u64) -> Option<&V> {
        self.rows.get(&index).map(|held| &held.value)
    }
    pub fn count(&self) -> Option<u64> {
        self.count
    }
    pub fn revision(&self) -> Option<u64> {
        self.revision
    }
    pub fn topic(&self) -> Option<&Value> {
        self.topic.as_ref()
    }
    pub fn request(&self, key: &str, needed: &[(u64, u32)], chunk: u32) -> Option<RowsRequest> {
        let (first, count) = next_wanted(self, needed, chunk)?;
        let known_hashes = (first..first.saturating_add(u64::from(count)))
            .map(|index| self.rows.get(&index).map_or(0, |held| held.hash))
            .collect();
        Some(RowsRequest {
            key: key.to_owned(),
            first,
            count,
            known_hashes,
        })
    }
    /// Returns (progress, reset).
    pub fn accept(
        &mut self,
        page: RowsPage<V>,
        needed: &[(u64, u32)],
        keep: usize,
    ) -> (bool, bool) {
        let reset = self.revision.is_some_and(|held| held != page.revision);
        if reset {
            self.rows.clear();
        }
        self.revision = Some(page.revision);
        self.count = Some(page.count);
        self.count_stale = false;
        let mut progressed = false;
        for row in page.rows {
            match row.value {
                Some(value) => {
                    self.rows.insert(
                        row.index,
                        Held {
                            hash: row.hash,
                            value,
                            stale: false,
                        },
                    );
                    progressed = true;
                }
                None => {
                    if let Some(held) = self.rows.get_mut(&row.index)
                        && held.hash == row.hash
                    {
                        held.stale = false;
                        progressed = true;
                    }
                }
            }
        }
        let count = page.count;
        self.rows.retain(|index, _| *index < count);
        evict(self, needed, keep);
        (progressed || reset, reset)
    }
    pub fn observe(&mut self, version: u64, payload: Value) -> bool {
        let payload_changed = self.topic.as_ref() != Some(&payload);
        self.topic = Some(payload);
        if self.topic_revision != Some(version) {
            self.topic_revision = Some(version);
            self.count_stale = true;
            for held in self.rows.values_mut() {
                held.stale = true;
            }
        }

        payload_changed
    }
}
