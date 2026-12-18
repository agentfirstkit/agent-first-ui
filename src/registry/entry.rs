use std::{fs, path::Path};

use serde::{Deserialize, Serialize};

use crate::UiSessionMetadata;

/// The route for a session. A private endpoint can only be opened relative
/// to the socket directory selected by its launcher.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "endpoint_kind", rename_all = "snake_case")]
pub enum UiSessionEndpoint {
    Memory {
        base_url: String,
        access_secret: String,
    },
    External {
        access_url_secret: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window_url_secret: Option<String>,
    },
    Unix {
        node_slug: String,
        device: u64,
        inode: u64,
        base_url: String,
        access_secret: String,
    },
}

impl std::fmt::Debug for UiSessionEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::External { .. } => "External(***)",
            Self::Memory { .. } => "Memory(***)",
            Self::Unix { .. } => "Unix(***)",
        })
    }
}

impl UiSessionEndpoint {
    /// Open only the transport selected by the launcher. The entry never
    /// supplies the directory and cannot opt itself into network access.
    pub(crate) fn hosted_dialer(
        &self,
        transport: &crate::UiHostedTransport,
    ) -> crate::Result<std::sync::Arc<dyn crate::transport::Dialer>> {
        match (self, transport) {
            #[cfg(unix)]
            (
                Self::Unix {
                    node_slug,
                    device,
                    inode,
                    ..
                },
                crate::UiHostedTransport::Unix { directory_path },
            ) => {
                let target = url::Url::parse(&self.logical_url_secret()?)
                    .map_err(|_| crate::Error::EndpointInvalid)?;
                let dialer = crate::transport::PrivateUnixDialer::new(
                    directory_path,
                    node_slug,
                    target.origin(),
                )
                .map_err(|error| match error.kind() {
                    std::io::ErrorKind::PermissionDenied => crate::Error::EndpointMismatch,
                    std::io::ErrorKind::InvalidInput => crate::Error::EndpointInvalid,
                    _ => crate::Error::TransportUnavailable,
                })?;
                if dialer.identity() != (*device, *inode) {
                    return Err(crate::Error::EndpointMismatch);
                }
                Ok(std::sync::Arc::new(dialer))
            }
            _ => Err(crate::Error::TransportUnsupported),
        }
    }

    /// A browser can open only an external endpoint.
    #[must_use]
    pub fn external_url_secret(&self) -> Option<&str> {
        match self {
            Self::External {
                access_url_secret, ..
            } => Some(access_url_secret),
            Self::Unix { .. } | Self::Memory { .. } => None,
        }
    }

    /// The private window credential must never be forwarded to a remote view.
    #[must_use]
    pub fn window_url_secret(&self) -> Option<&str> {
        match self {
            Self::External {
                access_url_secret,
                window_url_secret,
            } => Some(window_url_secret.as_deref().unwrap_or(access_url_secret)),
            Self::Unix { .. } | Self::Memory { .. } => None,
        }
    }

    /// Logical HTTP request target for use with the endpoint's scoped dialer.
    pub fn logical_url_secret(&self) -> crate::Result<String> {
        match self {
            Self::External {
                access_url_secret,
                window_url_secret,
            } => {
                let access = endpoint_url(access_url_secret, false)?;
                if let Some(window) = window_url_secret {
                    let without_fragment = window
                        .split_once('#')
                        .map_or(window.as_str(), |(url, _)| url);
                    if endpoint_url(without_fragment, false)?.origin() != access.origin() {
                        return Err(crate::Error::EndpointMismatch);
                    }
                }
                Ok(access_url_secret.clone())
            }
            Self::Memory {
                base_url,
                access_secret,
            }
            | Self::Unix {
                base_url,
                access_secret,
                ..
            } => {
                let invalid = || crate::Error::EndpointInvalid;
                if matches!(self, Self::Unix {node_slug,..} if !agent_first_data::is_valid_slug(node_slug))
                    || access_secret.len() != crate::access_token::SECRET_HEX_DIGITS
                    || !access_secret.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return Err(invalid());
                }
                if endpoint_url(base_url, true)?.as_str() != base_url {
                    return Err(invalid());
                }
                Ok(format!("{base_url}{access_secret}/"))
            }
        }
    }
}

