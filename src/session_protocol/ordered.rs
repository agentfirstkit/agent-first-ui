//! One direction's ordered path: sequence numbers, pieces, retention until
//! acknowledged, replay after a reconnect, and the backlog rule.
//!
//! Frames come in three classes. Droppable frames (messages, progress) may be
//! discarded when the receiver falls behind. Reliable frames (a request's
//! open, result, cancel) never are. A `Restart` marks that droppable
//! frames were discarded.
//!
//! A frame that exceeds one WebSocket message is encoded as a single-frame
//! batch, then sent in consecutive Pieces. Each piece is acknowledged and
//! replayed on the ordered path. The backlog still counts the frame once.
//! The receiver delivers the decoded frame under its first piece's sequence.

use std::collections::VecDeque;

use prost::Message as _;

use crate::UiFailure;
use crate::codes;
use crate::wire::{self, Frame, Piece, frame};

use super::SessionLimits;

/// Room for what the encoding adds around a piece's bytes: its own field and
/// length, the lengths of the messages it is nested in growing as the piece
/// grows, and the batch it is sent in.
const PIECE_SLACK: usize = 64;

fn batched_len(body: &frame::Kind, sequence: u64) -> usize {
    let len = Frame {
        sequence,
        kind: Some(body.clone()),
    }
    .encoded_len();
    1 + prost::length_delimiter_len(len) + len
}

/// The encoded size of one ordered frame, without its transport sequence.
pub(crate) fn frame_len(body: &frame::Kind) -> usize {
    batched_len(body, 0)
}

fn split(body: frame::Kind, max_message: usize) -> Vec<frame::Kind> {
    if batched_len(&body, u64::MAX) <= max_message {
        return vec![body];
    }
    let batch = wire::Batch {
        frames: vec![Frame {
            sequence: 0,
            kind: Some(body),
        }],
    }
    .encode_to_vec();
    batch
        .chunks(max_message.saturating_sub(PIECE_SLACK).max(1))
        .enumerate()
        .map(|(index, data)| {
            frame::Kind::Piece(Piece {
                total_bytes: if index == 0 { batch.len() as u32 } else { 0 },
                data: data.to_vec(),
            })
        })
        .collect()
}

/// What a frame is, for the backlog rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PushKind {
    Message,
    Progress,
    RequestOpen,
    /// A result or a cancel.
    RequestSettle,
    Restart,
}

