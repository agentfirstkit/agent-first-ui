//! `SessionCore`: the pieces of this tier joined into one state machine.
//!
//! Every method returns an [`Output`]: the frames to send, each addressed to a
//! participant, and the events for the Provider. Nothing here sends, waits or
//! reads a clock; time arrives as an argument.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Instant;

use serde_json::Value;

use super::participants::UiParticipants;
use crate::codes;
use crate::wire::{self, Frame, frame};

use super::gate::Gate;
use super::ordered::{OrderedReceiver, OrderedSender, PushKind, PushOutcome, Received};
use super::participants::{JoinKind, ParticipantTable, UiParticipant};
use super::requests::{
    HostRequests, HostRoute, ParticipantRequests, ProviderRequests, RequestResult,
};
use super::values::{
    DownValues, Published, UiAudience, UiValueStats, UpOutcome, UpValues, Watches,
    participant_unknown,
};
use super::{SessionLimits, unordered};
use crate::{UiFailure, UiHostOffer, UiParticipantRole};

/// A frame addressed to one participant.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Outbound {
    pub participant_id: String,
    pub frame: Frame,
}

/// What the Provider is told.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ProviderEvent {
    /// A participant starts from nothing: it connected for the first time, came
    /// back as a new instance. The Provider hands it a full state.
    ParticipantRestarted {
        participant_id: String,
    },
    /// Droppable downlink frames were discarded; the participant needs a fresh snapshot.
    ParticipantFellBehind {
        participant_id: String,
    },
    ParticipantLeft {
        participant_id: String,
    },
    /// The runtime refused a participant before it joined the session.
    Refused {
        participant_id: String,
        error: UiFailure,
    },
    /// A connection of this participant was welcomed (first, again or replacing
    /// an older one).
    Connected {
        participant_id: String,
    },
    /// The union of every participant's watch set changed.
    WatchedChanged(BTreeSet<String>),
    /// A person is acting on this participant now.
    ParticipantActive {
        participant_id: String,
    },
    /// A host pushed the current focus.
    Focus {
        participant_id: String,
        values: BTreeMap<String, wire::Payload>,
    },
    /// A participant asks a host. The request is open; the runtime admits
    /// it and hands it on with [`SessionCore::forward_host_request`] or ends it
    /// with [`SessionCore::finish_host_request`].
    HostRequest {
        participant_id: String,
        request_id: String,
        method: wire::HostMethod,
    },
    /// A request the Provider made of a host ended.
    HostSettled {
        request_id: String,
        result: HostOutcome,
    },
    /// The roster changed (someone joined, dropped, came back or left).
    RosterChanged(UiParticipants),
    Value {
        participant_id: String,
        key: String,
        version: u64,
        /// `None` when the participant cleared the key.
        payload: Option<wire::Payload>,
    },
    Message {
        participant_id: String,
        payload: wire::Payload,
    },
    Request {
        participant_id: String,
        request_id: String,
        payload: wire::Payload,
    },
    /// The participant cancelled a request, left, or came back as a new instance.
    RequestCancelled {
        participant_id: String,
        request_id: String,
    },
    /// Progress on a request the Provider opened.
    RequestProgress {
        participant_id: String,
        request_id: String,
        payload: wire::Payload,
    },
    /// The end of a request the Provider opened.
    RequestSettled {
        participant_id: String,
        request_id: String,
        result: RequestResult,
    },
}

/// How a host request ended.
pub(crate) type HostOutcome = Result<wire::HostResult, UiFailure>;

/// What became of a host request handed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Forward {
    /// A host that can fulfill the request holds it now.
    Sent,
    /// No listed host can fulfill the request as sent.
    Unoffered,
    /// The forwarded frame exceeds the session limit.
    TooLarge,
    /// The request is no longer waiting: it was cancelled or its asker is gone.
    Closed,
}

/// The failure a request ends with when the other end lost its state.
pub(crate) fn interrupted() -> UiFailure {
    codes::REQUEST_INTERRUPTED
        .error("the other end started over before answering; the request was not sent again")
}

fn participant_left(message: &str) -> UiFailure {
    codes::PARTICIPANT_LEFT.error(message)
}

fn host_outcome(outcome: Option<wire::request_result::Outcome>) -> HostOutcome {
    match outcome {
        Some(wire::request_result::Outcome::Host(result)) => Ok(result),
        Some(wire::request_result::Outcome::Error(error)) => Err(error.into()),
        _ => Err(codes::PROTOCOL_INVALID
            .error("a host request was answered with something other than a host result")),
    }
}

