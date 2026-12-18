//! Per-registration endpoint admission. No ambient network fallback.
use crate::transport::{DialError, Dialer, TransportFuture, TransportStream};
use crate::{
    Error, Result, UiHost, UiHostedTransport, UiLaunchFile, UiSessionEndpoint, UiSessionEntry,
};
use std::sync::Arc;

/// A host may supply a resolver with its own admission policy.
pub trait ResolveSession: Send + Sync + 'static {
    fn resolve(&self, entry: &UiSessionEntry) -> Result<Arc<dyn Dialer>>;
}

/// Each carrier must be admitted independently. The default denies all three.
#[derive(Default, Clone)]
pub struct SessionResolver {
    hosted: Option<UiHostedTransport>,
    local: Option<Arc<UiHost>>,
    external: Option<Arc<dyn Dialer>>,
}

impl SessionResolver {
    /// Read the launcher's private transport. External access requires opt-in.
    pub fn from_env() -> Result<Self> {
        let hosted = UiLaunchFile::from_env()?.and_then(|f| f.hosted_transport);
        if let Some(required) = &hosted {
            required.check()?;
        }
        Ok(Self {
            hosted,
            ..Self::default()
        })
    }

    #[must_use]
    pub fn with_hosted(mut self, transport: UiHostedTransport) -> Self {
        self.hosted = Some(transport);
        self
    }
    #[must_use]
    pub fn with_local(mut self, host: Arc<UiHost>) -> Self {
        self.local = Some(host);
        self
    }
    #[cfg(all(feature = "template", feature = "cli"))]
    pub(crate) fn with_external_unless_hosted(self, dialer: Arc<dyn Dialer>) -> Self {
        if self.hosted.is_none() {
            self.with_external(dialer)
        } else {
            self
        }
    }

    #[must_use]
    pub fn with_external(mut self, dialer: Arc<dyn Dialer>) -> Self {
        self.external = Some(dialer);
        self
    }
}

impl ResolveSession for SessionResolver {
    fn resolve(&self, entry: &UiSessionEntry) -> Result<Arc<dyn Dialer>> {
        let endpoint = &entry.endpoint;
        let url = endpoint.logical_url_secret()?;
        match endpoint {
            UiSessionEndpoint::Memory { .. } => self
                .local
                .as_ref()
                .ok_or(Error::EndpointDenied)?
                .local_dialer(endpoint),
            UiSessionEndpoint::Unix { .. } => {
                endpoint.hosted_dialer(self.hosted.as_ref().ok_or(Error::EndpointDenied)?)
            }
            UiSessionEndpoint::External { .. } => Ok(Arc::new(External {
                origin: url::Url::parse(&url)
                    .map_err(|_| Error::EndpointInvalid)?
                    .origin(),
                dialer: self.external.clone().ok_or(Error::EndpointDenied)?,
            })),
        }
    }
}

struct External {
    origin: url::Origin,
    dialer: Arc<dyn Dialer>,
}
impl Dialer for External {
    fn dial<'a>(
        &'a self,
        destination: &'a url::Origin,
    ) -> TransportFuture<'a, std::result::Result<TransportStream, DialError>> {
        if destination != &self.origin {
            return Box::pin(async {
                Err(DialError::Rejected(
                    std::io::ErrorKind::PermissionDenied.into(),
                ))
            });
        }
        self.dialer.dial(destination)
    }
}