impl PushKind {
    fn droppable(self) -> bool {
        matches!(self, PushKind::Message | PushKind::Progress)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    /// Runtime to participant: a full backlog starts the participant over.
    Down,
    /// Viewer to runtime: a full backlog fails new messages and requests.
    Up,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PushOutcome {
    /// The frame was queued: the frames it travels in, in order.
    Queued(Vec<Frame>),
    /// The droppable frames were discarded and a `Restart` queued instead of
    /// the pushed frame.
    Restarted(Box<Frame>),
}

/// One pushed frame, as the pieces of it not yet acknowledged.
#[derive(Debug)]
struct Entry {
    kind: PushKind,
    pieces: VecDeque<Frame>,
}

#[derive(Debug)]
pub(crate) struct OrderedSender {
    direction: Direction,
    backlog: usize,
    max_message: usize,
    max_frame: usize,
    last: u64,
    unacked: VecDeque<Entry>,
}

impl OrderedSender {
    pub(crate) fn downlink(limits: &SessionLimits) -> Self {
        Self::new(Direction::Down, limits)
    }

    pub(crate) fn uplink(limits: &SessionLimits) -> Self {
        Self::new(Direction::Up, limits)
    }

    fn new(direction: Direction, limits: &SessionLimits) -> Self {
        Self {
            direction,
            backlog: limits.max_ordered_backlog,
            max_message: limits.max_message_bytes,
            max_frame: limits.max_frame_bytes,
            last: 0,
            unacked: VecDeque::new(),
        }
    }

    /// The peer's limits replace the ones assumed before they were known.
    /// Limits only ever rise above the baseline, so what was split before
    /// still fits.
    pub(crate) fn set_limits(&mut self, limits: &SessionLimits) {
        self.backlog = limits.max_ordered_backlog;
        self.max_message = limits.max_message_bytes;
        self.max_frame = limits.max_frame_bytes;
    }

    /// Frames kept until acknowledged, a frame sent in pieces counted once.
    pub(crate) fn backlog(&self) -> usize {
        self.unacked.len()
    }

    fn droppable_count(&self) -> usize {
        self.unacked
            .iter()
            .filter(|entry| entry.kind.droppable())
            .count()
    }

    fn enqueue(&mut self, kind: PushKind, body: frame::Kind) -> Vec<Frame> {
        let pieces: VecDeque<Frame> = split(body, self.max_message)
            .into_iter()
            .map(|body| {
                self.last += 1;
                Frame {
                    sequence: self.last,
                    kind: Some(body),
                }
            })
            .collect();
        let frames = pieces.iter().cloned().collect();
        self.unacked.push_back(Entry { kind, pieces });
        frames
    }

    /// Queue a frame. On the downlink a full droppable backlog discards the
    /// droppable frames (and this one) and queues a `Restart`; on the uplink a
    /// full backlog refuses new messages and requests.
    pub(crate) fn push(
        &mut self,
        kind: PushKind,
        body: frame::Kind,
    ) -> Result<PushOutcome, UiFailure> {
        if frame_len(&body) > self.max_frame.min(u32::MAX as usize) {
            return Err(codes::FRAME_TOO_LARGE.error("the frame exceeds max_frame_bytes"));
        }
        match self.direction {
            Direction::Down => {
                if kind.droppable() && self.droppable_count() >= self.backlog {
                    self.drop_droppable();
                    let mut restart = self.enqueue(
                        PushKind::Restart,
                        frame::Kind::Restart(crate::wire::Restart {}),
                    );
                    return Ok(PushOutcome::Restarted(Box::new(restart.remove(0))));
                }
            }
            Direction::Up => {
                if matches!(kind, PushKind::Message | PushKind::RequestOpen)
                    && self.unacked.len() >= self.backlog
                {
                    return Err(codes::BACKLOG_FULL.error("too many unacknowledged frames"));
                }
            }
        }
        Ok(PushOutcome::Queued(self.enqueue(kind, body)))
    }

    /// Discard every droppable frame still waiting for an acknowledgement. A
    /// frame some of whose pieces went out goes too: the receiver drops the
    /// pieces it holds when the next ordered frame starts.
    pub(crate) fn drop_droppable(&mut self) {
        self.unacked.retain(|entry| !entry.kind.droppable());
    }

    /// Forget every frame still waiting for an acknowledgement whose kind
    /// `drop` selects; it is never sent again.
    pub(crate) fn discard(&mut self, drop: impl Fn(PushKind) -> bool) {
        self.unacked.retain(|entry| !drop(entry.kind));
    }

    /// Cumulative acknowledgement.
    pub(crate) fn ack(&mut self, sequence: u64) {
        while let Some(entry) = self.unacked.front_mut() {
            while entry
                .pieces
                .front()
                .is_some_and(|piece| piece.sequence <= sequence)
            {
                entry.pieces.pop_front();
            }
            if !entry.pieces.is_empty() {
                break;
            }
            self.unacked.pop_front();
        }
    }

    /// The peer reports the last sequence it received: everything up to it is
    /// acknowledged, and everything after is returned to be sent again, from
    /// the first piece it did not receive.
    pub(crate) fn replay_after(&mut self, last_received: u64) -> Vec<Frame> {
        self.ack(last_received);
        self.unacked
            .iter()
            .flat_map(|entry| entry.pieces.iter().cloned())
            .collect()
    }
}

/// What one ordered frame that arrived comes to.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Received {
    Nothing,
    Whole(Box<Frame>),
    TooLarge { sequence: u64 },
    Invalid { sequence: u64 },
}

#[derive(Debug)]
struct PartialFrame {
    sequence: u64,
    total_bytes: usize,
    data: Vec<u8>,
}

#[derive(Debug)]
pub(crate) struct OrderedReceiver {
    last: u64,
    max_frame: usize,
    partial: Option<PartialFrame>,
}

impl OrderedReceiver {
    pub(crate) fn new(limits: &SessionLimits) -> Self {
        Self {
            last: 0,
            max_frame: limits.max_frame_bytes,
            partial: None,
        }
    }

    /// The limits the session announced.
    pub(crate) fn set_limits(&mut self, limits: &SessionLimits) {
        self.max_frame = limits.max_frame_bytes;
    }

