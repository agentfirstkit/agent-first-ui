use std::fmt;
use std::io;
use std::path::PathBuf;

use crate::frontend::SAFE_MODE_HINT;

/// Where a page template's source came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiTemplateOrigin {
    /// A file the frontend override supplied.
    Override,
    /// The Provider's built-in fallback source.
    Fallback,
}

/// A local document validation finding with an RFC 6901 instance pointer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaFinding {
    pub code: String,
    pub pointer: String,
    pub message: String,
    pub hint: Option<String>,
}

impl std::fmt::Display for SchemaFinding {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} {}: {}",
            self.code, self.pointer, self.message
        )
    }
}

#[cfg(feature = "template")]
impl From<agent_first_data::schema::SchemaViolation> for SchemaFinding {
    fn from(finding: agent_first_data::schema::SchemaViolation) -> Self {
        Self {
            code: finding.code,
            pointer: finding.pointer,
            message: finding.message,
            hint: finding.hint,
        }
    }
}

/// An AFUI delivery or lifecycle error.
#[derive(Debug)]
pub enum Error {
    InvalidOperationAbout(&'static str),

    DuplicateOperationName(&'static str),

    UnregisteredOperationName(String),

    /// A value outside the portable filesystem slug contract.
    InvalidSlug {
        field: &'static str,
        value: String,
    },
    /// Text a person reads, such as a title, that is blank, longer than 2048
    /// bytes, or holds a control character.
    InvalidText {
        field: &'static str,
        value: String,
    },
    /// An opaque key that is empty, longer than 256 bytes, or holds
    /// whitespace or a control character.
    InvalidKey {
        field: &'static str,
        value: String,
    },
    /// More entries than a list may hold.
    TooMany {
        field: &'static str,
        limit: usize,
    },
    /// A name given twice where each must be unique.
    Duplicate {
        field: &'static str,
        value: String,
    },
    /// A reference to a name that was not declared.
    Undeclared {
        field: &'static str,
        value: String,
    },
    /// A document written for a contract version this build does not
    /// implement: `requires` is the version it was written for.
    ContractUnsupported {
        contract: &'static str,
        requires: crate::UiVersion,
        implemented: crate::UiVersion,
    },
    /// A session whose declaration is not the one its tool declared for its
    /// `(provider_slug, ui_kind_slug)`.
    DeclarationMismatch {
        provider_slug: String,
        ui_kind_slug: String,
    },
    /// A decision declaration, route or attribute the runtime refuses.
    ///
    /// Each carries the rule it broke: the identifier grammar a Provider id
    /// follows is not the one a route or an attribute name does.
    InvalidDecision {
        field: &'static str,
        value: String,
        rule: &'static str,
    },
    InvalidBaseUrl {
        value: String,
    },
    /// Carries no value: the URL rejected is an access URL, credential
    /// included, and `Debug` would print it.
    InvalidUpstreamUrl,
    /// A remote shell can proxy plain HTTP upstreams only. HTTPS remains a
    /// valid source for a local window, where the browser talks to it directly.
    UpstreamDeliveryRequiresHttp {
        mode: &'static str,
    },
    /// A host that cannot carry one origin per session.
    ///
    /// Every session becomes a name under this one, so it has to be a name
    /// something can be put *under*: an address literal has no subdomains, and a
    /// label longer than DNS allows would resolve nowhere and match no wildcard
    /// certificate.
    InvalidSessionOriginHost {
        value: String,
        reason: &'static str,
    },
    InvalidTtl,
    /// The launcher label is not Unicode, empty, too long, or contains controls.
    InvalidSessionContext,
    ConflictingSessionOrigins,
    /// The mode is a word other than `window`,
    /// `link`, or `hosted`.
    InvalidDeliveryMode {
        value: String,
    },
    /// Provider-owned application icon bytes that cannot be handed to a
    /// browser or desktop window as SVG.
    InvalidAppIcon {
        reason: &'static str,
    },
    /// The selected delivery is one this
    /// Provider does not offer.
    ///
    DeliveryModeNotOffered {
        requested: crate::UiDeliveryMode,
        offered: &'static [crate::UiDeliveryMode],
    },
    /// A session can expose at most one AFUI runtime.
    SessionRuntimeAlreadyAttached,
    /// A runtime was attached to a page whose CSP forbids same-origin
    /// connections.
    SessionRuntimeUnreachable,
    /// A runtime limit below the floor every session guarantees.
    InvalidSessionRuntimeCapacity,
    /// The session ended or its AFUI runtime was closed.
    SessionRuntimeClosed,
    /// The runtime refused an operation by its own rules: a limit, a key
    /// already bound to another audience, or bytes it cannot offer.
    SessionRuntimeRefused {
        code: String,
        message: String,
    },
    /// An in-process runtime operation could not take its bounded state lock.
    /// Only a poisoned lock lands here; retrying does not help a bad input.
    SessionRuntimeBusy,
    /// View input the session refuses: a message that fails the schemas, an
    /// extension function the catalog cannot take, or an asset that cannot be
    /// shown. `code` is the stable word naming the rule (for example
    /// `asset_name_invalid`); `message` says where.
    ViewInvalid {
        code: String,
        message: String,
    },
    /// An event or request was addressed to a participant that is not in the
    /// session's participant list.
    SessionRuntimeParticipantUnknown,
    /// An encoded ordered frame exceeded `max_frame_bytes`, or an unfragmented
    /// value exceeded `max_message_bytes`.
    SessionRuntimeFrameTooLarge {
        size_bytes: usize,
        max_bytes: usize,
    },
    /// This runtime was attached without a managed-blob policy.
    SessionRuntimeBlobsDisabled,
    /// Managed bytes exceeded the declared bound or used an undeclared type.
    SessionRuntimeBlobRejected {
        media_type: String,
        size_bytes: usize,
        max_bytes: u64,
    },
    /// A Provider value could not be encoded into an AFUI runtime frame.
    SessionRuntimeEncode(serde_json::Error),
    /// No LAN-reachable IPv4 address could be found to advertise for `link`
    /// delivery.
    LinkAddressUnavailable(io::Error),
    /// A pack's manifest, or the trust store, that could not be read as what it
    /// says it is.
    PackManifest {
        manifest: &'static str,
        message: String,
        findings: Vec<SchemaFinding>,
    },
    /// A pack that was named but has no directory.
    PackMissing {
        kind: &'static str,
        root: PathBuf,
    },
    /// A frontend that exists and is trusted, but that AFUI could not read.
    ///
    /// Never a quiet built-in page: a person looking at the Provider's own UI
    /// while believing they are looking at theirs is the one outcome this
    /// whole layer has to avoid, so the failure is loud and names the way out.
    FrontendUnreadable {
        provider_slug: String,
        ui_kind_slug: String,
        message: String,
    },
    /// A frontend written against a different version of the Provider's typed
    /// UI contract.
    FrontendIncompatible {
        provider_slug: String,
        ui_kind_slug: String,
        frontend_id: String,
        declared: crate::UiVersion,
        implemented: crate::UiVersion,
    },
    /// Markup an override may not supply, found inside a file whose name did
    /// not say it was code.
    FrontendScript {
        label: String,
        violation: &'static str,
    },
    /// A file name a pack may not supply, or may not reach.
    PackFileName {
        name: String,
        reason: &'static str,
    },
    /// A `UiPage` template failed to compile or render. `frontend_id` identifies
    /// the active override, if any. `origin` identifies the failing source.
    PageRender {
        frontend_id: Option<String>,
        template: String,
        /// The frontend-relative path of the failing template, when one was loaded.
        frontend_path: Option<String>,
        /// Which source supplied that template.
        origin: Option<UiTemplateOrigin>,
        detail: String,
    },
    /// A `UiPage` rendered, but left out something its own runtime depends
    /// on: a required element id, or the runtime marker missing or appearing
    /// more than once.
    PageIncomplete {
        frontend_id: Option<String>,
        what: String,
    },
    ConfigDirectoryUnavailable,
    LaunchFileInvalid(io::Error),
    AttentionConfigInvalid {
        path: PathBuf,
        source: Option<serde_json::Error>,
        findings: Vec<SchemaFinding>,
    },
    Random(io::Error),
    EndpointInvalid,
    EndpointDenied,
    EndpointMismatch,
    SessionCloseTimeout,
    TransportUnsupported,
    TransportUnavailable,
    TransportInterrupted,
    TransportLimit,
    RuntimeUnavailable,
    Io(io::Error),
    WindowBinaryNotFound,
    WindowLaunch {
        binary: String,
        source: io::Error,
    },
    WindowWait(io::Error),
    WindowPageNotReached,
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidOperationAbout(name) => {
                write!(formatter, "missing description for operation: {name}")
            }
            Self::DuplicateOperationName(name) => {
                write!(formatter, "operation is already registered: {name}")
            }
            Self::UnregisteredOperationName(name) => {
                write!(formatter, "operation is not registered: {name}")
            }
            Self::InvalidSlug { field, value } => {
                write!(formatter, "{field} {value:?} must be a valid path slug")
            }
            Self::InvalidText { field, value } => write!(
                formatter,
                "{field} `{value}` must be text that is not blank, at most 2048 bytes and \
                 without control characters"
            ),
            Self::InvalidKey { field, value } => write!(
                formatter,
                "{field} {value:?} must be non-empty, at most 256 bytes and without whitespace \
                 or control characters"
            ),
            Self::TooMany { field, limit } => {
                write!(formatter, "{field} holds more than {limit} entries")
            }
            Self::Duplicate { field, value } => {
                write!(formatter, "{field} `{value}` is given more than once")
            }
            Self::Undeclared { field, value } => {
                write!(
                    formatter,
                    "{field} `{value}` names nothing that is declared"
                )
            }
            Self::ContractUnsupported {
                contract,
                requires,
                implemented,
            } => write!(
                formatter,
                "the {contract} is written for version {requires}, and this build implements \
                 version {implemented}"
            ),
            Self::DeclarationMismatch {
                provider_slug,
                ui_kind_slug,
            } => write!(
                formatter,
                "the {provider_slug} {ui_kind_slug} session carries a declaration other than the one its \
                 tool manifest declares"
            ),
            Self::InvalidDecision { field, value, rule } => {
                write!(formatter, "{field} `{value}` {rule}")
            }
            Self::InvalidBaseUrl { value } => write!(
                formatter,
                "UI mount base URL `{value}` must be an absolute http:// URL with a host and no \
                 query or fragment, for example http://127.0.0.1:8080/ui/"
            ),
            Self::InvalidUpstreamUrl => write!(
                formatter,
                "announced UI upstream URL must be an absolute http:// or https:// URL with a \
                 host and no fragment"
            ),
            Self::UpstreamDeliveryRequiresHttp { mode } => write!(
                formatter,
                "`{mode}` delivery can proxy only an http:// upstream; use `window` for this \
                 https:// upstream or expose a private http:// source to AFUI"
            ),
            Self::InvalidSessionOriginHost { value, reason } => write!(
                formatter,
                "`{value}` cannot host one origin per session: {reason}; give a hostname that \
                 `*.<host>` resolves under, for example localhost"
            ),
            Self::ConflictingSessionOrigins => write!(
                formatter,
                "session-origin-host and session-origin-ports are mutually exclusive"
            ),
            Self::InvalidSessionContext => write!(
                formatter,
                "session context must contain 1–256 Unicode characters without control characters"
            ),
            Self::InvalidTtl => write!(
                formatter,
                "UI session TTL must be greater than zero and fit the platform clock"
            ),
            Self::InvalidDeliveryMode { value } => write!(
                formatter,
                "`{value}` is not a UI delivery mode; use one of `window`, `link`, `hosted`"
            ),
            Self::InvalidAppIcon { reason } => {
                write!(formatter, "invalid Provider application icon: {reason}")
            }
            Self::DeliveryModeNotOffered { requested, offered } => write!(
                formatter,
                "`{}` delivery is not offered here; this Provider offers {}",
                requested.as_str(),
                offered_modes(offered)
            ),
            Self::SessionRuntimeAlreadyAttached => {
                write!(formatter, "this UI session already has a runtime attached")
            }
            Self::SessionRuntimeUnreachable => write!(
                formatter,
                "this UI session has a runtime attached, but its page is served under a policy \
                 that forbids connecting back to the session; build the page policy with \
                 `UiPagePolicy::allow_runtime`"
            ),
            Self::InvalidSessionRuntimeCapacity => write!(
                formatter,
                "UI session runtime limits cannot be set below the floor every session guarantees"
            ),
            Self::SessionRuntimeClosed => write!(formatter, "the UI session runtime is closed"),
            Self::SessionRuntimeRefused { code, message } => {
                write!(
                    formatter,
                    "the UI session runtime refused it ({code}): {message}"
                )
            }
            Self::SessionRuntimeBusy => {
                write!(formatter, "the UI session runtime is busy")
            }
            Self::ViewInvalid { code, message } => {
                write!(formatter, "invalid View input ({code}): {message}")
            }
            Self::SessionRuntimeParticipantUnknown => {
                write!(formatter, "the UI session has no such participant")
            }
            Self::SessionRuntimeFrameTooLarge {
                size_bytes,
                max_bytes,
            } => write!(
                formatter,
                "UI session frame is {size_bytes} bytes, exceeding the {max_bytes}-byte limit"
            ),
            Self::SessionRuntimeBlobsDisabled => write!(
                formatter,
                "this UI session runtime has no managed-blob policy"
            ),
            Self::SessionRuntimeBlobRejected {
                media_type,
                size_bytes,
                max_bytes,
            } => write!(
                formatter,
                "UI session blob type `{media_type}` or its {size_bytes}-byte body is outside the declared {max_bytes}-byte policy"
            ),
            Self::SessionRuntimeEncode(error) => {
                write!(
                    formatter,
                    "could not encode UI session runtime value: {error}"
                )
            }
            Self::LinkAddressUnavailable(error) => write!(
                formatter,
                "could not find a LAN-reachable address to advertise for `link` delivery: \
                 {error}; `link` delivery is not available on this machine"
            ),
            Self::PackManifest {
                manifest,
                message,
                findings,
            } => {
                write!(formatter, "invalid {manifest}: {message}")?;
                for finding in findings {
                    write!(formatter, "; {finding}")?;
                }
                Ok(())
            }
            Self::PackMissing { kind, root } => {
                write!(formatter, "there is no {kind} at {}", root.display())
            }
            Self::FrontendUnreadable {
                provider_slug,
                ui_kind_slug,
                message,
            } => write!(
                formatter,
                "could not load the {provider_slug} {ui_kind_slug} frontend: {message}; the built-in UI \
                 was not quietly substituted"
            ),
            Self::FrontendIncompatible {
                provider_slug,
                ui_kind_slug,
                frontend_id,
                declared,
                implemented,
            } => write!(
                formatter,
                "{provider_slug} {ui_kind_slug} frontend `{frontend_id}` declares ui_api_version \
                 {declared}, but {provider_slug} implements {implemented}; the built-in UI was not \
                 quietly substituted"
            ),
            Self::FrontendScript { label, violation } => write!(
                formatter,
                "frontend file `{label}` contains forbidden JavaScript-capable content: \
                 {violation}; a Provider supplies the behaviour, a frontend supplies the page"
            ),
            Self::PackFileName { name, reason } => {
                write!(formatter, "a pack may not supply `{name}`: {reason}")
            }
            Self::PageRender {
                frontend_id,
                template,
                frontend_path,
                origin,
                detail,
            } => {
                match frontend_id {
                    Some(id) => write!(formatter, "frontend `{id}` could not render `{template}`")?,
                    None => write!(formatter, "could not render the built-in `{template}`")?,
                }
                match (frontend_path, origin) {
                    (Some(path), Some(UiTemplateOrigin::Override)) => {
                        write!(formatter, " (override file `{path}`)")?;
                    }
                    (Some(path), Some(UiTemplateOrigin::Fallback)) => {
                        write!(formatter, " (built-in fallback for `{path}`)")?;
                    }
                    _ => {}
                }
                write!(formatter, ": {detail}")
            }
            Self::PageIncomplete { frontend_id, what } => match frontend_id {
                Some(frontend_id) => {
                    write!(formatter, "frontend `{frontend_id}` is incomplete: {what}")
                }
                None => write!(formatter, "the built-in page is incomplete: {what}"),
            },
            Self::ConfigDirectoryUnavailable => {
                write!(
                    formatter,
                    "could not determine the system configuration directory"
                )
            }
            Self::LaunchFileInvalid(error) => {
                write!(formatter, "could not read the AFUI launch file: {error}")
            }
            Self::AttentionConfigInvalid {
                path,
                source,
                findings,
            } => {
                write!(
                    formatter,
                    "invalid AFUI attention config at `{}`",
                    path.display()
                )?;
                if let Some(source) = source {
                    write!(formatter, ": {source}")?;
                }
                for finding in findings {
                    write!(formatter, "; {finding}")?;
                }
                Ok(())
            }
            Self::Random(error) => write!(
                formatter,
                "could not generate secure UI credential: {error}"
            ),
            Self::EndpointInvalid => formatter.write_str("invalid session endpoint"),
            Self::EndpointDenied => formatter.write_str("session endpoint was not admitted"),
            Self::EndpointMismatch => {
                formatter.write_str("session endpoint identity does not match")
            }
            Self::TransportUnsupported => formatter.write_str("requested transport is unsupported"),
            Self::SessionCloseTimeout => {
                formatter.write_str("session close request timed out after 5 seconds")
            }
            Self::TransportUnavailable => {
                formatter.write_str("session transport is temporarily unavailable")
            }
            Self::TransportInterrupted => formatter.write_str("session transport was interrupted"),
            Self::TransportLimit => formatter.write_str("session transport limit exceeded"),
            Self::RuntimeUnavailable => formatter.write_str("a Tokio runtime is required"),
            Self::Io(error) => write!(formatter, "UI session I/O failed: {error}"),
            Self::WindowBinaryNotFound => write!(
                formatter,
                "could not find Chromium, Google Chrome, or Microsoft Edge"
            ),
            Self::WindowLaunch { binary, source } => {
                write!(
                    formatter,
                    "could not launch UI window with `{binary}`: {source}"
                )
            }
            Self::WindowPageNotReached => {
                write!(formatter, "UI window exited without reaching its page")
            }
            Self::WindowWait(error) => write!(formatter, "could not wait for UI window: {error}"),
        }
    }
}

