//! Positional byte sources shared by provider adapters.
use crate::{UiFailure, codes, lock};
use bytes::Bytes;
use event_listener::Event;
use std::{
    io,
    sync::{Arc, Mutex},
};

/// What one read returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiBytesChunk {
    pub data: Bytes,
    /// The source ended at the end of this chunk.
    pub end: bool,
}

struct GrowState {
    /// Position of the first byte still held.
    base: u64,
    buf: Vec<u8>,
    finished: bool,
}

struct Growing {
    sequential: bool,
    state: Mutex<GrowState>,
    changed: Event,
}

/// The writing end of a source that is still growing.
#[derive(Clone)]
pub struct UiBytesGrowth {
    inner: Arc<Growing>,
}

impl UiBytesGrowth {
    /// Add bytes at the end. Ignored once the source has ended.
    pub fn append(&self, data: &[u8]) {
        {
            let mut state = lock(&self.inner.state);
            if state.finished {
                return;
            }
            state.buf.extend_from_slice(data);
        }
        self.inner.changed.notify(usize::MAX);
    }

    /// The source has ended; readers at the end are answered.
    pub fn finish(&self) {
        lock(&self.inner.state).finished = true;
        self.inner.changed.notify(usize::MAX);
    }
}

type ReadRange = dyn Fn(u64, usize) -> std::pin::Pin<Box<dyn Future<Output = Result<Bytes, UiFailure>> + Send>>
    + Send
    + Sync;

/// A known-length source backed by positional reads.
pub struct UiByteRanges {
    length: u64,
    read: Box<ReadRange>,
}

/// Where offered bytes come from.
pub enum UiBytesSource {
    Memory(Bytes),
    /// A file read by position, never whole.
    File(std::fs::File),
    Growing(UiBytesGrowth),
    Ranges(UiByteRanges),
}

impl UiBytesSource {
    /// The length when it is known now: memory and a file's current size. A
    /// growing source has none, and neither does a file whose metadata cannot
    /// be read.
    pub fn length(&self) -> Option<u64> {
        match self {
            Self::Memory(bytes) => Some(bytes.len() as u64),
            Self::File(file) => file.metadata().ok().map(|meta| meta.len()),
            Self::Growing(_) => None,
            Self::Ranges(source) => Some(source.length),
        }
    }

    /// Offer immutable content without first materializing it. The reader
    /// takes an absolute offset and a positive maximum length. It may return
    /// a shorter nonempty chunk. Concurrent reads are independent. Dropping
    /// the read future cancels that read, including when the offer is revoked.
    pub fn ranges<F, R>(length: u64, read: F) -> Self
    where
        F: Fn(u64, usize) -> R + Send + Sync + 'static,
        R: Future<Output = Result<Bytes, UiFailure>> + Send + 'static,
    {
        Self::Ranges(UiByteRanges {
            length,
            read: Box::new(move |offset, limit| Box::pin(read(offset, limit))),
        })
    }

    /// A source that grows. With `sequential`, what a reader has moved past is
    /// released and reading it again fails.
    pub fn growing(sequential: bool) -> (Self, UiBytesGrowth) {
        let growth = UiBytesGrowth {
            inner: Arc::new(Growing {
                sequential,
                state: Mutex::new(GrowState {
                    base: 0,
                    buf: Vec::new(),
                    finished: false,
                }),
                changed: Event::new(),
            }),
        };
        (Self::Growing(growth.clone()), growth)
    }
}

/// A positional reader. Opening fixes the advertised length of a file and
/// lets an adapter share the same range semantics without opening a session.
pub struct UiBytesReader {
    source: Source,
    size: Option<u64>,
}

impl UiBytesReader {
    pub fn length(&self) -> Option<u64> {
        self.size
    }

    /// Read up to `max_len` bytes at `offset`. A growing source that has
    /// nothing at `offset` yet waits for more bytes, its end, or the caller
    /// dropping this future.
    pub async fn read(&self, offset: u64, max_len: usize) -> Result<UiBytesChunk, UiFailure> {
        self.read_with(offset, max_len, |file, at, len| async move {
            read_file_range(&file, at, len)
        })
        .await
    }

