//! The value stores of both directions, and the set of keys a participant watches.
//!
//! A value is kept by key, only the latest. Downlink values live in one of two
//! namespaces: shared values (sent to every participant or to one participant) and
//! watched values (sent to the participants watching the key). The same key may hold
//! a value in each without conflict. Uplink values hang on the participant that sent
//! them.

use std::collections::{BTreeMap, BTreeSet};

use crate::UiFailure;
use crate::codes;
use crate::wire::Payload;

pub(crate) use crate::UiAudience;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SharedKind {
    All,
    Participant,
}

#[derive(Debug, Clone)]
struct DownEntry {
    audience: UiAudience,
    version: u64,
    payload: Payload,
}

/// A downlink value as a participant should see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DownValue {
    pub key: String,
    pub version: u64,
    /// In the watched namespace rather than the shared one.
    pub watched: bool,
    pub payload: Payload,
}

/// What a value key has cost so far: the publishes made to it and the payload
/// bytes they carried. A key is counted across both namespaces.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct UiValueStats {
    /// Publishes made to the key, each broadcast whether or not the value
    /// differs from the last.
    pub published: u64,
    /// Total payload bytes of those publishes.
    pub bytes: u64,
}

/// What a publish decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Published {
    pub key: String,
    pub version: u64,
    /// In the watched namespace rather than the shared one.
    pub watched: bool,
    /// `None` clears the key.
    pub payload: Option<Payload>,
}

/// Where an entry lives: its namespace, its key, and for a value sent to one
/// participant, that participant.
type Slot = (bool, String, Option<String>);

#[derive(Debug, Default)]
pub(crate) struct DownValues {
    version: u64,
    // Shared keys only: a watched key has no audience to bind.
    kinds: BTreeMap<String, SharedKind>,
    // A key sent to one participant holds one entry per participant.
    entries: BTreeMap<Slot, DownEntry>,
}

impl DownValues {
    fn slot(audience: &UiAudience, key: &str) -> Slot {
        match audience {
            UiAudience::Participant(id) => (false, key.to_string(), Some(id.clone())),
            UiAudience::All => (false, key.to_string(), None),
            UiAudience::Watching(_) => (true, key.to_string(), None),
        }
    }

    fn bind(&mut self, audience: &UiAudience, key: &str) -> Result<(), UiFailure> {
        let kind = match audience {
            UiAudience::All => SharedKind::All,
            UiAudience::Participant(_) => SharedKind::Participant,
            UiAudience::Watching(watched) if watched == key => return Ok(()),
            UiAudience::Watching(watched) => {
                return Err(codes::KEY_AUDIENCE.error(format!(
                    "a watched value's key {key:?} must be the watched key {watched:?}"
                )));
            }
        };
        match self.kinds.get(key) {
            Some(bound) if *bound != kind => Err(codes::KEY_AUDIENCE.error(format!(
                "shared key {key:?} is already bound to another audience"
            ))),
            Some(_) => Ok(()),
            None => {
                self.kinds.insert(key.to_string(), kind);
                Ok(())
            }
        }
    }

    /// The current payload of a shared key sent to every participant.
    pub(crate) fn retained(&self) -> impl Iterator<Item = (&str, &Payload)> {
        self.entries
            .iter()
            .filter_map(|((watched, key, participant), entry)| {
                (!watched && participant.is_none()).then_some((key.as_str(), &entry.payload))
            })
    }

    #[cfg(test)]
    pub(crate) fn current(&self, key: &str) -> Option<Payload> {
        self.entries
            .get(&(false, key.to_string(), None))
            .map(|entry| entry.payload.clone())
    }

    /// Assign a value. `watched` says whether anyone watches the audience's
    /// key; a value for watchers nobody watches is not kept.
    pub(crate) fn publish(
        &mut self,
        audience: UiAudience,
        key: &str,
        payload: Payload,
        watched: bool,
    ) -> Result<Published, UiFailure> {
        self.bind(&audience, key)?;
        self.version += 1;
        let version = self.version;
        let is_watched = matches!(audience, UiAudience::Watching(_));
        let keep = !is_watched || watched;
        let slot = Self::slot(&audience, key);
        if keep {
            self.entries.insert(
                slot,
                DownEntry {
                    audience,
                    version,
                    payload: payload.clone(),
                },
            );
        } else {
            self.entries.remove(&slot);
        }
        Ok(Published {
            key: key.to_string(),
            version,
            watched: is_watched,
            payload: Some(payload),
        })
    }

