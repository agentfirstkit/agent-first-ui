#![cfg(feature = "web")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    collections::{HashMap, HashSet},
    future::Future,
    io,
    net::{Ipv4Addr, SocketAddr},
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll, ready},
    time::Duration,
};

use agent_first_ui::{
    SessionServer, UiAudience, UiBytesPolicy, UiBytesSource, UiExpiry, UiHost, UiParticipantRole,
    UiRuntimeOptions, UiSession, UiSessionIsolation,
    runtime_client::{ClientEvent, ConnectionState, UiControlClient, UiRuntimeClient, json_value},
    session_mount_url,
    transport::{
        AcceptedStream, ConnectionInfo, DialError, Dialer, IpListener, Listener, ListenerFactory,
        TransportFuture, TransportStream,
    },
};
use axum::{Router, extract::Extension, response::IntoResponse, routing::get};
use futures_util::SinkExt;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf},
    sync::{mpsc, oneshot, watch},
};
use url::Url;

#[derive(Clone, Default)]
struct Carrier(Arc<Mutex<CarrierState>>);

#[derive(Default)]
struct CarrierState {
    receivers: HashMap<SocketAddr, mpsc::UnboundedSender<DuplexStream>>,
    records: HashMap<SocketAddr, Records>,
    paused: HashSet<SocketAddr>,
    interruptions: HashMap<(SocketAddr, usize), oneshot::Sender<ReadCut>>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Records {
    dials: usize,
    accepted: usize,
    disconnected: usize,
}

impl Carrier {
    fn records(&self, address: SocketAddr) -> Records {
        self.0.lock().unwrap().records[&address]
    }

    fn pause(&self, address: SocketAddr) {
        self.0.lock().unwrap().paused.insert(address);
    }

    fn resume(&self, address: SocketAddr) {
        self.0.lock().unwrap().paused.remove(&address);
    }

    fn connected(&self, address: SocketAddr, connection: usize) -> bool {
        self.0
            .lock()
            .unwrap()
            .interruptions
            .contains_key(&(address, connection))
    }

    fn disconnect(&self, address: SocketAddr, connection: usize, cut: ReadCut) {
        self.0
            .lock()
            .unwrap()
            .interruptions
            .remove(&(address, connection))
            .unwrap()
            .send(cut)
            .unwrap();
    }
}

struct Bound {
    reservation: std::net::TcpListener,
    address: SocketAddr,
    incoming: mpsc::UnboundedReceiver<DuplexStream>,
    carrier: Carrier,
}

impl Drop for Bound {
    fn drop(&mut self) {
        self.carrier
            .0
            .lock()
            .unwrap()
            .receivers
            .remove(&self.address);
    }
}

impl ListenerFactory for Carrier {
    fn bind(&self, request: SocketAddr) -> io::Result<Box<dyn IpListener>> {
        // Reserve a real port so the test can also assert its release. This
        // listener only accepts the private duplex carrier, never a TCP stream.
        let reservation = std::net::TcpListener::bind(request)?;
        let address = reservation.local_addr()?;
        let (send, incoming) = mpsc::unbounded_channel();
        let mut state = self.0.lock().unwrap();
        state.receivers.insert(address, send);
        state.records.entry(address).or_default();
        Ok(Box::new(Bound {
            reservation,
            address,
            incoming,
            carrier: self.clone(),
        }))
    }
}

impl IpListener for Bound {
    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.reservation.local_addr()
    }
}

impl Listener for Bound {
    fn accept(&mut self) -> TransportFuture<'_, AcceptedStream> {
        Box::pin(async {
            let stream = self.incoming.recv().await.unwrap();
            self.carrier
                .0
                .lock()
                .unwrap()
                .records
                .get_mut(&self.address)
                .unwrap()
                .accepted += 1;
            AcceptedStream {
                stream: Box::new(stream),
                info: ConnectionInfo {
                    peer_addr: None,
                    metadata: Some(Arc::new("test-carrier")),
                },
            }
        })
    }
}

fn address(origin: &url::Origin) -> SocketAddr {
    let url::Origin::Tuple(_, host, port) = origin else {
        unreachable!()
    };
    format!("{host}:{port}").parse().unwrap()
}

#[tokio::test]
async fn tcp_rejects_opaque_and_unsupported_origins() {
    for url in ["data:,opaque", "https://reviewer.invalid/"] {
        let origin = Url::parse(url).unwrap().origin();
        assert!(matches!(
            agent_first_ui::transport::TcpDialer.dial(&origin).await,
            Err(DialError::Rejected(_))
        ));
    }
}

impl Dialer for Carrier {
    fn dial<'a>(
        &'a self,
        origin: &'a url::Origin,
    ) -> TransportFuture<'a, Result<TransportStream, DialError>> {
        Box::pin(async move {
            let address = address(origin);
            let (stream, incoming) = tokio::io::duplex(65_536);
            let mut state = self.0.lock().unwrap();
            let unavailable = || DialError::Transient(io::ErrorKind::ConnectionRefused.into());
            if state.paused.contains(&address) {
                return Err(unavailable());
            }
            state
                .receivers
                .get(&address)
                .ok_or_else(unavailable)?
                .send(incoming)
                .map_err(|_| unavailable())?;
            let records = state.records.get_mut(&address).unwrap();
            records.dials += 1;
            let connection = records.dials;
            let (interrupt, interrupted) = oneshot::channel();
            state.interruptions.insert((address, connection), interrupt);
            Ok(Box::new(TrackedStream {
                stream,
                address,
                connection,
                input: Input::Open(interrupted),
                carrier: self.clone(),
            }) as TransportStream)
        })
    }
}

