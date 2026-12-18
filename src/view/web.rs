//! A view bound to a live session: the renderer a session is delivered with,
//! the replay a viewer that starts over is handed, and what viewers send back.

use super::{
    EditOutcome as Taken, ViewActionProgress, ViewActionReply, ViewBinding as Panel, ViewFault,
};
use crate::codes;
use crate::view::edits::{ViewEdit, canonical};
use crate::view::state::{Applier, ViewState};
use crate::view::validate::{afui_catalog, afui_catalog_v1, validate_resolved, view_invalid};
use crate::view::{message, schema};
use crate::{
    Outcome, UiCompletion, UiFrontend, UiPage, UiPagePolicy, UiPageScript, UiSession,
    UiSessionRuntime, page_routes,
};
use axum::{http::header, routing::get};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

/// The frontend API version a View session's page implements unless its [`ViewOptions`] say
/// otherwise. A Provider with an API of its own names its own version instead; one that
/// builds a [`crate::UiFrontend`] for a View session without options uses this one.
pub const DEFAULT_UI_API_VERSION: crate::UiVersion = crate::UiVersion::new(1, 0);

mod hosted;
#[path = "renderer.rs"]
mod renderer;
pub use hosted::ViewPanel;
use renderer::{DEFAULT_VIEW_LABELS, default_renderer_labels, renderer_source};

/// The label keys the View catalog lists, with the placeholders each one's words take.
pub(crate) fn catalog_label_keys() -> &'static BTreeMap<String, BTreeSet<String>> {
    static KEYS: std::sync::OnceLock<BTreeMap<String, BTreeSet<String>>> =
        std::sync::OnceLock::new();
    KEYS.get_or_init(|| {
        let catalog = afui_catalog_v1().unwrap_or(Value::Null);
        catalog["labels"]["keys"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(key, entry)| {
                let placeholders = entry["placeholders"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                (key.clone(), placeholders)
            })
            .collect()
    })
}

/// A Provider's labels, each of which must be a key the catalog lists.
pub(super) fn check_label_overrides(labels: &BTreeMap<String, String>) -> crate::Result<()> {
    let known = catalog_label_keys();
    match labels.keys().find(|key| !known.contains_key(*key)) {
        Some(unknown) => Err(crate::Error::ViewInvalid {
            code: "label_unknown".to_owned(),
            message: format!("`{unknown}` is not a label key of the View catalog"),
        }),
        None => Ok(()),
    }
}

const RENDERER_STYLE: &str = include_str!("page.css");
const PAGE_ENTRY: &str = "templates/page.html.j2";
const RUNTIME_MARKER: &str = "<!-- afui:trusted-runtime -->";

/// One asset's file, for reading it again into a snapshot.
#[derive(Debug, Clone)]
struct AssetFile {
    directory: PathBuf,
    name: PathBuf,
    media_type: &'static str,
}

impl AssetFile {
    /// The bytes as a `data:` URL, bounded by the policy they were offered under.
    fn data_url(&self, policy: &crate::UiBytesPolicy) -> Option<String> {
        use base64::Engine as _;
        let bytes = policy.read(&self.directory, &self.name)?;
        Some(format!(
            "data:{};base64,{}",
            self.media_type,
            base64::engine::general_purpose::STANDARD.encode(bytes)
        ))
    }
}

type OfferedAssets = (
    BTreeMap<String, crate::UiBytesRef>,
    BTreeMap<String, AssetFile>,
    Vec<crate::UiBytesOffer>,
);

/// Offer each declared asset as bytes, under the runtime's own policy: the
/// same offer, and the same limits, as any bytes the session hands a viewer.
/// The media type is the one its extension names; the policy decides whether
/// that type, and that size, may be offered at all.
fn offer_assets(
    runtime: &UiSessionRuntime,
    root: &Path,
    assets: BTreeMap<String, PathBuf>,
) -> Result<OfferedAssets, crate::Error> {
    let refuse = |code: &str| renderer_refusal(code, &code.replace('_', " "));
    let mut references = BTreeMap::new();
    let mut files = BTreeMap::new();
    let mut offers = Vec::new();
    for (name, path) in assets {
        crate::validate_key("asset", &name).map_err(|_| refuse("asset_name_invalid"))?;
        let path = root.join(path);
        let (Some(directory), Some(file)) = (path.parent(), path.file_name()) else {
            return Err(refuse("asset_unreadable"));
        };
        let media_type =
            crate::serving::media_type_of(&path).ok_or_else(|| refuse("asset_format_invalid"))?;
        let offer = runtime
            .offer_file(directory, Path::new(file), media_type)
            .map_err(|error| match error {
                // The policy admits neither this media type nor this size.
                crate::Error::SessionRuntimeBlobRejected { .. } => refuse("asset_rejected"),
                crate::Error::SessionRuntimeRefused { .. } => refuse("asset_unreadable"),
                other => other,
            })?;
        references.insert(name.clone(), offer.reference());
        files.insert(
            name,
            AssetFile {
                directory: directory.to_owned(),
                name: PathBuf::from(file),
                media_type,
            },
        );
        offers.push(offer);
    }
    Ok((references, files, offers))
}

/// An opening message array projected through the same frontend as its shell, shown by one panel.
pub struct ViewProjection {
    /// The panel whose view the projected messages open.
    pub panel: String,
    pub entry: String,
    pub fallback: String,
    pub document: Value,
}

fn render_projection(
    frontend: &UiFrontend,
    entry: &str,
    fallback: &str,
    document: &impl Serialize,
) -> crate::Result<Vec<Value>> {
    UiPage::json_builder(frontend)
        .entry(entry)
        .fallback(fallback)
        .override_templates_under("templates", ".json.j2")?
        .render_as(document)
}

/// What belongs to drawing a session with View: the messages each panel starts
/// with, the catalog they are checked against, and where the renderer's page,
/// labels and assets come from.
///
/// Nothing about the session itself is here. Its provider, kind, subject,
/// context, declaration, focus, delivery and runtime limits are set on the
/// [`UiSession`] the renderer is built for, exactly as for a page.
pub struct ViewOptions {
    /// Local files by opaque key: each is offered as bytes under the
    /// runtime's [`crate::UiBytesPolicy`], and a URL property of `asset:<name>`
    /// — an Image, a Video or its poster, an AudioPlayer — loads it.
    pub assets: std::collections::BTreeMap<String, PathBuf>,
    /// Messages each panel shows from the start, by panel id: they are in the
    /// view before the page can connect, so a window that opens and closes at
    /// once still ends the session cleanly instead of failing the first
    /// [`ViewRenderer::send`]. A panel that is not declared is refused.
    pub messages: BTreeMap<String, Vec<Value>>,
    /// Additional opening messages rendered before the delivery starts.
    pub initial_projections: Vec<ViewProjection>,
    /// The frontend API version this renderer's page implements, defaulting
    /// to [`DEFAULT_UI_API_VERSION`]. A frontend override is used when its own satisfies it.
    pub ui_api_version: crate::UiVersion,
    /// Skip workspace and global frontend overrides.
    pub safe_mode: bool,
    /// Built-in SVG, overlaid by `assets/app-icon.svg`.
    pub app_icon_svg: Option<String>,
    /// Workspace that frontend overrides and relative asset paths resolve
    /// against, defaulting to the current directory.
    pub workspace_root: Option<PathBuf>,
    /// Where the global AFUI configuration is read from, for a host that
    /// serves sessions of several owners from one process. `None`: where the
    /// launch file or the machine default says, as for any Provider.
    pub config_directory: Option<PathBuf>,
    /// Frontend lookup kind, defaulting to the session's kind.
    pub frontend_kind: Option<String>,
    /// The Provider's wording of renderer labels, by the label keys of the
    /// View catalog; a key the catalog does not list is refused. They travel in
    /// the session's View metadata to every renderer of the session, each of
    /// which shows its own default for a key not here.
    pub labels: BTreeMap<String, String>,
}