    /// Accept each sequence once, retaining partial bytes across resumption.
    pub(crate) fn receive(&mut self, frame: Frame) -> Received {
        if frame.sequence <= self.last {
            return Received::Nothing;
        }
        self.last = frame.sequence;
        let Some(frame::Kind::Piece(piece)) = frame.kind else {
            self.partial = None;
            return Received::Whole(Box::new(frame));
        };
        if piece.total_bytes != 0 {
            self.partial = None;
            let total_bytes = piece.total_bytes as usize;
            if total_bytes > self.max_frame {
                return Received::TooLarge {
                    sequence: frame.sequence,
                };
            }
            self.partial = Some(PartialFrame {
                sequence: frame.sequence,
                total_bytes,
                data: Vec::new(),
            });
        }
        let Some(mut partial) = self.partial.take() else {
            return Received::Nothing;
        };
        let sequence = partial.sequence;
        if piece.data.len() > partial.total_bytes - partial.data.len() {
            return Received::Invalid { sequence };
        }
        partial.data.extend_from_slice(&piece.data);
        if partial.data.len() < partial.total_bytes {
            self.partial = Some(partial);
            return Received::Nothing;
        }

        match wire::decode_batch_with_limit(&partial.data, self.max_frame).as_deref() {
            Ok([inner])
                if inner.sequence == 0 && !matches!(inner.kind, Some(frame::Kind::Piece(_))) =>
            {
                Received::Whole(Box::new(Frame {
                    sequence,
                    kind: inner.kind.clone(),
                }))
            }
            _ => Received::Invalid { sequence },
        }
    }

    pub(crate) fn last_received(&self) -> u64 {
        self.last
    }

    /// The peer started over: its sequences begin again, and nothing of
    /// what it was sending is coming.
    pub(crate) fn reset(&mut self) {
        self.last = 0;
        self.partial = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Message, Payload};

    fn limits(backlog: usize) -> SessionLimits {
        SessionLimits {
            max_ordered_backlog: backlog,
            ..SessionLimits::default()
        }
    }

    fn message() -> frame::Kind {
        frame::Kind::Message(Message {
            payload: Some(Payload::default()),
        })
    }

    fn message_of(size: usize) -> frame::Kind {
        frame::Kind::Message(Message {
            payload: Some(Payload {
                data: (0..size).map(|index| (index % 251) as u8).collect(),
                ..Payload::default()
            }),
        })
    }

    fn open() -> frame::Kind {
        frame::Kind::Request(crate::wire::Request::default())
    }

    fn queued(outcome: PushOutcome) -> Vec<Frame> {
        match outcome {
            PushOutcome::Queued(frames) => frames,
            PushOutcome::Restarted(_) => panic!("restarted"),
        }
    }

    #[test]
    fn replay_returns_exactly_what_the_peer_missed() {
        let mut sender = OrderedSender::downlink(&limits(8));
        for _ in 0..4 {
            sender.push(PushKind::Message, message()).unwrap();
        }
        let replay = sender.replay_after(2);
        let sequences: Vec<u64> = replay.iter().map(|frame| frame.sequence).collect();
        assert_eq!(sequences, vec![3, 4]);
        // Replaying again after the peer caught up returns nothing.
        assert!(sender.replay_after(4).is_empty());
        assert_eq!(sender.backlog(), 0);
    }

    #[test]
    fn a_full_downlink_keeps_only_reliable_frames_and_one_restart() {
        let mut sender = OrderedSender::downlink(&limits(2));
        sender.push(PushKind::RequestOpen, open()).unwrap();
        sender.push(PushKind::Message, message()).unwrap();
        sender.push(PushKind::Progress, message()).unwrap();
        let outcome = sender.push(PushKind::Message, message()).unwrap();
        assert!(matches!(outcome, PushOutcome::Restarted(_)));
        let kept = sender.replay_after(0);
        assert_eq!(kept.len(), 2);
        assert!(matches!(kept[0].kind, Some(frame::Kind::Request(_))));
        assert!(matches!(kept[1].kind, Some(frame::Kind::Restart(_))));
    }