/// One live registration. Reuse of a session ID creates a new registration.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiSessionEntry {
    pub session_id: String,
    pub provider_slug: String,
    pub ui_kind_slug: String,
    /// Provider-owned renderer and focus contract.
    pub declaration: Option<crate::UiSurfaceDeclaration>,
    /// What this session is about, in the Provider's own words — a table name,
    /// a case reference. Identity, not presentation: AFUI never parses it and
    /// never decides anything from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// Opaque, non-secret launcher ownership label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    /// Whether a person is being waited on, as opposed to a session someone
    /// merely watches.
    ///
    /// True automatically for every session whose completion type is not
    /// `()` — handing a value back is, by definition, waiting on whoever
    /// supplies it — and true as well for a `T = ()` session that called
    /// `UiSession::awaiting_person` because it is unmistakably waited on even
    /// though it has nothing to hand back. A Provider that forgets to declare
    /// the second case only under-reports; the automatic half can never claim
    /// a watched session is waiting on someone, so the direction this can get
    /// wrong is the safe one.
    pub waits_for_decision: bool,
    pub registration_id: String,
    #[serde(flatten)]
    pub endpoint: UiSessionEndpoint,
    /// When this session announced itself.
    ///
    /// Load-bearing: it is what puts a session where a person expects to find
    /// it. Somebody opens a terminal, works in it, and asks for a second
    /// interface — that one belongs *after* the terminal, because that is when
    /// it happened. Sorting by name instead would file it wherever its
    /// Provider's name falls in the alphabet, which is a fact about how
    /// programs are named and not about anything the person did.
    ///
    /// Set once when the entry is created and carried through every rewrite.
    /// Copying, restoring, or touching the file can change its modification
    /// time independently of the announcement.
    ///
    /// Wall clock rather than monotonic, because the readers are other
    /// processes and there is nothing for a monotonic instant to be relative
    /// to. A clock that jumps, or a clock too coarse to tell two
    /// announcements apart, falls back on the stable key below, so the order
    /// stays total either way.
    pub announced_at_epoch_ms: u64,
    /// The announcing process id, provided for information.
    pub owner_pid: u32,
    /// When a person last interacted with this surface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_input_epoch_ms: Option<u64>,
    /// If this session was restored from a previous session, its id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored_from: Option<String>,
}

impl std::fmt::Debug for UiSessionEntry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("UiSessionEntry")
            .field("session_id", &self.session_id)
            .field("provider_slug", &self.provider_slug)
            .field("ui_kind_slug", &self.ui_kind_slug)
            .field("declaration", &self.declaration)
            .field("subject", &self.subject)
            .field("context", &self.context)
            .field("waits_for_decision", &self.waits_for_decision)
            .field("registration_id", &self.registration_id)
            .field("endpoint", &self.endpoint)
            .field("announced_at_epoch_ms", &self.announced_at_epoch_ms)
            .field("owner_pid", &self.owner_pid)
            .field("last_input_epoch_ms", &self.last_input_epoch_ms)
            .field("restored_from", &self.restored_from)
            .finish()
    }
}

/// The one place a session's registry entry is built.
///
/// The cross-process listing, a direct link page and an announced upstream all
/// describe the same session; building the entry anywhere else is how they come
/// to disagree. `restored_from` is the session's own resolved answer, never
/// read from the launch file here.
pub(crate) fn session_entry(
    metadata: &UiSessionMetadata,
    subject: Option<String>,
    waits_for_decision: bool,
    access_url: &str,
    window_url: Option<&str>,
    restored_from: Option<String>,
) -> crate::Result<UiSessionEntry> {
    Ok(UiSessionEntry {
        session_id: metadata.session_id.as_str().to_owned(),
        provider_slug: metadata.provider_slug.clone(),
        ui_kind_slug: metadata.ui_kind_slug.clone(),
        declaration: metadata.declaration.clone(),
        subject,
        context: metadata.context.clone(),
        waits_for_decision,
        registration_id: crate::random::random_hex::<16>()?,
        endpoint: UiSessionEndpoint::External {
            access_url_secret: access_url.to_owned(),
            window_url_secret: window_url.map(str::to_owned),
        },
        announced_at_epoch_ms: crate::clock::epoch_millis(),
        owner_pid: std::process::id(),
        last_input_epoch_ms: None,
        restored_from,
    })
}

pub(super) fn read_entry(path: &Path) -> Option<UiSessionEntry> {
    let entry: UiSessionEntry = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    crate::identifier::validate_key("registration_id", &entry.registration_id).ok()?;
    entry.endpoint.logical_url_secret().ok()?;
    Some(entry)
}

/// Bases must survive appending a credential without changing the authority.
/// External upstreams also support HTTPS and credential-bearing queries.
pub(crate) fn endpoint_url(input: &str, base: bool) -> crate::Result<url::Url> {
    let invalid = crate::Error::EndpointInvalid;
    let url = url::Url::parse(input).map_err(|_| crate::Error::EndpointInvalid)?;
    let authority = input
        .split_once("://")
        .and_then(|(_, rest)| rest.split(['/', '?', '#']).next())
        .ok_or(crate::Error::EndpointInvalid)?;
    if authority.is_empty()
        || authority.contains('@')
        || !matches!(url.scheme(), "http" | "https")
        || url.fragment().is_some()
        || input
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
        || base
            && (url.scheme() != "http"
                || url.query().is_some()
                || !url.path().ends_with('/')
                || !authority.eq_ignore_ascii_case(url.authority()))
    {
        return Err(invalid);
    }
    Ok(url)
}