    /// Clear a key for an audience.
    pub(crate) fn clear(
        &mut self,
        audience: UiAudience,
        key: &str,
    ) -> Result<Published, UiFailure> {
        self.bind(&audience, key)?;
        self.version += 1;
        self.entries.remove(&Self::slot(&audience, key));
        Ok(Published {
            key: key.to_string(),
            version: self.version,
            watched: matches!(audience, UiAudience::Watching(_)),
            payload: None,
        })
    }

    /// Everything that applies to this participant now: what a connection syncs.
    pub(crate) fn applicable(
        &self,
        participant: &str,
        watching: &BTreeSet<String>,
    ) -> Vec<DownValue> {
        self.applicable_after(participant, watching, 0)
    }

    /// What applies to this participant and is newer than `after`.
    pub(crate) fn applicable_after(
        &self,
        participant: &str,
        watching: &BTreeSet<String>,
        after: u64,
    ) -> Vec<DownValue> {
        self.entries
            .iter()
            .filter(|((_, _, only), entry)| {
                entry.version > after
                    && match &entry.audience {
                        UiAudience::All => true,
                        UiAudience::Watching(watched) => watching.contains(watched),
                        UiAudience::Participant(_) => only.as_deref() == Some(participant),
                    }
            })
            .map(|((watched, key, _), entry)| DownValue {
                key: key.clone(),
                version: entry.version,
                watched: *watched,
                payload: entry.payload.clone(),
            })
            .collect()
    }

    /// The participant left: what was kept for it goes.
    pub(crate) fn drop_participant(&mut self, participant: &str) {
        self.entries
            .retain(|(_, _, only), _| only.as_deref() != Some(participant));
    }