    #[test]
    fn a_full_uplink_refuses_new_work_but_not_settlements() {
        let mut sender = OrderedSender::uplink(&limits(2));
        sender.push(PushKind::Message, message()).unwrap();
        sender.push(PushKind::RequestOpen, open()).unwrap();
        let refused = sender.push(PushKind::Message, message()).unwrap_err();
        assert_eq!(refused.code(), codes::BACKLOG_FULL.code);
        assert!(refused.is_retryable());
        assert!(sender.push(PushKind::RequestOpen, open()).is_err());
        assert!(sender.push(PushKind::Progress, message()).is_ok());
        assert!(
            sender
                .push(
                    PushKind::RequestSettle,
                    frame::Kind::RequestCancel(crate::wire::RequestCancel::default())
                )
                .is_ok()
        );
    }

    #[test]
    fn a_receiver_delivers_each_sequence_once() {
        let mut receiver = OrderedReceiver::new(&SessionLimits::default());
        let at = |sequence| Frame {
            sequence,
            kind: Some(message()),
        };
        assert!(matches!(receiver.receive(at(1)), Received::Whole(_)));
        assert_eq!(receiver.receive(at(1)), Received::Nothing);
        assert!(matches!(receiver.receive(at(3)), Received::Whole(_)));
        assert_eq!(receiver.receive(at(2)), Received::Nothing);
        assert_eq!(receiver.last_received(), 3);
        receiver.reset();
        assert!(matches!(receiver.receive(at(1)), Received::Whole(_)));
    }

    #[test]
    fn a_payload_over_one_message_travels_in_pieces_that_each_fit_and_arrive_whole() {
        let limits = SessionLimits::default();
        let mut sender = OrderedSender::uplink(&limits);
        let body = message_of(limits.max_message_bytes * 2 + 17);
        let pieces = queued(sender.push(PushKind::Message, body.clone()).unwrap());
        assert_eq!(pieces.len(), 3);
        assert_eq!(sender.backlog(), 1, "a frame in pieces is counted once");
        for piece in &pieces {
            assert!(
                crate::wire::encode_batch(std::slice::from_ref(piece)).len()
                    <= limits.max_message_bytes
            );
        }
        assert!(matches!(pieces[1].kind, Some(frame::Kind::Piece(_))));
        let mut receiver = OrderedReceiver::new(&limits);
        assert_eq!(receiver.receive(pieces[0].clone()), Received::Nothing);
        assert_eq!(receiver.receive(pieces[1].clone()), Received::Nothing);
        let Received::Whole(whole) = receiver.receive(pieces[2].clone()) else {
            panic!("not whole");
        };
        assert_eq!(whole.sequence, pieces[0].sequence);
        assert_eq!(whole.kind, Some(body));
    }

