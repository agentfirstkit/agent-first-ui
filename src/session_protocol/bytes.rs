//! Byte references and the bytes connection.
//!
//! A reference is an opaque identifier with a media type and a length that may
//! be unknown. Whoever offers bytes keeps them in a [`BytesTable`]; whoever
//! holds a reference reads from the offerer by position over a bytes
//! connection. The same machinery serves both directions: a [`SidePeer`]
//! answers the reads the other end sends it from its own table, and issues
//! reads of its own.
//!
//! Nothing here touches the ordered path. A read has its own identifier, can be
//! cancelled and repeated, so a reader that lost its connection reads again
//! from the position it had reached.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::AbortHandle;

use crate::lock;
use crate::reserved::SESSION_BYTES_PATH_PREFIX;
use crate::wire::{self, Frame, frame};
use crate::{UiFailure, codes};

use super::{SessionLimits, unordered};

fn connection_lost() -> UiFailure {
    codes::BYTES_CONNECTION_LOST.error("the bytes connection ended before the read was answered")
}

pub(crate) use crate::bytes_ref::UiBytesRef;

use crate::UiBytesReader;
pub(crate) use crate::{UiBytesChunk, UiBytesSource};

pub(crate) struct Entry {
    reader: UiBytesReader,
    media_type: String,
    revoke_on_release: AtomicBool,
    revoked: watch::Sender<bool>,
}

impl Entry {
    pub(crate) fn media_type(&self) -> &str {
        &self.media_type
    }

    pub(crate) fn size(&self) -> Option<u64> {
        self.reader.length()
    }

    pub(crate) async fn read(
        &self,
        offset: u64,
        max_len: usize,
    ) -> Result<UiBytesChunk, UiFailure> {
        let mut revoked = self.revoked.subscribe();
        tokio::select! {
            biased;
            _ = revoked.wait_for(|gone| *gone) => Err(codes::BYTES_SOURCE_GONE.error("the offer was withdrawn")),
            result = self.reader.read_with(offset, max_len, |file, at, len| async move {
                tokio::task::spawn_blocking(move || crate::byte_source::read_file_range(&file, at, len))
                    .await.map_err(std::io::Error::other)?
            }) => result,
        }
    }

    /// Everything of a known length in `[start, end)`, for an HTTP response.
    pub(crate) async fn read_exact(&self, start: u64, end: u64) -> Result<Bytes, UiFailure> {
        let mut out = Vec::new();
        let mut at = start;
        while at < end {
            let chunk = self.read(at, ((end - at) as usize).min(1 << 20)).await?;
            if chunk.data.is_empty() {
                break;
            }
            at += chunk.data.len() as u64;
            out.extend_from_slice(&chunk.data);
        }
        Ok(Bytes::from(out))
    }
}

/// Bytes a side has offered, by reference.
#[derive(Clone, Default)]
pub(crate) struct BytesTable {
    entries: Arc<Mutex<HashMap<String, Arc<Entry>>>>,
}

use crate::provider::random_ref;

impl BytesTable {
    /// Offer a source. With `with_url`, a source of known length also gets a
    /// session address.
    pub(crate) fn offer(
        &self,
        source: UiBytesSource,
        media_type: &str,
        with_url: bool,
    ) -> Result<UiBytesOffer, UiFailure> {
        let reader = source.open()?;
        let id = random_ref()?;
        let size = reader.length();
        let entry = Arc::new(Entry {
            reader,
            media_type: media_type.to_owned(),
            revoke_on_release: AtomicBool::new(false),
            revoked: watch::channel(false).0,
        });
        lock(&self.entries).insert(id.clone(), Arc::clone(&entry));
        let url = (with_url && size.is_some()).then(|| format!("{SESSION_BYTES_PATH_PREFIX}{id}"));
        Ok(UiBytesOffer {
            reference: UiBytesRef {
                ref_id: id,
                media_type: media_type.to_string(),
                size_bytes: size,
                url,
            },
            entry,
            table: self.clone(),
        })
    }

    pub(crate) fn entry(&self, id: &str) -> Option<Arc<Entry>> {
        lock(&self.entries).get(id).cloned()
    }

    fn remove(&self, id: &str) {
        let entry = lock(&self.entries).remove(id);
        if let Some(entry) = entry {
            entry.revoked.send_replace(true);
        }
    }

    pub(crate) async fn read(
        &self,
        id: &str,
        offset: u64,
        max_len: usize,
    ) -> Result<UiBytesChunk, UiFailure> {
        let entry = self
            .entry(id)
            .ok_or_else(|| codes::BYTES_NOT_FOUND.error("no such reference"))?;
        entry.read(offset, max_len).await
    }

