//! A host's side of a session server's control connection.
//!
//! The same link as a session's runtime, at the server's control address:
//! every session the server is showing arrives as a value, the server's own
//! state as another, and the host answers with attendance and requests. The
//! values are decoded here so a host never reads the wire.

use std::sync::Arc;

use prost::Message as _;
use tokio::sync::watch;

use super::{ClientResult, ClientValues, ConnectionState, UiRuntimeClient};
use crate::UiSessionIsolation;
use crate::session_protocol::binary_payload;
use crate::transport::{Dialer, TcpDialer};
use crate::wire;

/// Where one mount stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiControlState {
    Live,
    /// Warned, still usable, ends at `expires_at_epoch_ms`.
    Expiring {
        expires_at_epoch_ms: u64,
    },
    /// The mount lapsed; the session still runs. Reopen it to mount it again.
    Dead,
}

/// How a mount is reached. A credential: never log it.
#[derive(Clone, PartialEq, Eq)]
pub struct UiControlMount {
    pub mount_secret: String,
    /// Set with port isolation only.
    pub mount_port: Option<u16>,
}

impl std::fmt::Debug for UiControlMount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UiControlMount")
            .field("mount_port", &self.mount_port)
            .finish_non_exhaustive()
    }
}

/// One session the server shows.
#[derive(Debug, Clone, PartialEq)]
pub struct UiControlSession {
    pub session_id: String,
    pub provider_slug: String,
    pub ui_kind_slug: String,
    pub declaration: Option<crate::UiSurfaceDeclaration>,
    pub subject: Option<String>,
    pub context: Option<String>,
    pub waits_for_decision: bool,
    pub state: UiControlState,
    /// Present only when the server offers a live mount for this session.
    pub mount: Option<UiControlMount>,
}

/// Where the server's own clock stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiControlServerState {
    Live,
    Expiring {
        expires_at_epoch_ms: u64,
    },
    /// Nobody attended; every mount lapsed.
    Unattended,
}

/// The server's state, apart from any one session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiControlServer {
    pub state: UiControlServerState,
    pub isolation: UiSessionIsolation,
}

/// A host connected to a session server's control address.
#[derive(Clone)]
pub struct UiControlClient {
    client: UiRuntimeClient,
    sessions: watch::Receiver<Arc<Vec<UiControlSession>>>,
    server: watch::Receiver<Option<UiControlServer>>,
}

impl UiControlClient {
    /// Connect to the server whose access URL is `access_url`. `host_id`
    /// names this host to the server and must be unique to it.
    pub fn connect(access_url: &str, host_id: &str) -> ClientResult<Self> {
        Self::connect_with_dialer(access_url, host_id, Arc::new(TcpDialer))
    }

    /// Change the address and dialer together and reconnect the control stream.
    pub fn retarget_with_dialer(
        &self,
        access_url: &str,
        dialer: Arc<dyn Dialer>,
    ) -> ClientResult<()> {
        self.client.retarget_with_dialer(access_url, dialer)
    }

    /// Connect to a control server using the specified dialer.
    pub fn connect_with_dialer(
        access_url: &str,
        host_id: &str,
        dialer: Arc<dyn Dialer>,
    ) -> ClientResult<Self> {
        let client = UiRuntimeClient::connect_at(
            access_url,
            host_id,
            crate::UiParticipantRole::host(),
            super::ConnectionOptions {
                path: crate::reserved::CONTROL_SOCKET_PATH,
                websocket_deflate: false,
                hello: super::ClientHello::default(),
                dialer,
            },
        )?;
        let (sessions_tx, sessions) = watch::channel(Arc::new(Vec::new()));
        let (server_tx, server) = watch::channel(None);
        let mut values = client.subscribe_values();
        let handle = tokio::runtime::Handle::try_current()
            .map_err(|_| crate::codes::RUNTIME_MISSING.error("a Tokio runtime is required"))?;
        handle.spawn(async move {
            loop {
                let (sessions, server) = decode_values(&values.borrow_and_update());
                sessions_tx.send_if_modified(|current| {
                    let changed = **current != sessions;
                    if changed {
                        *current = Arc::new(sessions);
                    }
                    changed
                });
                server_tx.send_if_modified(|current| {
                    let changed = *current != server;
                    *current = server;
                    changed
                });
                if values.changed().await.is_err() {
                    return;
                }
            }
        });
        Ok(Self {
            client,
            sessions,
            server,
        })
    }