fn host_outcome_to_wire(outcome: HostOutcome) -> wire::request_result::Outcome {
    match outcome {
        Ok(result) => wire::request_result::Outcome::Host(result),
        Err(failure) => wire::request_result::Outcome::Error((&failure).into()),
    }
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Output {
    pub frames: Vec<Outbound>,
    pub events: Vec<ProviderEvent>,
}

impl Output {
    fn send(&mut self, participant: &str, frame: Frame) {
        self.frames.push(Outbound {
            participant_id: participant.to_string(),
            frame,
        });
    }

    fn reject(&mut self, participant: &str, error: UiFailure, sequence: u64) {
        self.send(
            participant,
            unordered(frame::Kind::Rejected(wire::Rejected {
                error: Some((&error).into()),
                sequence,
            })),
        );
    }

    /// Frames addressed to one participant, in order.
    #[cfg(test)]
    pub(crate) fn frames_for(&self, participant: &str) -> Vec<&Frame> {
        self.frames
            .iter()
            .filter(|out| out.participant_id == participant)
            .map(|out| &out.frame)
            .collect()
    }
}

/// What a participant's first frame said.
#[derive(Debug, Clone)]
pub(crate) struct HelloInput {
    pub participant_id: String,
    pub instance_id: String,
    /// Last downlink sequence the participant instance received.
    pub last_received: u64,
    pub watch: Vec<String>,
    pub role: UiParticipantRole,
    pub remote: bool,
    pub caller: crate::operations::UiCallerKind,
    /// What the connection says of itself, handed to the Provider unread.
    pub content: Option<wire::Payload>,
}

pub(crate) struct SessionCore {
    limits: SessionLimits,
    participants: ParticipantTable,
    down: BTreeMap<String, OrderedSender>,
    up: BTreeMap<String, OrderedReceiver>,
    down_values: DownValues,
    value_stats: BTreeMap<String, UiValueStats>,
    up_values: UpValues,
    watches: Watches,
    participant_requests: ParticipantRequests,
    provider_requests: ProviderRequests,
    host_requests: HostRequests,
    /// What the runtime answers itself, as the host of the local window it
    /// opened, for a connection that is that window.
    window_host: UiHostOffer,
    gate: Gate,
    /// Messages and requests that arrived while the Provider's inbox was full,
    /// in the order they arrived, from every participant. Each participant's
    /// acknowledgement stops short of its first one, so its uplink backlog
    /// fills and its sender waits instead of losing what it sends.
    held: VecDeque<Held>,
}

/// A message or request waiting for room in the Provider's inbox.
struct Held {
    participant: String,
    sequence: u64,
    event: ProviderEvent,
}

fn not_a_host() -> UiFailure {
    codes::PROTOCOL_INVALID.error("only a host may do this")
}

/// The content of a hello when it is JSON, else `Null`.
pub(crate) fn hello_value(payload: Option<&wire::Payload>) -> Value {
    payload
        .filter(|payload| payload.encoding == wire::payload::Encoding::Json as i32)
        .and_then(|payload| serde_json::from_slice(&payload.data).ok())
        .unwrap_or(Value::Null)
}

impl SessionCore {
    pub(crate) fn new(limits: SessionLimits, gated: bool, window_host: UiHostOffer) -> Self {
        Self {
            participants: ParticipantTable::new(),
            down: BTreeMap::new(),
            up: BTreeMap::new(),
            down_values: DownValues::default(),
            value_stats: BTreeMap::new(),
            up_values: UpValues::new(
                limits.max_participant_value_keys,
                limits.max_participant_value_bytes,
            ),
            watches: Watches::new(limits.max_watch_keys, limits.max_watch_key_bytes),
            participant_requests: ParticipantRequests::new(limits.max_provider_requests),
            provider_requests: ProviderRequests::new(limits.max_provider_requests),
            host_requests: HostRequests::new(limits.max_host_requests),
            gate: Gate::new(gated),
            held: VecDeque::new(),
            window_host,
            limits,
        }
    }

    pub(crate) fn roster(&self) -> UiParticipants {
        self.participants.roster()
    }

    /// What each published value key has cost so far.
    pub(crate) fn value_stats(&self) -> BTreeMap<String, UiValueStats> {
        self.value_stats.clone()
    }

    /// The current value of a key published to every participant.
    pub(crate) fn retained(&self) -> impl Iterator<Item = (&str, &wire::Payload)> {
        self.down_values.retained()
    }

    #[cfg(test)]
    pub(crate) fn value_of(&self, key: &str) -> Option<wire::Payload> {
        self.down_values.current(key)
    }

    /// Each listed host's offer, in participant identity order, including hosts
    /// that may still reconnect during their grace period.
    fn host_offers(&self) -> Vec<UiHostOffer> {
        self.participants
            .roster()
            .values()
            .filter_map(|participant| match &participant.role {
                UiParticipantRole::Host(offer) => Some(offer.clone()),
                UiParticipantRole::Viewer { .. } => None,
            })
            .collect()
    }

    /// Offers available to this connection, including its local runtime.
    fn hosts_for(&self, participant: &str) -> wire::Hosts {
        let mut offers = self.host_offers();
        if self.window_host != UiHostOffer::default()
            && self
                .participants
                .roster()
                .get(participant)
                .is_some_and(|listed| !listed.remote)
        {
            offers.push(self.window_host.clone());
        }
        wire::Hosts {
            offers: offers.iter().map(wire::HostOffer::from).collect(),
        }
    }

    /// Tell every participant but `except` what it may now ask of the hosts.
    fn announce_hosts(&self, except: &str, out: &mut Output) {
        for participant in self
            .down
            .keys()
            .filter(|participant| participant.as_str() != except)
        {
            out.send(
                participant,
                unordered(frame::Kind::Hosts(self.hosts_for(participant))),
            );
        }
    }

    fn is_host(&self, participant: &str) -> bool {
        self.participants
            .roster()
            .get(participant)
            .is_some_and(|v| v.role.is_host())
    }

    fn push_down(
        &mut self,
        participant: &str,
        kind: PushKind,
        body: frame::Kind,
        out: &mut Output,
    ) {
        let Some(sender) = self.down.get_mut(participant) else {
            return;
        };
        match sender.push(kind, body) {
            Ok(PushOutcome::Queued(frames)) => {
                for frame in frames {
                    out.send(participant, frame);
                }
            }
            Ok(PushOutcome::Restarted(frame)) => {
                self.gate.reset(participant);
                out.send(participant, *frame);
                out.events.push(ProviderEvent::ParticipantFellBehind {
                    participant_id: participant.to_string(),
                });
            }
            // The downlink never refuses; the uplink does, and is not here.
            Err(_) => {}
        }
    }

    /// A participant's first frame. Replaces its watch set, settles what the hello
    /// means for everything the participant holds, and answers with the welcome,
    /// every value that applies, the end of the sync, and the ordered frames
    /// the participant missed.
    pub(crate) fn hello(
        &mut self,
        input: HelloInput,
        generation: u64,
    ) -> Result<Output, UiFailure> {
        // Refused before anything changes: a hello over the limits joins no one.
        let union_before = self.watches.union();
        let hosts_before = self.host_offers();
        self.watches.replace(&input.participant_id, &input.watch)?;
        let id = input.participant_id.as_str();
        let mut out = Output::default();
        let (kind, roster) = self.participants.join(
            UiParticipant {
                id: id.to_owned(),
                role: input.role.clone(),
                remote: input.remote,
                content: hello_value(input.content.as_ref()),
                caller: input.caller,
                connected: true,
                visibility: crate::UiParticipantVisibility::Unknown,
            },
            &input.instance_id,
            generation,
        );
        if let Some(roster) = roster {
            out.events.push(ProviderEvent::RosterChanged(roster));
        }
        match kind {
            JoinKind::New => {
                self.down
                    .insert(id.to_string(), OrderedSender::downlink(&self.limits));
                self.up
                    .insert(id.to_string(), OrderedReceiver::new(&self.limits));
            }
            JoinKind::Reconnect => {}
            JoinKind::InstanceChanged => {
                self.up_values.remove_participant(id);
                // The old instance's state is gone: what it asked is withdrawn,
                // and what it was asked ends as interrupted, never sent again.
                self.forget_requests(id, interrupted, &mut out);
                if let Some(receiver) = self.up.get_mut(id) {
                    receiver.reset();
                }
                self.down
                    .insert(id.to_string(), OrderedSender::downlink(&self.limits));
            }
        }
        let restarted = kind != JoinKind::Reconnect;
        if restarted {
            self.gate.reset(id);
            out.events.push(ProviderEvent::ParticipantRestarted {
                participant_id: id.to_string(),
            });
        }
        self.down_values.prune_watching(&self.watches.union());
        let union_after = self.watches.union();
        if union_after != union_before {
            out.events.push(ProviderEvent::WatchedChanged(union_after));
        }
        out.events.push(ProviderEvent::Connected {
            participant_id: id.to_string(),
        });
        if self.host_offers() != hosts_before {
            self.announce_hosts(id, &mut out);
        }

        out.send(
            id,
            unordered(frame::Kind::Welcome(wire::Welcome {
                last_received: self.acknowledged(id),
                restarted,
                remote: input.remote,
                metadata: None,
                limits: Some(self.limits.to_wire()),
                protocol: Some(wire::Contract::from(&super::protocol())),
            })),
        );
        let watching = self.watches.of_participant(id);
        for value in self.down_values.applicable(id, &watching) {
            out.send(
                id,
                unordered(frame::Kind::Value(wire::Value {
                    key: value.key,
                    version: value.version,
                    cleared: false,
                    payload: Some(value.payload),
                    watched: value.watched,
                })),
            );
        }
        out.send(id, unordered(frame::Kind::Hosts(self.hosts_for(id))));
        out.send(id, unordered(frame::Kind::Synced(wire::Synced {})));
        if let Some(sender) = self.down.get_mut(id) {
            for frame in sender.replay_after(input.last_received) {
                out.send(id, frame);
            }
        }
        Ok(out)
    }

    /// A frame arrived from a participant. `provider_queue_full` says the
    /// Provider's inbox cannot take another message or request.
    pub(crate) fn frame_from_participant(
        &mut self,
        participant: &str,
        incoming: Frame,
        provider_queue_full: bool,
    ) -> Output {
        let mut out = Output::default();
        if !self.participants.contains(participant) {
            return out;
        }
        let sequence = incoming.sequence;
        let Some(body) = incoming.kind else {
            return out;
        };
        match body {
            frame::Kind::Ping(_) => {
                out.send(participant, unordered(frame::Kind::Pong(wire::Pong {})))
            }
            frame::Kind::Ack(ack) => {
                if let Some(sender) = self.down.get_mut(participant) {
                    sender.ack(ack.sequence);
                }
            }
            frame::Kind::Watch(watch) => self.on_watch(participant, &watch.keys, &mut out),
            frame::Kind::Value(value) => {
                let payload = if value.cleared { None } else { value.payload };
                match self
                    .up_values
                    .accept(participant, &value.key, value.version, payload.clone())
                {
                    Ok(UpOutcome::Applied) => {
                        out.events.push(ProviderEvent::Value {
                            participant_id: participant.to_string(),
                            key: value.key,
                            version: value.version,
                            payload,
                        });
                    }
                    Ok(UpOutcome::Stale) => {}
                    Err(error) => out.reject(participant, error, 0),
                }
            }
            frame::Kind::Visibility(report) => {
                if let Some(roster) = self
                    .participants
                    .set_visibility(participant, report.state().into())
                {
                    out.events.push(ProviderEvent::RosterChanged(roster));
                }
            }
            frame::Kind::ParticipantActive(_) => {
                out.events.push(ProviderEvent::ParticipantActive {
                    participant_id: participant.to_string(),
                })
            }
            frame::Kind::Focus(focus) => {
                if self.is_host(participant) {
                    out.events.push(ProviderEvent::Focus {
                        participant_id: participant.to_string(),
                        values: focus.values,
                    });
                } else {
                    out.reject(participant, not_a_host(), 0);
                }
            }
            frame::Kind::Message(_)
            | frame::Kind::Request(_)
            | frame::Kind::RequestProgress(_)
            | frame::Kind::RequestResult(_)
            | frame::Kind::RequestCancel(_)
            | frame::Kind::Piece(_) => {
                let incoming = Frame {
                    sequence,
                    kind: Some(body),
                };
                self.on_ordered(participant, incoming, provider_queue_full, &mut out);
            }
            _ => {}
        }
        out
    }

    fn on_watch(&mut self, participant: &str, keys: &[String], out: &mut Output) {
        let before = self.watches.union();
        if let Err(error) = self.watches.replace(participant, keys) {
            out.reject(participant, error, 0);
            return;
        }
        let after = self.watches.union();
        self.down_values.prune_watching(&after);
        if after != before {
            out.events.push(ProviderEvent::WatchedChanged(after));
        }
        let watching = self.watches.of_participant(participant);
        for value in self.down_values.applicable(participant, &watching) {
            out.send(
                participant,
                unordered(frame::Kind::Value(wire::Value {
                    key: value.key,
                    version: value.version,
                    cleared: false,
                    payload: Some(value.payload),
                    watched: value.watched,
                })),
            );
        }
    }

    fn on_ordered(
        &mut self,
        participant: &str,
        incoming: Frame,
        queue_full: bool,
        out: &mut Output,
    ) {
        if incoming.sequence == 0 {
            out.reject(
                participant,
                codes::PROTOCOL_INVALID.error("an ordered frame needs a sequence"),
                0,
            );
            return;
        }
        let received = self
            .up
            .get_mut(participant)
            .map_or(Received::Nothing, |receiver| receiver.receive(incoming));
        match received {
            Received::Nothing => {}
            Received::Whole(frame) => {
                if let Frame {
                    sequence,
                    kind: Some(body),
                } = *frame
                {
                    self.deliver(participant, sequence, body, queue_full, out);
                }
            }
            Received::TooLarge { sequence } => out.reject(
                participant,
                codes::FRAME_TOO_LARGE.error("the frame exceeds max_frame_bytes"),
                sequence,
            ),
            Received::Invalid { sequence } => out.reject(
                participant,
                codes::PROTOCOL_INVALID.error("invalid pieces of an ordered frame"),
                sequence,
            ),
        }
        // Acknowledge in either case: a repeat means the first ack was lost.
        let last = self.acknowledged(participant);
        out.send(
            participant,
            unordered(frame::Kind::Ack(wire::Ack { sequence: last })),
        );
    }

    /// The last ordered frame of a participant that is acknowledged: the last
    /// received, or the one before its first frame still held for the
    /// Provider's inbox. A held frame stays in the sender's backlog, which is
    /// what keeps a participant from sending faster than the Provider reads.
    fn acknowledged(&self, participant: &str) -> u64 {
        self.held
            .iter()
            .find(|held| held.participant == participant)
            .map_or_else(
                || {
                    self.up
                        .get(participant)
                        .map_or(0, OrderedReceiver::last_received)
                },
                |held| held.sequence - 1,
            )
    }

    /// Hand the Provider a message or request, or hold it while the inbox is
    /// full or others are already waiting, so what was sent first is read
    /// first. Returns `false` when the participant has already sent more than
    /// its uplink backlog allows, which a conforming sender never does.
    fn offer(
        &mut self,
        participant: &str,
        sequence: u64,
        event: ProviderEvent,
        queue_full: bool,
        out: &mut Output,
    ) -> bool {
        if !queue_full && self.held.is_empty() {
            out.events.push(event);
            return true;
        }
        let waiting = self
            .held
            .iter()
            .filter(|held| held.participant == participant)
            .count();
        if waiting >= self.limits.max_ordered_backlog {
            return false;
        }
        self.held.push_back(Held {
            participant: participant.to_owned(),
            sequence,
            event,
        });
        true
    }

    /// Whether anything waits for room in the Provider's inbox.
    pub(crate) fn has_held(&self) -> bool {
        !self.held.is_empty()
    }

    /// The Provider's inbox has `room` free places: hand it that many of the
    /// held messages and requests, oldest first, and acknowledge what that
    /// frees.
    pub(crate) fn release_held(&mut self, room: usize) -> Output {
        let mut out = Output::default();
        let mut released = BTreeSet::new();
        for _ in 0..room {
            let Some(held) = self.held.pop_front() else {
                break;
            };
            out.events.push(held.event);
            released.insert(held.participant);
        }
        for participant in released {
            let sequence = self.acknowledged(&participant);
            out.send(
                &participant,
                unordered(frame::Kind::Ack(wire::Ack { sequence })),
            );
        }
        out
    }

    /// Drop what a participant has held: its instance is gone, and the
    /// Provider never saw any of it.
    fn drop_held(&mut self, participant: &str) {
        let mut kept = VecDeque::with_capacity(self.held.len());
        for held in self.held.drain(..) {
            if held.participant != participant {
                kept.push_back(held);
            } else if let ProviderEvent::Request { request_id, .. } = &held.event {
                self.participant_requests.close(participant, request_id);
            }
        }
        self.held = kept;
    }

    fn reject_duplicate(
        &self,
        participant: &str,
        id: &str,
        sequence: u64,
        out: &mut Output,
    ) -> bool {
        let duplicate = self.participant_requests.contains(participant, id)
            || self.host_requests.contains(participant, id);
        if duplicate {
            out.reject(
                participant,
                codes::PROTOCOL_INVALID.error(format!("request {id:?} is already open")),
                sequence,
            );
        }
        duplicate
    }

    fn refuse_request(&mut self, participant: &str, id: &str, error: UiFailure, out: &mut Output) {
        self.push_down(
            participant,
            PushKind::RequestSettle,
            frame::Kind::RequestResult(wire::RequestResult {
                request_id: id.to_owned(),
                outcome: Some(wire::request_result::Outcome::Error((&error).into())),
            }),
            out,
        );
    }

    fn deliver(
        &mut self,
        participant: &str,
        sequence: u64,
        body: frame::Kind,
        queue_full: bool,
        out: &mut Output,
    ) {
        let backlog_full = || codes::BACKLOG_FULL.error("the sender exceeded its uplink backlog");
        match body {
            frame::Kind::Message(message) => {
                let event = ProviderEvent::Message {
                    participant_id: participant.to_string(),
                    payload: message.payload.unwrap_or_default(),
                };
                if !self.offer(participant, sequence, event, queue_full, out) {
                    out.reject(participant, backlog_full(), sequence);
                }
            }
            frame::Kind::Request(request) => {
                let id = request.request_id;
                if self.reject_duplicate(participant, &id, sequence, out) {
                    return;
                }
                match request.method {
                    Some(wire::request::Method::Provider(provider)) => {
                        if let Err(error) = self.participant_requests.register(participant, &id) {
                            self.refuse_request(participant, &id, error, out);
                            return;
                        }
                        let event = ProviderEvent::Request {
                            participant_id: participant.to_string(),
                            request_id: id.clone(),
                            payload: provider.payload.unwrap_or_default(),
                        };
                        if !self.offer(participant, sequence, event, queue_full, out) {
                            self.participant_requests.close(participant, &id);
                            self.refuse_request(participant, &id, backlog_full(), out);
                        }
                    }
                    Some(wire::request::Method::Host(method)) if method.method.is_some() => {
                        if let Err(error) = self.host_requests.register(participant, &id) {
                            self.refuse_request(participant, &id, error, out);
                        } else {
                            out.events.push(ProviderEvent::HostRequest {
                                participant_id: participant.to_string(),
                                request_id: id,
                                method,
                            });
                        }
                    }
                    _ => self.refuse_request(
                        participant,
                        &id,
                        codes::REQUEST_UNSUPPORTED
                            .error("a request names no method this runtime knows"),
                        out,
                    ),
                }
            }
            frame::Kind::RequestCancel(cancel) => {
                // A request still held never reached the Provider: it is withdrawn here.
                let held = self.held.iter().position(|held| {
                    held.participant == participant
                        && matches!(&held.event, ProviderEvent::Request { request_id, .. }
                            if *request_id == cancel.request_id)
                });
                if let Some(index) = held {
                    self.held.remove(index);
                    self.participant_requests
                        .close(participant, &cancel.request_id);
                } else if self
                    .participant_requests
                    .close(participant, &cancel.request_id)
                {
                    out.events.push(ProviderEvent::RequestCancelled {
                        participant_id: participant.to_string(),
                        request_id: cancel.request_id,
                    });
                } else if let Some(route) =
                    self.host_requests.close(participant, &cancel.request_id)
                {
                    self.withdraw_from_host(route, out);
                }
            }
            frame::Kind::RequestProgress(progress) => {
                if self
                    .provider_requests
                    .contains(participant, &progress.request_id)
                {
                    out.events.push(ProviderEvent::RequestProgress {
                        participant_id: participant.to_string(),
                        request_id: progress.request_id,
                        payload: progress.payload.unwrap_or_default(),
                    });
                }
            }
            frame::Kind::RequestResult(result) => {
                let id = result.request_id;
                if self.provider_requests.close(participant, &id) {
                    let result = match result.outcome {
                        Some(wire::request_result::Outcome::Provider(answer)) => {
                            Ok(answer.payload.unwrap_or_default())
                        }
                        Some(wire::request_result::Outcome::Error(error)) => Err(error.into()),
                        _ => Err(codes::PROTOCOL_INVALID.error("a provider request was answered with something other than a provider result",
                        )),
                    };
                    out.events.push(ProviderEvent::RequestSettled {
                        participant_id: participant.to_string(),
                        request_id: id,
                        result,
                    });
                } else if let Some((asker, asked)) = self.host_requests.asker_of(participant, &id) {
                    self.host_requests.close(&asker, &asked);
                    self.settle_host(&asker, &asked, host_outcome(result.outcome), out);
                }
            }
            _ => {}
        }
    }

    /// End a host request at its asker: a frame on the participant's ordered path,
    /// or an event for the Provider's own.
    fn settle_host(&mut self, asker: &str, id: &str, outcome: HostOutcome, out: &mut Output) {
        if asker.is_empty() {
            out.events.push(ProviderEvent::HostSettled {
                request_id: id.to_owned(),
                result: outcome,
            });
            return;
        }
        let mut result = wire::RequestResult {
            request_id: id.to_owned(),
            outcome: Some(host_outcome_to_wire(outcome)),
        };
        let body = frame::Kind::RequestResult(result.clone());
        if super::ordered::frame_len(&body) > self.limits.max_frame_bytes {
            result.outcome = Some(wire::request_result::Outcome::Error(
                (&codes::FRAME_TOO_LARGE.error("the forwarded result exceeds max_frame_bytes"))
                    .into(),
            ));
            self.push_down(
                asker,
                PushKind::RequestSettle,
                frame::Kind::RequestResult(result),
                out,
            );
        } else {
            self.push_down(asker, PushKind::RequestSettle, body, out);
        }
    }

    /// A host request that was closed at its asker: the host holding it is
    /// told to stop.
    fn withdraw_from_host(&mut self, route: HostRoute, out: &mut Output) {
        if let HostRoute::Host { host, hop } = route {
            self.push_down(
                &host,
                PushKind::RequestSettle,
                frame::Kind::RequestCancel(wire::RequestCancel { request_id: hop }),
                out,
            );
        }
    }

    /// Everything a participant's requests are tied to, when its state is gone for
    /// good: the requests it opened are withdrawn, and the ones open toward it
    /// end with `failure`.
    fn forget_requests(
        &mut self,
        participant: &str,
        failure: impl Fn() -> UiFailure,
        out: &mut Output,
    ) {
        self.drop_held(participant);
        for request_id in self.participant_requests.close_all(participant) {
            out.events.push(ProviderEvent::RequestCancelled {
                participant_id: participant.to_string(),
                request_id,
            });
        }
        for (_, route) in self.host_requests.close_asker(participant) {
            self.withdraw_from_host(route, out);
        }
        for request_id in self.provider_requests.close_participant(participant) {
            out.events.push(ProviderEvent::RequestSettled {
                participant_id: participant.to_string(),
                request_id,
                result: Err(failure()),
            });
        }
        for (asker, id) in self.host_requests.close_host(participant) {
            self.settle_host(&asker, &id, Err(failure()), out);
        }
    }

    fn recipients(&self, audience: &UiAudience) -> Result<Vec<String>, UiFailure> {
        match audience {
            UiAudience::All => Ok(self.participants.ids()),
            UiAudience::Watching(key) => Ok(self.watches.watchers(key)),
            UiAudience::Participant(id) if self.participants.contains(id) => Ok(vec![id.clone()]),
            UiAudience::Participant(id) => Err(participant_unknown(id)),
        }
    }

    fn broadcast_value(&self, published: &Published, to: &[String], out: &mut Output) {
        for participant in to {
            out.send(
                participant,
                unordered(frame::Kind::Value(wire::Value {
                    key: published.key.clone(),
                    version: published.version,
                    cleared: published.payload.is_none(),
                    payload: published.payload.clone(),
                    watched: published.watched,
                })),
            );
        }
    }

    /// Assign a value for an audience.
    pub(crate) fn publish_value(
        &mut self,
        audience: UiAudience,
        key: &str,
        payload: wire::Payload,
    ) -> Result<Output, UiFailure> {
        let to = self.recipients(&audience)?;
        let watched = match &audience {
            UiAudience::Watching(watched) => self.watches.union().contains(watched),
            _ => true,
        };
        let bytes = payload.data.len() as u64;
        let published = self.down_values.publish(audience, key, payload, watched)?;
        let stats = self.value_stats.entry(key.to_string()).or_default();
        stats.published += 1;
        stats.bytes += bytes;
        let mut out = Output::default();
        self.broadcast_value(&published, &to, &mut out);
        Ok(out)
    }

    /// Clear a key for an audience.
    pub(crate) fn clear_value(
        &mut self,
        audience: UiAudience,
        key: &str,
    ) -> Result<Output, UiFailure> {
        let to = self.recipients(&audience)?;
        let published = self.down_values.clear(audience, key)?;
        let mut out = Output::default();
        self.broadcast_value(&published, &to, &mut out);
        Ok(out)
    }

    /// Send a message. The recipients are fixed now, by the watch sets as they
    /// are at this moment.
    pub(crate) fn send_message(
        &mut self,
        audience: UiAudience,
        payload: wire::Payload,
    ) -> Result<Output, UiFailure> {
        let to = self.recipients(&audience)?;
        let mut out = Output::default();
        for participant in to {
            if !self.gate.admits(&participant) {
                continue;
            }
            self.push_down(
                &participant,
                PushKind::Message,
                frame::Kind::Message(wire::Message {
                    payload: Some(payload.clone()),
                }),
                &mut out,
            );
        }
        Ok(out)
    }

    /// Hand a participant its full state and open the gate for it. With no gate
    /// this is an ordinary message.
    pub(crate) fn start_participant(
        &mut self,
        participant: &str,
        payload: wire::Payload,
    ) -> Result<Output, UiFailure> {
        if !self.participants.contains(participant) {
            return Err(participant_unknown(participant));
        }
        self.gate.start(participant);
        let mut out = Output::default();
        self.push_down(
            participant,
            PushKind::Message,
            frame::Kind::Message(wire::Message {
                payload: Some(payload),
            }),
            &mut out,
        );
        Ok(out)
    }

    /// The Provider opens a request to a participant.
    pub(crate) fn open_request(
        &mut self,
        participant: &str,
        request_id: &str,
        payload: wire::Payload,
        deadline: Instant,
    ) -> Result<Output, UiFailure> {
        if !self.participants.contains(participant) {
            return Err(participant_unknown(participant));
        }
        self.provider_requests
            .register(participant, request_id, deadline)?;
        let mut out = Output::default();
        self.push_down(
            participant,
            PushKind::RequestOpen,
            frame::Kind::Request(wire::Request {
                request_id: request_id.to_string(),
                method: Some(wire::request::Method::Provider(wire::ProviderMethod {
                    payload: Some(payload),
                })),
            }),
            &mut out,
        );
        Ok(out)
    }

    /// The Provider gives up on a request it opened.
    pub(crate) fn cancel_request(&mut self, participant: &str, request_id: &str) -> Output {
        let mut out = Output::default();
        if self.provider_requests.close(participant, request_id) {
            self.push_down(
                participant,
                PushKind::RequestSettle,
                frame::Kind::RequestCancel(wire::RequestCancel {
                    request_id: request_id.to_string(),
                }),
                &mut out,
            );
            out.events.push(ProviderEvent::RequestSettled {
                participant_id: participant.to_string(),
                request_id: request_id.to_string(),
                result: Err(codes::REQUEST_CANCELLED.error("the provider cancelled the request")),
            });
        }
        out
    }

    /// Progress on a request a participant opened.
    pub(crate) fn progress_request(
        &mut self,
        participant: &str,
        request_id: &str,
        payload: wire::Payload,
    ) -> Output {
        let mut out = Output::default();
        if self.participant_requests.contains(participant, request_id) {
            self.push_down(
                participant,
                PushKind::Progress,
                frame::Kind::RequestProgress(wire::RequestProgress {
                    request_id: request_id.to_string(),
                    payload: Some(payload),
                }),
                &mut out,
            );
        }
        out
    }

    /// The end of a request a participant opened. A request the participant already
    /// cancelled, or left, produces nothing.
    pub(crate) fn finish_request(
        &mut self,
        participant: &str,
        request_id: &str,
        result: RequestResult,
    ) -> Output {
        let mut out = Output::default();
        if !self.participant_requests.close(participant, request_id) {
            return out;
        }
        let outcome = match result {
            Ok(payload) => wire::request_result::Outcome::Provider(wire::ProviderResult {
                payload: Some(payload),
            }),
            Err(failure) => wire::request_result::Outcome::Error((&failure).into()),
        };
        self.push_down(
            participant,
            PushKind::RequestSettle,
            frame::Kind::RequestResult(wire::RequestResult {
                request_id: request_id.to_string(),
                outcome: Some(outcome),
            }),
            &mut out,
        );
        out
    }

    /// Open a host request the Provider makes itself, as the empty asker.
    pub(crate) fn open_host_request(&mut self, request_id: &str) -> Result<(), UiFailure> {
        self.host_requests.register("", request_id)
    }

    /// Hand an admitted host request to a host that can fulfill it as sent.
    /// Prefer a connected host to one that is reconnecting, then the first by identity
    /// among equals. It travels on that host's ordered path under a hop id of
    /// the runtime's, so a reconnect delivers it once and a restart of the
    /// host never delivers it again.
    pub(crate) fn forward_host_request(
        &mut self,
        asker: &str,
        request_id: &str,
        method: wire::HostMethod,
    ) -> (Forward, Output) {
        let mut out = Output::default();
        if !self.host_requests.is_waiting(asker, request_id) {
            return (Forward::Closed, out);
        }
        let Some(request) = &method.method else {
            return (Forward::Unoffered, out);
        };
        let roster = self.participants.roster();
        let host = roster
            .values()
            .filter(|participant| {
                let UiParticipantRole::Host(offer) = &participant.role else {
                    return false;
                };
                match request {
                    wire::host_method::Method::Focus(focus) => offer.opens(
                        wire::disposition(focus.disposition),
                        focus.values.keys().map(String::as_str),
                    ),
                    wire::host_method::Method::OpenExternal(_) => offer.open_external,
                }
            })
            .min_by_key(|participant| (!participant.connected, participant.id.clone()))
            .map(|participant| participant.id.clone());
        let Some(host) = host else {
            return (Forward::Unoffered, out);
        };
        let hop = self.host_requests.next_host_hop();
        let body = frame::Kind::Request(wire::Request {
            request_id: hop,
            method: Some(wire::request::Method::Host(method)),
        });
        if super::ordered::frame_len(&body) > self.limits.max_frame_bytes {
            return (Forward::TooLarge, out);
        }
        if self
            .host_requests
            .route_to_host(asker, request_id, &host)
            .is_none()
        {
            return (Forward::Closed, out);
        }
        self.push_down(&host, PushKind::RequestOpen, body, &mut out);
        (Forward::Sent, out)
    }

    /// The runtime answers a waiting host request itself, as the host of the
    /// local window: whether `asker` is that window, the runtime answers
    /// open-external requests for it, and the request still waits.
    pub(crate) fn answer_host_request_locally(&mut self, asker: &str, request_id: &str) -> bool {
        let local = self
            .participants
            .roster()
            .get(asker)
            .is_some_and(|participant| !participant.remote);
        local
            && self.window_host.open_external
            && self.host_requests.route_to_runtime(asker, request_id)
    }

    /// The end of a host request the runtime itself settles: a refusal, an
    /// answer it gave as the window's host, or no host offering the method.
    pub(crate) fn finish_host_request(
        &mut self,
        asker: &str,
        request_id: &str,
        outcome: HostOutcome,
    ) -> Output {
        let mut out = Output::default();
        if let Some(route) = self.host_requests.close(asker, request_id) {
            self.withdraw_from_host(route, &mut out);
            self.settle_host(asker, request_id, outcome, &mut out);
        }
        out
    }

    /// The Provider gives up on a host request it made.
    pub(crate) fn cancel_host_request(&mut self, request_id: &str) -> Output {
        let mut out = Output::default();
        if let Some(route) = self.host_requests.close("", request_id) {
            self.withdraw_from_host(route, &mut out);
        }
        out
    }

    /// Requests the Provider opened whose total time ran out end as timeouts,
    /// and the participant is told to stop.
    pub(crate) fn expire_requests(&mut self, now: Instant) -> Output {
        let mut out = Output::default();
        for (participant, request_id) in self.provider_requests.expire(now) {
            self.push_down(
                &participant,
                PushKind::RequestSettle,
                frame::Kind::RequestCancel(wire::RequestCancel {
                    request_id: request_id.clone(),
                }),
                &mut out,
            );
            out.events.push(ProviderEvent::RequestSettled {
                participant_id: participant,
                request_id,
                result: Err(codes::REQUEST_TIMEOUT.error("the request ran out of time")),
            });
        }
        out
    }

    /// A participant's connection ended. Returns the ticket for the grace timer.
    pub(crate) fn disconnect(
        &mut self,
        participant: &str,
        generation: u64,
        now: Instant,
    ) -> (Option<u64>, Output) {
        let mut out = Output::default();
        let Some((ticket, roster)) = self.participants.disconnect(participant, generation, now)
        else {
            return (None, out);
        };
        if let Some(roster) = roster {
            out.events.push(ProviderEvent::RosterChanged(roster));
        }
        (Some(ticket), out)
    }

    /// The grace period ran out: if the participant is still gone, it leaves and
    /// everything it held goes with it.
    pub(crate) fn expire(&mut self, participant: &str, ticket: u64) -> Output {
        let mut out = Output::default();
        let hosts_before = self.host_offers();
        let Some(roster) = self.participants.expire(participant, ticket) else {
            return out;
        };
        self.forget_requests(
            participant,
            || participant_left("the participant left before answering"),
            &mut out,
        );
        if self.host_offers() != hosts_before {
            self.announce_hosts(participant, &mut out);
        }
        self.up_values.remove_participant(participant);
        let before = self.watches.union();
        self.watches.remove_participant(participant);
        self.down_values.drop_participant(participant);
        let after = self.watches.union();
        self.down_values.prune_watching(&after);
        if after != before {
            out.events.push(ProviderEvent::WatchedChanged(after));
        }
        self.gate.reset(participant);
        self.down.remove(participant);
        self.up.remove(participant);
        out.events.push(ProviderEvent::ParticipantLeft {
            participant_id: participant.to_string(),
        });
        if let Some(roster) = roster {
            out.events.push(ProviderEvent::RosterChanged(roster));
        }
        out
    }

    /// Ordered frames sent to a participant that it has not acknowledged.
    pub(crate) fn unacknowledged(&self, participant: &str) -> usize {
        self.down.get(participant).map_or(0, OrderedSender::backlog)
    }

    #[cfg(test)]
    fn watching(&self, participant: &str) -> BTreeSet<String> {
        self.watches.of_participant(participant)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::session_protocol::json_payload;

    fn json(text: &str) -> wire::Payload {
        json_payload(text.as_bytes().to_vec())
    }

    fn input(participant: &str, instance: &str, last_received: u64) -> HelloInput {
        HelloInput {
            participant_id: participant.to_string(),
            instance_id: instance.to_string(),
            last_received,
            watch: Vec::new(),
            role: UiParticipantRole::viewer(),
            remote: false,
            caller: crate::operations::UiCallerKind::Person,
            content: None,
        }
    }

    fn core() -> SessionCore {
        SessionCore::new(SessionLimits::default(), false, UiHostOffer::default())
    }

    fn provider_open(sequence: u64, id: &str) -> Frame {
        uplink(
            sequence,
            frame::Kind::Request(wire::Request {
                request_id: id.into(),
                method: Some(wire::request::Method::Provider(wire::ProviderMethod {
                    payload: Some(json("1")),
                })),
            }),
        )
    }

    fn small_core(backlog: usize, gated: bool) -> SessionCore {
        SessionCore::new(
            SessionLimits {
                max_ordered_backlog: backlog,
                ..SessionLimits::default()
            },
            gated,
            UiHostOffer::default(),
        )
    }

    fn sequences(out: &Output, participant: &str) -> Vec<u64> {
        out.frames_for(participant)
            .iter()
            .map(|frame| frame.sequence)
            .filter(|sequence| *sequence != 0)
            .collect()
    }

    fn restarts(out: &Output) -> usize {
        out.events
            .iter()
            .filter(|event| matches!(event, ProviderEvent::ParticipantRestarted { .. }))
            .count()
    }

    fn uplink(sequence: u64, body: frame::Kind) -> Frame {
        Frame {
            sequence,
            kind: Some(body),
        }
    }

    fn message_frame(sequence: u64) -> Frame {
        uplink(
            sequence,
            frame::Kind::Message(wire::Message {
                payload: Some(json("1")),
            }),
        )
    }

    #[test]
    fn a_first_connection_starts_over_and_a_reconnect_does_not() {
        let mut core = core();
        let first = core.hello(input("pa", "i1", 0), 1).unwrap();
        assert_eq!(restarts(&first), 1);
        let Some(frame::Kind::Welcome(welcome)) = &first.frames_for("pa")[0].kind else {
            panic!("welcome first");
        };
        assert!(welcome.restarted);
        let again = core.hello(input("pa", "i1", 0), 2).unwrap();
        assert_eq!(restarts(&again), 0);
        let Some(frame::Kind::Welcome(welcome)) = &again.frames_for("pa")[0].kind else {
            panic!("welcome first");
        };
        assert!(!welcome.restarted);
    }

    #[test]
    fn a_reconnect_replays_what_the_viewer_missed_and_nothing_else() {
        let mut core = core();
        core.hello(input("pa", "i1", 0), 1).unwrap();
        for _ in 0..4 {
            core.send_message(UiAudience::Participant("pa".into()), json("1"))
                .unwrap();
        }
        let again = core.hello(input("pa", "i1", 2), 2).unwrap();
        assert_eq!(sequences(&again, "pa"), vec![3, 4]);
        // The frames up to what the participant reported are acknowledged.
        assert_eq!(core.unacknowledged("pa"), 2);
    }

    #[test]
    fn a_new_instance_drops_what_the_old_one_held() {
        let mut core = core();
        let mut first = input("pa", "i1", 0);
        first.watch = vec!["log".into()];
        core.hello(first, 1).unwrap();
        core.frame_from_participant(
            "pa",
            uplink(
                0,
                frame::Kind::Value(wire::Value {
                    key: "pending".into(),
                    version: 1,
                    cleared: false,
                    payload: Some(json("1")),
                    watched: false,
                }),
            ),
            false,
        );
        core.frame_from_participant("pa", provider_open(1, "r1"), false);
        core.send_message(UiAudience::All, json("1")).unwrap();
        core.open_request(
            "pa",
            "q1",
            json("1"),
            Instant::now() + Duration::from_secs(5),
        )
        .unwrap();

        let swapped = core.hello(input("pa", "i2", 0), 2).unwrap();
        assert!(core.watching("pa").is_empty());
        assert!(core.up_values.of_participant("pa").is_empty());
        assert!(swapped.events.contains(&ProviderEvent::RequestCancelled {
            participant_id: "pa".into(),
            request_id: "r1".into(),
        }));
        assert_eq!(restarts(&swapped), 1);
        // The Provider's open request ends as interrupted and is never sent
        // to the new instance; nothing of the old one's path is replayed.
        assert!(swapped.events.iter().any(|event| matches!(
            event,
            ProviderEvent::RequestSettled { request_id, result: Err(failure), .. }
                if request_id == "q1" && failure.code() == codes::REQUEST_INTERRUPTED.code
        )));
        assert!(
            swapped
                .frames_for("pa")
                .iter()
                .all(|frame| frame.sequence == 0)
        );
        // The uplink starts counting again.
        let out = core.frame_from_participant("pa", message_frame(1), false);
        assert!(
            out.events
                .iter()
                .any(|e| matches!(e, ProviderEvent::Message { .. }))
        );
    }

    #[test]
    fn another_viewers_directed_message_does_not_fill_this_backlog() {
        let mut core = small_core(2, false);
        core.hello(input("pa", "i1", 0), 1).unwrap();
        core.hello(input("pb", "j1", 0), 2).unwrap();
        for _ in 0..5 {
            let out = core
                .send_message(UiAudience::Participant("pb".into()), json("1"))
                .unwrap();
            assert!(out.frames_for("pa").is_empty());
        }
        assert_eq!(core.unacknowledged("pa"), 0);
        // pa's own backlog still has room for exactly its limit.
        let out = core
            .send_message(UiAudience::Participant("pa".into()), json("1"))
            .unwrap();
        assert_eq!(restarts(&out), 0);
    }

    #[test]
    fn an_overflowing_backlog_leaves_reliable_frames_and_one_restart() {
        let mut core = small_core(2, false);
        core.hello(input("pa", "i1", 0), 1).unwrap();
        core.open_request(
            "pa",
            "q1",
            json("1"),
            Instant::now() + Duration::from_secs(5),
        )
        .unwrap();
        core.send_message(UiAudience::All, json("1")).unwrap();
        core.send_message(UiAudience::All, json("2")).unwrap();
        let overflow = core.send_message(UiAudience::All, json("3")).unwrap();
        assert_eq!(restarts(&overflow), 0);
        assert!(overflow.events.iter().any(|event| matches!(
            event, ProviderEvent::ParticipantFellBehind { participant_id } if participant_id == "pa"
        )));
        let again = core.hello(input("pa", "i1", 0), 2).unwrap();
        let kinds: Vec<_> = again
            .frames_for("pa")
            .into_iter()
            .filter(|frame| frame.sequence != 0)
            .map(|frame| frame.kind.clone().unwrap())
            .collect();
        assert_eq!(kinds.len(), 2);
        assert!(matches!(kinds[0], frame::Kind::Request(_)));
        assert!(matches!(kinds[1], frame::Kind::Restart(_)));
    }

    #[test]
    fn an_uplink_sequence_is_delivered_once() {
        let mut core = core();
        core.hello(input("pa", "i1", 0), 1).unwrap();
        let first = core.frame_from_participant("pa", message_frame(1), false);
        assert_eq!(
            first
                .events
                .iter()
                .filter(|e| matches!(e, ProviderEvent::Message { .. }))
                .count(),
            1
        );
        let repeat = core.frame_from_participant("pa", message_frame(1), false);
        assert!(repeat.events.is_empty());
        // Both are acknowledged.
        assert!(matches!(
            repeat.frames_for("pa").last().unwrap().kind,
            Some(frame::Kind::Ack(wire::Ack { sequence: 1 }))
        ));
    }

    fn acks(out: &Output, participant: &str) -> Vec<u64> {
        out.frames_for(participant)
            .iter()
            .filter_map(|frame| match &frame.kind {
                Some(frame::Kind::Ack(ack)) => Some(ack.sequence),
                _ => None,
            })
            .collect()
    }

    fn messages(out: &Output) -> usize {
        out.events
            .iter()
            .filter(|event| matches!(event, ProviderEvent::Message { .. }))
            .count()
    }

    #[test]
    fn a_full_provider_inbox_holds_messages_and_acknowledges_short_of_them() {
        let mut core = core();
        core.hello(input("pa", "i1", 0), 1).unwrap();
        let first = core.frame_from_participant("pa", message_frame(1), false);
        assert_eq!(messages(&first), 1);
        assert_eq!(acks(&first, "pa"), [1]);
        // The inbox is full: nothing is refused, and nothing past 1 is acknowledged.
        for sequence in 2..=4 {
            let out = core.frame_from_participant("pa", message_frame(sequence), true);
            assert!(out.events.is_empty());
            assert_eq!(acks(&out, "pa"), [1]);
            assert!(
                !out.frames_for("pa")
                    .iter()
                    .any(|frame| matches!(frame.kind, Some(frame::Kind::Rejected(_))))
            );
        }
        // While anything is held, a later message waits behind it even with room.
        let behind = core.frame_from_participant("pa", message_frame(5), false);
        assert!(behind.events.is_empty());
        // A reconnect is welcomed with the same acknowledgement, so the sender keeps them.
        let again = core.hello(input("pa", "i1", 0), 2).unwrap();
        let welcome = again
            .frames_for("pa")
            .into_iter()
            .find_map(|frame| match &frame.kind {
                Some(frame::Kind::Welcome(welcome)) => Some(welcome.last_received),
                _ => None,
            });
        assert_eq!(welcome, Some(1));
        // Room for two: the two oldest reach the Provider, in order, and are acknowledged.
        let released = core.release_held(2);
        assert_eq!(messages(&released), 2);
        assert_eq!(acks(&released, "pa"), [3]);
        let rest = core.release_held(64);
        assert_eq!(messages(&rest), 2);
        assert_eq!(acks(&rest, "pa"), [5]);
        assert!(!core.has_held());
    }

    #[test]
    fn a_held_request_cancelled_or_left_behind_never_reaches_the_provider() {
        let mut core = core();
        core.hello(input("pa", "i1", 0), 1).unwrap();
        core.frame_from_participant("pa", provider_open(1, "r1"), true);
        core.frame_from_participant("pa", provider_open(2, "r2"), true);
        let cancel = uplink(
            3,
            frame::Kind::RequestCancel(wire::RequestCancel {
                request_id: "r1".into(),
            }),
        );
        let out = core.frame_from_participant("pa", cancel, true);
        assert!(out.events.is_empty(), "{:?}", out.events);
        let (ticket, _) = core.disconnect("pa", 1, Instant::now());
        let gone = core.expire("pa", ticket.unwrap());
        assert!(
            !gone
                .events
                .iter()
                .any(|event| matches!(event, ProviderEvent::RequestCancelled { .. })),
            "{:?}",
            gone.events
        );
        assert!(!core.has_held());
    }

    #[test]
    fn a_sender_past_its_uplink_backlog_is_refused() {
        let mut core = core();
        core.hello(input("pa", "i1", 0), 1).unwrap();
        let backlog = SessionLimits::default().max_ordered_backlog as u64;
        for sequence in 1..=backlog {
            core.frame_from_participant("pa", message_frame(sequence), true);
        }
        let out = core.frame_from_participant("pa", message_frame(backlog + 1), true);
        let Some(frame::Kind::Rejected(rejected)) = &out.frames_for("pa")[0].kind else {
            panic!("rejection first");
        };
        assert_eq!(
            rejected.error.clone().unwrap_or_default().code,
            codes::BACKLOG_FULL.code
        );
        assert_eq!(rejected.sequence, backlog + 1);
    }

    #[test]
    fn a_cleared_key_is_missing_from_the_next_sync() {
        let mut core = core();
        core.publish_value(UiAudience::All, "status", json("1"))
            .unwrap();
        core.clear_value(UiAudience::All, "status").unwrap();
        let out = core.hello(input("pa", "i1", 0), 1).unwrap();
        assert!(
            !out.frames_for("pa")
                .iter()
                .any(|frame| matches!(frame.kind, Some(frame::Kind::Value(_))))
        );
    }

    #[test]
    fn each_publish_is_broadcast_and_counted_even_when_the_value_is_equal() {
        let mut core = core();
        core.hello(input("pa", "i1", 0), 1).unwrap();
        for _ in 0..2 {
            let out = core
                .publish_value(UiAudience::All, "status", json("1"))
                .unwrap();
            assert_eq!(out.frames_for("pa").len(), 1);
        }
        core.publish_value(UiAudience::All, "other", json("22"))
            .unwrap();
        let stats = core.value_stats();
        assert_eq!(stats["status"].published, 2);
        assert_eq!(stats["status"].bytes, 2 * json("1").data.len() as u64);
        assert_eq!(stats["other"].published, 1);
        assert_eq!(stats["other"].bytes, json("22").data.len() as u64);
    }

    #[test]
    fn publishing_a_key_to_another_audience_is_refused() {
        let mut core = core();
        core.hello(input("pa", "i1", 0), 1).unwrap();
        core.publish_value(UiAudience::All, "status", json("1"))
            .unwrap();
        let error = core
            .publish_value(UiAudience::Participant("pa".into()), "status", json("2"))
            .unwrap_err();
        assert_eq!(error.code(), codes::KEY_AUDIENCE.code);
    }

    #[test]
    fn a_watched_value_and_a_shared_value_share_a_key_name() {
        let mut core = core();
        let mut watcher = input("pa", "i1", 0);
        watcher.watch = vec!["state".into()];
        core.hello(watcher, 1).unwrap();
        core.hello(input("pb", "i1", 0), 1).unwrap();
        let shared = core
            .publish_value(UiAudience::All, "state", json("1"))
            .unwrap();
        assert_eq!(shared.frames_for("pa").len(), 1);
        assert_eq!(shared.frames_for("pb").len(), 1);
        let watched = core
            .publish_value(UiAudience::Watching("state".into()), "state", json("2"))
            .unwrap();
        assert!(watched.frames_for("pb").is_empty());
        let frames = watched.frames_for("pa");
        let [frame] = frames.as_slice() else {
            panic!("one frame for the watcher");
        };
        let Some(frame::Kind::Value(value)) = &frame.kind else {
            panic!("a value");
        };
        assert!(value.watched);
        assert_eq!(core.value_of("state"), Some(json("1")));
    }

    #[test]
    fn the_gate_holds_messages_until_the_viewer_is_started() {
        let mut core = small_core(8, true);
        core.hello(input("pa", "i1", 0), 1).unwrap();
        let held = core.send_message(UiAudience::All, json("1")).unwrap();
        assert!(held.frames.is_empty());
        assert_eq!(core.unacknowledged("pa"), 0);
        let started = core.start_participant("pa", json("\"full\"")).unwrap();
        assert_eq!(sequences(&started, "pa"), vec![1]);
        let after = core.send_message(UiAudience::All, json("2")).unwrap();
        assert_eq!(sequences(&after, "pa"), vec![2]);
        // Starting over closes the gate again.
        core.hello(input("pa", "i2", 0), 2).unwrap();
        let held_again = core.send_message(UiAudience::All, json("3")).unwrap();
        assert!(held_again.frames.is_empty());
    }

    #[test]
    fn a_viewer_leaving_fails_the_requests_sent_to_it() {
        let mut core = core();
        core.hello(input("pa", "i1", 0), 1).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        core.open_request("pa", "q1", json("1"), deadline).unwrap();
        core.open_request("pa", "q2", json("1"), deadline).unwrap();
        let (ticket, _) = core.disconnect("pa", 1, Instant::now());
        let out = core.expire("pa", ticket.unwrap());
        let failed: Vec<&str> = out
            .events
            .iter()
            .filter_map(|event| match event {
                ProviderEvent::RequestSettled {
                    request_id,
                    result: Err(failure),
                    ..
                } if failure.code() == codes::PARTICIPANT_LEFT.code => Some(request_id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(failed, vec!["q1", "q2"]);
        assert!(out.events.contains(&ProviderEvent::ParticipantLeft {
            participant_id: "pa".into()
        }));
    }

    #[test]
    fn a_watch_set_selects_the_recipients_at_send_time() {
        let mut core = core();
        let mut early = input("pa", "i1", 0);
        early.watch = vec!["log".into()];
        core.hello(early, 1).unwrap();
        core.hello(input("pb", "j1", 0), 2).unwrap();
        let out = core
            .send_message(UiAudience::Watching("log".into()), json("1"))
            .unwrap();
        assert_eq!(sequences(&out, "pa"), vec![1]);
        assert!(out.frames_for("pb").is_empty());
        // Watching afterwards does not deliver the earlier message.
        core.frame_from_participant(
            "pb",
            uplink(
                0,
                frame::Kind::Watch(wire::Watch {
                    keys: vec!["log".into()],
                }),
            ),
            false,
        );
        assert_eq!(core.unacknowledged("pb"), 0);
    }

    #[test]
    fn requests_from_a_viewer_are_answered_and_bounded() {
        let mut core = SessionCore::new(
            SessionLimits {
                max_provider_requests: 1,
                ..SessionLimits::default()
            },
            false,
            UiHostOffer::default(),
        );
        core.hello(input("pa", "i1", 0), 1).unwrap();
        core.frame_from_participant("pa", provider_open(1, "r1"), false);
        let refused = core.frame_from_participant("pa", provider_open(2, "r2"), false);
        let frames = refused.frames_for("pa");
        let Some(frame::Kind::RequestResult(result)) = &frames[0].kind else {
            panic!("the failure is a request result");
        };
        assert_eq!(result.request_id, "r2");
        let Some(wire::request_result::Outcome::Error(error)) = &result.outcome else {
            panic!("the excess request fails");
        };
        assert_eq!(error.code, "ui_requests_full");
        let resumed = core.hello(input("pa", "i1", 0), 2).unwrap();
        let replayed: Vec<_> = resumed
            .frames_for("pa")
            .into_iter()
            .filter(|frame| matches!(frame.kind, Some(frame::Kind::RequestResult(_))))
            .collect();
        assert_eq!(replayed, vec![frames[0]]);
        let done = core.finish_request("pa", "r1", Ok(json("2")));
        assert_eq!(sequences(&done, "pa"), vec![2]);
        // A second finish for the same request produces nothing.
        assert!(
            core.finish_request("pa", "r1", Ok(json("3")))
                .frames
                .is_empty()
        );
    }

    #[test]
    fn duplicate_request_frames_do_not_settle_the_open_request() {
        let mut core = core();
        core.hello(input("pa", "i1", 0), 1).unwrap();
        core.frame_from_participant("pa", provider_open(1, "r1"), false);
        for (sequence, duplicate) in [(2, provider_open(2, "r1")), (3, open_external(3, "r1"))] {
            let refused = core.frame_from_participant("pa", duplicate, false);
            assert!(refused.events.is_empty());
            let frames = refused.frames_for("pa");
            let Some(frame::Kind::Rejected(frame)) = &frames[0].kind else {
                panic!("the duplicate frame is refused");
            };
            assert_eq!(frame.sequence, sequence);
            assert_eq!(frame.error.as_ref().unwrap().code, "ui_protocol_invalid");
            assert!(core.participant_requests.contains("pa", "r1"));
        }
        let complete = core.finish_request("pa", "r1", Ok(json("2")));
        assert!(matches!(&complete.frames_for("pa")[0].kind,
            Some(frame::Kind::RequestResult(result)) if result.request_id == "r1"));
    }

    fn host(participant: &str, instance: &str, last_received: u64) -> HelloInput {
        HelloInput {
            role: UiParticipantRole::Host(UiHostOffer::default().with_open_external()),
            ..input(participant, instance, last_received)
        }
    }

    fn open_external(sequence: u64, id: &str) -> Frame {
        uplink(
            sequence,
            frame::Kind::Request(wire::Request {
                request_id: id.into(),
                method: Some(wire::request::Method::Host(wire::HostMethod {
                    method: Some(wire::host_method::Method::OpenExternal(
                        wire::OpenExternalRequest {
                            url: "https://example.com/".into(),
                        },
                    )),
                })),
            }),
        )
    }

    fn admitted(out: &Output) -> wire::HostMethod {
        out.events
            .iter()
            .find_map(|event| match event {
                ProviderEvent::HostRequest { method, .. } => Some(method.clone()),
                _ => None,
            })
            .expect("the runtime is asked to admit the request")
    }

    /// A page asks, and the runtime hands the request to the host under a hop
    /// id of its own.
    fn asked_and_forwarded(core: &mut SessionCore) -> String {
        let asked = core.frame_from_participant("pa", open_external(1, "o1"), false);
        let (forward, out) = core.forward_host_request("pa", "o1", admitted(&asked));
        assert_eq!(forward, Forward::Sent);
        let Some(frame::Kind::Request(request)) = &out.frames_for("host")[0].kind else {
            panic!("the host is sent the request");
        };
        assert_ne!(request.request_id, "o1");
        request.request_id.clone()
    }

    fn opened(hop: &str, sequence: u64) -> Frame {
        uplink(
            sequence,
            frame::Kind::RequestResult(wire::RequestResult {
                request_id: hop.into(),
                outcome: Some(wire::request_result::Outcome::Host(wire::HostResult {
                    method: Some(wire::host_result::Method::OpenExternal(
                        wire::OpenExternalResult {},
                    )),
                })),
            }),
        )
    }

    #[test]
    fn a_resumed_host_answers_the_request_it_held_and_the_answer_reaches_the_asker() {
        let mut core = core();
        core.hello(input("pa", "i1", 0), 1).unwrap();
        core.hello(host("host", "h1", 0), 2).unwrap();
        let hop = asked_and_forwarded(&mut core);
        // The host's connection drops before it acknowledged the request, and
        // the same instance comes back: the request is delivered again.
        core.disconnect("host", 2, Instant::now());
        let resumed = core.hello(host("host", "h1", 0), 3).unwrap();
        let again = resumed
            .frames_for("host")
            .into_iter()
            .filter(|frame| matches!(frame.kind, Some(frame::Kind::Request(_))))
            .count();
        assert_eq!(again, 1);
        let answered = core.frame_from_participant("host", opened(&hop, 1), false);
        let Some(frame::Kind::RequestResult(result)) = &answered.frames_for("pa")[0].kind else {
            panic!("the asker hears the answer");
        };
        assert_eq!(result.request_id, "o1");
        assert!(matches!(
            result.outcome,
            Some(wire::request_result::Outcome::Host(_))
        ));
        // The same answer again is acknowledged and delivered once.
        let repeat = core.frame_from_participant("host", opened(&hop, 1), false);
        assert!(repeat.frames_for("pa").is_empty());
    }

    #[test]
    fn a_restarted_host_never_receives_the_request_again_and_the_asker_hears_interrupted() {
        let mut core = core();
        core.hello(input("pa", "i1", 0), 1).unwrap();
        core.hello(host("host", "h1", 0), 2).unwrap();
        asked_and_forwarded(&mut core);
        // The host acted on the request and lost its state before answering:
        // it comes back as a new instance.
        core.disconnect("host", 2, Instant::now());
        let restarted = core.hello(host("host", "h2", 0), 3).unwrap();
        assert!(
            restarted
                .frames_for("host")
                .iter()
                .all(|frame| !matches!(frame.kind, Some(frame::Kind::Request(_))))
        );
        let Some(frame::Kind::RequestResult(result)) = &restarted.frames_for("pa")[0].kind else {
            panic!("the asker hears the end");
        };
        assert_eq!(result.request_id, "o1");
        let Some(wire::request_result::Outcome::Error(error)) = &result.outcome else {
            panic!("an error");
        };
        assert_eq!(error.code, codes::REQUEST_INTERRUPTED.code);
    }

    #[test]
    fn a_cancelled_host_request_is_withdrawn_from_its_host_and_a_late_answer_is_dropped() {
        let mut core = core();
        core.hello(input("pa", "i1", 0), 1).unwrap();
        core.hello(host("host", "h1", 0), 2).unwrap();
        let hop = asked_and_forwarded(&mut core);
        let cancelled = core.frame_from_participant(
            "pa",
            uplink(
                2,
                frame::Kind::RequestCancel(wire::RequestCancel {
                    request_id: "o1".into(),
                }),
            ),
            false,
        );
        let Some(frame::Kind::RequestCancel(cancel)) = &cancelled.frames_for("host")[0].kind else {
            panic!("the host is told");
        };
        assert_eq!(cancel.request_id, hop);
        let late = core.frame_from_participant("host", opened(&hop, 1), false);
        assert!(late.frames_for("pa").is_empty());
    }

    #[test]
    fn host_requests_have_their_own_allowance_and_need_a_host_that_offers_the_method() {
        let mut core = SessionCore::new(
            SessionLimits {
                max_provider_requests: 1,
                max_host_requests: 1,
                ..SessionLimits::default()
            },
            false,
            UiHostOffer::default(),
        );
        core.hello(input("pa", "i1", 0), 1).unwrap();
        core.frame_from_participant("pa", provider_open(1, "r1"), false);
        // The Provider's allowance is used up; the hosts' is not.
        let asked = core.frame_from_participant("pa", open_external(2, "o1"), false);
        let method = admitted(&asked);
        let refused = core.frame_from_participant("pa", open_external(3, "o2"), false);
        let Some(frame::Kind::RequestResult(result)) = &refused.frames_for("pa")[0].kind else {
            panic!("the second is refused");
        };
        assert_eq!(result.request_id, "o2");
        assert!(
            matches!(&result.outcome, Some(wire::request_result::Outcome::Error(error))
            if error.code == "ui_requests_full")
        );
        // No host is listed, so nobody offers the method.
        assert_eq!(
            core.forward_host_request("pa", "o1", method).0,
            Forward::Unoffered
        );
        // The runtime answers only what it offers the local window.
        assert!(!core.answer_host_request_locally("pa", "o1"));
    }
}
