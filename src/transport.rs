//! Byte streams at the HTTP boundary. The application chooses the carrier;
//! AFUI retains the logical HTTP authority and applies its request policy.

#[cfg(feature = "web")]
mod memory;
#[cfg(feature = "web")]
pub use memory::channel as memory_channel;
use std::future::Future;
use std::io;
use std::pin::Pin;

use tokio::io::{AsyncRead, AsyncWrite};

pub trait TransportIo: AsyncRead + AsyncWrite + Send + Unpin + 'static {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin + 'static> TransportIo for T {}

pub type TransportStream = Box<dyn TransportIo>;
pub type TransportFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[cfg(feature = "web")]
pub use dial::{DialError, Dialer, TcpDialer};

#[cfg(feature = "web")]
mod dial {
    use super::*;

    /// Why an attempt to open a carrier failed.
    #[derive(Debug)]
    pub enum DialError {
        /// An attempt to the same destination may succeed later.
        Transient(io::Error),
        /// Local policy or configuration requires intervention.
        Rejected(io::Error),
    }

    impl std::fmt::Display for DialError {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::Transient(error) | Self::Rejected(error) => error.kind().fmt(formatter),
            }
        }
    }

    impl std::error::Error for DialError {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            match self {
                Self::Transient(error) | Self::Rejected(error) => Some(error),
            }
        }
    }

    pub trait Dialer: Send + Sync + 'static {
        /// Open a stream ready for HTTP. The destination contains only the
        /// logical origin. Dropping the future cancels the attempt.
        fn dial<'a>(
            &'a self,
            destination: &'a url::Origin,
        ) -> TransportFuture<'a, Result<TransportStream, DialError>>;
    }

    #[derive(Debug, Default)]
    pub struct TcpDialer;

    impl Dialer for TcpDialer {
        fn dial<'a>(
            &'a self,
            destination: &'a url::Origin,
        ) -> TransportFuture<'a, Result<TransportStream, DialError>> {
            Box::pin(async move {
                let url::Origin::Tuple(scheme, host, port) = destination else {
                    return Err(DialError::Rejected(io::ErrorKind::InvalidInput.into()));
                };
                if !matches!(scheme.as_str(), "http" | "ws") {
                    return Err(DialError::Rejected(io::ErrorKind::Unsupported.into()));
                }
                let stream = match host {
                    url::Host::Domain(name) => {
                        tokio::net::TcpStream::connect((name.as_str(), *port)).await
                    }
                    url::Host::Ipv4(ip) => tokio::net::TcpStream::connect((*ip, *port)).await,
                    url::Host::Ipv6(ip) => tokio::net::TcpStream::connect((*ip, *port)).await,
                }
                .map_err(DialError::Transient)?;
                Ok(Box::new(stream) as TransportStream)
            })
        }
    }
}

#[cfg(feature = "web")]
pub(crate) use listen::http_service;
#[cfg(feature = "web")]
pub use listen::{
    AcceptedStream, ConnectionInfo, IpListener, Listener, ListenerFactory, TcpListenerFactory,
};

#[cfg(feature = "web")]
mod session;
#[cfg(feature = "web")]
pub use session::{close_session, session_request};

#[cfg(feature = "web")]
mod listen {
    use super::*;
    use std::any::Any;
    use std::net::SocketAddr;
    use std::sync::Arc;

    /// Carrier-supplied connection information, available to HTTP handlers as a
    /// request extension on the accepting server.
    #[derive(Clone)]
    pub struct ConnectionInfo {
        pub peer_addr: Option<SocketAddr>,
        pub metadata: Option<Arc<dyn Any + Send + Sync>>,
    }

    pub struct AcceptedStream {
        pub stream: TransportStream,
        pub info: ConnectionInfo,
    }