    /// The reader no longer needs `id`.
    pub(crate) fn release(&self, id: &str) {
        let revoke = self
            .entry(id)
            .is_some_and(|entry| entry.revoke_on_release.load(Ordering::SeqCst));
        if revoke {
            self.remove(id);
        }
    }
}

/// Holding this keeps the bytes offered; dropping it revokes the reference.
pub struct UiBytesOffer {
    reference: UiBytesRef,
    entry: Arc<Entry>,
    table: BytesTable,
}

impl UiBytesOffer {
    pub fn reference(&self) -> UiBytesRef {
        self.reference.clone()
    }

    /// Revoke the reference when a reader releases it.
    #[must_use]
    pub fn revoke_on_release(self) -> Self {
        self.entry.revoke_on_release.store(true, Ordering::SeqCst);
        self
    }

    /// True once the reference no longer resolves: a reader released it after
    /// `revoke_on_release`.
    pub fn is_revoked(&self) -> bool {
        *self.entry.revoked.borrow()
    }

    /// Completes when the reference is revoked, immediately if it already is.
    /// A Provider holding many offers can use this, or `is_revoked`, to drop
    /// the ones nobody can read any more.
    pub async fn revoked(&self) {
        let mut state = self.entry.revoked.subscribe();
        let _ = state.wait_for(|revoked| *revoked).await;
    }
}

impl Drop for UiBytesOffer {
    fn drop(&mut self) {
        self.table.remove(&self.reference.ref_id);
    }
}

/// One end of a bytes connection: answers the other end's reads from a table
/// and issues reads of its own.
pub(crate) struct SidePeer {
    table: BytesTable,
    max_read_bytes: usize,
    max_concurrent_reads: usize,
    out: mpsc::UnboundedSender<Frame>,
    tasks: Mutex<HashMap<String, AbortHandle>>,
    pending: Mutex<HashMap<String, oneshot::Sender<Result<UiBytesChunk, UiFailure>>>>,
    next_read: AtomicU64,
    closed: AtomicBool,
    closing: watch::Sender<Option<UiFailure>>,
}

impl SidePeer {
    pub(crate) fn new(
        table: BytesTable,
        limits: &SessionLimits,
        out: mpsc::UnboundedSender<Frame>,
    ) -> Arc<Self> {
        Arc::new(Self {
            table,
            max_read_bytes: limits.max_read_bytes,
            max_concurrent_reads: limits.max_concurrent_reads,
            out,
            tasks: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            next_read: AtomicU64::new(0),
            closed: AtomicBool::new(false),
            closing: watch::channel(None).0,
        })
    }

    pub(crate) fn is_open(&self) -> bool {
        !self.closed.load(Ordering::SeqCst)
    }

    /// Resolves with the reason once someone asks this connection to end.
    pub(crate) fn subscribe_close(&self) -> watch::Receiver<Option<UiFailure>> {
        self.closing.subscribe()
    }

    /// Ask the connection to say `reason` and end, failing what is in flight
    /// with `error`.
    pub(crate) fn request_close(&self, reason: UiFailure, error: UiFailure) {
        self.closing.send_replace(Some(reason));
        self.close(error);
    }

    /// The connection is over: stop serving reads and fail the ones waiting.
    pub(crate) fn close(&self, error: UiFailure) {
        self.closed.store(true, Ordering::SeqCst);
        for (_, handle) in lock(&self.tasks).drain() {
            handle.abort();
        }
        for (_, waiting) in lock(&self.pending).drain() {
            let _ = waiting.send(Err(error.clone()));
        }
    }

    fn send(&self, kind: frame::Kind) -> bool {
        self.out.send(unordered(kind)).is_ok()
    }

    /// One frame from the other end.
    pub(crate) fn handle(self: &Arc<Self>, incoming: Frame) {
        let Some(kind) = incoming.kind else { return };
        match kind {
            frame::Kind::BytesRead(read) => self.start_read(read),
            frame::Kind::BytesReadCancel(cancel) => {
                if let Some(handle) = lock(&self.tasks).remove(&cancel.read_id) {
                    handle.abort();
                }
            }
            frame::Kind::BytesRelease(release) => self.table.release(&release.ref_id),
            frame::Kind::BytesChunk(chunk) => self.answer(
                &chunk.read_id,
                Ok(UiBytesChunk {
                    data: Bytes::from(chunk.data),
                    end: chunk.end,
                }),
            ),
            frame::Kind::BytesFailed(failed) => self.answer(
                &failed.read_id,
                Err(failed.error.unwrap_or_default().into()),
            ),
            frame::Kind::Ping(_) => {
                self.send(frame::Kind::Pong(wire::Pong {}));
            }
            _ => {}
        }
    }