impl Default for ViewOptions {
    fn default() -> Self {
        Self {
            assets: std::collections::BTreeMap::new(),
            messages: BTreeMap::new(),
            initial_projections: Vec::new(),
            ui_api_version: DEFAULT_UI_API_VERSION,
            safe_mode: false,
            app_icon_svg: None,
            workspace_root: None,
            config_directory: None,
            frontend_kind: None,
            labels: BTreeMap::new(),
        }
    }
}

use crate::view::{VIEW_CONTRACT, session_requires};

fn validate_frame(runtime: &UiSessionRuntime, message: &Value) -> crate::Result<()> {
    runtime.validate_message_size(message)
}

fn validate_batch_length(runtime: &UiSessionRuntime, frames: usize) -> crate::Result<()> {
    let max = runtime.max_ordered_backlog();
    if frames > max {
        return Err(crate::Error::SessionRuntimeRefused {
            code: crate::codes::LIMIT_EXCEEDED.code.to_owned(),
            message: format!(
                "the view batch contains {frames} frames, exceeding the {max}-frame backlog"
            ),
        });
    }
    Ok(())
}

fn validate_batch(runtime: &UiSessionRuntime, messages: &[Value]) -> crate::Result<()> {
    validate_batch_length(runtime, messages.len())?;
    for message in messages {
        validate_frame(runtime, message)?;
    }
    Ok(())
}

fn send_batch(
    runtime: &UiSessionRuntime,
    audience: crate::UiAudience,
    messages: &[Value],
) -> crate::Result<()> {
    for message in messages {
        runtime.send_message(audience.clone(), message)?;
    }
    Ok(())
}

/// What a replacement says about itself besides the view it carries: the revision of the
/// Provider's writes it is as of, and the number of the last edit of the viewer it is sent to
/// that is already in it.
#[derive(Clone, Copy)]
struct Stamp {
    revision: u64,
    edits: u64,
}

fn stamped_replace(stamp: Stamp, messages: Vec<Value>) -> Value {
    json!({"replace": {
        "revision": stamp.revision, "edits": stamp.edits,
        "messages": messages,
    }})
}

/// A view as the replacement that builds it from an empty one, which must be within the
/// session's encoded frame limit.
fn snapshot(runtime: &UiSessionRuntime, view: &ViewState, stamp: Stamp) -> crate::Result<Value> {
    let whole = stamped_replace(stamp, view.operations());
    validate_frame(runtime, &whole)?;
    Ok(whole)
}

/// Checks `messages` against the catalog and points their `asset:` images at the stored bodies.
fn prepare_messages(
    catalog: &schema::Catalog,
    messages: &[Value],
) -> Result<Vec<Value>, crate::Error> {
    if messages.is_empty() {
        return Ok(Vec::new());
    }
    validate_resolved(catalog, messages).map_err(view_invalid)?;
    Ok(messages.to_vec())
}

/// What the View renderer keeps for a session, shared by every handle on it.
struct Rendering {
    runtime: std::sync::Arc<UiSessionRuntime>,
    // Held so the offered bytes stay available for the session's life.
    _offers: Vec<crate::UiBytesOffer>,
    frontend: UiFrontend,
    // The session's assets: the byte offer each `asset:<name>` is, for the View metadata.
    assets: std::collections::BTreeMap<String, crate::UiBytesRef>,
    // Where each asset's bytes are, read again only into a snapshot.
    asset_files: std::collections::BTreeMap<String, AssetFile>,
    catalog: &'static schema::Catalog,
    // The Provider's wording of renderer labels, for the session's View metadata.
    labels: BTreeMap<String, String>,
    default_panel: String,
    views: std::sync::Arc<std::sync::Mutex<Views>>,
    // What the viewers ask, read by `recv`; the task feeding it also hands
    // every viewer that starts over its panel's view, and keeps each viewer's
    // edits, so that happens whether or not the Provider is receiving.
    inbox: std::sync::Arc<Inbox>,
    pump: tokio::task::AbortHandle,
    // Drops what a viewer left behind when the runtime says it has gone.
    departures: tokio::task::AbortHandle,
    // What the renderer's page is made of, ready for the session to mount.
    renderer_script: String,
    kernel_script: String,
    stylesheet: Option<Vec<u8>>,
    app_icon: Option<crate::UiAppIcon>,
}

impl Rendering {
    /// Every label as the web renderer shows it: the Provider's words, else its own.
    fn all_labels(&self) -> BTreeMap<String, String> {
        let mut labels = default_renderer_labels();
        labels.extend(self.labels.clone());
        labels
    }

    /// One label as the web renderer shows it.
    fn label(&self, key: &str) -> String {
        self.labels.get(key).cloned().unwrap_or_else(|| {
            DEFAULT_VIEW_LABELS
                .iter()
                .find(|(known, _)| *known == key)
                .map_or_default(|(_, words)| (*words).to_owned())
        })
    }
}

impl Drop for Rendering {
    fn drop(&mut self) {
        self.pump.abort();
        self.departures.abort();
    }
}

/// The view of each panel of a session, and which panel each viewer has mounted.
///
/// The runtime does not know panels. A viewer says which one it mounts in the
/// `viewer` payload of its hello, which the runtime hands over unread, and what a
/// panel shows reaches exactly the viewers that mounted it, each addressed by
/// its own identity.
#[derive(Default)]
struct Views {
    panels: BTreeMap<String, Panel>,
    mounted: BTreeMap<String, String>,
}

/// The panel a viewer mounts, with the default used for an unnamed panel.
fn mounts<'a>(role: &'a crate::UiParticipantRole, default_panel: &'a str) -> Option<&'a str> {
    match role {
        crate::UiParticipantRole::Viewer { panel, .. } => {
            Some(panel.as_deref().unwrap_or(default_panel))
        }
        crate::UiParticipantRole::Host(_) => None,
    }
}

/// The View half of a session: schema validation of every batch, the view of
/// each panel and its replay for a viewer that starts over, the actions,
/// renderer faults and edits viewers send back, and the
/// frontend overrides and assets of the renderer's own page.
///
/// It is also what a [`UiSession`] is delivered with, in place of a page: pass
/// a clone to [`crate::UiDeliveryPlan::start`] or [`crate::UiMount::attach`].
/// Everything else about the session — context, declaration, focus, delivery,
/// expiry, runtime limits — is the [`UiSession`]'s and means what it means for
/// a page.
///
/// Messages go out as ordered events to the viewers that mounted their panel,
/// and what the viewers do comes back through [`Self::recv`]. A viewer that
/// reconnects within the replay window is caught up by replay; one that fell
/// behind it is handed its panel's view whole. Neither needs the Provider's
/// attention.
#[derive(Clone)]
pub struct ViewRenderer {
    inner: std::sync::Arc<Rendering>,
}

