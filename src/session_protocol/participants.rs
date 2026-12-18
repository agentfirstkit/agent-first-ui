//! The participant table: identity, instance, connection state and the grace
//! period. Pure bookkeeping, like the rest of this tier.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use crate::UiParticipantVisibility;
pub(crate) use crate::{UiParticipant, UiParticipants};
#[cfg(test)]
use crate::{UiParticipantRole, operations::UiCallerKind};
#[cfg(test)]
use serde_json::Value;

/// What a hello meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JoinKind {
    /// Nobody was listed under this identity.
    New,
    /// The same instance came back; nothing it holds is lost.
    Reconnect,
    /// The same identity from a new page: what the old instance held is gone.
    InstanceChanged,
}

#[derive(Debug)]
struct Entry {
    participant: UiParticipant,
    instance_id: String,
    generation: u64,
    /// When the connection ended; `None` while connected.
    disconnected_at: Option<Instant>,
    /// Raised on every disconnect, so a timer from an earlier disconnect
    /// cannot remove a participant that has since come back and gone again.
    ticket: u64,
}

#[derive(Debug)]
pub(crate) struct ParticipantTable {
    entries: BTreeMap<String, Entry>,
    published: UiParticipants,
}

impl Default for ParticipantTable {
    fn default() -> Self {
        Self::new()
    }
}

impl ParticipantTable {
    pub(crate) fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            published: Arc::new(BTreeMap::new()),
        }
    }

    /// A connection of generation `generation` introduced itself. Returns what
    /// the hello meant and the new roster when it differs from the one before.
    pub(crate) fn join(
        &mut self,
        mut participant: UiParticipant,
        instance_id: &str,
        generation: u64,
    ) -> (JoinKind, Option<UiParticipants>) {
        let id = &participant.id;
        let (kind, ticket) = match self.entries.get(id) {
            None => (JoinKind::New, 0),
            Some(entry) if entry.instance_id == instance_id => (JoinKind::Reconnect, entry.ticket),
            Some(entry) => (JoinKind::InstanceChanged, entry.ticket),
        };
        let previous_visibility = if kind == JoinKind::Reconnect {
            self.entries
                .get(id)
                .map(|entry| entry.participant.visibility)
        } else {
            None
        };
        participant.visibility = previous_visibility.unwrap_or_default();
        self.entries.insert(
            id.to_owned(),
            Entry {
                participant,
                instance_id: instance_id.to_string(),
                generation,
                disconnected_at: None,
                ticket,
            },
        );
        (kind, self.republish())
    }

    /// A connection ended. Returns a ticket for the grace timer when this was
    /// the identity's current connection; a connection a newer one replaced is
    /// not a departure.
    pub(crate) fn disconnect(
        &mut self,
        id: &str,
        generation: u64,
        now: Instant,
    ) -> Option<(u64, Option<UiParticipants>)> {
        let entry = self.entries.get_mut(id)?;
        if entry.generation != generation || entry.disconnected_at.is_some() {
            return None;
        }
        entry.disconnected_at = Some(now);
        entry.ticket = entry.ticket.saturating_add(1);
        let ticket = entry.ticket;
        Some((ticket, self.republish()))
    }

    /// The grace period for `ticket` ran out. The participant leaves only if it is
    /// still without a connection and nothing newer happened to it.
    pub(crate) fn expire(&mut self, id: &str, ticket: u64) -> Option<Option<UiParticipants>> {
        let entry = self.entries.get(id)?;
        if entry.disconnected_at.is_none() || entry.ticket != ticket {
            return None;
        }
        self.entries.remove(id);
        Some(self.republish())
    }

    pub(crate) fn contains(&self, id: &str) -> bool {
        self.entries.contains_key(id)
    }

    pub(crate) fn ids(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }

    pub(crate) fn roster(&self) -> UiParticipants {
        Arc::clone(&self.published)
    }

    pub(crate) fn set_visibility(
        &mut self,
        id: &str,
        visibility: UiParticipantVisibility,
    ) -> Option<UiParticipants> {
        self.entries.get_mut(id)?.participant.visibility = visibility;
        self.republish()
    }

    fn republish(&mut self) -> Option<UiParticipants> {
        let next: BTreeMap<String, UiParticipant> = self
            .entries
            .iter()
            .map(|(id, entry)| {
                let mut participant = entry.participant.clone();
                participant.connected = entry.disconnected_at.is_none();
                if !participant.connected {
                    participant.visibility = UiParticipantVisibility::Unknown;
                }
                (id.clone(), participant)
            })
            .collect();
        if *self.published == next {
            return None;
        }
        self.published = Arc::new(next);
        Some(Arc::clone(&self.published))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn join(table: &mut ParticipantTable, instance: &str, generation: u64) -> JoinKind {
        table
            .join(
                UiParticipant {
                    id: "pa".to_owned(),
                    role: UiParticipantRole::viewer(),
                    remote: false,
                    content: Value::Null,
                    caller: UiCallerKind::Person,
                    connected: true,
                    visibility: UiParticipantVisibility::Unknown,
                },
                instance,
                generation,
            )
            .0
    }

    #[test]
    fn a_join_says_whether_it_is_new_the_same_instance_or_another() {
        let mut table = ParticipantTable::new();
        assert_eq!(join(&mut table, "i1", 1), JoinKind::New);
        assert_eq!(join(&mut table, "i1", 2), JoinKind::Reconnect);
        assert_eq!(join(&mut table, "i2", 3), JoinKind::InstanceChanged);
    }

    #[test]
    fn a_dropped_viewer_stays_listed_as_not_connected_until_grace_runs_out() {
        let mut table = ParticipantTable::new();
        join(&mut table, "i1", 1);
        let (ticket, roster) = table.disconnect("pa", 1, Instant::now()).unwrap();
        assert!(!roster.unwrap()["pa"].connected);
        assert!(table.contains("pa"));
        let left = table.expire("pa", ticket).unwrap().unwrap();
        assert!(left.is_empty());
        assert!(!table.contains("pa"));
    }

    #[test]
    fn a_stale_timer_or_a_replaced_connection_does_not_remove_anyone() {
        let mut table = ParticipantTable::new();
        join(&mut table, "i1", 1);
        let (first, _) = table.disconnect("pa", 1, Instant::now()).unwrap();
        join(&mut table, "i1", 2);
        let (second, _) = table.disconnect("pa", 2, Instant::now()).unwrap();
        assert!(table.expire("pa", first).is_none());
        // The generation that was replaced ending is not a departure either.
        join(&mut table, "i1", 3);
        assert!(table.disconnect("pa", 2, Instant::now()).is_none());
        assert!(table.expire("pa", second).is_none());
        assert!(table.contains("pa"));
    }
}