    fn answer(&self, read_id: &str, result: Result<UiBytesChunk, UiFailure>) {
        if let Some(waiting) = lock(&self.pending).remove(read_id) {
            let _ = waiting.send(result);
        }
    }

    fn start_read(self: &Arc<Self>, read: wire::BytesRead) {
        let mut tasks = lock(&self.tasks);
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        if tasks.len() >= self.max_concurrent_reads || tasks.contains_key(&read.read_id) {
            self.send(frame::Kind::BytesFailed(wire::BytesFailed {
                read_id: read.read_id,
                error: Some((&codes::READS_FULL.error("too many reads are in progress")).into()),
            }));
            return;
        }
        let me = Arc::clone(self);
        let read_id = read.read_id.clone();
        let handle = tokio::spawn(async move {
            let max_len = (read.max_len as usize).min(me.max_read_bytes);
            let result = me.table.read(&read.ref_id, read.offset, max_len).await;
            lock(&me.tasks).remove(&read.read_id);
            me.send(match result {
                Ok(chunk) => frame::Kind::BytesChunk(wire::BytesChunk {
                    read_id: read.read_id,
                    data: chunk.data.to_vec(),
                    end: chunk.end,
                }),
                Err(error) => frame::Kind::BytesFailed(wire::BytesFailed {
                    read_id: read.read_id,
                    error: Some((&error).into()),
                }),
            });
        });
        tasks.insert(read_id, handle.abort_handle());
    }

    /// Read from the other end's table. Dropping the future cancels the read.
    pub(crate) async fn read_remote(
        &self,
        ref_id: &str,
        offset: u64,
        max_len: usize,
    ) -> Result<UiBytesChunk, UiFailure> {
        struct Cancel<'a> {
            peer: &'a SidePeer,
            read_id: String,
            done: bool,
        }
        impl Drop for Cancel<'_> {
            fn drop(&mut self) {
                if !self.done {
                    lock(&self.peer.pending).remove(&self.read_id);
                    self.peer
                        .send(frame::Kind::BytesReadCancel(wire::BytesReadCancel {
                            read_id: self.read_id.clone(),
                        }));
                }
            }
        }

        let read_id = format!("r{}", self.next_read.fetch_add(1, Ordering::Relaxed));
        let (tx, answer) = oneshot::channel();
        lock(&self.pending).insert(read_id.clone(), tx);
        let mut guard = Cancel {
            peer: self,
            read_id: read_id.clone(),
            done: false,
        };
        if self.closed.load(Ordering::SeqCst)
            || !self.send(frame::Kind::BytesRead(wire::BytesRead {
                read_id,
                ref_id: ref_id.to_string(),
                offset,
                max_len: u32::try_from(max_len).unwrap_or(u32::MAX),
            }))
        {
            lock(&self.pending).remove(&guard.read_id);
            guard.done = true;
            return Err(connection_lost());
        }
        let result = answer.await.unwrap_or_else(|_| Err(connection_lost()));
        guard.done = true;
        result
    }

    /// Tell the other end this reference is no longer needed.
    pub(crate) fn release_remote(&self, ref_id: &str) {
        self.send(frame::Kind::BytesRelease(wire::BytesRelease {
            ref_id: ref_id.to_string(),
        }));
    }
}

#[cfg(feature = "web")]
pub(super) use hub::BytesHub;

#[cfg(feature = "web")]
pub(super) mod hub {
    //! The bytes connections of a session's participants.

    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use tokio::sync::Notify;

    use super::{BytesTable, SidePeer, lock};
    use crate::codes;

    pub(crate) enum Register {
        Mismatch,
        TooMany,
    }

    struct Slot {
        instance: String,
        peers: Vec<Arc<SidePeer>>,
    }

    #[derive(Default)]
    pub(crate) struct BytesHub {
        pub table: BytesTable,
        participants: Mutex<HashMap<String, Slot>>,
        changed: Notify,
    }

