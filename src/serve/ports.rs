//! Dedicated mount listeners for native hosts with isolated ephemeral stores.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, OnceLock, Weak};

use crate::transport::{Dialer, Listener, ListenerFactory, http_service};
use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{Method, Response, StatusCode, header};
use axum::response::IntoResponse;

use super::{ServeState, addressing, control, mounts::MountedSession, not_found, proxy};
use crate::{Error, Result};

type Channel = dyn Fn(url::Origin) -> (Arc<dyn Dialer>, Box<dyn Listener>) + Send + Sync;
pub(super) enum Source {
    Ip(IpAddr, Arc<dyn ListenerFactory>),
    Streams(Box<Channel>),
}

pub(super) struct PortListeners {
    state: Weak<ServeState>,
    host: String,
    live: HashMap<String, PortListener>,
    source: Source,
    control_port: Option<u16>,
}

struct PortListener {
    mount_url_secret: String,
    port: u16,
    dialer: Option<Arc<dyn crate::transport::Dialer>>,
    task: tokio::task::JoinHandle<()>,
    failure: Arc<OnceLock<String>>,
}

impl Drop for PortListener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Clone)]
struct PortRoute {
    state: Weak<ServeState>,
    mount_secret: String,
    authority: String,
    mounted_at: String,
}

impl PortListeners {
    pub(super) fn new(state: Weak<ServeState>, authority: &str, source: Source) -> Self {
        Self {
            state,
            control_port: authority
                .parse::<hyper::http::uri::Authority>()
                .ok()
                .and_then(|a| a.port_u16()),
            host: addressing::hostname_of(authority).to_ascii_lowercase(),
            live: HashMap::new(),
            source,
        }
    }

    pub(super) fn dialer(&self, secret: &str) -> Option<Arc<dyn crate::transport::Dialer>> {
        self.live.get(secret)?.dialer.clone()
    }

    /// Allocate after the ordinary mount table decides which credentials live.
    /// Removing a mount drops its listener; the OS may reclaim that port.
    pub(super) fn reconcile(&mut self, sessions: &mut [MountedSession]) -> Result<()> {
        let mut live = HashSet::new();
        let mut available = 1024..=u16::MAX;
        let mut occupied = None;
        for session in sessions {
            let Some(address) = session.address.as_mut() else {
                continue;
            };
            let secret = &address.mount_secret;
            if !self.live.contains_key(secret) {
                let (listener, port, dialer): (Box<dyn crate::transport::Listener>, _, _) =
                    match &self.source {
                        Source::Ip(ip, factory) => {
                            let listener =
                                factory.bind(SocketAddr::new(*ip, 0)).map_err(Error::Io)?;
                            let port = listener.local_addr().map_err(Error::Io)?.port();
                            (listener, port, None)
                        }
                        Source::Streams(channel) => {
                            let occupied = occupied.get_or_insert_with(|| {
                                self.live
                                    .values()
                                    .map(|listener| listener.port)
                                    .chain(self.control_port)
                                    .collect::<HashSet<_>>()
                            });
                            let port = available
                                .find(|port| !occupied.contains(port))
                                .ok_or(Error::TransportLimit)?;
                            let authority = crate::lan::authority_with_port(&self.host, port);
                            let (dialer, listener) = channel(
                                url::Url::parse(&format!("http://{authority}/"))
                                    .map_err(|_| Error::InvalidBaseUrl { value: authority })?
                                    .origin(),
                            );
                            (listener, port, Some(dialer))
                        }
                    };
                let authority = crate::lan::authority_with_port(&self.host, port);
                let mounted_at = format!("/{secret}/");
                let mount_url_secret = format!("http://{authority}{mounted_at}");
                let route = PortRoute {
                    state: self.state.clone(),
                    mount_secret: secret.clone(),
                    authority,
                    mounted_at,
                };
                let failure = Arc::new(OnceLock::new());
                let failed = Arc::clone(&failure);
                let task = tokio::spawn(async move {
                    let app = Router::new().fallback(dispatch).with_state(route);
                    let (listener, app) = http_service(listener, app);
                    if let Err(error) = axum::serve(listener, app).await {
                        let _ = failed.set(error.to_string());
                    }
                });
                self.live.insert(
                    secret.clone(),
                    PortListener {
                        mount_url_secret,
                        port,
                        dialer,
                        task,
                        failure,
                    },
                );
            }
            let listener = &self.live[secret];
            if listener.task.is_finished() {
                return Err(Error::Io(std::io::Error::other(
                    listener
                        .failure
                        .get()
                        .cloned()
                        .unwrap_or_else(|| "session port listener stopped".into()),
                )));
            }
            address
                .proxy_url_secret
                .clone_from(&listener.mount_url_secret);
            address.mount_port = Some(listener.port);
            live.insert(secret.as_str());
        }
        self.live.retain(|secret, _| live.contains(secret.as_str()));
        Ok(())
    }
}

async fn dispatch(State(route): State<PortRoute>, request: Request) -> Response<Body> {
    let Some(state) = route.state.upgrade() else {
        return not_found();
    };
    if addressing::requested_authority(&request).as_deref() != Some(&route.authority) {
        return not_found();
    }
    if !control::origin_allowed(request.headers()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let path = request.uri().path().to_owned();
    let Some((secret, rest)) = crate::host::split_first_segment(&path) else {
        return not_found();
    };
    if secret != route.mount_secret {
        return not_found();
    }
    let Some(proxied) = state.mount(&secret) else {
        return not_found();
    };
    if request.method() == Method::GET && !path.ends_with('/') && rest == "/" {
        let mut response = StatusCode::TEMPORARY_REDIRECT.into_response();
        if let Ok(value) = header::HeaderValue::from_str(&route.mounted_at) {
            response.headers_mut().insert(header::LOCATION, value);
        }
        return response;
    }
    proxy::forward(
        proxied,
        Arc::clone(&state.attention),
        state.attention_policy,
        proxy::Framing::NativePort {
            mounted_at: &route.mounted_at,
        },
        &rest,
        request,
    )
    .await
}

/// Dropping the parent run future also revokes streams and aborts children.
pub(super) struct Shutdown(pub Arc<ServeState>);
impl Drop for Shutdown {
    fn drop(&mut self) {
        self.0.token.revoke();
        if let Ok(mut mounts) = self.0.mounts.lock() {
            mounts.lapse_all();
        }
        if let Ok(mut ports) = self.0.ports.lock() {
            *ports = None;
        }
    }
}