    /// Every session the server shows now, ordered by session id.
    ///
    /// Read from what the connection holds at this moment, so a reply to a
    /// request this client made is never ahead of what this returns: values
    /// the server published before answering have already arrived.
    #[must_use]
    pub fn sessions(&self) -> Vec<UiControlSession> {
        decode_values(&self.client.subscribe_values().borrow()).0
    }

    /// The server's own state now. `None` until the first sync.
    #[must_use]
    pub fn server(&self) -> Option<UiControlServer> {
        decode_values(&self.client.subscribe_values().borrow()).1
    }

    /// Every session the server shows, as it changes.
    pub fn subscribe_sessions(&self) -> watch::Receiver<Arc<Vec<UiControlSession>>> {
        self.sessions.clone()
    }

    /// The server's own state. `None` until the first sync.
    pub fn subscribe_server(&self) -> watch::Receiver<Option<UiControlServer>> {
        self.server.clone()
    }

    pub fn subscribe_connection(&self) -> watch::Receiver<ConnectionState> {
        self.client.subscribe_connection()
    }

    /// The latest failure to establish or synchronize the control connection.
    pub fn last_connection_failure(&self) -> Option<crate::UiFailure> {
        self.client.last_connection_failure()
    }

    /// Say a person is attending these sessions. One call is one claim; how
    /// often to repeat it is the caller's: faster than half the idle timeout
    /// keeps them alive and nothing else does.
    pub async fn attend(&self, session_ids: &[String]) -> ClientResult<()> {
        let attend = wire::control::Attend {
            session_ids: session_ids.to_vec(),
        };
        self.client
            .send_message(binary_payload(attend.encode_to_vec()))
            .await
    }

    /// Put a lapsed session back, with a new credential.
    pub async fn reopen(&self, session_id: &str) -> ClientResult<UiControlMount> {
        let reply = self
            .ask(wire::control::request::Kind::Reopen(
                wire::control::request::Reopen {
                    session_id: session_id.to_string(),
                },
            ))
            .await?;
        match reply {
            wire::control::reply::Kind::Reopened(reopened) => {
                decode_mount(reopened.mount.ok_or_else(unexpected_reply)?)
            }
            _ => Err(unexpected_reply()),
        }
    }

    /// End the provider session itself.
    pub async fn end(&self, session_id: &str) -> ClientResult<()> {
        let reply = self
            .ask(wire::control::request::Kind::End(
                wire::control::request::End {
                    session_id: session_id.to_string(),
                },
            ))
            .await?;
        match reply {
            wire::control::reply::Kind::Ended(_) => Ok(()),
            _ => Err(unexpected_reply()),
        }
    }

    /// What the session showed, and how to restore it.
    pub async fn snapshot(&self, session_id: &str) -> ClientResult<crate::UiSnapshot> {
        let reply = self
            .ask(wire::control::request::Kind::Snapshot(
                wire::control::request::Snapshot {
                    session_id: session_id.to_string(),
                },
            ))
            .await?;
        match reply {
            wire::control::reply::Kind::Snapshot(snapshot) => {
                snapshot.try_into().map_err(|_| unexpected_reply())
            }
            _ => Err(unexpected_reply()),
        }
    }

    /// End the connection for good.
    pub fn close(&self) {
        self.client.close();
    }

    async fn ask(
        &self,
        kind: wire::control::request::Kind,
    ) -> ClientResult<wire::control::reply::Kind> {
        let request = wire::control::Request { kind: Some(kind) };
        let payload = self
            .client
            .request(binary_payload(request.encode_to_vec()))
            .await?
            .result()
            .await?;
        wire::control::Reply::decode(payload.data.as_slice())
            .ok()
            .and_then(|reply| reply.kind)
            .ok_or_else(unexpected_reply)
    }
}

fn unexpected_reply() -> crate::UiFailure {
    crate::codes::CONTROL_REPLY_INVALID
        .error("the server answered with something this client does not read")
}