    impl BytesHub {
        /// A participant's main connection said hello. A different instance than
        /// before ends everything the old one had open.
        pub(crate) fn joined(&self, participant: &str, instance: &str) {
            let old = {
                let mut participants = lock(&self.participants);
                match participants.get_mut(participant) {
                    Some(slot) if slot.instance == instance => return,
                    Some(slot) => {
                        slot.instance = instance.to_string();
                        std::mem::take(&mut slot.peers)
                    }
                    None => {
                        participants.insert(
                            participant.to_string(),
                            Slot {
                                instance: instance.to_string(),
                                peers: Vec::new(),
                            },
                        );
                        Vec::new()
                    }
                }
            };
            for peer in old {
                peer.request_close(
                    codes::PARTICIPANT_REPLACED.error("this participant was opened somewhere else"),
                    codes::BYTES_SOURCE_GONE.error("the participant instance was replaced"),
                );
            }
        }

        pub(crate) fn left(&self, participant: &str) {
            let slot = lock(&self.participants).remove(participant);
            for peer in slot.into_iter().flat_map(|slot| slot.peers) {
                peer.request_close(
                    codes::PARTICIPANT_LEFT.error("the participant left"),
                    codes::BYTES_SOURCE_GONE.error("the participant left"),
                );
            }
        }

        pub(crate) fn end(&self) {
            let all: Vec<_> = lock(&self.participants).drain().collect();
            for (_, slot) in all {
                for peer in slot.peers {
                    peer.request_close(
                        codes::SESSION_ENDED.error("the UI session ended"),
                        codes::BYTES_SOURCE_GONE.error("the session ended"),
                    );
                }
            }
        }

        pub(crate) fn knows(&self, participant: &str) -> bool {
            lock(&self.participants).contains_key(participant)
        }

        pub(crate) fn register(
            &self,
            participant: &str,
            instance: &str,
            peer: &Arc<SidePeer>,
            limit: usize,
        ) -> Result<(), Register> {
            {
                let mut participants = lock(&self.participants);
                let Some(slot) = participants.get_mut(participant) else {
                    return Err(Register::Mismatch);
                };
                if slot.instance != instance {
                    return Err(Register::Mismatch);
                }
                if slot.peers.len() >= limit {
                    return Err(Register::TooMany);
                }
                slot.peers.push(Arc::clone(peer));
            }
            self.changed.notify_waiters();
            Ok(())
        }

        pub(crate) fn unregister(&self, participant: &str, peer: &Arc<SidePeer>) {
            if let Some(slot) = lock(&self.participants).get_mut(participant) {
                slot.peers.retain(|candidate| !Arc::ptr_eq(candidate, peer));
            }
        }

        pub(crate) fn peer_for(&self, participant: &str) -> Option<Arc<SidePeer>> {
            lock(&self.participants)
                .get(participant)?
                .peers
                .iter()
                .find(|peer| peer.is_open())
                .cloned()
        }

        /// Wait for a bytes connection of `participant`.
        pub(crate) async fn wait_peer(
            &self,
            participant: &str,
            wait: Duration,
        ) -> Option<Arc<SidePeer>> {
            let found = async {
                loop {
                    let notified = self.changed.notified();
                    tokio::pin!(notified);
                    notified.as_mut().enable();
                    if let Some(peer) = self.peer_for(participant) {
                        return peer;
                    }
                    if !self.knows(participant) {
                        // Nobody to wait for; the caller reports it.
                        std::future::pending::<()>().await;
                    }
                    notified.await;
                }
            };
            tokio::time::timeout(wait, found).await.ok()
        }
    }
}

/// HTTP responses for offered bytes of a known length.
#[cfg(feature = "web")]
pub(super) mod http {
    use std::sync::Arc;

    use axum::body::Body;
    use axum::http::{HeaderValue, StatusCode, header};
    use axum::response::{IntoResponse, Response};
    use bytes::Bytes;

    use super::Entry;

    const BLOCK: u64 = 64 * 1024;

