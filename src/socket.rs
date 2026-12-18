//! The one place that talks to the WebSocket library.
//!
//! The runtime, the native client and everything after them speak to a
//! [`Socket`]: server upgrade, client handshake, receive one message, send one,
//! close. Swapping the library means changing this file only.
//!
//! Compression is permessage-deflate with context takeover, offered by the
//! client and accepted by the server unless a session opts out. The WebSocket
//! library negotiates the extension and owns the resulting compression state.

#[cfg(feature = "web")]
use std::future::Future;

use bytes::Bytes;
use futures_util::SinkExt;
use tokio::io::{AsyncRead, AsyncWrite};
use yawc::close::CloseCode;
use yawc::frame::{Frame, OpCode};
use yawc::{Options, WebSocket};

/// An established socket could not send or receive a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SocketError;

/// One message received from the peer. The socket handles Ping and Pong.
#[derive(Debug)]
pub(crate) enum Incoming {
    /// A text message: the wire has none, so only its arrival is reported.
    Text,
    Binary(Bytes),
    /// Ping or Pong, counted as connection activity.
    Control,
    Close,
}

/// An established WebSocket.
pub(crate) struct Socket<S> {
    inner: WebSocket<S>,
}

fn options(max_message_bytes: usize, compress: bool) -> Options {
    // The library's payload limit is exclusive: a frame whose size reaches it
    // closes the connection, so allow one more than the largest message.
    let options = Options::default()
        .with_limits(max_message_bytes + 1, max_message_bytes * 2 + 2)
        .with_utf8();
    if compress {
        options.with_balanced_compression()
    } else {
        options.without_compression()
    }
}

impl<S> Socket<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    /// Wait for the next message. `None` once the connection is gone.
    pub(crate) async fn recv(&mut self) -> Option<Result<Incoming, SocketError>> {
        let frame = match self.inner.next_frame().await {
            Ok(frame) => frame,
            Err(error) if error.is_closed() => return None,
            Err(_) => return Some(Err(SocketError)),
        };
        Some(match frame.opcode() {
            OpCode::Text => Ok(Incoming::Text),
            OpCode::Binary => Ok(Incoming::Binary(frame.into_payload())),
            OpCode::Ping | OpCode::Pong => Ok(Incoming::Control),
            OpCode::Close => Ok(Incoming::Close),
            OpCode::Continuation => Err(SocketError),
        })
    }

    /// Send one binary message.
    pub(crate) async fn send_binary(&mut self, bytes: Bytes) -> Result<(), SocketError> {
        self.send_frame(Frame::binary(bytes)).await
    }

    /// Say goodbye. The result is ignored by callers: a peer that is already
    /// gone has nothing left to hear it.
    pub(crate) async fn close(&mut self) -> Result<(), SocketError> {
        self.send_frame(Frame::close(CloseCode::Normal, b"")).await
    }

    async fn send_frame(&mut self, frame: Frame) -> Result<(), SocketError> {
        self.inner.send(frame).await.map_err(|_| SocketError)
    }
}

pub(crate) type ClientStream = crate::transport::TransportStream;

/// Client handshake over a connected stream.
///
/// `origin` is sent as the `Origin` header; the session runtime refuses
/// cross-site upgrades.
pub(crate) async fn connect(
    url: url::Url,
    stream: ClientStream,
    origin: &str,
    max_message_bytes: usize,
    compress: bool,
) -> Result<Socket<ClientStream>, String> {
    let request = yawc::HttpRequest::builder().header("origin", origin);
    let inner = WebSocket::handshake_with_request(
        url,
        stream,
        options(max_message_bytes, compress),
        request,
    )
    .await
    .map_err(handshake_error)?;
    Ok(Socket { inner })
}

fn handshake_error(error: yawc::WebSocketError) -> String {
    use yawc::WebSocketError::*;

    // Handshake errors can contain redirect URLs or other peer-supplied text.
    // Only expose the status or a diagnostic supplied by the library itself.
    match error {
        InvalidStatusCode(status) => format!("WebSocket upgrade returned HTTP {status}"),
        Redirected { status_code, .. } => {
            format!("WebSocket upgrade was redirected (HTTP {status_code})")
        }
        IoError(error) => format!("WebSocket upgrade I/O error: {}", error.kind()),
        InvalidUpgradeHeader
        | InvalidConnectionHeader
        | ConnectionClosed
        | InvalidSecWebsocketVersion => error.to_string(),
        _ => "WebSocket upgrade failed".to_owned(),
    }
}

/// A server-side socket as `serve` receives it.
#[cfg(feature = "web")]
pub(crate) type ServerSocket = Socket<yawc::HttpStream>;

/// The upgrade request, extracted from the incoming HTTP request.
#[cfg(feature = "web")]
pub(crate) type Upgrade = yawc::IncomingUpgrade;

/// Accept an upgrade and run `serve` on the established socket.
#[cfg(feature = "web")]
pub(crate) fn accept<F, Fut>(
    upgrade: Upgrade,
    max_message_bytes: usize,
    compress: bool,
    serve: F,
) -> axum::response::Response
where
    F: FnOnce(ServerSocket) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    use axum::response::IntoResponse;

    match upgrade.upgrade(options(max_message_bytes, compress)) {
        Ok((response, upgraded)) => {
            tokio::spawn(async move {
                if let Ok(inner) = upgraded.await {
                    serve(Socket { inner }).await;
                }
            });
            response.into_response()
        }
        Err(_) => axum::http::StatusCode::BAD_REQUEST.into_response(),
    }
}