/// Suggested by [`Error::hint`] for a window that could not be opened because
/// nothing on this machine can open one.
const BROWSER_HINT: &str = "Install a Chromium-family browser, or set `browser_binary_path` in AFUI's config.json \
                            to an explicit browser binary.";

/// What went wrong, classified — the axis a Provider maps into its own error
/// vocabulary.
///
/// A closed enum rather than a string. [`Error`]'s variants are AFUI's
/// business and change; this is the stable axis above them, and a Provider
/// translating AFUI's failures into its own codes is doing the right thing —
/// but it can only do that *completely* if the compiler can tell it when it
/// has missed one. A `&'static str` cannot be matched exhaustively, so a
/// caller is forced into a wildcard arm, which is where a classification added
/// later is mis-reported — a closed runtime and a missing browser both read as
/// "the frontend could not be read".
///
/// Deliberately not `#[non_exhaustive]`. Adding a classification *should*
/// stop a Provider's build until someone decides what it means to them —
/// that is the same promise the match below makes inside this crate.
///
/// [`as_str`](Self::as_str) and [`Display`](fmt::Display) give the stable
/// `snake_case` word for an error code built by prefixing:
/// `format!("myprovider_{}", error.kind())`. Those words carry no domain —
/// there is no "review", no "panel", no "payment" here — and the set is
/// written down in `docs/providers.md` and pinned by a test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UiErrorKind {
    /// An identifier, URL, TTL, or icon AFUI cannot accept.
    InvalidArgument,
    /// The specified delivery mode is unknown.
    DeliveryModeInvalid,
    /// A launcher context violates the opaque label bounds.
    SessionContextInvalid,
    /// The resolved delivery is one this Provider did not offer.
    DeliveryModeNotOffered,
    /// An `https://` upstream behind a delivery that proxies plain HTTP.
    UpstreamNotProxyable,
    /// No LAN-reachable address to advertise a `link` on.
    LinkAddressUnavailable,
    /// A second runtime, a zero capacity, or a page that cannot reach its
    /// runtime.
    RuntimeMisconfigured,
    /// The session or one of its requests has ended.
    RuntimeClosed,
    /// A bounded in-process runtime state lock was temporarily unavailable.
    RuntimeBusy,
    /// An encoded frame exceeded the session's frame or message bound.
    RuntimeFrameTooLarge,
    /// Offered bytes were not enabled, or violated their declared policy.
    RuntimeBlob,
    /// A runtime payload could not be encoded or decoded.
    RuntimePayload,
    /// The addressed participant is not currently in the session's participant list.
    RuntimeParticipantUnknown,
    /// A frontend that exists and is trusted but could not be read.
    FrontendUnreadable,
    /// A frontend written for a `ui_api_version` the Provider's own does not
    /// satisfy.
    FrontendIncompatible,
    /// A document written for a contract version this build does not
    /// implement, such as a tool manifest from a newer tool.
    ContractUnsupported,
    /// Markup or a file name an override may not supply.
    FrontendUnsafe,
    /// A template failed to compile or render.
    PageRender,
    /// A rendered page is missing an element id or its runtime marker.
    PageIncomplete,
    /// AFUI's own configuration directory or attention config.
    ConfigUnreadable,
    /// No browser found, or one that would not launch.
    WindowUnavailable,
    /// Waiting on an open window failed.
    WindowWaitFailed,
    /// Invalid session endpoint.
    EndpointInvalid,
    /// Session endpoint was not admitted.
    EndpointDenied,
    /// Session endpoint identity does not match.
    EndpointMismatch,
    /// Requested transport is unsupported.
    TransportUnsupported,
    /// Session transport is temporarily unavailable.
    TransportUnavailable,
    /// Session transport was interrupted.
    TransportInterrupted,
    /// Session transport limit exceeded.
    TransportLimit,
    /// A tokio runtime is required.
    RuntimeUnavailable,
    /// Anything else AFUI could not read, write, or generate.
    Io,
}

