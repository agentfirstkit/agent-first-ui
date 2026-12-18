//! A private directory is selected by the launcher. The registry supplies
//! only a single path segment within that directory.
use std::{
    fs, io,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
};

use tokio::net::{UnixListener, UnixStream};

use super::{
    AcceptedStream, ConnectionInfo, DialError, Dialer, Listener, TransportFuture, TransportStream,
};

use crate::private_socket::{denied, directory, identity, socket_path, uid};

fn peer(stream: UnixStream) -> io::Result<UnixStream> {
    if stream.peer_cred()?.uid() != uid() {
        return Err(denied());
    }
    Ok(stream)
}

// The lease belongs to the listener, which may outlive any one registration.
// It contains only the identity of the socket it protects.
#[derive(serde::Serialize, serde::Deserialize)]
struct NodeIdentity {
    device: u64,
    inode: u64,
}

use crate::file_lease::Lease;

fn reclaim_node(lease: &Lease, node: &Path) -> io::Result<()> {
    use io::Read;
    let current = match identity(node) {
        Ok(id) => id,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
            ) =>
        {
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    (&lease.file).take(129).read_to_end(&mut bytes)?;
    if let Ok(record) = serde_json::from_slice::<NodeIdentity>(&bytes)
        && (record.device, record.inode) != current
    {
        return Ok(());
    }
    match fs::remove_file(node) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// A private Unix HTTP endpoint. The listener owns its socket node.
pub struct PrivateUnixListener {
    listener: UnixListener,
    lease: Lease,
    path: PathBuf,
    node_slug: String,
    identity: (u64, u64),
}

impl PrivateUnixListener {
    /// Check the directory and platform path limit before launching a provider.
    pub fn check_directory(root: &Path) -> crate::Result<()> {
        socket_path(root, &"a".repeat(NODE_BYTES * 2))
            .map(|_| ())
            .map_err(crate::Error::Io)
    }

    /// Reclaim only nodes left by a dead listener. Absence from the session
    /// registry says nothing about the lifetime of a shared listener.
    pub fn reclaim_abandoned(root: &Path) -> crate::Result<()> {
        directory(root)?;
        for child in fs::read_dir(root)? {
            let path = child?.path();
            if path.extension().is_none_or(|ext| ext != "lock") {
                continue;
            }
            let Some(slug) = path.file_stem().and_then(|name| name.to_str()) else {
                continue;
            };
            let Ok(node) = socket_path(root, slug) else {
                continue;
            };
            match Lease::acquire(&path, false) {
                Ok(Some(lease)) => reclaim_node(&lease, &node)?,
                Ok(None) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    /// Reserve a new socket. A collision never replaces a previous endpoint.
    pub fn bind(root: &Path) -> crate::Result<Self> {
        tokio::runtime::Handle::try_current().map_err(|_| crate::Error::RuntimeUnavailable)?;
        let node_slug = crate::random::random_hex::<NODE_BYTES>()?;
        Self::bind_node(root, node_slug, identity)
    }

    fn bind_node(
        root: &Path,
        node_slug: String,
        identify: impl FnOnce(&Path) -> io::Result<(u64, u64)>,
    ) -> crate::Result<Self> {
        let path = socket_path(root, &node_slug)?;
        let lock_path = path.with_extension("lock");
        let lease = Lease::claim(&lock_path)?;
        if lease.inherited {
            reclaim_node(&lease, &path)?;
        }
        lease.file.set_len(0)?;
        std::io::Seek::rewind(&mut &lease.file)?;
        let listener = UnixListener::bind(&path)?;
        let identity = identify(&path).inspect_err(|_| {
            if path
                .symlink_metadata()
                .is_ok_and(|meta| meta.file_type().is_socket() && meta.uid() == uid())
            {
                let _ = fs::remove_file(&path);
            }
        })?;
        let bound = Self {
            listener,
            lease,
            path,
            node_slug,
            identity,
        };
        serde_json::to_writer(
            &bound.lease.file,
            &NodeIdentity {
                device: identity.0,
                inode: identity.1,
            },
        )
        .map_err(|error| crate::Error::Io(io::Error::other(error)))?;
        Ok(bound)
    }

    pub(crate) fn identity(&self) -> (u64, u64) {
        self.identity
    }

    #[must_use]
    pub fn node_slug(&self) -> &str {
        &self.node_slug
    }
}

const NODE_BYTES: usize = 10;

impl Drop for PrivateUnixListener {
    fn drop(&mut self) {
        if self
            .path
            .parent()
            .is_some_and(|root| directory(root).is_ok())
            && identity(&self.path).ok() == Some(self.identity)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

impl Listener for PrivateUnixListener {
    fn accept(&mut self) -> TransportFuture<'_, AcceptedStream> {
        Box::pin(async {
            loop {
                let (socket, _) = axum::serve::Listener::accept(&mut self.listener).await;
                if let Ok(stream) = peer(socket) {
                    return AcceptedStream {
                        stream: Box::new(stream),
                        info: ConnectionInfo {
                            peer_addr: None,
                            metadata: None,
                        },
                    };
                }
            }
        })
    }
}

/// A dialer scoped to one verified socket instance and logical HTTP origin.
/// A replacement socket requires a new registration and a new dialer.
pub struct PrivateUnixDialer {
    path: PathBuf,
    identity: (u64, u64),
    origin: url::Origin,
}

impl PrivateUnixDialer {
    pub(crate) fn identity(&self) -> (u64, u64) {
        self.identity
    }

    pub fn new(root: &Path, node_slug: &str, origin: url::Origin) -> io::Result<Self> {
        if !matches!(&origin, url::Origin::Tuple(scheme, _, _) if scheme == "http") {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let path = socket_path(root, node_slug)?;
        Ok(Self {
            identity: identity(&path)?,
            path,
            origin,
        })
    }

    fn verify(&self) -> io::Result<()> {
        directory(self.path.parent().ok_or_else(denied)?)?;
        if identity(&self.path)? != self.identity {
            return Err(denied());
        }
        Ok(())
    }
}

impl Dialer for PrivateUnixDialer {
    fn dial<'a>(
        &'a self,
        destination: &'a url::Origin,
    ) -> TransportFuture<'a, Result<TransportStream, DialError>> {
        Box::pin(async move {
            if destination != &self.origin {
                return Err(DialError::Rejected(denied()));
            }
            self.verify().map_err(DialError::Rejected)?;
            let stream = UnixStream::connect(&self.path)
                .await
                .map_err(DialError::Transient)?;
            let stream = peer(stream).map_err(DialError::Rejected)?;
            self.verify().map_err(DialError::Rejected)?;
            Ok(Box::new(stream) as TransportStream)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn abandoned_nodes_rebind_and_partial_binds_are_cleaned() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let node = root.path().join("reviewer");
        let lock = node.with_extension("lock");
        for payload in [vec![], vec![1; 500]] {
            for reclaim in [true, false] {
                drop(UnixListener::bind(&node).unwrap());
                fs::write(&lock, &payload).unwrap();
                if reclaim {
                    PrivateUnixListener::reclaim_abandoned(root.path()).unwrap();
                    assert!(!node.exists() && !lock.exists());
                }
                let live = PrivateUnixListener::bind_node(root.path(), "reviewer".into(), |path| {
                    std::thread::scope(|scope| {
                        scope
                            .spawn(|| PrivateUnixListener::reclaim_abandoned(root.path()).unwrap());
                    });
                    identity(path)
                })
                .unwrap();
                PrivateUnixListener::reclaim_abandoned(root.path()).unwrap();
                assert!(node.exists() && lock.exists());
                drop(live);
                assert!(!node.exists() && !lock.exists());
            }
        }
        assert!(
            PrivateUnixListener::bind_node(root.path(), "reviewer".into(), |_| Err(denied()))
                .is_err()
        );
        assert!(!node.exists() && !lock.exists());
    }
}