struct RetargetDialer {
    carrier: Arc<Carrier>,
    attempts: AtomicUsize,
}

impl Dialer for RetargetDialer {
    fn dial<'a>(
        &'a self,
        origin: &'a url::Origin,
    ) -> TransportFuture<'a, Result<TransportStream, DialError>> {
        Box::pin(async move {
            if self.attempts.fetch_add(1, Ordering::Relaxed) == 0 {
                return Err(DialError::Transient(io::ErrorKind::ConnectionReset.into()));
            }
            self.carrier.dial(origin).await
        })
    }
}

#[derive(Debug)]
enum ReadCut {
    Immediate,
    AfterOneByte,
}

enum Input {
    Open(oneshot::Receiver<ReadCut>),
    LastByte,
    Ended,
}

struct TrackedStream {
    stream: DuplexStream,
    address: SocketAddr,
    connection: usize,
    input: Input,
    carrier: Carrier,
}

impl Drop for TrackedStream {
    fn drop(&mut self) {
        let mut state = self.carrier.0.lock().unwrap();
        state.interruptions.remove(&(self.address, self.connection));
        state.records.get_mut(&self.address).unwrap().disconnected += 1;
    }
}

impl AsyncRead for TrackedStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        if let Input::Open(interrupted) = &mut self.input {
            self.input = match Pin::new(interrupted).poll(cx) {
                Poll::Pending => return Pin::new(&mut self.stream).poll_read(cx, buf),
                Poll::Ready(Ok(ReadCut::AfterOneByte)) => Input::LastByte,
                Poll::Ready(_) => Input::Ended,
            };
        }
        if matches!(self.input, Input::LastByte) {
            let mut byte = [0];
            let mut fragment = ReadBuf::new(&mut byte);
            ready!(Pin::new(&mut self.stream).poll_read(cx, &mut fragment))?;
            assert_eq!(fragment.filled().len(), 1);
            buf.put_slice(fragment.filled());
            self.input = Input::Ended;
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for TrackedStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

async fn bound<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), future)
        .await
        .unwrap()
}