    #[test]
    fn results_and_error_details_use_the_same_fragmentation_in_both_directions() {
        let limits = SessionLimits {
            max_message_bytes: 512,
            max_frame_bytes: 4096,
            ..SessionLimits::default()
        };
        for direction in [Direction::Up, Direction::Down] {
            for size in [100, 1024] {
                let data = vec![b'x'; size];
                for outcome in [
                    wire::request_result::Outcome::Provider(wire::ProviderResult {
                        payload: Some(Payload {
                            data: data.clone(),
                            ..Default::default()
                        }),
                    }),
                    wire::request_result::Outcome::Error(wire::Error {
                        details: Some(Payload {
                            data: data.clone(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                ] {
                    let body = frame::Kind::RequestResult(wire::RequestResult {
                        request_id: "q1".to_owned(),
                        outcome: Some(outcome),
                    });
                    let mut sender = OrderedSender::new(direction, &limits);
                    let pieces =
                        queued(sender.push(PushKind::RequestSettle, body.clone()).unwrap());
                    assert_eq!(pieces.len() > 1, size > limits.max_message_bytes);
                    assert_eq!(sender.backlog(), 1);
                    let mut receiver = OrderedReceiver::new(&limits);
                    let mut delivered = Vec::new();
                    for piece in pieces {
                        assert!(
                            wire::encode_batch(std::slice::from_ref(&piece)).len()
                                <= limits.max_message_bytes
                        );
                        if let Received::Whole(frame) = receiver.receive(piece.clone()) {
                            delivered.push(*frame);
                        }
                        assert_eq!(receiver.receive(piece), Received::Nothing);
                    }
                    assert_eq!(
                        delivered,
                        vec![Frame {
                            sequence: 1,
                            kind: Some(body)
                        }]
                    );
                }
            }
        }
    }

    #[test]
    fn rejecting_an_oversized_frame_allocates_no_sequence() {
        let body = message_of(512);
        let limits = SessionLimits {
            max_frame_bytes: frame_len(&body) - 1,
            ..SessionLimits::default()
        };
        let mut sender = OrderedSender::downlink(&limits);
        let error = sender.push(PushKind::Message, body).unwrap_err();
        assert_eq!(error.code(), "ui_frame_too_large");
        assert!(sender.replay_after(0).is_empty());
        assert_eq!(
            queued(sender.push(PushKind::Message, message()).unwrap())[0].sequence,
            1
        );
    }

    #[test]
    fn a_resumption_replays_from_the_first_unacknowledged_piece() {
        let limits = SessionLimits::default();
        let mut sender = OrderedSender::uplink(&limits);
        let body = message_of(limits.max_message_bytes * 2);
        let pieces = queued(sender.push(PushKind::Message, body.clone()).unwrap());
        let mut receiver = OrderedReceiver::new(&limits);
        assert_eq!(receiver.receive(pieces[0].clone()), Received::Nothing);
        // The connection drops; the same instance comes back having received the first piece.
        let replay = sender.replay_after(receiver.last_received());
        assert_eq!(replay, pieces[1..].to_vec());
        let delivered: Vec<Received> = replay
            .into_iter()
            .map(|piece| receiver.receive(piece))
            .collect();
        assert!(
            matches!(delivered.last(), Some(Received::Whole(frame)) if frame.kind == Some(body.clone()))
        );
        assert_eq!(sender.backlog(), 1);
        sender.ack(receiver.last_received());
        assert_eq!(sender.backlog(), 0);
    }

    #[test]
    fn a_dropped_payload_in_pieces_is_dropped_by_the_receiver_too() {
        let limits = SessionLimits::default();
        let mut sender = OrderedSender::downlink(&limits);
        let pieces = queued(
            sender
                .push(PushKind::Message, message_of(limits.max_message_bytes * 2))
                .unwrap(),
        );
        let mut receiver = OrderedReceiver::new(&limits);
        assert_eq!(receiver.receive(pieces[0].clone()), Received::Nothing);
        sender.drop_droppable();
        let restart = Frame {
            sequence: pieces.last().unwrap().sequence + 1,
            kind: Some(frame::Kind::Restart(crate::wire::Restart {})),
        };
        assert!(matches!(receiver.receive(restart), Received::Whole(_)));
        // A stray piece of the dropped payload is not delivered.
        assert_eq!(
            receiver.receive(Frame {
                sequence: 1000,
                kind: Some(frame::Kind::Piece(Piece {
                    data: vec![1],
                    total_bytes: 0
                }))
            }),
            Received::Nothing
        );
    }

    #[test]
    fn pieces_over_the_payload_limit_are_refused_under_the_first_sequence() {
        let sending = SessionLimits {
            max_frame_bytes: 64 * 1024 * 1024,
            ..SessionLimits::default()
        };
        let receiving = SessionLimits::default();
        let mut sender = OrderedSender::uplink(&sending);
        let pieces = queued(
            sender
                .push(
                    PushKind::RequestOpen,
                    frame::Kind::Request(crate::wire::Request {
                        request_id: "r1".into(),
                        method: Some(wire::request::Method::Provider(
                            crate::wire::ProviderMethod {
                                payload: Some(Payload {
                                    data: vec![7; receiving.max_frame_bytes + 1],
                                    ..Payload::default()
                                }),
                            },
                        )),
                    }),
                )
                .unwrap(),
        );
        let mut receiver = OrderedReceiver::new(&receiving);
        let outcomes: Vec<Received> = pieces
            .iter()
            .cloned()
            .map(|piece| receiver.receive(piece))
            .collect();
        let refused: Vec<&Received> = outcomes
            .iter()
            .filter(|outcome| matches!(outcome, Received::TooLarge { .. }))
            .collect();
        assert_eq!(
            refused,
            vec![&Received::TooLarge {
                sequence: pieces[0].sequence,
            }]
        );
        assert!(
            !outcomes
                .iter()
                .any(|outcome| matches!(outcome, Received::Whole(_)))
        );
    }
}