    /// `bytes=a-b` or `bytes=a-` against a body of `len` bytes, as
    /// `[start, end)`. `None` for anything else.
    fn standard_headers(response: &mut Response, media_type: &str) -> bool {
        let Ok(media_type) = HeaderValue::from_str(media_type) else {
            return false;
        };
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_TYPE, media_type);
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        headers.insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_static("inline"),
        );
        headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        true
    }

    fn number(value: u64) -> HeaderValue {
        HeaderValue::from(value)
    }

    pub(crate) async fn respond(entry: Arc<Entry>, range: Option<&str>) -> Response {
        let Some(len) = entry.size() else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let (status, start, end) = match range {
            None => (StatusCode::OK, 0, len),
            Some(range) => match crate::byte_range::parse_range(range, len) {
                Some((start, end)) => (StatusCode::PARTIAL_CONTENT, start, end),
                None => {
                    let mut response = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
                    if let Ok(value) = HeaderValue::from_str(&format!("bytes */{len}")) {
                        response.headers_mut().insert(header::CONTENT_RANGE, value);
                    }
                    return response;
                }
            },
        };
        // Read in blocks as the body is pulled, never the whole range at once.
        let source = Arc::clone(&entry);
        let stream = futures_util::stream::unfold(start, move |at| {
            let source = Arc::clone(&source);
            async move {
                if at >= end {
                    return None;
                }
                let upto = (at + BLOCK).min(end);
                let block: Result<Bytes, std::io::Error> = source
                    .read_exact(at, upto)
                    .await
                    .map_err(|error| std::io::Error::other(error.message().to_owned()));
                let next = if block.is_ok() { upto } else { end };
                Some((block, next))
            }
        });
        let mut response = Response::new(Body::from_stream(stream));
        *response.status_mut() = status;
        if !standard_headers(&mut response, entry.media_type()) {
            return StatusCode::NOT_FOUND.into_response();
        }
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_LENGTH, number(end - start));
        if status == StatusCode::PARTIAL_CONTENT
            && let Ok(value) = HeaderValue::from_str(&format!("bytes {start}-{}/{len}", end - 1))
        {
            headers.insert(header::CONTENT_RANGE, value);
        }
        response
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn positional_source_bounds_reads_and_revokes_waiters() {
        let table = BytesTable::default();
        let source = UiBytesSource::ranges(5, |offset, limit| async move {
            match offset {
                0 => std::future::pending().await,
                1 => Ok(Bytes::new()),
                2 => Ok(Bytes::from_static(b"too long")),
                3 => Ok(Bytes::from_static(b"x")),
                4 => {
                    assert_eq!(limit, 1);
                    Ok(Bytes::from_static(b"y"))
                }
                _ => unreachable!(),
            }
        });
        let offer = table
            .offer(source, "application/octet-stream", false)
            .unwrap();
        let id = offer.reference().ref_id;
        let pending = table.read(&id, 0, 1);
        tokio::pin!(pending);
        tokio::select! {
            biased;
            _ = &mut pending => panic!("read finished early"),
            () = std::future::ready(()) => {}
        }
        for offset in [1, 2, 6] {
            assert!(table.read(&id, offset, 2).await.is_err());
        }
        assert!(!table.read(&id, 3, 2).await.unwrap().end);
        assert!(table.read(&id, 4, 2).await.unwrap().end);
        assert!(table.read(&id, 5, 2).await.unwrap().data.is_empty());
        drop(offer);
        assert!(pending.await.is_err());
    }

    #[tokio::test]
    async fn memory_reads_by_position_and_reports_the_end() {
        let table = BytesTable::default();
        let offer = table
            .offer(
                UiBytesSource::Memory(Bytes::from_static(b"abcdef")),
                "text/plain",
                false,
            )
            .unwrap();
        let reference = offer.reference().ref_id;
        let chunk = table.read(&reference, 2, 3).await.unwrap();
        assert_eq!((&chunk.data[..], chunk.end), (&b"cde"[..], false));
        let chunk = table.read(&reference, 5, 10).await.unwrap();
        assert_eq!((&chunk.data[..], chunk.end), (&b"f"[..], true));
        assert_eq!(
            table.read(&reference, 7, 1).await.unwrap_err().code(),
            codes::BYTES_RANGE_INVALID.code
        );
        drop(offer);
        assert_eq!(
            table.read(&reference, 0, 1).await.unwrap_err().code(),
            codes::BYTES_NOT_FOUND.code
        );
    }

    #[tokio::test]
    async fn a_sequential_source_releases_what_the_reader_moved_past() {
        let table = BytesTable::default();
        let (source, growth) = UiBytesSource::growing(true);
        let offer = table.offer(source, "text/plain", true).unwrap();
        assert!(offer.reference().url.is_none());
        let id = offer.reference().ref_id;
        growth.append(b"abcd");
        assert_eq!(table.read(&id, 0, 2).await.unwrap().data, &b"ab"[..]);
        assert_eq!(table.read(&id, 2, 2).await.unwrap().data, &b"cd"[..]);
        assert_eq!(
            table.read(&id, 0, 2).await.unwrap_err().code(),
            codes::BYTES_OFFSET_EXPIRED.code
        );
        let waiting = tokio::spawn({
            let table = table.clone();
            let id = id.clone();
            async move { table.read(&id, 4, 8).await }
        });
        tokio::task::yield_now().await;
        growth.append(b"ef");
        growth.finish();
        let chunk = waiting.await.unwrap().unwrap();
        assert_eq!((&chunk.data[..], chunk.end), (&b"ef"[..], true));
    }
}