async fn wait_until(test: impl Fn() -> bool) {
    bound(async {
        while !test() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}

async fn live(connection: &mut watch::Receiver<ConnectionState>) {
    bound(connection.wait_for(|state| *state == ConnectionState::Live))
        .await
        .unwrap();
}

async fn http(carrier: &Carrier, url: &Url, host: &str, origin: &str) -> String {
    let mut stream = carrier.dial(&url.origin()).await.unwrap();
    stream
        .write_all(
            format!(
                "GET {} HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nConnection: close\r\n\r\n",
                url.path(),
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut response = String::new();
    bound(stream.read_to_string(&mut response)).await.unwrap();
    response
}

async fn assert_message(events: &mut tokio::sync::broadcast::Receiver<ClientEvent>, text: &str) {
    let expected = serde_json::to_vec(text).unwrap();
    let payload = bound(async {
        loop {
            if let ClientEvent::Message(payload) = events.recv().await.unwrap() {
                break payload;
            }
        }
    })
    .await;
    assert_eq!(payload.data, expected);
}

#[tokio::test]
async fn one_carrier_reaches_main_side_control_proxy_upgrade_and_close() {
    let directory = tempfile::tempdir().unwrap();
    let carrier = Arc::new(Carrier::default());
    let host = UiHost::bind_with_listener(Ipv4Addr::LOCALHOST.into(), &*carrier)
        .await
        .unwrap();
    let provider = host.local_addr().unwrap();
    let (session, runtime) = UiSession::<()>::new("inspector", "reads")
        .unwrap()
        .with_registry_directory(directory.path())
        .with_runtime_options(UiRuntimeOptions {
            bytes_policy: Some(UiBytesPolicy::new(1024, ["image/png"])),
            ..Default::default()
        })
        .unwrap();
    let active = host
        .attach(
            session,
            Router::new()
                .route(
                    "/panel",
                    get(|Extension(info): Extension<ConnectionInfo>| async move {
                        assert_eq!(
                            info.metadata.unwrap().downcast_ref::<&str>(),
                            Some(&"test-carrier")
                        );
                        "provider panel"
                    }),
                )
                .route(
                    "/echo",
                    get(|upgrade: yawc::IncomingUpgrade| async {
                        let (response, upgraded) =
                            upgrade.upgrade(yawc::Options::default()).unwrap();
                        tokio::spawn(async move {
                            let mut socket = upgraded.await.unwrap();
                            let frame = socket.next_frame().await.unwrap();
                            socket.send(frame).await.unwrap();
                        });
                        response.into_response()
                    }),
                ),
            UiExpiry::Never,
        )
        .unwrap();
    let client = UiRuntimeClient::connect_with_dialer(
        active.access_url(),
        "console",
        UiParticipantRole::viewer(),
        Default::default(),
        carrier.clone(),
    )
    .unwrap();
    let mut connection = client.subscribe_connection();
    live(&mut connection).await;
    let payload = json_value(&"inspected").unwrap();
    client.set_value("selection", payload).unwrap();
    bound(
        runtime
            .subscribe_participant_values()
            .wait_for(|participants| {
                participants.get("selection").is_some_and(|values| {
                    values.iter().any(|value| value.participant_id == "console")
                })
            }),
    )
    .await
    .unwrap();
    let offer = runtime
        .offer_bytes(
            UiBytesSource::Memory(b"abcdefgh".to_vec().into()),
            "image/png",
        )
        .unwrap();
    let reference = offer.reference();
    assert_eq!(
        bound(client.read_bytes(&reference, 0, 4))
            .await
            .unwrap()
            .data
            .as_ref(),
        b"abcd"
    );
    assert_eq!(carrier.records(provider).accepted, 2);

    let mut events = client.subscribe_events();
    let mut roster = runtime.subscribe_participants();
    carrier.pause(provider);
    carrier.disconnect(provider, 1, ReadCut::AfterOneByte);
    runtime
        .send_message(
            UiAudience::Participant("console".into()),
            &"interrupted message",
        )
        .unwrap();
    bound(connection.wait_for(|state| *state == ConnectionState::Reconnecting))
        .await
        .unwrap();
    bound(roster.wait_for(|participants| {
        participants
            .get("console")
            .is_some_and(|entry| !entry.connected)
    }))
    .await
    .unwrap();
    wait_until(|| !carrier.connected(provider, 2)).await;
    runtime
        .send_message(
            UiAudience::Participant("console".into()),
            &"queued during disconnect",
        )
        .unwrap();
    assert_eq!(carrier.records(provider).dials, 2);
    carrier.resume(provider);
    live(&mut connection).await;
    assert_message(&mut events, "interrupted message").await;
    assert_message(&mut events, "queued during disconnect").await;
    assert_eq!(
        bound(client.read_bytes(&reference, 4, 4))
            .await
            .unwrap()
            .data
            .as_ref(),
        b"efgh"
    );
    assert_eq!(carrier.records(provider).dials, 4);
    assert_eq!(carrier.records(provider).accepted, 4);

    let served = SessionServer::new((Ipv4Addr::LOCALHOST, 0).into())
        .with_sessions_directory(directory.path())
        .with_session_origin_ports()
        .with_transport(carrier.clone())
        .with_resolver(agent_first_ui::SessionResolver::default().with_external(carrier.clone()))
        .bind()
        .await
        .unwrap();
    let base = Url::parse(served.access_url()).unwrap();
    let control_address = address(&base.origin());
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(served.run(async {
        let _ = stopped.await;
    }));
    let control =
        UiControlClient::connect_with_dialer(base.as_str(), "observer", carrier.clone()).unwrap();
    let mut sessions = control.subscribe_sessions();
    let (session_id, mount) =
        bound(sessions.wait_for(|items| items.iter().any(|item| item.mount.is_some())))
            .await
            .unwrap()
            .iter()
            .find_map(|item| Some((item.session_id.clone(), item.mount.clone()?)))
            .unwrap();
    let mount_url = session_mount_url(
        &base,
        UiSessionIsolation::Port,
        &mount.mount_secret,
        mount.mount_port,
    )
    .unwrap();
    let mount_address = address(&mount_url.origin());
    assert_eq!(carrier.records(control_address).accepted, 1);
    assert!(std::net::TcpListener::bind(mount_address).is_err());

    let panel = mount_url.join("panel").unwrap();
    let authority = mount_address.to_string();
    let origin = mount_url.origin().ascii_serialization();
    let reply = http(&carrier, &panel, &authority, &origin).await;
    assert!(reply.starts_with("HTTP/1.1 200") && reply.contains("provider panel"));
    assert_eq!(carrier.records(provider).accepted, 5);
    assert!(
        http(&carrier, &panel, "bad.example", &origin)
            .await
            .starts_with("HTTP/1.1 404")
    );
    assert!(
        http(&carrier, &panel, &authority, "http://bad.example")
            .await
            .starts_with("HTTP/1.1 403")
    );
    let mut wrong_token = mount.mount_secret.clone();
    let replacement = if wrong_token.starts_with('a') {
        "b"
    } else {
        "a"
    };
    wrong_token.replace_range(..1, replacement);
    let wrong_panel = mount_url.join(&format!("/{wrong_token}/panel")).unwrap();
    assert!(
        http(&carrier, &wrong_panel, &authority, &origin)
            .await
            .starts_with("HTTP/1.1 404")
    );

    assert_eq!(carrier.records(provider).dials, 5);
    assert_eq!(carrier.records(provider).accepted, 5);

    let mut echo = mount_url.join("echo").unwrap();
    let stream = carrier.dial(&echo.origin()).await.unwrap();
    echo.set_scheme("ws").unwrap();
    let mut socket = bound(yawc::WebSocket::handshake_with_request(
        echo,
        stream,
        yawc::Options::default(),
        yawc::HttpRequest::builder().header("origin", &origin),
    ))
    .await
    .unwrap();
    socket.send(yawc::frame::Frame::text("echo")).await.unwrap();
    assert_eq!(
        bound(socket.next_frame())
            .await
            .unwrap()
            .into_payload()
            .as_ref(),
        b"echo"
    );
    drop(socket);

    let unaffected = UiRuntimeClient::connect_with_dialer(
        active.access_url(),
        "observer",
        UiParticipantRole::viewer(),
        Default::default(),
        carrier.clone(),
    )
    .unwrap();
    let mut unaffected_connection = unaffected.subscribe_connection();
    live(&mut unaffected_connection).await;
    let mut unaffected_events = unaffected.subscribe_events();
    let before = carrier.records(provider).disconnected;
    let route = Arc::new(RetargetDialer {
        carrier: carrier.clone(),
        attempts: AtomicUsize::new(0),
    });
    client
        .retarget_with_dialer(mount_url.as_str(), route.clone())
        .unwrap();
    wait_until(|| {
        carrier.records(provider).disconnected >= before + 2
            && route.attempts.load(Ordering::Relaxed) > 0
    })
    .await;
    assert!(!carrier.connected(provider, 3));
    assert!(!carrier.connected(provider, 4));
    live(&mut connection).await;
    assert_eq!(
        bound(client.read_all(&reference, 1024))
            .await
            .unwrap()
            .as_ref(),
        b"abcdefgh"
    );
    assert!(!unaffected_connection.has_changed().unwrap());
    runtime
        .send_message(UiAudience::Participant("observer".into()), &"still live")
        .unwrap();
    assert_message(&mut unaffected_events, "still live").await;

    assert_eq!(route.attempts.load(Ordering::Relaxed), 3);
    assert_eq!(carrier.records(provider).dials, 9);
    assert_eq!(carrier.records(provider).accepted, 9);
    assert_eq!(carrier.records(mount_address).dials, 7);
    assert_eq!(carrier.records(mount_address).accepted, 7);

    let mut control_connection = control.subscribe_connection();
    live(&mut control_connection).await;
    carrier.pause(control_address);
    carrier.disconnect(control_address, 1, ReadCut::Immediate);
    bound(control_connection.wait_for(|state| *state == ConnectionState::Reconnecting))
        .await
        .unwrap();
    let control_route = Arc::new(RetargetDialer {
        carrier: carrier.clone(),
        attempts: AtomicUsize::new(0),
    });
    carrier.resume(control_address);
    control
        .retarget_with_dialer(base.as_str(), control_route.clone())
        .unwrap();
    live(&mut control_connection).await;
    assert_eq!(control_route.attempts.load(Ordering::Relaxed), 2);
    assert_eq!(carrier.records(control_address).dials, 2);
    assert_eq!(carrier.records(control_address).accepted, 2);
    bound(control.end(&session_id)).await.unwrap();
    assert_eq!(carrier.records(provider).dials, 10);
    assert_eq!(carrier.records(provider).accepted, 10);
    drop(active);
    wait_until(|| std::net::TcpListener::bind(mount_address).is_ok()).await;
    assert!(
        !carrier
            .0
            .lock()
            .unwrap()
            .receivers
            .contains_key(&mount_address)
    );
    client.close();
    unaffected.close();
    control.close();
    stop.send(()).unwrap();
    bound(server).await.unwrap().unwrap();
}

#[tokio::test]
async fn the_default_dialer_rejects_secure_origins_without_touching_tcp() {
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let url = format!("https://{}/secret/", listener.local_addr().unwrap());
    let client = UiRuntimeClient::connect(&url, "console", UiParticipantRole::viewer()).unwrap();
    let mut connection = client.subscribe_connection();
    let result = bound(connection.wait_for(|state| matches!(state, ConnectionState::Closed(_))))
        .await
        .unwrap();
    let ConnectionState::Closed(failure) = &*result else {
        unreachable!()
    };
    assert!(failure.message().contains("unsupported"));
    assert!(!failure.message().contains("secret"));
    assert!(
        tokio::time::timeout(Duration::from_millis(250), listener.accept())
            .await
            .is_err()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_mount_accepts_handed_off_streams_without_binding_a_port() {
    use hyper_util::{rt::TokioIo, service::TowerToHyperService};
    use tokio::net::UnixStream;

    struct Pairs(Mutex<Vec<UnixStream>>);
    impl Dialer for Pairs {
        fn dial<'a>(
            &'a self,
            origin: &'a url::Origin,
        ) -> TransportFuture<'a, Result<TransportStream, DialError>> {
            Box::pin(async move {
                assert!(
                    matches!(origin, url::Origin::Tuple(_, url::Host::Domain(name), _) if name == "inspector.invalid")
                );
                self.0
                    .lock()
                    .unwrap()
                    .pop()
                    .map(|socket| Box::new(socket) as TransportStream)
                    .ok_or_else(|| DialError::Rejected(io::ErrorKind::NotConnected.into()))
            })
        }
    }

    let mount = agent_first_ui::UiMount::new("http://inspector.invalid/").unwrap();
    let directory = tempfile::tempdir().unwrap();
    let (session, runtime) = UiSession::<()>::new("inspector", "preview")
        .unwrap()
        .with_registry_directory(directory.path())
        .with_runtime_options(UiRuntimeOptions {
            bytes_policy: Some(UiBytesPolicy::new(1024, ["image/png"])),
            ..Default::default()
        })
        .unwrap();
    let active = mount
        .attach(session, Router::new(), UiExpiry::Never)
        .unwrap();
    let mut serving = tokio::task::JoinSet::new();
    let mut outgoing = Vec::new();
    // A supervisor can pass these file descriptors before starting either role.
    for _ in 0..2 {
        let (local, remote) = UnixStream::pair().unwrap();
        outgoing.push(local);
        let service = TowerToHyperService::new(mount.router());
        serving.spawn(async move {
            hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(remote), service)
                .with_upgrades()
                .await
                .unwrap();
        });
    }
    let pairs = Arc::new(Pairs(Mutex::new(outgoing)));
    let client = UiRuntimeClient::connect_with_dialer(
        active.access_url(),
        "console",
        UiParticipantRole::viewer(),
        Default::default(),
        pairs.clone(),
    )
    .unwrap();
    live(&mut client.subscribe_connection()).await;
    let mut events = client.subscribe_events();
    runtime.send_message(UiAudience::All, &"ready").unwrap();
    assert_message(&mut events, "ready").await;
    let offer = runtime
        .offer_bytes(
            UiBytesSource::Memory(b"example".to_vec().into()),
            "image/png",
        )
        .unwrap();
    let part = bound(client.read_bytes(&offer.reference(), 1, 3))
        .await
        .unwrap();
    assert_eq!(part.data.as_ref(), b"xam");
    assert!(pairs.0.lock().unwrap().is_empty());
    client.close();
    bound(async {
        while let Some(result) = serving.join_next().await {
            result.unwrap();
        }
    })
    .await;
    drop(active);
    assert_eq!(mount.session_count(), 0);
}

#[cfg(unix)]
mod private_streams {
    use super::*;
    use agent_first_ui::{UiDeliveryPlan, UiMount, list_sessions_in};

    #[derive(Clone, Copy)]
    enum Medium {
        Memory,
        Unix,
    }

    struct Incoming(mpsc::Receiver<TransportStream>);

    impl Listener for Incoming {
        fn accept(&mut self) -> TransportFuture<'_, AcceptedStream> {
            Box::pin(async {
                let Some(stream) = self.0.recv().await else {
                    return std::future::pending().await;
                };
                AcceptedStream {
                    stream,
                    info: ConnectionInfo {
                        peer_addr: None,
                        metadata: None,
                    },
                }
            })
        }
    }

    struct PrivateDialer {
        medium: Medium,
        host: &'static str,
        dials: AtomicUsize,
        sender: mpsc::Sender<TransportStream>,
    }

    impl Medium {
        fn channel(self, host: &'static str) -> (Arc<PrivateDialer>, Box<dyn Listener>) {
            let (sender, incoming) = mpsc::channel(4);
            (
                Arc::new(PrivateDialer {
                    medium: self,
                    host,
                    dials: AtomicUsize::new(0),
                    sender,
                }),
                Box::new(Incoming(incoming)),
            )
        }
    }

    impl Dialer for PrivateDialer {
        fn dial<'a>(
            &'a self,
            origin: &'a url::Origin,
        ) -> TransportFuture<'a, Result<TransportStream, DialError>> {
            Box::pin(async move {
                assert!(
                    matches!(origin, url::Origin::Tuple(_, url::Host::Domain(name), _) if name == self.host)
                );
                let (client, server): (TransportStream, TransportStream) = match self.medium {
                    Medium::Memory => {
                        let (client, server) = tokio::io::duplex(4096);
                        (Box::new(client), Box::new(server))
                    }
                    Medium::Unix => {
                        let (client, server) = tokio::net::UnixStream::pair().unwrap();
                        (Box::new(client), Box::new(server))
                    }
                };
                self.sender
                    .send(server)
                    .await
                    .map_err(|_| DialError::Rejected(io::ErrorKind::NotConnected.into()))?;
                self.dials.fetch_add(1, Ordering::Relaxed);
                Ok(client)
            })
        }
    }

    #[tokio::test]
    async fn hosted_runtime_bytes_and_filtered_control_share_private_streams() {
        for medium in [Medium::Memory, Medium::Unix] {
            let dir = tempfile::tempdir().unwrap();
            let mount = UiMount::new("http://provider.invalid/tools/").unwrap();
            let (provider, streams) = medium.channel("provider.invalid");
            let (shutdown, stopped) = oneshot::channel();
            let task = tokio::spawn(mount.serve_on(streams, async {
                let _ = stopped.await;
            }));
            let (session, runtime) = UiSession::<()>::new("inspector", "preview")
                .unwrap()
                .with_registry_directory(dir.path())
                .with_context("selected")
                .unwrap()
                .with_runtime_options(UiRuntimeOptions {
                    bytes_policy: Some(UiBytesPolicy::new(1024, ["image/png"])),
                    ..Default::default()
                })
                .unwrap();
            let active = UiDeliveryPlan::start_hosted(&mount, session, Router::new()).unwrap();
            let entry = list_sessions_in(dir.path()).unwrap().pop().unwrap();
            let other = UiSession::<()>::new("inspector", "preview")
                .unwrap()
                .with_registry_directory(dir.path())
                .with_context("other")
                .unwrap();
            let hidden = UiDeliveryPlan::start_hosted(&mount, other, Router::new()).unwrap();
            let (observer, incoming) = medium.channel("control.invalid");
            let service = SessionServer::unbound()
                .with_resolver(
                    agent_first_ui::SessionResolver::default().with_external(provider.clone()),
                )
                .with_sessions_directory(dir.path())
                .with_context_filter("selected")
                .on_streams(
                    "control.invalid",
                    incoming,
                    agent_first_ui::transport::memory_channel,
                )
                .unwrap();
            let lookup = service.entrances();
            let url = service.access_url().to_owned();
            let (stop, stopped) = oneshot::channel();
            let view = tokio::spawn(service.run(async {
                let _ = stopped.await;
            }));
            let control = UiControlClient::connect_with_dialer(&url, "observer", observer).unwrap();
            let mut sessions = control.subscribe_sessions();
            let visible = bound(sessions.wait_for(|items| !items.is_empty()))
                .await
                .unwrap()
                .clone();
            assert_eq!(visible.len(), 1);
            let m = visible[0].mount.as_ref().unwrap();
            let target = session_mount_url(
                &Url::parse(&url).unwrap(),
                UiSessionIsolation::Port,
                &m.mount_secret,
                m.mount_port,
            )
            .unwrap();
            let grant = lookup.dialer(&m.mount_secret).unwrap();
            assert!(lookup.dialer("wrong").is_none());
            let status = bound(agent_first_ui::transport::session_request(
                &*grant,
                &target.join("..").unwrap().join(&m.mount_secret).unwrap(),
                hyper::Method::GET,
                1024,
            ))
            .await
            .unwrap()
            .0;
            assert_eq!(status, 307);
            assert_eq!(visible[0].session_id, entry.session_id);
            let client = UiRuntimeClient::connect_with_dialer(
                &entry.endpoint.logical_url_secret().unwrap(),
                "console",
                UiParticipantRole::viewer(),
                Default::default(),
                provider.clone(),
            )
            .unwrap();
            let mut connection = client.subscribe_connection();
            live(&mut connection).await;
            for pass in 0..2 {
                if pass != 0 {
                    let before = provider.dials.load(Ordering::Relaxed);
                    client.reconnect().unwrap();
                    wait_until(|| provider.dials.load(Ordering::Relaxed) > before).await;
                    live(&mut connection).await;
                }
                let offer = runtime
                    .offer_bytes(
                        UiBytesSource::Memory(b"example".to_vec().into()),
                        "image/png",
                    )
                    .unwrap();
                let mut events = client.subscribe_events();
                runtime.send_message(UiAudience::All, &"ready").unwrap();
                let reference = offer.reference();
                let (_, bytes) = tokio::join!(
                    assert_message(&mut events, "ready"),
                    bound(client.read_bytes(&reference, 1, 3))
                );
                assert_eq!(bytes.unwrap().data.as_ref(), b"xam");
            }
            bound(control.end(&entry.session_id)).await.unwrap();
            bound(active.wait()).await.unwrap();
            wait_until(|| lookup.dialer(&m.mount_secret).is_none()).await;
            assert!(grant.dial(&target.origin()).await.is_err());
            assert_eq!(mount.session_count(), 1);
            drop(hidden);
            assert_eq!(mount.session_count(), 0);
            client.close();
            control.close();
            stop.send(()).unwrap();
            shutdown.send(()).unwrap();
            bound(view).await.unwrap().unwrap();
            bound(task).await.unwrap().unwrap();
        }
    }
    #[tokio::test]
    async fn private_mount_grants_follow_replacement_lapse_and_shutdown() {
        for expire in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let mount = UiMount::new("http://provider.invalid/").unwrap();
            let session = UiSession::<()>::new("inspector", "preview")
                .unwrap()
                .with_registry_directory(dir.path());
            let _active = UiDeliveryPlan::start_hosted(&mount, session, Router::new()).unwrap();
            let (observer, incoming) = Medium::Memory.channel("control.invalid");
            let policy = agent_first_ui::UiAttentionPolicy::never();
            let service = SessionServer::unbound()
                .with_resolver(
                    agent_first_ui::SessionResolver::default().with_external(observer.clone()),
                )
                .with_attention_policy(if expire {
                    policy
                        .with_idle_timeout(Duration::from_secs(2))
                        .with_grace_period(Duration::ZERO)
                } else {
                    policy
                })
                .with_sessions_directory(dir.path())
                .on_streams(
                    "control.invalid",
                    incoming,
                    agent_first_ui::transport::memory_channel,
                )
                .unwrap();
            let lookup = service.entrances();
            let url = service.access_url().to_owned();
            let (stop, stopped) = oneshot::channel();
            let view = tokio::spawn(service.run(async {
                let _ = stopped.await;
            }));
            let control = UiControlClient::connect_with_dialer(&url, "observer", observer).unwrap();
            let mut sessions = control.subscribe_sessions();
            let first = bound(sessions.wait_for(|v| !v.is_empty())).await.unwrap()[0]
                .mount
                .clone()
                .unwrap();
            let registration = agent_first_ui::list_sessions_in(dir.path())
                .unwrap()
                .pop()
                .unwrap();
            let (a, b) = tokio::join!(
                lookup.registration(&registration),
                lookup.registration(&registration)
            );
            let (url, dialer) = a.unwrap().unwrap();
            let (other_url, other) = b.unwrap().unwrap();
            assert_eq!(url, other_url);
            assert!(Arc::ptr_eq(&dialer, &other));
            assert!(Arc::ptr_eq(
                &dialer,
                &lookup.dialer(&first.mount_secret).unwrap()
            ));
            let path = std::fs::read_dir(dir.path())
                .unwrap()
                .flatten()
                .map(|e| e.path())
                .find(|p| p.extension().is_some_and(|e| e == "json"))
                .unwrap();
            let mut entry: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            entry["registration_id"] = "replacement".into();
            std::fs::write(path, serde_json::to_vec(&entry).unwrap()).unwrap();
            let next = bound(sessions.wait_for(|v| {
                v.first()
                    .and_then(|item| item.mount.as_ref())
                    .is_some_and(|m| m.mount_secret != first.mount_secret)
            }))
            .await
            .unwrap()[0]
                .mount
                .clone()
                .unwrap();
            assert!(lookup.registration(&registration).await.unwrap().is_none());
            assert!(lookup.dialer(&first.mount_secret).is_none());
            assert!(lookup.dialer(&next.mount_secret).is_some());
            if expire {
                wait_until(|| lookup.dialer(&next.mount_secret).is_none()).await;
            }
            stop.send(()).unwrap();
            bound(view).await.unwrap().unwrap();
            assert!(lookup.dialer(&next.mount_secret).is_none());
            control.close();
        }
    }

    #[tokio::test]
    async fn control_resolves_each_registration_even_with_the_same_authority() {
        use agent_first_ui::UiHostedTransport;
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let transport = UiHostedTransport::Unix {
            directory_path: dir.path().to_owned(),
        };
        let first = UiHost::hosted(&transport).unwrap();
        let second = UiHost::hosted(&transport).unwrap();
        let start = |mount: &UiMount| {
            let session = UiSession::<()>::new("inspector", "preview")
                .unwrap()
                .with_registry_directory(dir.path());
            UiDeliveryPlan::start_hosted(mount, session, Router::new()).unwrap()
        };
        let one = start(&first);
        let id = list_sessions_in(dir.path())
            .unwrap()
            .pop()
            .unwrap()
            .session_id;
        let two = start(&second);
        let three = start(&second);
        let (observer, incoming) = Medium::Memory.channel("control.invalid");
        let service = SessionServer::unbound()
            .with_resolver(agent_first_ui::SessionResolver::default().with_hosted(transport))
            .with_sessions_directory(dir.path())
            .on_streams(
                "control.invalid",
                incoming,
                agent_first_ui::transport::memory_channel,
            )
            .unwrap();
        let url = service.access_url().to_owned();
        let (stop, stopped) = oneshot::channel();
        let view = tokio::spawn(service.run(async {
            let _ = stopped.await;
        }));
        let control = UiControlClient::connect_with_dialer(&url, "observer", observer).unwrap();
        let mut sessions = control.subscribe_sessions();
        bound(sessions.wait_for(|items| items.len() == 3))
            .await
            .unwrap();
        bound(control.end(&id)).await.unwrap();
        bound(one.wait()).await.unwrap();
        assert_eq!(first.session_count(), 0);
        assert_eq!(second.session_count(), 2);
        drop((two, three));
        control.close();
        stop.send(()).unwrap();
        bound(view).await.unwrap().unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn unix_nodes_are_private_and_scoped_to_the_bound_instance() {
    use agent_first_ui::transport::{PrivateUnixDialer, PrivateUnixListener};
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("private");
    fs::create_dir(&directory).unwrap();
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(PrivateUnixListener::bind(&directory).is_err());
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
    let link = root.path().join("link");
    symlink(&directory, &link).unwrap();
    assert!(PrivateUnixListener::bind(&link).is_err());
    let long = root.path().join("a".repeat(120));
    fs::create_dir(&long).unwrap();
    fs::set_permissions(&long, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(PrivateUnixListener::check_directory(&long).is_err());
    let origin = Url::parse("http://reviewer.invalid/").unwrap().origin();
    fs::write(directory.join("file"), []).unwrap();
    for invalid in ["../escape", "/absolute", "file"] {
        assert!(PrivateUnixDialer::new(&directory, invalid, origin.clone()).is_err());
    }
    let mut listener = PrivateUnixListener::bind(&directory).unwrap();
    let path = directory.join(listener.node_slug());
    symlink(&path, directory.join("alias")).unwrap();
    assert!(PrivateUnixDialer::new(&directory, "alias", origin.clone()).is_err());
    let dialer = PrivateUnixDialer::new(&directory, listener.node_slug(), origin.clone()).unwrap();
    let other = Url::parse("http://other.invalid/").unwrap();
    assert!(matches!(
        dialer.dial(&other.origin()).await,
        Err(DialError::Rejected(_))
    ));
    let (client, accepted) =
        bound(async { tokio::join!(dialer.dial(&origin), listener.accept()) }).await;
    assert!(accepted.info.peer_addr.is_none());
    let mut server = accepted.stream;
    client.unwrap().write_all(b"ok").await.unwrap();
    let mut reply = [0; 2];
    bound(server.read_exact(&mut reply)).await.unwrap();
    assert_eq!(&reply, b"ok");
    fs::remove_file(&path).unwrap();
    let _replacement = tokio::net::UnixListener::bind(&path).unwrap();
    assert!(matches!(
        dialer.dial(&origin).await,
        Err(DialError::Rejected(_))
    ));
    drop(listener);
    assert!(path.exists());
    let clean = PrivateUnixListener::bind(&directory).unwrap();
    let node = directory.join(clean.node_slug());
    drop(clean);
    assert!(!node.exists());
}

#[tokio::test]
async fn bounded_requests_use_the_granted_stream_and_never_follow_redirects() {
    use agent_first_ui::transport::{memory_channel, session_request};
    let url = Url::parse("http://reviewer.invalid/resource?test=true").unwrap();
    let (dialer, mut listener) = memory_channel(url.origin());
    let mut exchange = async |reply: &'static [u8], limit: usize| {
        let serve = async {
            let mut stream = listener.accept().await.stream;
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await.unwrap());
            }
            assert!(request.starts_with(b"GET /resource?test=true HTTP/1.1\r\n"));
            stream.write_all(reply).await.unwrap();
            stream.shutdown().await.unwrap();
        };
        tokio::join!(
            serve,
            session_request(&*dialer, &url, hyper::Method::GET, limit)
        )
        .1
    };
    const OK: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nyes";
    assert_eq!(bound(exchange(OK, 3)).await.unwrap().1, b"yes");
    assert_eq!(
        bound(exchange(OK, 2)).await.unwrap_err().kind(),
        agent_first_ui::UiErrorKind::TransportLimit
    );
    let moved = b"HTTP/1.1 302 Found\r\nLocation: /other\r\nContent-Length: 0\r\n\r\n";
    assert_eq!(bound(exchange(moved, 0)).await.unwrap().0, 302);
}

