//! Small, domain-agnostic primitives for handing a web UI to a person.
//!
//! AFUI owns delivery, lifetime, and the live session protocol. Providers own
//! their domain payload types, validation, presentation, and the meaning of a
//! completed result.

#![warn(unreachable_pub)]

// The doctest harness compiles these guides without adding them to the API
// docs. In the guides, use `no_run` for examples that start a UI or server,
// and `ignore` for fragments that depend on surrounding Provider code.
#[cfg(all(doctest, feature = "web"))]
#[doc = include_str!("../README.md")]
mod readme {}

#[cfg(all(doctest, feature = "web"))]
#[doc = include_str!("../docs/providers.md")]
mod provider_guide {}

#[cfg(feature = "web")]
pub mod api;
mod app_icon;
/// Views drawn from templates: input checked against the author's schema, then
/// rendered into view messages.
#[cfg(feature = "template")]
pub mod template;
/// The view model: catalog, message validation and view state, with synchronous binding and action handling.
pub mod view;

/// The floor a Provider's page stands on: the appearance AFUI's own runtime
/// decides, and the handful of rules that are wrong rather than plain when a
/// page forgets them. A stylesheet is a string, so it costs a build with no
/// server nothing to carry — and the tier that only renders a page still has
/// to be able to hand it out.
#[cfg(feature = "web")]
mod byte_range;
mod byte_source;
pub use byte_source::{UiByteRanges, UiBytesChunk, UiBytesGrowth, UiBytesReader, UiBytesSource};
mod bytes_ref;
pub use bytes_ref::UiBytesRef;
mod declaration;
#[cfg(feature = "cli")]
pub mod tool_describe;
pub mod tool_manifest;
#[cfg(feature = "cli")]
pub use tool_describe::{DESCRIBE_OUTPUT_LIMIT, DESCRIBE_TIMEOUT, describe_tool};
pub use tool_manifest::{
    FlagCase, FlagFormat, HostedTransports, LaunchParameter, ParameterChoice, SurfaceShape,
    ToolManifest, ToolSurfaceEntry,
};
/// Which of the three ways a session reaches a person. The word list is a
/// parse over three strings and one environment variable, so it costs nothing
/// to keep available in a build with no session at all — a Provider whose
/// human UI is a compiled-out option still has a `--mode` flag. The executor
/// underneath it needs a server, and stays behind `web`.
mod delivery;
mod error;
/// Validation for path slugs and protocol keys.
mod identifier;
pub use identifier::{validate_key, validate_slug};
/// Files beneath a directory, opened through a held handle and never through
/// a symlink: what serving a page's file and reading a pack share.
mod beneath;
/// Hands a URL to the system browser on the runtime's behalf; only a served
/// session has a page that could ask.
#[cfg(feature = "web")]
mod external;
mod frontend;
mod frontend_script;
/// Address discovery: which of this machine's addresses another device on
/// the same physical LAN can actually reach. A plain computation over
/// `std::net` — no port bound, no credential minted — so it costs nothing to
/// keep available in a build that has no session at all, and
/// [`delivery::UiDeliveryPlan::deliver`]'s `link` branch is only one caller
/// among any that need a LAN-reachable address for a reason of their own.
mod lan;
mod launch;
mod media;
/// Trusted directory packs: discovery, scope, trust, capture, per-file overlay
/// and safe mode for every directory a person puts beside something built in.
/// Frontends and view templates are its two kinds.
pub mod pack;

mod codes;
pub mod operations;
mod page_style;
#[cfg(unix)]
mod private_socket;
pub mod provider;
pub mod rows;
pub use provider::Payload as UiPayload;
mod participant;
pub use participant::{
    DEFAULT_UI_PARTICIPANT_GRACE, Outcome, UiAudience, UiParticipant, UiParticipants,
};
#[cfg(feature = "web")]
pub mod runtime_client;
pub mod snapshot;
/// The single module that calls the WebSocket library.
#[cfg(feature = "web")]
mod socket;
/// Themes: the colour roles and presentation parameters web stylesheets and
/// native hosts share, and the derivation of a whole palette from a few pinned
/// colours. Its own tier because the derivation engine is a build cost nothing
/// else pays for.
pub mod theme;
#[cfg(feature = "web")]
pub mod wire;
pub use declaration::{
    UiFocusDisposition, UiFocusDispositions, UiFocusValues, UiHostOffer, UiPanelDeclaration,
    UiParticipantRole, UiSessionId, UiSessionMetadata, UiSurfaceCardinality, UiSurfaceDeclaration,
};
/// The one version model: a contract's version and extensions, and the
/// judgement of what one side implements against what the other requires.
mod contract;
pub use contract::{
    TemplateContract, UiContract, UiContractMismatch, UiContractMissing, UiVersion,
};
/// What a session drawn with the View asks of whatever draws it.
mod view_set;
pub use view_set::UiViewMetadata;
/// The routes AFUI answers under every session's credential, as one list
/// in the tier with no server in it: the dispatch that answers them, the page
/// that references them, and a Provider that routes around them all read the
/// same constants.
mod reserved;