impl UiErrorKind {
    /// The stable `snake_case` word, for a Provider building its own code out
    /// of this one.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidArgument => "invalid_argument",
            Self::DeliveryModeInvalid => "delivery_mode_invalid",
            Self::SessionContextInvalid => "session_context_invalid",
            Self::DeliveryModeNotOffered => "delivery_mode_not_offered",
            Self::UpstreamNotProxyable => "upstream_not_proxyable",
            Self::LinkAddressUnavailable => "link_address_unavailable",
            Self::RuntimeMisconfigured => "runtime_misconfigured",
            Self::RuntimeClosed => "runtime_closed",
            Self::RuntimeBusy => "runtime_busy",
            Self::RuntimeFrameTooLarge => "runtime_frame_too_large",
            Self::RuntimeBlob => "runtime_blob",
            Self::RuntimePayload => "runtime_payload",
            Self::RuntimeParticipantUnknown => "runtime_participant_unknown",
            Self::FrontendUnreadable => "frontend_unreadable",
            Self::FrontendIncompatible => "frontend_incompatible",
            Self::ContractUnsupported => "contract_unsupported",
            Self::FrontendUnsafe => "frontend_unsafe",
            Self::PageRender => "page_render",
            Self::PageIncomplete => "page_incomplete",
            Self::ConfigUnreadable => "config_unreadable",
            Self::WindowUnavailable => "window_unavailable",
            Self::WindowWaitFailed => "window_wait_failed",
            Self::EndpointInvalid => "endpoint_invalid",
            Self::EndpointDenied => "endpoint_denied",
            Self::EndpointMismatch => "endpoint_mismatch",
            Self::TransportUnsupported => "transport_unsupported",
            Self::TransportUnavailable => "transport_unavailable",
            Self::TransportInterrupted => "transport_interrupted",
            Self::TransportLimit => "transport_limit",
            Self::RuntimeUnavailable => "runtime_unavailable",
            Self::Io => "io",
        }
    }

    /// Every classification, so a caller — or a test — can walk the axis
    /// rather than keep a second copy of it.
    pub const ALL: &'static [Self] = &[
        Self::InvalidArgument,
        Self::DeliveryModeInvalid,
        Self::SessionContextInvalid,
        Self::DeliveryModeNotOffered,
        Self::UpstreamNotProxyable,
        Self::LinkAddressUnavailable,
        Self::RuntimeMisconfigured,
        Self::RuntimeClosed,
        Self::RuntimeBusy,
        Self::RuntimeFrameTooLarge,
        Self::RuntimeBlob,
        Self::RuntimePayload,
        Self::RuntimeParticipantUnknown,
        Self::FrontendUnreadable,
        Self::FrontendIncompatible,
        Self::ContractUnsupported,
        Self::FrontendUnsafe,
        Self::PageRender,
        Self::PageIncomplete,
        Self::ConfigUnreadable,
        Self::WindowUnavailable,
        Self::WindowWaitFailed,
        Self::EndpointInvalid,
        Self::EndpointDenied,
        Self::EndpointMismatch,
        Self::TransportUnsupported,
        Self::TransportUnavailable,
        Self::TransportInterrupted,
        Self::TransportLimit,
        Self::RuntimeUnavailable,
        Self::Io,
    ];
}