    /// Nobody watches these keys any more: values kept for their watchers go.
    pub(crate) fn prune_watching(&mut self, watched: &BTreeSet<String>) {
        self.entries.retain(|_, entry| match &entry.audience {
            UiAudience::Watching(key) => watched.contains(key),
            _ => true,
        });
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

/// A key's latest uplink value, or the version at which it was cleared.
#[derive(Debug, Clone)]
struct UpEntry {
    version: u64,
    payload: Option<Payload>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UpOutcome {
    Applied,
    /// The version was not above the one already held.
    Stale,
}

#[derive(Debug)]
pub(crate) struct UpValues {
    max_keys: usize,
    max_bytes: usize,
    by_participant: BTreeMap<String, BTreeMap<String, UpEntry>>,
}

impl UpValues {
    pub(crate) fn new(max_keys: usize, max_bytes: usize) -> Self {
        Self {
            max_keys,
            max_bytes,
            by_participant: BTreeMap::new(),
        }
    }

    /// Accept a participant's value (or its clearing, with no payload).
    pub(crate) fn accept(
        &mut self,
        participant: &str,
        key: &str,
        version: u64,
        payload: Option<Payload>,
    ) -> Result<UpOutcome, UiFailure> {
        if let Some(payload) = &payload
            && payload.data.len() > self.max_bytes
        {
            return Err(codes::LIMIT_EXCEEDED.error(format!(
                "value of {} bytes exceeds {}",
                payload.data.len(),
                self.max_bytes
            )));
        }
        let keys = self
            .by_participant
            .entry(participant.to_string())
            .or_default();
        if let Some(held) = keys.get(key)
            && held.version >= version
        {
            return Ok(UpOutcome::Stale);
        }
        let held_live = keys
            .values()
            .filter(|entry| entry.payload.is_some())
            .count();
        let replaces_live = keys.get(key).is_some_and(|entry| entry.payload.is_some());
        if payload.is_some() && !replaces_live && held_live >= self.max_keys {
            return Err(
                codes::LIMIT_EXCEEDED.error(format!("more than {} value keys", self.max_keys))
            );
        }
        keys.insert(key.to_string(), UpEntry { version, payload });
        Ok(UpOutcome::Applied)
    }

    /// The participant's live values.
    #[cfg(test)]
    pub(crate) fn of_participant(&self, participant: &str) -> Vec<(String, u64, Payload)> {
        self.by_participant
            .get(participant)
            .into_iter()
            .flatten()
            .filter_map(|(key, entry)| {
                entry
                    .payload
                    .clone()
                    .map(|payload| (key.clone(), entry.version, payload))
            })
            .collect()
    }

    /// Every participant's live value for a key.
    #[cfg(test)]
    pub(crate) fn of_key(&self, key: &str) -> Vec<(String, Payload)> {
        self.by_participant
            .iter()
            .filter_map(|(participant, keys)| {
                keys.get(key)
                    .and_then(|entry| entry.payload.clone())
                    .map(|payload| (participant.clone(), payload))
            })
            .collect()
    }

    /// Forget everything a participant sent, and return the keys it had live.
    pub(crate) fn remove_participant(&mut self, participant: &str) -> Vec<String> {
        self.by_participant
            .remove(participant)
            .into_iter()
            .flatten()
            .filter(|(_, entry)| entry.payload.is_some())
            .map(|(key, _)| key)
            .collect()
    }
}

/// The keys each participant says it is displaying.
#[derive(Debug)]
pub(crate) struct Watches {
    max_keys: usize,
    max_key_bytes: usize,
    sets: BTreeMap<String, BTreeSet<String>>,
}

impl Watches {
    pub(crate) fn new(max_keys: usize, max_key_bytes: usize) -> Self {
        Self {
            max_keys,
            max_key_bytes,
            sets: BTreeMap::new(),
        }
    }

    /// Replace the participant's whole set. Over the limits, nothing changes.
    pub(crate) fn replace(&mut self, participant: &str, keys: &[String]) -> Result<(), UiFailure> {
        let set: BTreeSet<String> = keys.iter().cloned().collect();
        if set.len() > self.max_keys {
            return Err(
                codes::LIMIT_EXCEEDED.error(format!("more than {} watched keys", self.max_keys))
            );
        }
        if let Some(long) = set.iter().find(|key| key.len() > self.max_key_bytes) {
            return Err(codes::LIMIT_EXCEEDED.error(format!(
                "watched key of {} bytes exceeds {}",
                long.len(),
                self.max_key_bytes
            )));
        }
        self.sets.insert(participant.to_string(), set);
        Ok(())
    }

    pub(crate) fn of_participant(&self, participant: &str) -> BTreeSet<String> {
        self.sets.get(participant).cloned().unwrap_or_default()
    }

    pub(crate) fn watchers(&self, key: &str) -> Vec<String> {
        self.sets
            .iter()
            .filter(|(_, set)| set.contains(key))
            .map(|(participant, _)| participant.clone())
            .collect()
    }

    /// Every key anyone watches.
    pub(crate) fn union(&self) -> BTreeSet<String> {
        self.sets.values().flatten().cloned().collect()
    }

    pub(crate) fn remove_participant(&mut self, participant: &str) {
        self.sets.remove(participant);
    }
}

/// A refusal for a participant the table does not hold.
pub(crate) fn participant_unknown(id: &str) -> UiFailure {
    codes::PARTICIPANT_UNKNOWN.error(format!("no participant {id:?} in this session"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::payload::Encoding;

    fn payload(text: &str) -> Payload {
        Payload {
            encoding: Encoding::Json as i32,
            data: text.as_bytes().to_vec(),
        }
    }

    fn watching(keys: &[&str]) -> BTreeSet<String> {
        keys.iter().map(|key| key.to_string()).collect()
    }

    #[test]
    fn a_key_cannot_change_audience_kind() {
        let mut values = DownValues::default();
        values
            .publish(UiAudience::All, "status", payload("1"), false)
            .unwrap();
        let error = values
            .publish(
                UiAudience::Participant("pa".into()),
                "status",
                payload("2"),
                false,
            )
            .unwrap_err();
        assert_eq!(error.code(), codes::KEY_AUDIENCE.code);
        let error = values
            .clear(UiAudience::Watching("x".into()), "status")
            .unwrap_err();
        assert_eq!(error.code(), codes::KEY_AUDIENCE.code);
    }

    #[test]
    fn a_watched_key_and_a_shared_key_of_the_same_name_coexist() {
        let mut values = DownValues::default();
        let shared = values
            .publish(UiAudience::All, "state", payload("1"), false)
            .unwrap();
        let watched = values
            .publish(
                UiAudience::Watching("state".into()),
                "state",
                payload("2"),
                true,
            )
            .unwrap();
        assert!(!shared.watched);
        assert!(watched.watched);
        assert_eq!(values.current("state"), Some(payload("1")));
        let mut synced = values.applicable("pa", &watching(&["state"]));
        synced.sort_by_key(|value| value.watched);
        assert_eq!(synced.len(), 2);
        assert!(!synced[0].watched);
        assert_eq!(synced[0].payload, payload("1"));
        assert!(synced[1].watched);
        assert_eq!(synced[1].payload, payload("2"));
        // A shared key still keeps one audience.
        let error = values
            .publish(
                UiAudience::Participant("pa".into()),
                "state",
                payload("3"),
                false,
            )
            .unwrap_err();
        assert_eq!(error.code(), codes::KEY_AUDIENCE.code);
        // Clearing the watched value leaves the shared one.
        let cleared = values
            .clear(UiAudience::Watching("state".into()), "state")
            .unwrap();
        assert!(cleared.watched);
        let left = values.applicable("pa", &watching(&["state"]));
        assert_eq!(left.len(), 1);
        assert!(!left[0].watched);
    }

    #[test]
    fn a_cleared_key_is_absent_from_the_sync() {
        let mut values = DownValues::default();
        values
            .publish(UiAudience::All, "status", payload("1"), false)
            .unwrap();
        assert_eq!(values.applicable("pa", &watching(&[])).len(), 1);
        let cleared = values.clear(UiAudience::All, "status").unwrap();
        assert!(cleared.payload.is_none());
        assert!(values.applicable("pa", &watching(&[])).is_empty());
    }

    #[test]
    fn values_are_kept_by_audience() {
        let mut values = DownValues::default();
        // Nobody watches "log": not kept.
        values
            .publish(
                UiAudience::Watching("log".into()),
                "log",
                payload("1"),
                false,
            )
            .unwrap();
        assert_eq!(values.len(), 0);
        values
            .publish(
                UiAudience::Watching("log".into()),
                "log",
                payload("2"),
                true,
            )
            .unwrap();
        values
            .publish(
                UiAudience::Participant("pa".into()),
                "mine",
                payload("3"),
                false,
            )
            .unwrap();
        let pa = values.applicable("pa", &watching(&["log"]));
        assert_eq!(pa.len(), 2);
        let pb_unwatching = values.applicable("pb", &watching(&[]));
        assert!(pb_unwatching.is_empty());
        values.prune_watching(&watching(&[]));
        assert_eq!(values.applicable("pa", &watching(&["log"])).len(), 1);
        values.drop_participant("pa");
        assert_eq!(values.len(), 0);
    }

    #[test]
    fn updates_since_a_version_skip_what_was_sent() {
        let mut values = DownValues::default();
        let first = values
            .publish(UiAudience::All, "a", payload("1"), false)
            .unwrap();
        values
            .publish(UiAudience::All, "b", payload("2"), false)
            .unwrap();
        let newer = values.applicable_after("pa", &watching(&[]), first.version);
        assert_eq!(newer.len(), 1);
        assert_eq!(newer[0].key, "b");
    }

    #[test]
    fn uplink_values_take_only_newer_versions_and_respect_limits() {
        let mut up = UpValues::new(2, 8);
        assert_eq!(
            up.accept("pa", "k", 2, Some(payload("1"))).unwrap(),
            UpOutcome::Applied
        );
        assert_eq!(
            up.accept("pa", "k", 2, Some(payload("2"))).unwrap(),
            UpOutcome::Stale
        );
        assert_eq!(up.accept("pa", "k", 3, None).unwrap(), UpOutcome::Applied);
        assert!(up.of_participant("pa").is_empty());
        // A cleared key still refuses an older version.
        assert_eq!(
            up.accept("pa", "k", 1, Some(payload("3"))).unwrap(),
            UpOutcome::Stale
        );
        let too_big = up
            .accept("pa", "k", 9, Some(payload("123456789")))
            .unwrap_err();
        assert_eq!(too_big.code(), codes::LIMIT_EXCEEDED.code);
        up.accept("pa", "a", 1, Some(payload("1"))).unwrap();
        up.accept("pa", "b", 1, Some(payload("1"))).unwrap();
        let too_many = up.accept("pa", "c", 1, Some(payload("1"))).unwrap_err();
        assert_eq!(too_many.code(), codes::LIMIT_EXCEEDED.code);
        assert_eq!(up.of_key("a").len(), 1);
        assert_eq!(up.remove_participant("pa").len(), 2);
    }

    #[test]
    fn a_watch_set_is_replaced_whole_or_not_at_all() {
        let mut watches = Watches::new(2, 4);
        watches.replace("pa", &["a".into(), "b".into()]).unwrap();
        assert!(
            watches
                .replace("pa", &["a".into(), "b".into(), "c".into()])
                .is_err()
        );
        assert!(watches.replace("pa", &["toolong".into()]).is_err());
        assert_eq!(watches.of_participant("pa"), watching(&["a", "b"]));
        watches.replace("pb", &["b".into()]).unwrap();
        assert_eq!(
            watches.watchers("b"),
            vec!["pa".to_string(), "pb".to_string()]
        );
        assert_eq!(watches.union(), watching(&["a", "b"]));
        watches.remove_participant("pa");
        assert_eq!(watches.union(), watching(&["b"]));
    }
}
