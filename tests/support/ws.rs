//! A small WebSocket client for tests, shaped as a message stream and sink.
//!
//! Tests include this file with `#[path]`; it is the only test-side code that
//! names the WebSocket library.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::pin::Pin;
use std::task::{Context, Poll};

use axum::http::StatusCode;
use futures_util::{Sink, Stream};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use yawc::frame::{Frame, OpCode};
use yawc::{Options, WebSocket, WebSocketError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Message {
    Text(String),
    Binary(Vec<u8>),
    Ping,
    Pong,
    Close,
}

impl Message {
    pub(crate) fn text(text: impl Into<String>) -> Self {
        Self::Text(text.into())
    }

    pub(crate) fn into_text(self) -> Result<String, Self> {
        match self {
            Self::Text(text) => Ok(text),
            other => Err(other),
        }
    }

    pub(crate) fn is_text(&self) -> bool {
        matches!(self, Self::Text(_))
    }
}

pub(crate) struct WebSocketStream<S = TcpStream> {
    inner: WebSocket<S>,
}

/// What the handshake answered. A handshake that did not switch protocols
/// fails before this exists.
pub(crate) struct Response;

impl Response {
    pub(crate) fn status(&self) -> StatusCode {
        StatusCode::SWITCHING_PROTOCOLS
    }
}

/// Shake hands over a connected stream without offering compression; the peer
/// may be a browser debugging endpoint rather than a session runtime.
pub(crate) async fn client_async(
    url: impl AsRef<str>,
    stream: TcpStream,
) -> Result<(WebSocketStream, Response), WebSocketError> {
    connect(url, stream, &[], false).await
}

/// The same, offering compression and sending extra request headers.
pub(crate) async fn client_with_headers(
    url: impl AsRef<str>,
    stream: TcpStream,
    headers: &[(&str, &str)],
) -> Result<(WebSocketStream, Response), WebSocketError> {
    connect(url, stream, headers, true).await
}

async fn connect(
    url: impl AsRef<str>,
    stream: TcpStream,
    headers: &[(&str, &str)],
    compress: bool,
) -> Result<(WebSocketStream, Response), WebSocketError> {
    let mut request = yawc::HttpRequest::builder();
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    // Large enough for a browser debugging protocol answer.
    let options = Options::default().with_limits(64 << 20, 128 << 20);
    let options = if compress {
        options.with_balanced_compression()
    } else {
        options
    };
    let inner = WebSocket::handshake_with_request(
        url.as_ref().parse().expect("a WebSocket URL"),
        stream,
        options,
        request,
    )
    .await?;
    Ok((WebSocketStream { inner }, Response))
}

impl<S: AsyncRead + AsyncWrite + Unpin> WebSocketStream<S> {
    pub(crate) fn new(inner: WebSocket<S>) -> Self {
        Self { inner }
    }

    pub(crate) async fn close(&mut self) -> Result<(), WebSocketError> {
        use futures_util::SinkExt;
        self.inner
            .send(Frame::close(yawc::close::CloseCode::Normal, b""))
            .await
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Stream for WebSocketStream<S> {
    type Item = Result<Message, WebSocketError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.inner.poll_next_frame(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(error)) if error.is_closed() => Poll::Ready(None),
            Poll::Ready(Err(error)) => Poll::Ready(Some(Err(error))),
            Poll::Ready(Ok(frame)) => Poll::Ready(Some(Ok(match frame.opcode() {
                OpCode::Text => {
                    Message::Text(String::from_utf8_lossy(frame.payload()).into_owned())
                }
                OpCode::Binary => Message::Binary(frame.payload().to_vec()),
                OpCode::Ping => Message::Ping,
                OpCode::Pong => Message::Pong,
                OpCode::Close => Message::Close,
                OpCode::Continuation => Message::Binary(frame.payload().to_vec()),
            }))),
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Sink<Message> for WebSocketStream<S> {
    type Error = WebSocketError;

    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.inner).poll_ready(cx)
    }

    fn start_send(mut self: Pin<&mut Self>, message: Message) -> Result<(), Self::Error> {
        let frame = match message {
            Message::Text(text) => Frame::text(text.into_bytes()),
            Message::Binary(bytes) => Frame::binary(bytes),
            Message::Ping => Frame::ping(Vec::new()),
            Message::Pong => Frame::pong(Vec::new()),
            Message::Close => Frame::close(yawc::close::CloseCode::Normal, b""),
        };
        Pin::new(&mut self.inner).start_send(frame)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Pin::new(&mut self.inner).poll_close(cx)
    }
}

/// Accept one WebSocket upgrade on a connected stream, with compression on.
pub(crate) async fn accept_async(stream: TcpStream) -> WebSocketStream<yawc::HttpStream> {
    use std::sync::{Arc, Mutex};

    let (sender, receiver) = tokio::sync::oneshot::channel();
    let sender = Arc::new(Mutex::new(Some(sender)));
    let service =
        hyper::service::service_fn(move |mut request: hyper::Request<hyper::body::Incoming>| {
            let sender = Arc::clone(&sender);
            async move {
                let options = Options::default().with_balanced_compression();
                let (response, upgraded) = WebSocket::upgrade_with_options(&mut request, options)?;
                tokio::spawn(async move {
                    if let Ok(socket) = upgraded.await
                        && let Some(sender) = sender.lock().unwrap().take()
                    {
                        let _ = sender.send(socket);
                    }
                });
                Ok::<_, WebSocketError>(response)
            }
        });
    let connection = hyper::server::conn::http1::Builder::new()
        .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
        .with_upgrades();
    tokio::spawn(connection);
    WebSocketStream::new(receiver.await.expect("an upgraded socket"))
}

/// The `Sec-WebSocket-Extensions` the server answered a raw upgrade with, or
/// `None` when it answered with none. Spoken by hand so what the server
/// negotiated is read off the wire rather than assumed.
pub(crate) async fn negotiated_extensions(
    address: &str,
    host: &str,
    path: &str,
    extra_headers: &[(&str, &str)],
    offer_compression: bool,
) -> Option<String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut stream = TcpStream::connect(address).await.expect("connect");
    let mut request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n"
    );
    if offer_compression {
        request.push_str("Sec-WebSocket-Extensions: permessage-deflate\r\n");
    }
    for (name, value) in extra_headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await.expect("write");
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        let read = tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut byte))
            .await
            .expect("an upgrade answer")
            .expect("read");
        assert_eq!(read, 1, "connection closed before the answer ended");
        head.push(byte[0]);
    }
    let head = String::from_utf8(head).expect("utf-8 answer");
    assert!(head.starts_with("HTTP/1.1 101"), "not upgraded: {head}");
    head.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("sec-websocket-extensions")
            .then(|| value.trim().to_owned())
    })
}