/// An [`ViewRenderer`] and the delivery that put it in front of a person: the
/// Provider's handle on a live View session, ended by dropping it as dropping
/// the delivery would. Its outcome type is the [`UiSession`]'s.
pub struct ViewSession<T> {
    renderer: ViewRenderer,
    completion: UiCompletion<T>,
    facts: crate::UiDeliveryFacts,
    // The ending is awaited on its own task: it is what notices a window
    // closing or a link lapsing, and that has to happen while the Provider is
    // waiting in `recv`.
    ended: Option<tokio::sync::oneshot::Receiver<Result<Outcome<T>, crate::Error>>>,
    ending: tokio::task::AbortHandle,
}

/// What the pump hands [`ViewSession::recv`].
enum PumpItem {
    Request {
        request: crate::UiRequest,
        /// The panel's data model as the viewer has it, taken when the action came up behind
        /// every edit the viewer made before it.
        data_model: Value,
    },
    Edit {
        participant_id: String,
        panel: String,
        path: String,
        value: Value,
    },
    Fault(ViewFault),
    Refused(crate::UiParticipantRefusal),
}

/// What the pump has for [`ViewSession::recv`], in the order it came up.
///
/// An edit that the Provider has not yet heard is replaced by a later edit of the same viewer at
/// the same path, so a Provider that does not listen holds no more than the places viewers have
/// edited; a request is never replaced, and no edit moves past one. A fault is no more replaced
/// and passed than a request, except that a Provider that does not listen holds only the latest
/// of the faults that were not fatal.
#[derive(Default)]
struct Inbox {
    items: std::sync::Mutex<InboxItems>,
    arrived: tokio::sync::Notify,
}

#[derive(Default)]
struct InboxItems {
    queue: VecDeque<PumpItem>,
    closed: bool,
}

/// The most edits that wait, unheard, between two requests.
const UNHEARD_EDITS: usize = 4096;

/// The most faults that were not fatal that wait unheard.
const UNHEARD_FAULTS: usize = 256;

/// The most refused connections that wait unheard; a Provider that does not listen holds the
/// latest of them.
const UNHEARD_REFUSALS: usize = 256;

impl Inbox {
    fn push(&self, item: PumpItem) {
        if let Ok(mut held) = self.items.lock() {
            if let PumpItem::Edit {
                participant_id,
                panel,
                path,
                ..
            } = &item
            {
                let mut run = 0;
                let mut same = None;
                for (index, queued) in held.queue.iter().enumerate().rev() {
                    let PumpItem::Edit {
                        participant_id: other,
                        panel: other_panel,
                        path: other_path,
                        ..
                    } = queued
                    else {
                        break;
                    };
                    run += 1;
                    if other == participant_id && other_panel == panel && other_path == path {
                        same = Some(index);
                        break;
                    }
                }
                if let Some(index) = same {
                    held.queue.remove(index);
                } else if run >= UNHEARD_EDITS {
                    let first = held.queue.len() - run;
                    held.queue.remove(first);
                }
            }
            if matches!(&item, PumpItem::Fault(fault) if !fault.fatal) {
                let mild =
                    |queued: &PumpItem| matches!(queued, PumpItem::Fault(fault) if !fault.fatal);
                if held.queue.iter().filter(|queued| mild(queued)).count() >= UNHEARD_FAULTS
                    && let Some(oldest) = held.queue.iter().position(mild)
                {
                    held.queue.remove(oldest);
                }
            }
            if matches!(item, PumpItem::Refused(_)) {
                let refused = |queued: &PumpItem| matches!(queued, PumpItem::Refused(_));
                if held.queue.iter().filter(|queued| refused(queued)).count() >= UNHEARD_REFUSALS
                    && let Some(oldest) = held.queue.iter().position(refused)
                {
                    held.queue.remove(oldest);
                }
            }
            held.queue.push_back(item);
        }
        self.arrived.notify_waiters();
    }

    fn close(&self) {
        if let Ok(mut held) = self.items.lock() {
            held.closed = true;
        }
        self.arrived.notify_waiters();
    }

    /// The next item, or `None` once the pump has ended and nothing is left.
    async fn next(&self) -> Option<PumpItem> {
        loop {
            let notified = self.arrived.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut held = self.items.lock().ok()?;
                if let Some(item) = held.queue.pop_front() {
                    return Some(item);
                }
                if held.closed {
                    return None;
                }
            }
            notified.await;
        }
    }
}

/// One thing a viewer did that the Provider has to answer.
pub enum ViewEvent {
    /// An action from a component, as the renderer reported it.
    Action(ViewAction),
    /// A person changed a value in a panel's view. Nothing is asked of the Provider: the
    /// change is the viewer's own until the Provider writes it into the view, which is how
    /// what one person types comes to be shown to the others.
    Edit {
        /// The viewer that made the change.
        participant_id: String,
        /// The panel the viewer has mounted.
        panel: String,
        /// The place in the panel's data model, as a JSON Pointer.
        path: String,
        /// The value the person put there. When the Provider wrote below `path` after the
        /// person started typing, it is what is left once that part is taken out, and one
        /// event is sent for each piece.
        value: Value,
    },
    /// A renderer reported a condition of its own: content it could not draw, or a failure of
    /// its own. Nothing is asked of the Provider; `fatal` says whether the viewer can still see
    /// the view. It is heard after every edit the viewer made before it and before every action
    /// the viewer took after it.
    Fault(ViewFault),
    /// A connection was turned away before it was listed, because what it draws with cannot
    /// draw this session: its `view` version or an extension it lacks, or a panel the session
    /// does not declare. It was told which, in a code of its own, and does not reconnect. The
    /// person is told by the renderer that was refused; this is how the Provider hears of it.
    ParticipantRefused(crate::UiParticipantRefusal),
}

/// An action from one viewer, waiting for the Provider's verdict.
pub struct ViewAction {
    participant_id: String,
    panel: String,
    payload: Value,
    data_model: Value,
    call: hosted::Call,
}

