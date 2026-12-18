//! Private local delivery. The caller owns the connected stream and decides
//! how to drive the provider, including any asynchronous domain I/O.
use super::{Document, register};
use crate::private_socket::{denied, directory, identity, socket_path, uid};
use crate::{UiFailure, UiHostedTransport, UiLaunchFile, codes};
use std::{io, os::unix::net::UnixStream, path::Path, time::Duration};

pub fn check_directory(path: &Path) -> io::Result<()> {
    directory(path)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn check_peer(stream: &UnixStream) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let mut cred = std::mem::MaybeUninit::<libc::ucred>::uninit();
    let mut size = size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the socket remains borrowed and the given size describes the buffer.
    let status = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            cred.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful call with the requested size initialized the credentials.
    if size as usize != size_of::<libc::ucred>() || unsafe { cred.assume_init() }.uid != uid() {
        return Err(denied());
    }
    Ok(())
}

#[cfg(any(
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
pub fn check_peer(stream: &UnixStream) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let mut user = 0;
    let mut group = 0;
    // SAFETY: the socket remains borrowed and both output pointers are valid.
    if unsafe { libc::getpeereid(stream.as_raw_fd(), &mut user, &mut group) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if user != uid() {
        return Err(denied());
    }
    Ok(())
}

#[cfg(not(any(
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly",
    target_os = "linux",
    target_os = "android"
)))]
pub fn check_peer(_: &UnixStream) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// No host offer means the caller may use its standalone delivery policy.
/// Once a host is named, a failure must be returned to the launcher.
pub fn connect(
    launch: &UiLaunchFile,
    document: &Document,
) -> Result<Option<UnixStream>, UiFailure> {
    prepare(launch)?
        .map(|pending| pending.admit(document))
        .transpose()
}

/// A verified connection awaiting admission. Async adapters can keep a
/// duplicate descriptor to interrupt a blocking registration on shutdown.
pub struct Pending {
    stream: UnixStream,
    claim: super::Registration,
}
impl Pending {
    pub fn control(&self) -> io::Result<UnixStream> {
        self.stream.try_clone()
    }

    pub fn admit(mut self, document: &Document) -> Result<UnixStream, UiFailure> {
        register(&mut self.stream, &self.claim, document)?;
        self.stream
            .set_read_timeout(None)
            .map_err(super::disconnected)?;
        Ok(self.stream)
    }
}

pub fn prepare(launch: &UiLaunchFile) -> Result<Option<Pending>, UiFailure> {
    let Some(host) = &launch.provider_host else {
        return Ok(None);
    };
    let invalid = || codes::PROTOCOL_INVALID.error("incomplete provider launch");
    let UiHostedTransport::Unix { directory_path } =
        launch.hosted_transport.as_ref().ok_or_else(invalid)?;
    let claim = host
        .registration(launch.context.as_deref().ok_or_else(invalid)?)
        .map_err(|_| codes::PROTOCOL_UNSUPPORTED.error("invalid provider host offer"))?;
    let open = || -> io::Result<UnixStream> {
        let path = socket_path(directory_path, &host.node_slug)?;
        let expected = identity(&path)?;
        let stream = UnixStream::connect(&path)?;
        check_peer(&stream)?;
        directory(directory_path)?;
        if identity(&path)? != expected {
            return Err(denied());
        }
        let timeout = Some(Duration::from_secs(5));
        stream.set_read_timeout(timeout)?;
        stream.set_write_timeout(timeout)?;
        Ok(stream)
    };
    Ok(Some(Pending {
        stream: open().map_err(super::disconnected)?,
        claim,
    }))
}

/// Drive an admitted provider on the calling thread. Writes apply socket
/// backpressure, with the launch write deadline also bounding a stalled host.
/// An asynchronous completion wakes the reader without polling.
pub fn serve(stream: UnixStream, provider: &dyn super::Provider) -> Result<(), UiFailure> {
    use super::{Emit, Event, Input, disconnected, dispatch, read_record, write_record};
    use std::{
        net::Shutdown,
        sync::{Arc, Mutex},
    };
    let mut reader = stream.try_clone().map_err(disconnected)?;
    let writer = Arc::new(Mutex::new(Some(stream)));
    let sink = writer.clone();
    let emit: Emit = Arc::new(move |event| {
        let mut guard = sink.lock().map_err(|_| denied()).map_err(disconnected)?;
        let socket = guard.as_mut().ok_or_else(denied).map_err(disconnected)?;
        let result = write_record(&mut *socket, &event);
        if result.is_err() || matches!(event, Event::End { .. }) {
            let _ = socket.shutdown(Shutdown::Read);
            if result.is_ok() {
                *guard = None;
            }
        }
        result.map_err(disconnected)
    });
    let mut closing = false;
    let result = loop {
        if writer.lock().is_ok_and(|guard| guard.is_none()) {
            break Ok(());
        }
        match read_record::<Input>(&mut reader) {
            Ok(Input::Close) => {
                closing = true;
                break dispatch(provider, Input::Close, emit.clone());
            }
            Ok(input) => {
                if let Err(error) = dispatch(provider, input, emit.clone()) {
                    break Err(error);
                }
            }
            Err(error) => {
                if writer.lock().is_ok_and(|guard| guard.is_none()) {
                    break Ok(());
                }
                break Err(disconnected(error));
            }
        }
    };
    let _ = reader.shutdown(Shutdown::Both);
    if result.is_err() && !closing {
        let _ = provider.handle(Input::Close, emit);
    }
    result
}