/// Whether a participant's surface is visible to a person.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiParticipantVisibility {
    #[default]
    Unknown,
    Visible,
    Hidden,
}

// Handing a UI to a person costs a server; keeping one honest does not.
//
// Everything under `session` binds a port, mints a credential, or launches a
// browser, and that is where axum and tokio come from. The guard and the
// frontend overlay above need neither, so a Provider that only has templates
// to check — in a build with its human UI compiled out — takes this
// crate without them.
#[cfg(feature = "web")]
mod access_token;
/// Declaring the delivery flag, reading it back, and getting the readiness
/// facts into an event: the half of handing over a UI that happens on the
/// command line, so a Provider's flags and readiness events read the same as
/// every other's.
#[cfg(feature = "cli")]
pub mod cli;
#[cfg(feature = "web")]
mod clock;
/// The complete AFUI command tree and its executor for embedding in another CLI.
#[cfg(all(feature = "web", feature = "template", feature = "cli"))]
pub mod commands;
#[cfg(feature = "web")]
mod context;
/// A decide page's controls, declared by the Provider and bound by the page
/// kernel to the session's request channel. Behind `page` because the binding
/// is data a page splices in, and needs no server to produce.
#[cfg(feature = "template")]
mod decision;
#[cfg(feature = "web")]
mod file_lease;
#[cfg(feature = "web")]
mod host;
/// Keeping a credential someone else issued from lapsing: the cadence, and the
/// shape of the credential itself. The call that renews it stays the
/// Provider's, because the endpoint it renews against is the Provider's.
#[cfg(feature = "web")]
mod lease;
/// Assembling a frontend's templates into a page: the escaping policy, the
/// render, the rendered-markup guard, and the element/runtime-marker
/// contract check. Orthogonal to `session` — it renders and checks a page,
/// it does not bind a port, so a build with a frontend but no server still
/// gets it.
#[cfg(feature = "template")]
mod page;
/// The building material for custom pages and AFUI's standard question page.
/// Available in `page` without a server, and in `session` for the built-in UI.
#[cfg(feature = "web")]
mod page_runtime;
mod private_file;
#[cfg(feature = "web")]
mod random;
#[cfg(feature = "web")]
mod registry;
#[cfg(feature = "web")]
mod resolver;
#[cfg(feature = "web")]
pub use resolver::{ResolveSession, SessionResolver};
/// The one versioned state/action/event protocol every first-party AFUI page
/// uses. Domain payloads remain Provider-owned; transport semantics do not.
#[cfg(feature = "web")]
mod runtime;
#[cfg(feature = "web")]
mod security;
/// The AFUI-owned remote page and streaming proxy used by direct `link`
/// delivery and by `afui host serve`.
#[cfg(feature = "web")]
mod serve;
/// The routes every Provider page serves, and the one bounded response shape a
/// page's own bytes travel back in. Behind `session` because both are routers
/// and responses; neither decides anything about what a page contains.
#[cfg(feature = "web")]
mod serving;
#[cfg(feature = "web")]
mod session;
#[cfg(feature = "web")]
mod session_protocol;

#[cfg(all(test, feature = "web"))]
mod session_transport;
/// One rendered page, handed to a person, waited on: resolve, render, policy,
/// routes, attach, deliver and wait in one call. Deliberately the last layer —
/// everything it does is reachable directly, and a page that does not fit this
/// shape should use the pieces instead of bending to it.
#[cfg(feature = "web")]
mod surface;
#[cfg(feature = "web")]
pub mod transport;
#[cfg(feature = "web")]
mod upstream;
#[cfg(feature = "web")]
mod window;