impl ViewAction {
    /// Whether the request was cancelled.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.call.is_cancelled()
    }

    /// Observe cancellation while retaining the request handle.
    #[must_use]
    pub fn subscribe_cancellation(&self) -> tokio::sync::watch::Receiver<bool> {
        self.call.subscribe_cancellation()
    }

    /// Wait until the request is cancelled.
    pub async fn cancelled(&mut self) {
        self.call.cancelled().await;
    }

    /// The viewer that did it.
    #[must_use]
    pub fn participant_id(&self) -> &str {
        &self.participant_id
    }

    /// The panel whose view the viewer had mounted when it did this.
    #[must_use]
    pub fn panel(&self) -> &str {
        &self.panel
    }

    /// The `action` the renderer reported: its name, source component, time,
    /// optional user message, and resolved context.
    #[must_use]
    pub fn payload(&self) -> &Value {
        &self.payload
    }

    /// The panel's data model as the viewer has it: what the Provider wrote, with every edit
    /// the viewer made before this action laid over it. The session guarantees that, and
    /// refuses the viewer's action instead when it cannot.
    #[must_use]
    pub fn data_model(&self) -> &Value {
        &self.data_model
    }

    /// Send progress to the triggering viewer.
    pub fn progress(&self, update: &ViewActionProgress) -> crate::Result<()> {
        self.call.progress(update)
    }

    /// Accept with a reply directed to the triggering viewer.
    pub fn accept_with(self, reply: &ViewActionReply) -> crate::Result<()> {
        self.call.finish(reply)
    }

    /// Accept with a reply and wait for its bounded acknowledgement.
    pub async fn accept_with_before_session_end(
        self,
        reply: &ViewActionReply,
    ) -> crate::Result<()> {
        self.call.finish_before_session_end(reply).await
    }

    /// Accept the action; the page carries on.
    pub async fn accept(self) -> Result<(), crate::Error> {
        self.call.finish(&Value::Null)
    }

    /// Accept the action, then give the page a bounded chance to hear so
    /// before the session ends.
    pub async fn accept_before_session_end(self) -> Result<(), crate::Error> {
        self.call.finish_before_session_end(&Value::Null).await
    }

    /// Refuse the action. The page stays open and shows the refusal.
    pub async fn reject(self, failure: crate::UiFailure) -> Result<(), crate::Error> {
        self.call.fail(failure)
    }
}

/// Explicit session context for a provider mounted on a shared host.
pub struct ViewHostContext<'a> {
    pub host: &'a crate::UiMount,
    pub context: &'a str,
    pub registry_directory: &'a std::path::Path,
    pub restored_from: Option<String>,
    pub workspace_root: &'a std::path::Path,
    pub config_directory: Option<&'a std::path::Path>,
}

/// What mounting needs to know about the session an [`ViewRenderer`] is
/// delivered with.
pub(crate) struct ViewMountFacts<'a> {
    pub(crate) metadata: &'a crate::UiSessionMetadata,
    pub(crate) subject: Option<&'a str>,
    /// Whether the Provider chose a security policy for the session.
    pub(crate) policy_chosen: bool,
    /// Whether the Provider gave the session an icon of its own.
    pub(crate) has_app_icon: bool,
    pub(crate) runtime_attached: bool,
    /// The Provider's own snapshot callback, extended with the views.
    pub(crate) snapshot: Option<crate::snapshot::SnapshotFn>,
}

/// What an [`ViewRenderer`] contributes when its session is mounted.
pub(crate) struct ViewMount {
    pub(crate) router: axum::Router,
    pub(crate) policy: crate::UiSecurityPolicy,
    pub(crate) app_icon: Option<crate::UiAppIcon>,
    pub(crate) snapshot: crate::snapshot::SnapshotFn,
    /// Provider labels and assets for the session metadata.
    pub(crate) view: crate::UiViewMetadata,
}

fn renderer_refusal(code: &str, message: &str) -> crate::Error {
    crate::Error::ViewInvalid {
        code: code.to_owned(),
        message: message.to_owned(),
    }
}

fn declaration_contract_mismatch() -> crate::Error {
    renderer_refusal(
        "declaration_contract_mismatch",
        &format!(
            "a session drawn with View declares the render contract `{VIEW_CONTRACT}`, so a host can tell it can draw it"
        ),
    )
}

/// What a viewer is told when it asks something after it has left the session.
fn departed() -> crate::UiFailure {
    codes::PARTICIPANT_UNKNOWN.error("the viewer is no longer in the session")
}

/// A panel the session's declaration does not name has no view to show or to change.
fn panel_undeclared(panel: &str) -> crate::Error {
    renderer_refusal(
        codes::PANEL_UNDECLARED.code,
        &format!("the session declares no panel `{panel}`"),
    )
}

impl ViewRenderer {
    /// The runtime options a session drawn with View needs: gated, so a viewer
    /// that starts over is handed its panel's view whole before it hears
    /// anything else, and able to offer images. Raise limits on the returned value;
    /// they are the session's, like every other runtime option.
    #[must_use]
    pub fn runtime_options() -> crate::UiRuntimeOptions {
        crate::UiRuntimeOptions {
            gated: true,
            compress: true,
            bytes_policy: Some(crate::UiBytesPolicy::media()),
            ..crate::UiRuntimeOptions::default()
        }
    }

    /// A declaration of the panels the Provider offers, under the one type a
    /// host recognises as a session it can draw natively
    /// ([`VIEW_CONTRACT`]). Panels, titles and focus keys are the
    /// Provider's, as for a page; pass the result to
    /// [`UiSession::with_declaration`].
    #[must_use]
    pub fn declaration(
        default_panel: impl Into<String>,
        panels: Vec<crate::UiPanelDeclaration>,
    ) -> crate::UiSurfaceDeclaration {
        crate::view::declaration(default_panel, panels)
    }