#[tokio::test]
async fn session_requests_preserve_dial_failures() {
    use agent_first_ui::{UiErrorKind, transport::session_request};
    struct Refuse(bool);
    impl Dialer for Refuse {
        fn dial<'a>(
            &'a self,
            _: &'a url::Origin,
        ) -> TransportFuture<'a, Result<TransportStream, DialError>> {
            Box::pin(async move {
                let error = io::ErrorKind::ConnectionAborted.into();
                Err(if self.0 {
                    DialError::Rejected(error)
                } else {
                    DialError::Transient(error)
                })
            })
        }
    }
    let url = Url::parse("http://inspector.invalid/").unwrap();
    for (rejected, expected) in [
        (true, UiErrorKind::EndpointDenied),
        (false, UiErrorKind::TransportUnavailable),
    ] {
        let failure = session_request(&Refuse(rejected), &url, hyper::Method::GET, 1)
            .await
            .unwrap_err();
        assert_eq!(failure.kind(), expected);
    }
}

#[test]
fn constructors_require_a_runtime() {
    use agent_first_ui::{UiErrorKind, UiHostedTransport};
    assert_eq!(
        UiHost::in_process().err().unwrap().kind(),
        UiErrorKind::RuntimeUnavailable
    );
    let transport = UiHostedTransport::Unix {
        directory_path: ".".into(),
    };
    assert_eq!(
        UiHost::hosted(&transport).err().unwrap().kind(),
        UiErrorKind::RuntimeUnavailable
    );
    let listener = Carrier::default()
        .bind((Ipv4Addr::LOCALHOST, 0).into())
        .unwrap();
    assert_eq!(
        UiHost::from_listener(listener).err().unwrap().kind(),
        UiErrorKind::RuntimeUnavailable
    );
}

