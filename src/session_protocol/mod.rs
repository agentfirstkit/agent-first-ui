//! The state machine behind the runtime wire protocol.
//!
//! Everything here is bookkeeping with no I/O and no clock of its own: a
//! method takes what happened (a frame arrived, a Provider published, time
//! passed) and returns which frames go to which participants and which events go to
//! the Provider. The connection layer owns sockets and timers and only moves
//! these values in and out.

pub(crate) mod bytes;
mod core;
pub(crate) mod endpoint;
mod gate;
pub(crate) mod ordered;
pub(crate) mod participants;
pub(crate) mod requests;
pub(crate) mod values;

pub(crate) use core::ProviderEvent;
pub(crate) use core::{Forward, HostOutcome};
pub(crate) use endpoint::{ProviderEvents, SessionEndpoint, SessionEndpointConfig};
pub use values::UiValueStats;

use crate::{UiFailure, codes, wire};

/// The session protocol as a contract: what this build implements, and what
/// its runtime requires of a connection.
pub(crate) fn protocol() -> crate::UiContract {
    crate::UiContract::new(crate::reserved::SESSION_PROTOCOL)
}

/// The limits of the session protocol. A session may raise them above the
/// baseline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionLimits {
    /// The largest encoded batch sent in one WebSocket message.
    pub max_message_bytes: usize,
    /// The largest encoded batch containing one ordered frame with a zero sequence.
    pub max_frame_bytes: usize,
    pub max_watch_keys: usize,
    pub max_watch_key_bytes: usize,
    pub max_participant_value_keys: usize,
    pub max_participant_value_bytes: usize,
    pub max_provider_requests: usize,
    pub max_host_requests: usize,
    pub max_ordered_backlog: usize,
    pub max_bytes_connections: usize,
    pub max_concurrent_reads: usize,
    pub max_read_bytes: usize,
    pub keepalive_interval_ms: u32,
    pub keepalive_timeout_ms: u32,
    pub coalesce_interval_ms: u32,
}

impl Default for SessionLimits {
    fn default() -> Self {
        Self {
            max_message_bytes: 1024 * 1024,
            max_frame_bytes: 16 * 1024 * 1024,
            max_watch_keys: 1024,
            max_watch_key_bytes: 4096,
            max_participant_value_keys: 16,
            max_participant_value_bytes: 4096,
            max_provider_requests: 32,
            max_host_requests: 32,
            max_ordered_backlog: 128,
            max_bytes_connections: 4,
            max_concurrent_reads: 16,
            max_read_bytes: 256 * 1024,
            keepalive_interval_ms: 15_000,
            keepalive_timeout_ms: 45_000,
            coalesce_interval_ms: 16,
        }
    }
}

impl SessionLimits {
    /// The limits a peer announced; a field the peer left at zero keeps its
    /// default.
    pub fn from_wire(limits: &wire::Limits) -> Self {
        let base = Self::default();
        let pick = |value: u32, fallback: usize| {
            if value == 0 {
                fallback
            } else {
                usize::try_from(value).unwrap_or(usize::MAX)
            }
        };
        let pick_ms = |value: u32, fallback: u32| if value == 0 { fallback } else { value };
        Self {
            max_message_bytes: pick(limits.max_message_bytes, base.max_message_bytes),
            max_frame_bytes: pick(limits.max_frame_bytes, base.max_frame_bytes),
            max_watch_keys: pick(limits.max_watch_keys, base.max_watch_keys),
            max_watch_key_bytes: pick(limits.max_watch_key_bytes, base.max_watch_key_bytes),
            max_participant_value_keys: pick(
                limits.max_participant_value_keys,
                base.max_participant_value_keys,
            ),
            max_participant_value_bytes: pick(
                limits.max_participant_value_bytes,
                base.max_participant_value_bytes,
            ),
            max_provider_requests: pick(limits.max_provider_requests, base.max_provider_requests),
            max_host_requests: pick(limits.max_host_requests, base.max_host_requests),
            max_ordered_backlog: pick(limits.max_ordered_backlog, base.max_ordered_backlog),
            max_bytes_connections: pick(limits.max_bytes_connections, base.max_bytes_connections),
            max_concurrent_reads: pick(limits.max_concurrent_reads, base.max_concurrent_reads),
            max_read_bytes: pick(limits.max_read_bytes, base.max_read_bytes),
            keepalive_interval_ms: pick_ms(
                limits.keepalive_interval_ms,
                base.keepalive_interval_ms,
            ),
            keepalive_timeout_ms: pick_ms(limits.keepalive_timeout_ms, base.keepalive_timeout_ms),
            coalesce_interval_ms: pick_ms(limits.coalesce_interval_ms, base.coalesce_interval_ms),
        }
    }