    /// Build the renderer for `session`, whose runtime `runtime` is: the one
    /// [`UiSession::with_runtime_options`] returned, attached with
    /// [`Self::runtime_options`]. Nothing is shown until [`Self::send`].
    ///
    /// The session names its provider, kind and subject, so frontend lookup,
    /// the page title and the announced listing agree by construction. Whether
    /// its declaration, policy and runtime suit View is judged when the session
    /// is mounted with the renderer, once nothing about it can change.
    pub fn new<T: Send + 'static>(
        session: &UiSession<T>,
        runtime: std::sync::Arc<UiSessionRuntime>,
        options: ViewOptions,
    ) -> Result<Self, crate::Error> {
        Self::build(session, runtime, options, None)
    }

    pub(crate) fn build<T: Send + 'static>(
        session: &UiSession<T>,
        runtime: std::sync::Arc<UiSessionRuntime>,
        options: ViewOptions,
        notice: Option<&str>,
    ) -> Result<Self, crate::Error> {
        if !runtime.is_gated() {
            return Err(renderer_refusal(
                "runtime_not_gated",
                "a View session's runtime must be gated; attach it with `ViewRenderer::runtime_options`",
            ));
        }
        let ViewOptions {
            assets,
            messages,
            initial_projections,
            ui_api_version,
            safe_mode,
            app_icon_svg,
            workspace_root,
            config_directory,
            frontend_kind,
            labels: label_overrides,
        } = options;
        let metadata = session.metadata();
        let declaration = metadata
            .declaration
            .as_ref()
            .filter(|declaration| declaration.contract == VIEW_CONTRACT)
            .ok_or_else(declaration_contract_mismatch)?;
        let default_panel = declaration.default_panel.clone();
        let frontend_kind = frontend_kind.as_deref().unwrap_or(&metadata.ui_kind_slug);
        let root = match workspace_root {
            Some(root) => root,
            None => std::env::current_dir().map_err(crate::Error::Io)?,
        };
        let frontend = match &config_directory {
            Some(config_root) => UiFrontend::resolve_with_config_root(
                &root,
                &metadata.provider_slug,
                frontend_kind,
                ui_api_version,
                safe_mode,
                config_root,
            ),
            None => UiFrontend::resolve_with_safe_mode(
                &root,
                &metadata.provider_slug,
                frontend_kind,
                ui_api_version,
                safe_mode,
            ),
        }?;
        let mut opening = messages;
        for projection in initial_projections {
            opening
                .entry(projection.panel)
                .or_default()
                .extend(render_projection(
                    &frontend,
                    &projection.entry,
                    &projection.fallback,
                    &projection.document,
                )?);
        }
        let (asset_refs, asset_files, offers) = offer_assets(&runtime, &root, assets)?;
        let catalog = afui_catalog().map_err(view_invalid)?;
        check_label_overrides(&label_overrides)?;
        // The page carries this renderer's own words; the Provider's reach it, as every other
        // renderer, in the session's View metadata.
        let session_catalog = json!({
            "labels": default_renderer_labels(),
            "notice": notice,
            "implements": session_requires().to_json(),
        });
        let mut views = Views {
            panels: declaration
                .panels
                .iter()
                .map(|panel| (panel.id.clone(), Panel::new(panel.requests_focus.clone())))
                .collect(),
            mounted: BTreeMap::new(),
        };
        for (panel, messages) in opening {
            let held = views
                .panels
                .get_mut(&panel)
                .ok_or_else(|| panel_undeclared(&panel))?;
            let mut view = Applier::new(held.view.clone());
            for message in prepare_messages(catalog, &messages)? {
                view.apply(&message).map_err(view_invalid)?;
            }
            held.view = view.finish();
            Self::validate_replay_size(&runtime, &panel, &held.requests_focus, &held.view)?;
        }
        let views = std::sync::Arc::new(std::sync::Mutex::new(views));
        let app_icon = if app_icon_svg.is_some()
            || frontend
                .file(crate::app_icon::APP_ICON_ASSET_PATH)?
                .is_some()
        {
            Some(frontend.app_icon(app_icon_svg.as_deref().unwrap_or_default())?)
        } else {
            None
        };
        let stylesheet = frontend.file("style.css")?;
        let inbox = std::sync::Arc::new(Inbox::default());
        let pump = {
            let runtime = std::sync::Arc::clone(&runtime);
            let views = std::sync::Arc::clone(&views);
            let default_panel = default_panel.clone();
            let inbox = std::sync::Arc::clone(&inbox);
            tokio::spawn(async move {
                Self::pump(
                    runtime,
                    catalog,
                    views,
                    default_panel,
                    std::sync::Arc::clone(&inbox),
                )
                .await;
                inbox.close();
            })
            .abort_handle()
        };
        let departures = tokio::spawn(Self::forget_departed(
            runtime.subscribe_participants(),
            std::sync::Arc::clone(&views),
        ))
        .abort_handle();
        Ok(Self {
            inner: std::sync::Arc::new(Rendering {
                runtime,
                _offers: offers,
                frontend,
                assets: asset_refs,
                asset_files,
                catalog,
                labels: label_overrides,
                default_panel,
                views,
                inbox,
                pump,
                departures,
                renderer_script: renderer_source(&session_catalog),
                kernel_script: crate::page_kernel_source().to_owned(),
                stylesheet,
                app_icon,
            }),
        })
    }

    /// Judge the session this renderer is delivered with, and produce the
    /// page, policy, icon and snapshot it is mounted under.
    ///
    /// The renderer fixes the declaration's type and nothing else about it,
    /// and serves its own page, so a policy the Provider chose for a page of
    /// its own has nothing to apply to and is refused rather than ignored.
    pub(crate) fn mount(&self, facts: ViewMountFacts<'_>) -> Result<ViewMount, crate::Error> {
        let inner = &*self.inner;
        if !facts
            .metadata
            .declaration
            .as_ref()
            .is_some_and(|declaration| declaration.contract == VIEW_CONTRACT)
        {
            return Err(declaration_contract_mismatch());
        }
        if facts.policy_chosen {
            return Err(renderer_refusal(
                "security_policy_fixed",
                "a session drawn with View is served under the renderer's own security policy",
            ));
        }
        if !facts.runtime_attached {
            return Err(renderer_refusal(
                "runtime_not_attached",
                "a session drawn with View needs the runtime its renderer was built with",
            ));
        }
        let subject = facts.subject.unwrap_or("View");
        let has_app_icon = inner.app_icon.is_some() || facts.has_app_icon;
        let index = include_str!("page.html");
        let page = UiPage::builder(&inner.frontend)
            .entry(PAGE_ENTRY)
            .fallback(index)
            .requires_elements(&["app"])
            .runtime_marker(RUNTIME_MARKER)
            .runtime(Some(
                "<script src=\"runtime.js\"></script><script src=\"renderer.js\"></script>"
                    .to_owned(),
            ))
            .render(&json!({
                "title": subject,
                "provider_slug": &facts.metadata.provider_slug,
                "ui_kind_slug": &facts.metadata.ui_kind_slug,
                "labels": inner.all_labels(),
                "has_app_icon": has_app_icon,
                "has_style_override": inner.stylesheet.is_some(),
            }))?;
        let theme = inner
            .stylesheet
            .clone()
            .unwrap_or_else(|| RENDERER_STYLE.as_bytes().to_vec());
        let renderer = inner.renderer_script.clone();
        let kernel = inner.kernel_script.clone();
        let router = page_routes(page, theme, &inner.frontend)
            .route(
                "/renderer.css",
                get(|| async { ([(header::CONTENT_TYPE, "text/css")], RENDERER_STYLE) }),
            )
            .route(
                "/renderer.js",
                get(move || {
                    let js = renderer.clone();
                    async move { ([(header::CONTENT_TYPE, "text/javascript")], js) }
                }),
            )
            .route(
                "/runtime.js",
                get(move || {
                    let js = kernel.clone();
                    async move { ([(header::CONTENT_TYPE, "text/javascript")], js) }
                }),
            );
        let views = std::sync::Arc::clone(&inner.views);
        let asset_files = inner.asset_files.clone();
        let bytes_policy = inner.runtime.bytes_policy();
        let provider_snapshot = facts.snapshot;
        let snapshot: crate::snapshot::SnapshotFn = std::sync::Arc::new(move || {
            let mut packet = provider_snapshot.as_ref().map_or_default(|take| take());
            if let Ok(views) = views.lock() {
                let panels: Map<String, Value> = views
                    .panels
                    .iter()
                    .map(|(panel, held)| (panel.clone(), json!(held.view.operations())))
                    .collect();
                let mut data = packet.data.take().unwrap_or_else(|| json!({}));
                data["views"] = Value::Object(panels);
                // A snapshot outlives the session's offers, so each asset an
                // `asset:` reference names travels with it, inline.
                if let Some(policy) = &bytes_policy
                    && !asset_files.is_empty()
                {
                    data["assets"] = Value::Object(
                        asset_files
                            .iter()
                            .filter_map(|(name, file)| {
                                Some((name.clone(), json!(file.data_url(policy)?)))
                            })
                            .collect(),
                    );
                }
                packet.data = Some(data);
            }
            packet
        });
        Ok(ViewMount {
            view: crate::UiViewMetadata {
                labels: inner.labels.clone(),
                assets: inner.assets.clone(),
            },
            router,
            policy: UiPagePolicy::new(UiPageScript::SameOrigin)
                .allow_runtime()
                .allow_images()
                .allow_media()
                .into_security_policy(),
            app_icon: inner.app_icon.clone(),
            snapshot,
        })
    }

    #[must_use]
    pub fn frontend_id(&self) -> Option<&str> {
        self.inner.frontend.frontend_id()
    }

    /// The resolved frontend snapshot, also used by the session's page and assets.
    #[must_use]
    pub fn frontend(&self) -> &UiFrontend {
        &self.inner.frontend
    }

    /// Render a JSON message array through the session's frontend, validate it
    /// against the session catalog and send it to every viewer of `panel`.
    pub fn send_rendered(
        &self,
        panel: &str,
        entry: &str,
        fallback: &str,
        document: &impl Serialize,
    ) -> Result<(), crate::Error> {
        let messages = render_projection(self.frontend(), entry, fallback, document)?;
        self.send(panel, &messages)
    }

    /// The panel a session shows when a viewer names none: the declaration's `default_panel`.
    #[must_use]
    pub fn default_panel(&self) -> &str {
        &self.inner.default_panel
    }

    /// Show messages to every viewer that mounted `panel`, in order. Each is checked against
    /// the catalog first, must be within the session's encoded frame limit, and is applied on its own
    /// to the panel's view:
    /// it leaves a view a renderer can draw, so a view is built with its components rather than
    /// given them by a later message. Replacing the view whole, which also empties it, is the
    /// `replace` message. The other panels' views are not touched.
    ///
    /// A write to the data model is a write to what every viewer shares, and each viewer's
    /// edits give way to it by one rule: a write or a removal at the path of an edit, or above
    /// it, takes the edit; one below it takes that part of it; one elsewhere leaves it. Removing
    /// an array element also moves the edits of the elements after it down one index, so each
    /// stays with its element. A replacement is a write at the root, so it clears every viewer's
    /// edits in this panel.
    pub fn send(&self, panel: &str, messages: &[Value]) -> Result<(), crate::Error> {
        // Remembering and sending happen under one lock, so a viewer being
        // handed its view whole never sees a send land between the two.
        let mut guard = self
            .inner
            .views
            .lock()
            .map_err(|_| crate::Error::SessionRuntimeBusy)?;
        let views: &mut Views = &mut guard;
        let held = views
            .panels
            .get(panel)
            .ok_or_else(|| panel_undeclared(panel))?;
        let prepared = self.prepare(messages)?;
        if prepared.is_empty() {
            return Ok(());
        }
        validate_batch(&self.inner.runtime, &prepared)?;
        // Each message is applied to what the viewers show when it arrives, so each must leave a
        // view a renderer can draw.
        let projected = held.project(&prepared, view_invalid, |fault| panel_error(panel, fault))?;
        Self::validate_replay_size(
            &self.inner.runtime,
            panel,
            &held.requests_focus,
            &projected.view,
        )?;
        let viewers: Vec<String> = {
            let roster = self.inner.runtime.subscribe_participants();
            let roster = roster.borrow();
            views
                .mounted
                .iter()
                .filter(|(viewer, mounted)| {
                    mounted.as_str() == panel
                        && roster
                            .get(viewer.as_str())
                            .and_then(|viewer| mounts(&viewer.role, &self.inner.default_panel))
                            == Some(panel)
                })
                .map(|(viewer, _)| viewer.clone())
                .collect()
        };
        // The writes get their numbers, which go out with them so that a viewer can say, with
        // each edit, which of them it had when it made it.
        let held = views
            .panels
            .get_mut(panel)
            .ok_or_else(|| panel_undeclared(panel))?;
        let mut stamped = prepared;
        let mut lifted = BTreeSet::new();
        held.commit(projected, |index, revision, freed| {
            let message = &mut stamped[index];
            let key = if message.get("replace").is_some() {
                "replace"
            } else {
                "update_data_model"
            };
            message[key]["revision"] = json!(revision);
            lifted.extend(freed);
        });
        let mut gone = Vec::new();
        let mut outcome = Ok(());
        for viewer in viewers {
            let edits = held.seats.get(&viewer).map_or(0, |seat| seat.last_edit);
            let mut own = stamped.clone();
            for message in &mut own {
                if let Some(replace) = message.get_mut("replace") {
                    replace["edits"] = json!(edits);
                }
            }
            let mut sent = send_batch(
                &self.inner.runtime,
                crate::UiAudience::Participant(viewer.clone()),
                &own,
            );
            if sent.is_ok() && lifted.contains(&viewer) {
                let told = held.refusals_for(&viewer);
                if held
                    .seats
                    .get_mut(&viewer)
                    .is_some_and(|seat| seat.announce(&told))
                {
                    sent = send_batch(
                        &self.inner.runtime,
                        crate::UiAudience::Participant(viewer.clone()),
                        std::slice::from_ref(&told),
                    );
                }
            }
            match sent {
                // A viewer that left has no panel mounted any more.
                Err(crate::Error::SessionRuntimeParticipantUnknown) => gone.push(viewer),
                Err(error) => {
                    outcome = Err(error);
                    break;
                }
                Ok(()) => {}
            }
        }
        for viewer in gone {
            views.mounted.remove(&viewer);
        }
        outcome
    }

    fn validate_replay_size(
        runtime: &UiSessionRuntime,
        panel: &str,
        requests_focus: &[String],
        view: &ViewState,
    ) -> crate::Result<()> {
        view.validate_tree(panel, requests_focus)?;
        view.validate_table_sorts().map_err(view_invalid)?;
        let widest = Stamp {
            revision: u64::MAX,
            edits: u64::MAX,
        };
        snapshot(runtime, view, widest)?;
        Ok(())
    }

    fn prepare(&self, messages: &[Value]) -> Result<Vec<Value>, crate::Error> {
        prepare_messages(self.inner.catalog, messages)
    }

    /// Mount `participant_id` on the panel its hello names and hand it that panel's view as it
    /// stands now, with the edits it has made laid over, as a replacement: its first message
    /// opens the gate. Reading the hello, preparing the view and handing it over happen under
    /// one lock, so no send lands between.
    ///
    /// Every connection that reaches here was admitted, so the panel its hello names is one the
    /// session declares; a viewer whose hello says otherwise was refused before it was listed
    /// and has nothing to be handed.
    fn hand_over(
        runtime: &UiSessionRuntime,
        views: &std::sync::Mutex<Views>,
        default_panel: &str,
        participant_id: &str,
    ) -> Result<(), crate::Error> {
        let mut guard = views.lock().map_err(|_| crate::Error::SessionRuntimeBusy)?;
        let views: &mut Views = &mut guard;
        let roster = runtime.subscribe_participants();
        let panel = roster
            .borrow()
            .get(participant_id)
            .and_then(|viewer| mounts(&viewer.role, default_panel))
            .map(str::to_owned);
        let Some(panel) = panel else {
            views.mounted.remove(participant_id);
            return Ok(());
        };
        views
            .mounted
            .insert(participant_id.to_owned(), panel.clone());
        let held = views
            .panels
            .get_mut(&panel)
            .ok_or_else(|| panel_undeclared(&panel))?;
        let replay = held.replay(participant_id);
        let stamp = Stamp {
            revision: replay.revision,
            edits: replay.edits,
        };
        let first = snapshot(runtime, &replay.view, stamp)?;
        match runtime.start_participant(participant_id, &first) {
            Ok(()) => {}
            // The viewer left again before it could be started.
            Err(crate::Error::SessionRuntimeParticipantUnknown) => {
                views.mounted.remove(participant_id);
                return Ok(());
            }
            Err(error) => return Err(error),
        }
        let to = crate::UiAudience::Participant(participant_id.to_owned());
        // A viewer that starts over is told afresh which of its edits are refused.
        let refusals = views.panels.get_mut(&panel).and_then(|held| {
            let told = held.refusals_for(participant_id);
            let seat = held.seats.get_mut(participant_id)?;
            seat.told = None;
            seat.announce(&told).then_some(told)
        });
        let rest: Vec<Value> = refusals.into_iter().collect();
        match send_batch(runtime, to, &rest) {
            Err(crate::Error::SessionRuntimeParticipantUnknown) => Ok(()),
            result => result,
        }
    }

    /// Hand every viewer that starts over its panel's view, take the edits viewers report, and
    /// pass what they ask on to [`Self::recv`].
    async fn pump(
        runtime: std::sync::Arc<UiSessionRuntime>,
        catalog: &'static schema::Catalog,
        views: std::sync::Arc<std::sync::Mutex<Views>>,
        default_panel: String,
        inbox: std::sync::Arc<Inbox>,
    ) {
        loop {
            match runtime.recv().await {
                Ok(Some(crate::UiIncoming::Request(request))) => {
                    let participant_id = request.participant_id().to_owned();
                    // What a viewer asks is answered here when it is about a view that is not held
                    // for it, whether or not the Provider is receiving.
                    let verdict = views.lock().ok().and_then(|views| {
                        let panel = views.mounted.get(&participant_id)?;
                        let held = views.panels.get(panel)?;
                        // Everything the viewer edited before this action was taken before it,
                        // in the order the viewer sent them; the action is answered with that.
                        Some(
                            held.action_model(&participant_id)
                                .map_err(|error| crate::UiFailure::new(error.code, error.message)),
                        )
                    });
                    match verdict {
                        Some(Ok(data_model)) => inbox.push(PumpItem::Request {
                            request,
                            data_model,
                        }),
                        Some(Err(failure)) => {
                            let _ = request.fail(failure);
                        }
                        None => {
                            let _ = request.fail(departed());
                        }
                    }
                }
                Ok(Some(crate::UiIncoming::ParticipantRefused(refusal))) => {
                    inbox.push(PumpItem::Refused(refusal));
                }
                Ok(Some(crate::UiIncoming::ParticipantRestarted { participant_id }))
                | Ok(Some(crate::UiIncoming::ParticipantFellBehind { participant_id })) => {
                    if Self::hand_over(&runtime, &views, &default_panel, &participant_id).is_err() {
                        return;
                    }
                }
                Ok(Some(crate::UiIncoming::Message(message))) => {
                    Self::take_report(&runtime, catalog, &views, &inbox, &message);
                }
                Ok(None) | Err(_) => return,
            }
        }
    }

    /// Takes what a viewer reports: a fault goes to the Provider as it is, and an edit goes into
    /// the viewer's overlay, the viewer and the Provider being told how that went.
    fn take_report(
        runtime: &UiSessionRuntime,
        catalog: &schema::Catalog,
        views: &std::sync::Mutex<Views>,
        inbox: &Inbox,
        message: &crate::UiParticipantMessage,
    ) {
        let Ok(report) = message.payload::<Value>() else {
            return;
        };
        let viewer = message.participant_id();
        let Ok(mut guard) = views.lock() else {
            return;
        };
        let views: &mut Views = &mut guard;
        let Some(panel) = views.mounted.get(viewer).cloned() else {
            return;
        };
        if report.get("fault").is_some() {
            inbox.push(PumpItem::Fault(ViewFault::from_report(
                viewer, panel, &report,
            )));
            return;
        }
        let Some(held) = views.panels.get_mut(&panel) else {
            return;
        };
        match message::EditReport::parse(catalog, &report) {
            Ok(edit) => {
                let taken = held.take_edit(
                    viewer,
                    ViewEdit::new(&edit.path, edit.value),
                    edit.revision,
                    edit.number,
                );
                if let Taken::Kept(pieces) = taken {
                    for piece in pieces {
                        inbox.push(PumpItem::Edit {
                            participant_id: viewer.to_owned(),
                            panel: panel.clone(),
                            path: piece.path,
                            value: piece.value,
                        });
                    }
                }
            }
            Err(_) => {
                // A report that does not follow the protocol still names, if it can, the place
                // the person changed, and that place is refused like any other.
                let Some(path) = message::EditReport::path_of(&report) else {
                    return;
                };
                held.seats.entry(viewer.to_owned()).or_default().refuse(
                    &canonical(path),
                    "view_edit_invalid",
                    "The edit does not follow the view protocol",
                );
            }
        }
        // What the viewer is told changes only when what is refused changes; the message says
        // all of it, so a viewer never has to put pieces together.
        let told = held.refusals_for(viewer);
        let seat_changed = held
            .seats
            .get_mut(viewer)
            .is_some_and(|seat| seat.announce(&told));
        if seat_changed {
            let _ = runtime.send_message(crate::UiAudience::Participant(viewer.to_owned()), &told);
        }
    }

    /// Lets go of what a viewer left behind once the runtime no longer lists it: the panel it
    /// mounted and the edits that were waiting for the Provider to write them back.
    async fn forget_departed(
        mut roster: tokio::sync::watch::Receiver<crate::UiParticipants>,
        views: std::sync::Arc<std::sync::Mutex<Views>>,
    ) {
        while roster.changed().await.is_ok() {
            let Ok(mut views) = views.lock() else {
                return;
            };
            // Sample under the same lock as hand_over so cleanup cannot remove a newly mounted viewer.
            let present = roster.borrow_and_update();
            views
                .mounted
                .retain(|viewer, _| present.contains_key(viewer));
            for held in views.panels.values_mut() {
                held.seats.retain(|viewer, _| present.contains_key(viewer));
            }
        }
    }

    /// The panel a viewer has mounted, if it has one.
    fn panel_of(&self, participant_id: &str) -> Option<String> {
        self.inner
            .views
            .lock()
            .ok()?
            .mounted
            .get(participant_id)
            .cloned()
    }

    /// Reads a viewer's current model with their edits applied. Returns `None`
    /// when the viewer has no mounted panel. The result is a snapshot at the time
    /// of this call and can include edits that arrived after the last event read.
    pub fn viewer_model(&self, participant_id: &str) -> Option<Value> {
        let views = self.inner.views.lock().ok()?;
        let panel = views.mounted.get(participant_id)?;
        let held = views.panels.get(panel)?;
        Some(held.model_seen_by(participant_id))
    }

    /// The next thing a viewer did, or `None` once the session has ended.
    pub async fn recv(&self) -> Result<Option<ViewEvent>, crate::Error> {
        loop {
            let (call, data_model) = match self.inner.inbox.next().await {
                None => return Ok(None),
                Some(PumpItem::Edit {
                    participant_id,
                    panel,
                    path,
                    value,
                }) => {
                    return Ok(Some(ViewEvent::Edit {
                        participant_id,
                        panel,
                        path,
                        value,
                    }));
                }
                Some(PumpItem::Fault(fault)) => return Ok(Some(ViewEvent::Fault(fault))),
                Some(PumpItem::Refused(refusal)) => {
                    return Ok(Some(ViewEvent::ParticipantRefused(refusal)));
                }
                Some(PumpItem::Request {
                    request,
                    data_model,
                }) => (request, data_model),
            };
            let participant_id = call.participant_id().to_owned();
            let message = match call.payload::<Value>() {
                Ok(message) => message,
                Err(failure) => {
                    let _ignored = call.fail(failure);
                    continue;
                }
            };
            // An action is read as the protocol's own type before the Provider sees it.
            let Some(panel) = self.panel_of(&participant_id) else {
                let _ignored = call.fail(departed());
                continue;
            };
            if message::read_action(self.inner.catalog, &message).is_err() {
                let _ignored = call.fail(crate::UiFailure::new(
                    "view_renderer_message_invalid",
                    "the renderer message does not follow the view protocol",
                ));
                continue;
            }
            return Ok(Some(ViewEvent::Action(ViewAction {
                participant_id,
                panel,
                payload: message,
                data_model,
                call: hosted::Call::Web(call),
            })));
        }
    }
}