/// `AFUI_LAUNCH_FILE` and the legacy startup variables are process-wide,
/// so every unit test that points one at its own temp tree, or sets one to a
/// fixed value, takes this first. One lock for the whole crate rather than one
/// per module: the modules share the variables, so separate locks would not
/// serialise anything.
#[cfg(test)]
pub(crate) static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub use app_icon::UiAppIcon;
#[cfg(feature = "web")]
mod host_client;
pub use delivery::UiDeliveryMode;
pub use error::{Error, Result, SchemaFinding, UiErrorKind, UiTemplateOrigin};
pub use frontend::{
    FrontendLocation, FrontendManifest, SAFE_MODE_HINT, UiFrontend, parse_frontend_manifest,
};
pub use frontend_script::{reject_frontend_script, reject_rendered_script};
#[cfg(feature = "web")]
pub use host_client::{
    UiSessionControl, UiSessionIsolation, resolve_session_mount, session_control_url,
    session_mount_url,
};
pub use lan::primary_lan_ipv4;
#[cfg(feature = "web")]
pub use launch::UiLaunchFileHandle;
pub use launch::{LAUNCH_FILE_ENV, UiHostedTransport, UiLaunchFile, UiRestoreFile};
pub use operations::{UiApiInfo, UiFailure, UiFailureClass, UiFileResult, UiSessionContent};
pub use pack::global_afui_root;
pub use page_style::page_base_style_source;
pub use reserved::{APP_ICON_PATH, BASE_STYLE_PATH, SESSION_END_PATH, SESSION_SNAPSHOT_PATH};
pub use snapshot::{ProviderSnapshot, Relaunch, RestoreConfig, UiSnapshot, UiSnapshotDocument};

#[cfg(feature = "web")]
pub use access_token::{UiAccessToken, UiExpiry};
#[cfg(feature = "template")]
pub use decision::{DECISION_PENDING_DATASET_KEY, UiDecisions};
#[cfg(feature = "web")]
pub use delivery::{ActiveUiDelivery, ActiveUiUpstreamDelivery, UiDeliveryFacts, UiDeliveryPlan};
#[cfg(feature = "web")]
pub use host::{PRIVATE_PROVIDER_ORIGIN, UiHost, UiMount, UiMountAccess, UiMountCredential};
#[cfg(feature = "web")]
pub use lease::{UiCredentialLease, is_ui_credential};
#[cfg(feature = "template")]
pub use page::{
    UiJsonTemplateBuilder, UiPage, UiPageBuilder, UiPageEnvironment, UiPageFilterResult,
    UiPageSerializedValue, UiPageValue,
};
#[cfg(feature = "web")]
pub use page_runtime::page_kernel_source;
/// DOM controls and bounded row virtualization without a network client.
/// Defines the lexical binding `afuiWidgets` in trusted page scripts.
#[cfg(feature = "template")]
pub fn page_widgets_source() -> &'static str {
    include_str!("page_runtime/widgets.js")
}
#[cfg(feature = "web")]
pub use registry::{
    SessionChange, SessionEnding, UiSessionEndpoint, UiSessionEntry, find_session, find_session_in,
    global_sessions_directory, list_sessions, list_sessions_in, session_ending_in,
    sessions_directory, watch_sessions, watch_sessions_in,
};
#[cfg(feature = "web")]
pub use runtime::{
    MAX_UI_RUNTIME_MESSAGE_BYTES, UiIncoming, UiParticipantMessage, UiParticipantRefusal,
    UiParticipantRequest, UiParticipantValue, UiParticipantValues, UiRequest, UiRuntimeOptions,
    UiSessionRuntime, UiValueStats, UiWatchedKeys,
};
#[cfg(feature = "web")]
pub use security::{OriginDecision, UiCspNonce, UiPagePolicy, UiPageScript, UiSecurityPolicy};
#[cfg(feature = "web")]
pub use serve::{ServedSessions, SessionEntrances, SessionServer, UiAttentionPolicy};
#[cfg(feature = "web")]
pub use serving::{
    PAGE_ASSETS_PREFIX, PAGE_STYLESHEET_PATH, UiBytesPolicy, page_asset_routes, page_routes,
};
#[cfg(feature = "web")]
pub use session::{
    ActiveUiSession, UiCompletion, UiCompletionReservation, UiRenderer, UiSession, UiUrlDelivery,
};
#[cfg(feature = "web")]
pub use session_protocol::SessionLimits;
#[cfg(feature = "web")]
pub use session_protocol::bytes::UiBytesOffer;
#[cfg(feature = "web")]
pub use surface::{ActiveUiSurface, UiSurface, surface_page};
#[cfg(feature = "web")]
pub use upstream::{AnnouncedUiUpstream, UiUpstream};
#[cfg(feature = "web")]
pub use window::{UiWindow, UiWindowConfig};

#[cfg(feature = "template")]
mod schema;
#[cfg(any(feature = "web", feature = "template"))]
mod settings;
#[cfg(feature = "template")]
pub use schema::{generated_schema_registry, schema_registry};
#[cfg(any(feature = "web", feature = "template"))]
pub use settings::{AttentionConfig, Config as UiSettings};

/// Lock a mutex, continuing with the data if a panicking holder poisoned it:
/// every guarded state here is plain bookkeeping that stays consistent
/// between statements.
pub(crate) fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
