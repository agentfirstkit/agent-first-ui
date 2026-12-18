//! The gate that holds back messages until a participant has its full state.
//!
//! A Provider that needs "full state first, increments after" opts in. A
//! participant that starts over then receives no messages (they are dropped, not
//! buffered) until the Provider hands over the full state for it.

use std::collections::BTreeSet;

#[derive(Debug, Default)]
pub(crate) struct Gate {
    enabled: bool,
    started: BTreeSet<String>,
}

impl Gate {
    pub(crate) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            started: BTreeSet::new(),
        }
    }

    /// Whether a message for this participant may be queued now.
    pub(crate) fn admits(&self, participant: &str) -> bool {
        !self.enabled || self.started.contains(participant)
    }

    pub(crate) fn start(&mut self, participant: &str) {
        self.started.insert(participant.to_string());
    }

    /// The participant starts over or leaves: messages stop until the next `start`.
    pub(crate) fn reset(&mut self, participant: &str) {
        self.started.remove(participant);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disabled_gate_admits_everything() {
        let gate = Gate::new(false);
        assert!(gate.admits("pa"));
    }

    #[test]
    fn messages_wait_for_start_and_stop_again_on_reset() {
        let mut gate = Gate::new(true);
        assert!(!gate.admits("pa"));
        gate.start("pa");
        assert!(gate.admits("pa"));
        assert!(!gate.admits("pb"));
        gate.reset("pa");
        assert!(!gate.admits("pa"));
    }
}