impl fmt::Display for UiErrorKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl Error {
    /// A stable, domain-free classification for this failure.
    ///
    /// Without this, a Provider maps every variant to its own code, and a new
    /// variant silently falls into whichever arm is last. This turns that into
    /// a prefix — a Provider maps
    /// [`UiErrorKind::FrontendUnreadable`] to `<provider>_frontend_unreadable`
    /// and stops caring which of several variants produced it — or into an
    /// exhaustive match that stops compiling when AFUI adds one.
    #[must_use]
    pub fn kind(&self) -> UiErrorKind {
        // No wildcard arm, deliberately: this is the compile-time half of the
        // promise. A new variant does not compile until someone decides what
        // it is classified as, and `tests/error_kinds.rs` is the other half —
        // it fails if that decision invents a code nobody wrote down.
        match self {
            Self::InvalidSlug { .. }
            | Self::InvalidText { .. }
            | Self::InvalidKey { .. }
            | Self::TooMany { .. }
            | Self::Duplicate { .. }
            | Self::Undeclared { .. }
            | Self::DeclarationMismatch { .. }
            | Self::InvalidDecision { .. }
            | Self::InvalidBaseUrl { .. }
            | Self::InvalidUpstreamUrl
            | Self::InvalidSessionOriginHost { .. }
            | Self::ConflictingSessionOrigins
            | Self::InvalidTtl
            | Self::InvalidAppIcon { .. }
            | Self::ViewInvalid { .. } => UiErrorKind::InvalidArgument,
            Self::InvalidDeliveryMode { .. } => UiErrorKind::DeliveryModeInvalid,
            Self::InvalidSessionContext => UiErrorKind::SessionContextInvalid,
            Self::DeliveryModeNotOffered { .. } => UiErrorKind::DeliveryModeNotOffered,
            Self::UpstreamDeliveryRequiresHttp { .. } => UiErrorKind::UpstreamNotProxyable,
            Self::LinkAddressUnavailable(_) => UiErrorKind::LinkAddressUnavailable,
            Self::SessionRuntimeAlreadyAttached
            | Self::InvalidSessionRuntimeCapacity
            | Self::SessionRuntimeUnreachable => UiErrorKind::RuntimeMisconfigured,
            Self::SessionRuntimeClosed => UiErrorKind::RuntimeClosed,
            Self::SessionRuntimeRefused { .. } => UiErrorKind::RuntimePayload,
            Self::SessionRuntimeBusy => UiErrorKind::RuntimeBusy,
            Self::SessionRuntimeParticipantUnknown => UiErrorKind::RuntimeParticipantUnknown,
            Self::SessionRuntimeFrameTooLarge { .. } => UiErrorKind::RuntimeFrameTooLarge,
            Self::SessionRuntimeBlobsDisabled | Self::SessionRuntimeBlobRejected { .. } => {
                UiErrorKind::RuntimeBlob
            }
            Self::SessionRuntimeEncode(_) => UiErrorKind::RuntimePayload,
            Self::PackManifest { .. } | Self::FrontendUnreadable { .. } => {
                UiErrorKind::FrontendUnreadable
            }
            Self::PackMissing { .. } => UiErrorKind::InvalidArgument,
            Self::FrontendIncompatible { .. } => UiErrorKind::FrontendIncompatible,
            Self::ContractUnsupported { .. } => UiErrorKind::ContractUnsupported,
            Self::FrontendScript { .. } | Self::PackFileName { .. } => UiErrorKind::FrontendUnsafe,
            Self::PageRender { .. } => UiErrorKind::PageRender,
            Self::PageIncomplete { .. } => UiErrorKind::PageIncomplete,
            Self::ConfigDirectoryUnavailable
            | Self::LaunchFileInvalid(_)
            | Self::AttentionConfigInvalid { .. } => UiErrorKind::ConfigUnreadable,
            Self::WindowBinaryNotFound | Self::WindowLaunch { .. } | Self::WindowPageNotReached => {
                UiErrorKind::WindowUnavailable
            }
            Self::WindowWait(_) => UiErrorKind::WindowWaitFailed,
            Self::InvalidOperationAbout(_)
            | Self::DuplicateOperationName(_)
            | Self::UnregisteredOperationName(_) => UiErrorKind::InvalidArgument,
            Self::EndpointInvalid => UiErrorKind::EndpointInvalid,
            Self::EndpointDenied => UiErrorKind::EndpointDenied,
            Self::EndpointMismatch => UiErrorKind::EndpointMismatch,
            Self::TransportUnsupported => UiErrorKind::TransportUnsupported,
            Self::SessionCloseTimeout | Self::TransportUnavailable => {
                UiErrorKind::TransportUnavailable
            }
            Self::TransportInterrupted => UiErrorKind::TransportInterrupted,
            Self::TransportLimit => UiErrorKind::TransportLimit,
            Self::RuntimeUnavailable => UiErrorKind::RuntimeUnavailable,
            Self::Random(_) | Self::Io(_) => UiErrorKind::Io,
        }
    }