impl<T: Send + 'static> ViewSession<T> {
    /// Pair the renderer with the delivery its session was started with, and
    /// watch that delivery for its ending.
    pub fn new(renderer: ViewRenderer, delivery: crate::ActiveUiDelivery<T>) -> Self {
        let facts = delivery.facts();
        let completion = delivery.completion();
        let (report, ended) = tokio::sync::oneshot::channel();
        let ending = tokio::spawn(async move {
            let _ = report.send(delivery.wait().await);
        })
        .abort_handle();
        Self {
            renderer,
            completion,
            facts,
            ended: Some(ended),
            ending,
        }
    }

    #[must_use]
    pub fn facts(&self) -> crate::UiDeliveryFacts {
        self.facts.clone()
    }

    /// Settle the session with this action if it wins terminal arbitration.
    pub async fn decide(&self, action: ViewAction, outcome: T) -> crate::Result<bool> {
        self.decide_with(action, outcome, &ViewActionReply::default())
            .await
    }

    /// Settle the session after giving the triggering viewer a bounded chance
    /// to receive its directed reply.
    pub async fn decide_with(
        &self,
        action: ViewAction,
        outcome: T,
        reply: &ViewActionReply,
    ) -> crate::Result<bool> {
        let rendering = &self.renderer.inner;
        if !action.call.belongs_to(&rendering.runtime) {
            return Err(tree_error(
                "action_session_mismatch",
                "The action belongs to another session.".to_owned(),
            ));
        }
        if action.is_cancelled() {
            return Ok(false);
        }
        let Some(reservation) = self.completion.reserve(outcome) else {
            let message = rendering.label("action_already_settled");
            let _ = action
                .call
                .fail(codes::SESSION_ALREADY_SETTLED.error(message));
            return Ok(false);
        };
        let result = action.accept_with_before_session_end(reply).await;
        drop(reservation);
        result?;
        Ok(true)
    }

    /// Finish the session with `result` for whoever is waiting on it.
    pub async fn finish(self, result: T) -> Result<Outcome<T>, crate::Error> {
        self.completion.complete(result).await;
        self.wait().await
    }

    /// Wait until a person closes the session, it expires, or it is finished.
    pub async fn wait(mut self) -> Result<Outcome<T>, crate::Error> {
        match self.ended.take() {
            Some(ended) => ended
                .await
                .map_err(|_| crate::Error::SessionRuntimeClosed)?,
            None => Err(crate::Error::SessionRuntimeClosed),
        }
    }
}