    /// Let the host dispatch blocking file reads on its own executor.
    pub async fn read_with<F, R>(
        &self,
        offset: u64,
        max_len: usize,
        read_file: F,
    ) -> Result<UiBytesChunk, UiFailure>
    where
        F: FnOnce(Arc<std::fs::File>, u64, usize) -> R,
        R: Future<Output = io::Result<Vec<u8>>>,
    {
        if max_len == 0 {
            return Err(codes::BYTES_RANGE_INVALID.error("a read must ask for at least one byte"));
        }
        match &self.source {
            Source::Memory(bytes) => {
                let len = bytes.len() as u64;
                if offset > len {
                    return Err(range_invalid(offset, len));
                }
                let end = offset.saturating_add(max_len as u64).min(len);
                Ok(UiBytesChunk {
                    data: bytes.slice(offset as usize..end as usize),
                    end: end == len,
                })
            }
            Source::File { file, len } => {
                if offset > *len {
                    return Err(range_invalid(offset, *len));
                }
                let end = offset.saturating_add(max_len as u64).min(*len);
                let file = Arc::clone(file);
                let wanted = (end - offset) as usize;
                let data = read_file(file, offset, wanted)
                    .await
                    .map_err(|_| codes::BYTES_SOURCE_GONE.error("the file could not be read"))?;
                if data.len() != wanted {
                    return Err(codes::BYTES_SOURCE_GONE.error("the file size changed"));
                }
                let end = offset + data.len() as u64 >= *len;
                Ok(UiBytesChunk {
                    data: Bytes::from(data),
                    end,
                })
            }
            Source::Growing(growing) => growing.read(offset, max_len).await,
            Source::Ranges(source) => {
                let left = source
                    .length
                    .checked_sub(offset)
                    .ok_or_else(|| range_invalid(offset, source.length))?;
                if left == 0 {
                    return Ok(UiBytesChunk {
                        data: Bytes::new(),
                        end: true,
                    });
                }
                let limit = left.min(max_len as u64) as usize;
                let data = (source.read)(offset, limit).await?;
                if data.is_empty() || data.len() > limit {
                    return Err(
                        codes::BYTES_SOURCE_GONE.error("the source returned an invalid byte count")
                    );
                }
                Ok(UiBytesChunk {
                    end: data.len() as u64 == left,
                    data,
                })
            }
        }
    }
}

impl UiBytesSource {
    pub fn open(self) -> Result<UiBytesReader, UiFailure> {
        let (source, size) = match self {
            UiBytesSource::Memory(bytes) => {
                let len = bytes.len() as u64;
                (Source::Memory(bytes), Some(len))
            }
            UiBytesSource::File(file) => {
                let len = file
                    .metadata()
                    .map_err(|_| codes::BYTES_NOT_FOUND.error("the file cannot be read"))?
                    .len();
                (
                    Source::File {
                        file: Arc::new(file),
                        len,
                    },
                    Some(len),
                )
            }
            UiBytesSource::Growing(growth) => (Source::Growing(growth.inner), None),
            UiBytesSource::Ranges(source) => {
                let length = source.length;
                (Source::Ranges(source), Some(length))
            }
        };
        Ok(UiBytesReader { source, size })
    }
}

enum Source {
    Memory(Bytes),
    File { file: Arc<std::fs::File>, len: u64 },
    Growing(Arc<Growing>),
    Ranges(UiByteRanges),
}

#[cfg(unix)]
fn read_at(file: &std::fs::File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buf, offset)
}

#[cfg(windows)]
fn read_at(file: &std::fs::File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buf, offset)
}

pub(crate) fn read_file_range(
    file: &std::fs::File,
    offset: u64,
    len: usize,
) -> io::Result<Vec<u8>> {
    let mut buf = vec![0_u8; len];
    let mut filled = 0;
    while filled < len {
        let read = read_at(file, &mut buf[filled..], offset + filled as u64)?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    buf.truncate(filled);
    Ok(buf)
}

fn range_invalid(offset: u64, len: u64) -> UiFailure {
    codes::BYTES_RANGE_INVALID.error(format!("offset {offset} is past the end ({len} bytes)"))
}

impl Growing {
    async fn read(&self, offset: u64, max_len: usize) -> Result<UiBytesChunk, UiFailure> {
        loop {
            let notified = self.changed.listen();
            {
                let mut state = lock(&self.state);
                if offset < state.base {
                    return Err(codes::BYTES_OFFSET_EXPIRED
                        .error("those bytes were released after they were read"));
                }
                let total = state.base + state.buf.len() as u64;
                if offset > total {
                    return Err(range_invalid(offset, total));
                }
                // A read at `offset` shows the reader holds everything before it.
                if self.sequential && offset > state.base {
                    let drop = (offset - state.base) as usize;
                    state.buf.drain(..drop);
                    state.base = offset;
                }
                if offset < total {
                    let from = (offset - state.base) as usize;
                    let to = from.saturating_add(max_len).min(state.buf.len());
                    let data = Bytes::copy_from_slice(&state.buf[from..to]);
                    let end = state.finished && state.base + to as u64 == total;
                    return Ok(UiBytesChunk { data, end });
                }
                if state.finished {
                    return Ok(UiBytesChunk {
                        data: Bytes::new(),
                        end: true,
                    });
                }
            }
            notified.await;
        }
    }
}