#[tokio::test]
async fn admission_requires_a_live_instance_and_does_not_renew_it() {
    use agent_first_ui::{
        ResolveSession, SessionResolver, UiErrorKind, UiSessionEndpoint, list_sessions_in,
    };
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(UiHost::in_process().unwrap());
    let session = UiSession::<()>::new("reviewer", "console")
        .unwrap()
        .with_registry_directory(dir.path());
    let active = host
        .attach(
            session,
            Router::new(),
            UiExpiry::Idle(Duration::from_millis(600)),
        )
        .unwrap();
    let mut entry = list_sessions_in(dir.path()).unwrap().pop().unwrap();
    entry.owner_pid = 0;
    let local = SessionResolver::default().with_local(host.clone());
    let other = SessionResolver::default().with_local(Arc::new(UiHost::in_process().unwrap()));
    assert_eq!(
        other.resolve(&entry).err().unwrap().kind(),
        UiErrorKind::EndpointMismatch
    );
    let mut external = entry.clone();
    external.endpoint = UiSessionEndpoint::External {
        access_url_secret: "http://reviewer.invalid/".into(),
        window_url_secret: None,
    };
    assert_eq!(
        local.resolve(&external).err().unwrap().kind(),
        UiErrorKind::EndpointDenied
    );
    let carrier = Arc::new(Carrier::default());
    let network = SessionResolver::default().with_external(carrier);
    let dialer = network.resolve(&external).unwrap();
    assert!(matches!(
        dialer
            .dial(&Url::parse("http://other.invalid/").unwrap().origin())
            .await,
        Err(DialError::Rejected(_))
    ));
    for _ in 0..3 {
        local.resolve(&entry).unwrap();
        tokio::time::sleep(Duration::from_millis(240)).await;
    }
    assert!(active.access_token().is_expired());
    assert_eq!(
        local.resolve(&entry).err().unwrap().kind(),
        UiErrorKind::EndpointMismatch
    );
}

#[cfg(unix)]
#[tokio::test]
async fn carriers_withdraw_sessions_and_external_access_together() {
    use agent_first_ui::{UiHostedTransport, UiSecurityPolicy};
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let transport = UiHostedTransport::Unix {
        directory_path: dir.path().into(),
    };
    for host in [
        UiHost::bind_local().await.unwrap(),
        UiHost::in_process().unwrap(),
        UiHost::hosted(&transport).unwrap(),
    ] {
        let access = host.external_access(Router::new(), UiSecurityPolicy::isolated(), None);
        let cred = access.issue(UiExpiry::Never).unwrap();
        let session = UiSession::<()>::new("reviewer", "console")
            .unwrap()
            .with_registry_directory(dir.path());
        let active = host
            .attach(session, Router::new(), UiExpiry::Never)
            .unwrap();
        drop(host);
        assert!(active.access_token().is_revoked());
        assert!(!access.renew(cred.secret()));
        assert!(access.issue(UiExpiry::Never).is_err());
        bound(active.wait()).await.unwrap();
    }
}