impl<T> std::ops::Deref for ViewSession<T> {
    type Target = ViewRenderer;

    fn deref(&self) -> &ViewRenderer {
        &self.renderer
    }
}

impl<T> Drop for ViewSession<T> {
    fn drop(&mut self) {
        // Dropping the handle ends the session, as dropping the delivery does.
        self.ending.abort();
    }
}

impl ViewState {
    /// Whether the view holds together as the view of `panel`: its tree is sound, and every
    /// focus it can request is one the panel declares.
    fn validate_tree(&self, panel: &str, requests_focus: &[String]) -> crate::Result<()> {
        self.validate_component_tree()
            .and_then(|()| self.validate_focus(requests_focus))
            .map_err(|fault| panel_error(panel, fault))
    }
}

fn panel_error(panel: &str, fault: crate::view::ViewViolation) -> crate::Error {
    let place = if fault.path.is_empty() {
        String::new()
    } else {
        format!(" at {}", fault.path)
    };
    tree_error(
        fault.code,
        format!("the view of panel `{panel}` {}{place}", fault.message),
    )
}

fn tree_error(code: &str, message: String) -> crate::Error {
    crate::Error::ViewInvalid {
        code: code.to_owned(),
        message,
    }
}

#[cfg(test)]
mod label_tests {
    use super::*;

