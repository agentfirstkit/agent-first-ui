//! Conversion of wall-clock timestamps to the session's epoch milliseconds.

use std::time::{SystemTime, UNIX_EPOCH};

/// Milliseconds since the Unix epoch.
pub(crate) fn epoch_millis() -> u64 {
    epoch_millis_at(SystemTime::now())
}

/// Milliseconds since the Unix epoch, or zero for an earlier timestamp.
pub(crate) fn epoch_millis_at(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |since| {
        u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
    })
}