    /// What a person can actually do about this, when there is something.
    ///
    /// Kept out of [`Display`](fmt::Display) rather than embedded in it. A
    /// caller that has a hint field of its own would otherwise print the same
    /// sentence twice — once inside the message, once beside it — and the only
    /// way out was a second conversion path that stripped it back off. Now the
    /// message says what happened and this says what to do, and a caller with
    /// nowhere to put a recovery action simply does not ask.
    #[must_use]
    pub fn hint(&self) -> Option<&'static str> {
        match self {
            // Only an override can be turned off; a built-in page that fails
            // to render is the Provider's own bug, and safe mode would change
            // nothing about it.
            Self::PageRender {
                frontend_id: Some(_),
                ..
            }
            | Self::PageIncomplete {
                frontend_id: Some(_),
                ..
            }
            | Self::PackManifest { .. }
            | Self::FrontendUnreadable { .. }
            | Self::FrontendIncompatible { .. }
            | Self::FrontendScript { .. }
            | Self::PackFileName { .. } => Some(SAFE_MODE_HINT),
            Self::WindowBinaryNotFound | Self::WindowLaunch { .. } | Self::WindowPageNotReached => {
                Some(BROWSER_HINT)
            }
            _ => None,
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidOperationAbout(_)
            | Self::DuplicateOperationName(_)
            | Self::UnregisteredOperationName(_) => None,
            Self::Random(error)
            | Self::Io(error)
            | Self::LaunchFileInvalid(error)
            | Self::WindowWait(error) => Some(error),
            Self::SessionRuntimeEncode(error) => Some(error),
            Self::AttentionConfigInvalid { source, .. } => source.as_ref().map(|error| error as _),
            Self::WindowLaunch { source, .. } => Some(source),
            Self::LinkAddressUnavailable(error) => Some(error),
            Self::InvalidSlug { .. }
            | Self::InvalidText { .. }
            | Self::InvalidKey { .. }
            | Self::TooMany { .. }
            | Self::Duplicate { .. }
            | Self::Undeclared { .. }
            | Self::ContractUnsupported { .. }
            | Self::DeclarationMismatch { .. }
            | Self::InvalidDecision { .. }
            | Self::InvalidBaseUrl { .. }
            | Self::InvalidUpstreamUrl
            | Self::UpstreamDeliveryRequiresHttp { .. }
            | Self::InvalidSessionOriginHost { .. }
            | Self::ConflictingSessionOrigins
            | Self::EndpointInvalid
            | Self::EndpointDenied
            | Self::EndpointMismatch
            | Self::TransportUnsupported
            | Self::SessionCloseTimeout
            | Self::TransportUnavailable
            | Self::TransportInterrupted
            | Self::TransportLimit
            | Self::RuntimeUnavailable
            | Self::InvalidTtl
            | Self::InvalidSessionContext
            | Self::InvalidDeliveryMode { .. }
            | Self::InvalidAppIcon { .. }
            | Self::DeliveryModeNotOffered { .. }
            | Self::SessionRuntimeAlreadyAttached
            | Self::SessionRuntimeUnreachable
            | Self::InvalidSessionRuntimeCapacity
            | Self::SessionRuntimeClosed
            | Self::SessionRuntimeRefused { .. }
            | Self::SessionRuntimeBusy
            | Self::ViewInvalid { .. }
            | Self::SessionRuntimeParticipantUnknown
            | Self::SessionRuntimeFrameTooLarge { .. }
            | Self::SessionRuntimeBlobsDisabled
            | Self::SessionRuntimeBlobRejected { .. }
            | Self::PackManifest { .. }
            | Self::PackMissing { .. }
            | Self::FrontendUnreadable { .. }
            | Self::FrontendIncompatible { .. }
            | Self::FrontendScript { .. }
            | Self::PackFileName { .. }
            | Self::PageRender { .. }
            | Self::PageIncomplete { .. }
            | Self::ConfigDirectoryUnavailable
            | Self::WindowBinaryNotFound
            | Self::WindowPageNotReached => None,
        }
    }
}

/// The deliveries a plan built without the `link` opt-in resolves within,
/// spelled the way a person types them. Built from the word list rather than
/// written out, so a refusal cannot name a mode that no longer parses.
fn offered_modes(modes: &[crate::UiDeliveryMode]) -> String {
    modes
        .iter()
        .map(|mode| format!("`{}`", mode.as_str()))
        .collect::<Vec<_>>()
        .join(", ")
}

impl From<io::Error> for Error {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

pub type Result<T> = std::result::Result<T, Error>;