    /// The web renderer has words for exactly the label keys the catalog lists, and each takes
    /// exactly the placeholders the catalog names for its key.
    #[test]
    fn the_default_labels_are_the_catalogs_label_keys() {
        let catalog = catalog_label_keys();
        assert!(!catalog.is_empty());
        let defaults: BTreeSet<&str> = DEFAULT_VIEW_LABELS.iter().map(|(key, _)| *key).collect();
        let listed: BTreeSet<&str> = catalog.keys().map(String::as_str).collect();
        assert_eq!(defaults, listed);
        for (key, words) in DEFAULT_VIEW_LABELS {
            // A label key is a name AFUI defines, so it is an identifier.
            assert!(key.starts_with(|c: char| c.is_ascii_lowercase()));
            assert!(
                key.bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
            );
            let used: BTreeSet<String> = words
                .split('{')
                .skip(1)
                .filter_map(|rest| rest.split_once('}').map(|(name, _)| name.to_owned()))
                .collect();
            assert_eq!(&used, &catalog[*key], "{key}");
        }
    }

    #[test]
    fn a_label_the_catalog_does_not_list_is_refused() {
        assert!(
            check_label_overrides(&[("confirm_cancel".to_owned(), "Dismiss".to_owned())].into())
                .is_ok()
        );
        let error =
            check_label_overrides(&[("confirm_dismiss".to_owned(), "Dismiss".to_owned())].into())
                .unwrap_err();
        assert!(matches!(error, crate::Error::ViewInvalid { code, .. } if code == "label_unknown"));
    }
}
