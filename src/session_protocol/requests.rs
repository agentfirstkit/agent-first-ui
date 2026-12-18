//! Outstanding requests: a participant's to the Provider, the Provider's to a
//! participant, and anyone's to a host.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use crate::UiFailure;
use crate::codes;
use crate::wire::Payload;

/// How a request ended.
pub(crate) type RequestResult = Result<Payload, UiFailure>;

fn requests_full(limit: usize) -> UiFailure {
    codes::REQUESTS_FULL.error(format!("more than {limit} requests are open"))
}

/// Requests participants opened and the Provider has not finished.
#[derive(Debug)]
pub(crate) struct ParticipantRequests {
    limit: usize,
    open: BTreeMap<String, BTreeSet<String>>,
}

impl ParticipantRequests {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            open: BTreeMap::new(),
        }
    }

    pub(crate) fn register(&mut self, participant: &str, id: &str) -> Result<(), UiFailure> {
        let set = self.open.entry(participant.to_string()).or_default();
        if set.len() >= self.limit {
            return Err(requests_full(self.limit));
        }
        set.insert(id.to_string());
        Ok(())
    }

    pub(crate) fn contains(&self, participant: &str, id: &str) -> bool {
        self.open
            .get(participant)
            .is_some_and(|set| set.contains(id))
    }

    /// The participant cancelled, or the Provider finished: the request is closed.
    /// Returns whether it was open.
    pub(crate) fn close(&mut self, participant: &str, id: &str) -> bool {
        self.open
            .get_mut(participant)
            .is_some_and(|set| set.remove(id))
    }

    /// Close every request of a participant, returning their ids.
    pub(crate) fn close_all(&mut self, participant: &str) -> Vec<String> {
        self.open
            .remove(participant)
            .map_or_default(|set| set.into_iter().collect())
    }
}

#[derive(Debug)]
struct Pending {
    deadline: Instant,
}

/// Requests the Provider opened and the participant has not answered.
#[derive(Debug)]
pub(crate) struct ProviderRequests {
    limit: usize,
    open: BTreeMap<(String, String), Pending>,
}

impl ProviderRequests {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            open: BTreeMap::new(),
        }
    }

    fn count(&self, participant: &str) -> usize {
        self.open.keys().filter(|(v, _)| v == participant).count()
    }

    pub(crate) fn register(
        &mut self,
        participant: &str,
        id: &str,
        deadline: Instant,
    ) -> Result<(), UiFailure> {
        let key = (participant.to_string(), id.to_string());
        if self.open.contains_key(&key) {
            return Err(codes::PROTOCOL_INVALID.error(format!("request {id:?} is already open")));
        }
        if self.count(participant) >= self.limit {
            return Err(requests_full(self.limit));
        }
        self.open.insert(key, Pending { deadline });
        Ok(())
    }

    pub(crate) fn contains(&self, participant: &str, id: &str) -> bool {
        self.open
            .contains_key(&(participant.to_string(), id.to_string()))
    }

    /// The participant answered, or the Provider cancelled: the request closes.
    pub(crate) fn close(&mut self, participant: &str, id: &str) -> bool {
        self.open
            .remove(&(participant.to_string(), id.to_string()))
            .is_some()
    }

    /// Requests whose total time ran out; they are closed and returned as
    /// `(participant, request id)`.
    pub(crate) fn expire(&mut self, now: Instant) -> Vec<(String, String)> {
        let due: Vec<(String, String)> = self
            .open
            .iter()
            .filter(|(_, pending)| pending.deadline <= now)
            .map(|(key, _)| key.clone())
            .collect();
        for key in &due {
            self.open.remove(key);
        }
        due
    }

    /// The participant left or started over: every request open toward it closes.
    pub(crate) fn close_participant(&mut self, participant: &str) -> Vec<String> {
        let ids: Vec<String> = self
            .open
            .keys()
            .filter(|(v, _)| v == participant)
            .map(|(_, id)| id.clone())
            .collect();
        for id in &ids {
            self.open.remove(&(participant.to_string(), id.clone()));
        }
        ids
    }
}

/// Where a host request is being answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HostRoute {
    /// Admitted, not yet handed to anyone.
    Waiting,
    /// On its way to, or held by, this host under its own hop id.
    Host { host: String, hop: String },
    /// Answered by the runtime itself.
    Runtime,
}

#[derive(Debug)]
struct HostEntry {
    route: HostRoute,
}

/// Requests whose destination is a host, by asker (a participant id, or empty for
/// the Provider) and the asker's request id. Each asker has its own allowance,
/// apart from its requests to the Provider.
#[derive(Debug)]
pub(crate) struct HostRequests {
    limit: usize,
    next_hop: u64,
    open: BTreeMap<(String, String), HostEntry>,
    /// `(host, hop)` to `(asker, request id)`.
    hops: BTreeMap<(String, String), (String, String)>,
}

