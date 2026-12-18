//! Bounded streams for a mount owned by this process.
use super::*;
use tokio::sync::mpsc;

struct Incoming(mpsc::Receiver<AcceptedStream>);
struct Local {
    origin: url::Origin,
    incoming: mpsc::Sender<AcceptedStream>,
}

/// Create a bounded, in-process stream pair for one logical origin.
pub fn channel(origin: url::Origin) -> (std::sync::Arc<dyn Dialer>, Box<dyn Listener>) {
    let (incoming, receiver) = mpsc::channel(32);
    (
        std::sync::Arc::new(Local { origin, incoming }),
        Box::new(Incoming(receiver)),
    )
}

impl Listener for Incoming {
    fn accept(&mut self) -> TransportFuture<'_, AcceptedStream> {
        Box::pin(async move {
            match self.0.recv().await {
                Some(stream) => stream,
                None => std::future::pending().await,
            }
        })
    }
}

impl Dialer for Local {
    fn dial<'a>(
        &'a self,
        destination: &'a url::Origin,
    ) -> TransportFuture<'a, Result<TransportStream, DialError>> {
        Box::pin(async move {
            if destination != &self.origin {
                return Err(DialError::Rejected(io::ErrorKind::PermissionDenied.into()));
            }
            let slot = self
                .incoming
                .reserve()
                .await
                .map_err(|_| DialError::Rejected(io::ErrorKind::NotConnected.into()))?;
            let (client, server) = tokio::io::duplex(65536);
            slot.send(AcceptedStream {
                stream: Box::new(server),
                info: ConnectionInfo {
                    peer_addr: None,
                    metadata: None,
                },
            });
            Ok(Box::new(client) as TransportStream)
        })
    }
}