    pub fn to_wire(&self) -> wire::Limits {
        let narrow = |value: usize| u32::try_from(value).unwrap_or(u32::MAX);
        wire::Limits {
            max_message_bytes: narrow(self.max_message_bytes),
            max_frame_bytes: narrow(self.max_frame_bytes),
            max_watch_keys: narrow(self.max_watch_keys),
            max_watch_key_bytes: narrow(self.max_watch_key_bytes),
            max_participant_value_keys: narrow(self.max_participant_value_keys),
            max_participant_value_bytes: narrow(self.max_participant_value_bytes),
            max_provider_requests: narrow(self.max_provider_requests),
            max_host_requests: narrow(self.max_host_requests),
            max_ordered_backlog: narrow(self.max_ordered_backlog),
            max_bytes_connections: narrow(self.max_bytes_connections),
            max_concurrent_reads: narrow(self.max_concurrent_reads),
            max_read_bytes: narrow(self.max_read_bytes),
            keepalive_interval_ms: self.keepalive_interval_ms,
            keepalive_timeout_ms: self.keepalive_timeout_ms,
            coalesce_interval_ms: self.coalesce_interval_ms,
        }
    }
}

/// A frame that is not on the ordered path.
pub(crate) fn unordered(kind: wire::frame::Kind) -> wire::Frame {
    wire::Frame {
        sequence: 0,
        kind: Some(kind),
    }
}

/// A JSON payload.
pub(crate) fn json_payload(data: Vec<u8>) -> wire::Payload {
    wire::Payload {
        encoding: wire::payload::Encoding::Json as i32,
        data,
    }
}

/// A binary payload.
pub(crate) fn binary_payload(data: Vec<u8>) -> wire::Payload {
    wire::Payload {
        encoding: wire::payload::Encoding::Binary as i32,
        data,
    }
}

/// Decode a JSON payload using the same error contract at both ends of the session.
pub fn decode_json<T: serde::de::DeserializeOwned>(
    payload: &wire::Payload,
) -> std::result::Result<T, UiFailure> {
    if payload.encoding != wire::payload::Encoding::Json as i32 {
        return Err(codes::PAYLOAD_INVALID.error("expected a JSON payload"));
    }
    serde_json::from_slice(&payload.data)
        .map_err(|_| codes::PAYLOAD_INVALID.error("the payload does not match the expected type"))
}

/// Send frames as batches no larger than the message limit, each a single
/// WebSocket message. A write that takes longer than ten seconds fails.
pub(crate) async fn write_frames<S>(
    socket: &mut crate::socket::Socket<S>,
    frames: &[wire::Frame],
    max_message: usize,
) -> Result<(), crate::socket::SocketError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    use prost::Message as _;

    let mut start = 0;
    while start < frames.len() {
        let mut end = start;
        let mut size = 0;
        while end < frames.len() {
            let frame_bytes = frames[end].encoded_len();
            let next = 1 + prost::length_delimiter_len(frame_bytes) + frame_bytes;
            if end > start && size + next > max_message {
                break;
            }
            size += next;
            end += 1;
            // The native peer needs the advertised limits before it can
            // accept batches at a size that exceeds the baseline.
            if matches!(frames[end - 1].kind, Some(wire::frame::Kind::Welcome(_))) {
                break;
            }
        }
        let bytes = ::bytes::Bytes::from(wire::encode_batch(&frames[start..end]));
        match tokio::time::timeout(
            std::time::Duration::from_secs(10),
            socket.send_binary(bytes),
        )
        .await
        {
            Ok(Ok(())) => {}
            _ => return Err(crate::socket::SocketError),
        }
        start = end;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_binary_payload_is_not_decoded_as_json() {
        let payload = binary_payload(br#""text""#.to_vec());
        let error = decode_json::<String>(&payload).unwrap_err();
        assert_eq!(error.code(), "ui_payload_invalid");
        assert_eq!(error.message(), "expected a JSON payload");
    }

    #[test]
    fn a_json_payload_of_another_type_is_refused() {
        let payload = json_payload(br#""text""#.to_vec());
        let error = decode_json::<u32>(&payload).unwrap_err();
        assert_eq!(error.code(), "ui_payload_invalid");
        assert_eq!(
            error.message(),
            "the payload does not match the expected type"
        );
    }

    #[test]
    fn a_json_payload_of_the_expected_type_is_decoded() {
        assert_eq!(decode_json::<u32>(&json_payload(b"7".to_vec())).unwrap(), 7);
    }
}