impl HostRequests {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            next_hop: 0,
            open: BTreeMap::new(),
            hops: BTreeMap::new(),
        }
    }

    pub(crate) fn register(&mut self, asker: &str, id: &str) -> Result<(), UiFailure> {
        let key = (asker.to_owned(), id.to_owned());
        if self.open.contains_key(&key) {
            return Err(codes::PROTOCOL_INVALID.error(format!("request {id:?} is already open")));
        }
        if self.open.keys().filter(|(a, _)| a == asker).count() >= self.limit {
            return Err(requests_full(self.limit));
        }
        self.open.insert(
            key,
            HostEntry {
                route: HostRoute::Waiting,
            },
        );
        Ok(())
    }

    pub(crate) fn contains(&self, asker: &str, id: &str) -> bool {
        self.open.contains_key(&(asker.to_owned(), id.to_owned()))
    }

    pub(crate) fn is_waiting(&self, asker: &str, id: &str) -> bool {
        self.open
            .get(&(asker.to_owned(), id.to_owned()))
            .is_some_and(|entry| entry.route == HostRoute::Waiting)
    }

    pub(crate) fn next_host_hop(&self) -> String {
        format!("h{}", self.next_hop + 1)
    }

    /// Hand a waiting request to a host, returning the hop id it travels
    /// under on that host's connection.
    pub(crate) fn route_to_host(&mut self, asker: &str, id: &str, host: &str) -> Option<String> {
        let hop = self.next_host_hop();
        let entry = self.open.get_mut(&(asker.to_owned(), id.to_owned()))?;
        if entry.route != HostRoute::Waiting {
            return None;
        }
        self.next_hop += 1;
        entry.route = HostRoute::Host {
            host: host.to_owned(),
            hop: hop.clone(),
        };
        self.hops.insert(
            (host.to_owned(), hop.clone()),
            (asker.to_owned(), id.to_owned()),
        );
        Some(hop)
    }

    /// The runtime answers a waiting request itself.
    pub(crate) fn route_to_runtime(&mut self, asker: &str, id: &str) -> bool {
        match self.open.get_mut(&(asker.to_owned(), id.to_owned())) {
            Some(entry) if entry.route == HostRoute::Waiting => {
                entry.route = HostRoute::Runtime;
                true
            }
            _ => false,
        }
    }

    /// Close a request by its asker's id, returning where it was.
    pub(crate) fn close(&mut self, asker: &str, id: &str) -> Option<HostRoute> {
        let entry = self.open.remove(&(asker.to_owned(), id.to_owned()))?;
        if let HostRoute::Host { host, hop } = &entry.route {
            self.hops.remove(&(host.clone(), hop.clone()));
        }
        Some(entry.route)
    }

    /// The asker and its id of the request a host holds under `hop`.
    pub(crate) fn asker_of(&self, host: &str, hop: &str) -> Option<(String, String)> {
        self.hops.get(&(host.to_owned(), hop.to_owned())).cloned()
    }

    /// Every request an asker has open, closed, as `(id, where it was)`.
    pub(crate) fn close_asker(&mut self, asker: &str) -> Vec<(String, HostRoute)> {
        let ids: Vec<String> = self
            .open
            .keys()
            .filter(|(a, _)| a == asker)
            .map(|(_, id)| id.clone())
            .collect();
        ids.into_iter()
            .filter_map(|id| self.close(asker, &id).map(|route| (id, route)))
            .collect()
    }

    /// Every request handed to a host, closed, as `(asker, id)`.
    pub(crate) fn close_host(&mut self, host: &str) -> Vec<(String, String)> {
        let askers: Vec<(String, String)> = self
            .hops
            .iter()
            .filter(|((h, _), _)| h == host)
            .map(|(_, asker)| asker.clone())
            .collect();
        for (asker, id) in &askers {
            self.close(asker, id);
        }
        askers
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn participant_requests_are_bounded_and_close_once() {
        let mut requests = ParticipantRequests::new(2);
        requests.register("pa", "r1").unwrap();
        requests.register("pa", "r2").unwrap();
        let full = requests.register("pa", "r3").unwrap_err();
        assert_eq!(full.code(), codes::REQUESTS_FULL.code);
        assert!(full.is_retryable());
        // Another participant has its own allowance.
        requests.register("pb", "r1").unwrap();
        assert!(requests.close("pa", "r1"));
        assert!(!requests.close("pa", "r1"));
        requests.register("pa", "r3").unwrap();
        assert_eq!(requests.close_all("pa").len(), 2);
    }

    #[test]
    fn provider_requests_time_out_and_close_with_the_participant() {
        let mut requests = ProviderRequests::new(2);
        let now = Instant::now();
        requests
            .register("pa", "r1", now + Duration::from_secs(1))
            .unwrap();
        requests
            .register("pa", "r2", now + Duration::from_secs(9))
            .unwrap();
        assert_eq!(
            requests.register("pa", "r3", now).unwrap_err().code(),
            codes::REQUESTS_FULL.code
        );
        let due = requests.expire(now + Duration::from_secs(2));
        assert_eq!(due, vec![("pa".to_string(), "r1".to_string())]);
        assert!(requests.contains("pa", "r2"));
        assert_eq!(requests.close_participant("pa"), vec!["r2".to_string()]);
        assert!(!requests.close("pa", "r2"));
    }

    #[test]
    fn host_requests_are_bounded_per_asker_and_routed_under_their_own_hop() {
        let mut requests = HostRequests::new(1);
        requests.register("pa", "f1").unwrap();
        assert_eq!(
            requests.register("pa", "f2").unwrap_err().code(),
            codes::REQUESTS_FULL.code
        );
        // The Provider, as the empty asker, has its own allowance.
        requests.register("", "p1").unwrap();
        let hop = requests.route_to_host("pa", "f1", "host").unwrap();
        assert!(requests.route_to_host("pa", "f1", "host").is_none());
        assert_eq!(
            requests.asker_of("host", &hop),
            Some(("pa".to_string(), "f1".to_string()))
        );
        assert!(requests.route_to_runtime("", "p1"));
        assert_eq!(
            requests.close_host("host"),
            vec![("pa".to_string(), "f1".to_string())]
        );
        assert!(requests.asker_of("host", &hop).is_none());
        assert_eq!(
            requests.close_asker(""),
            vec![("p1".to_string(), HostRoute::Runtime)]
        );
    }
}