    /// A source of HTTP streams. The host supplies the logical authority.
    pub trait Listener: Send + 'static {
        /// Yield a ready stream. Handle recoverable accept and handshake
        /// failures internally. This future may be cancelled during shutdown.
        fn accept(&mut self) -> TransportFuture<'_, AcceptedStream>;
    }

    /// A listener whose reserved IP address can be advertised to clients.
    pub trait IpListener: Listener {
        fn local_addr(&self) -> io::Result<SocketAddr>;
    }

    pub trait ListenerFactory: Send + Sync + 'static {
        /// Reserve the address before returning. Defer asynchronous work to
        /// accept. Dropping the listener releases the reservation.
        fn bind(&self, address: SocketAddr) -> io::Result<Box<dyn IpListener>>;
    }

    #[derive(Debug, Default)]
    pub struct TcpListenerFactory;

    impl ListenerFactory for TcpListenerFactory {
        fn bind(&self, address: SocketAddr) -> io::Result<Box<dyn IpListener>> {
            let listener = std::net::TcpListener::bind(address)?;
            listener.set_nonblocking(true)?;
            Ok(Box::new(tokio::net::TcpListener::from_std(listener)?))
        }
    }

    impl IpListener for tokio::net::TcpListener {
        fn local_addr(&self) -> io::Result<SocketAddr> {
            self.local_addr()
        }
    }

    impl Listener for tokio::net::TcpListener {
        fn accept(&mut self) -> TransportFuture<'_, AcceptedStream> {
            Box::pin(async {
                // Reuse the server's TCP accept retry and backoff policy.
                let (stream, peer_addr) = axum::serve::Listener::accept(self).await;
                AcceptedStream {
                    stream: Box::new(stream),
                    info: ConnectionInfo {
                        peer_addr: Some(peer_addr),
                        metadata: None,
                    },
                }
            })
        }
    }

    pub(crate) struct HttpListener(pub Box<dyn Listener>);

    impl axum::serve::Listener for HttpListener {
        type Io = TransportStream;
        type Addr = ListenAddress;

        async fn accept(&mut self) -> (Self::Io, Self::Addr) {
            let accepted = self.0.accept().await;
            (accepted.stream, ListenAddress::Peer(accepted.info))
        }

        fn local_addr(&self) -> io::Result<Self::Addr> {
            Ok(ListenAddress::Local)
        }
    }

    pub(crate) enum ListenAddress {
        Local,
        Peer(ConnectionInfo),
    }

    impl std::fmt::Debug for ListenAddress {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::Local => formatter.write_str("local"),
                Self::Peer(info) => info.peer_addr.fmt(formatter),
            }
        }
    }

    #[derive(Clone)]
    pub(crate) struct ConnectedPeer(ConnectionInfo);

    impl axum::extract::connect_info::Connected<axum::serve::IncomingStream<'_, HttpListener>>
        for ConnectedPeer
    {
        fn connect_info(stream: axum::serve::IncomingStream<'_, HttpListener>) -> Self {
            match stream.remote_addr() {
                ListenAddress::Peer(info) => Self(info.clone()),
                ListenAddress::Local => Self(ConnectionInfo {
                    peer_addr: None,
                    metadata: None,
                }),
            }
        }
    }

    async fn attach_connection_info(
        axum::extract::ConnectInfo(ConnectedPeer(info)): axum::extract::ConnectInfo<ConnectedPeer>,
        mut request: axum::extract::Request,
        next: axum::middleware::Next,
    ) -> axum::response::Response {
        request.extensions_mut().insert(info);
        next.run(request).await
    }

    pub(crate) fn http_service(
        listener: Box<dyn Listener>,
        app: axum::Router,
    ) -> (
        HttpListener,
        axum::extract::connect_info::IntoMakeServiceWithConnectInfo<axum::Router, ConnectedPeer>,
    ) {
        let app = app.layer(axum::middleware::from_fn(attach_connection_info));
        (
            HttpListener(listener),
            app.into_make_service_with_connect_info::<ConnectedPeer>(),
        )
    }
}

#[cfg(all(unix, feature = "web"))]
mod unix;
#[cfg(all(unix, feature = "web"))]
pub use unix::{PrivateUnixDialer, PrivateUnixListener};