fn decode_values(values: &ClientValues) -> (Vec<UiControlSession>, Option<UiControlServer>) {
    let mut sessions = Vec::new();
    let mut server = None;
    for value in values.values() {
        let Some(kind) = wire::control::Published::decode(value.payload.data.as_slice())
            .ok()
            .and_then(|published| published.kind)
        else {
            continue;
        };
        match kind {
            wire::control::published::Kind::Session(session) => {
                sessions.extend(decode_session(session));
            }
            wire::control::published::Kind::Server(view) => {
                if let Some(view) = decode_server(view) {
                    server = Some(view);
                }
            }
        }
    }
    sessions.sort_by(|a, b| a.session_id.cmp(&b.session_id));
    (sessions, server)
}

fn decode_mount(mount: wire::control::Mount) -> ClientResult<UiControlMount> {
    let mount_port = mount
        .mount_port
        .map(|port| {
            u16::try_from(port)
                .ok()
                .filter(|port| *port != 0)
                .ok_or_else(unexpected_reply)
        })
        .transpose()?;
    if mount.mount_secret.is_empty() {
        return Err(unexpected_reply());
    }
    Ok(UiControlMount {
        mount_secret: mount.mount_secret,
        mount_port,
    })
}

fn decode_session(session: wire::control::Session) -> Option<UiControlSession> {
    use wire::control::session::State;
    let state = match session.state? {
        State::Live(_) => UiControlState::Live,
        State::Expiring(clock) => UiControlState::Expiring {
            expires_at_epoch_ms: clock.expires_at_epoch_ms,
        },
        State::Dead(_) => UiControlState::Dead,
    };
    let text = |value: String| (!value.is_empty()).then_some(value);
    Some(UiControlSession {
        declaration: session
            .declaration
            .map(TryInto::try_into)
            .transpose()
            .ok()?,
        subject: text(session.subject),
        context: text(session.context),
        waits_for_decision: session.waits_for_decision,
        state,
        mount: session.mount.map(decode_mount).transpose().ok()?,
        session_id: session.session_id,
        provider_slug: session.provider_slug,
        ui_kind_slug: session.ui_kind_slug,
    })
}

fn decode_server(server: wire::control::Server) -> Option<UiControlServer> {
    use wire::control::server::State;
    let state = match server.state? {
        State::Live(_) => UiControlServerState::Live,
        State::Expiring(clock) => UiControlServerState::Expiring {
            expires_at_epoch_ms: clock.expires_at_epoch_ms,
        },
        State::Unattended(_) => UiControlServerState::Unattended,
    };
    let isolation = match wire::control::server::Isolation::try_from(server.isolation).ok()? {
        wire::control::server::Isolation::OpaqueOrigin => UiSessionIsolation::Opaque,
        wire::control::server::Isolation::OwnOrigin => UiSessionIsolation::Host,
        wire::control::server::Isolation::PortOrigin => UiSessionIsolation::Port,
    };
    Some(UiControlServer { state, isolation })
}

#[cfg(test)]
mod tests {
    use super::super::ClientValue;
    use super::*;

    #[test]
    fn published_values_use_their_payload_instead_of_their_key() {
        use wire::control::{Published, published::Kind, server, session};
        let entry = |kind| ClientValue {
            version: 1,
            payload: binary_payload(Published { kind: Some(kind) }.encode_to_vec()),
        };
        let values = Arc::new(
            [
                (
                    "server".to_owned(),
                    entry(Kind::Session(wire::control::Session {
                        session_id: "inspector-session".into(),
                        state: Some(session::State::Expiring(session::Expiring {
                            expires_at_epoch_ms: 41,
                        })),
                        mount: Some(wire::control::Mount {
                            mount_secret: "sample".into(),
                            mount_port: None,
                        }),
                        ..Default::default()
                    })),
                ),
                (
                    "session:ignored".to_owned(),
                    entry(Kind::Server(wire::control::Server {
                        state: Some(server::State::Expiring(server::Expiring {
                            expires_at_epoch_ms: 42,
                        })),
                        isolation: server::Isolation::OwnOrigin as i32,
                    })),
                ),
            ]
            .into(),
        );
        let (sessions, view) = decode_values(&values);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, "inspector-session");
        assert_eq!(
            sessions[0].state,
            UiControlState::Expiring {
                expires_at_epoch_ms: 41
            }
        );
        assert_eq!(sessions[0].mount.as_ref().unwrap().mount_port, None);
        assert_eq!(
            view.unwrap().state,
            UiControlServerState::Expiring {
                expires_at_epoch_ms: 42
            }
        );
    }
}
