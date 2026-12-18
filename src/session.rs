use std::any::TypeId;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use axum::Router;
use std::sync::Mutex;
use tokio::sync::Notify;

use crate::host::{SessionRegistration, UiHost, UiMount};
use crate::identifier::validate_slug;
use crate::registry::{self, RegistryHandle};
use crate::runtime::{UiSessionRuntimeCloser, UiSessionRuntimeMount};
use crate::{
    Error, Result, UiAccessToken, UiAppIcon, UiExpiry, UiRuntimeOptions, UiSecurityPolicy,
    UiSessionEntry, UiSessionId, UiSessionMetadata, UiSessionRuntime, UiWindow, UiWindowConfig,
};

use crate::Outcome;

impl<T> Outcome<T> {
    /// The registry ending this outcome is recorded as.
    #[must_use]
    pub fn session_ending(&self) -> crate::SessionEnding {
        match self {
            Self::Completed(_) => crate::SessionEnding::Completed,
            Self::Closed => crate::SessionEnding::Closed,
            Self::Expired => crate::SessionEnding::Expired,
        }
    }
}

/// How a managed URL is exposed, and when its credential stops working.
///
/// Window delivery has no equivalent: the window is the bound. This type only
/// exists for the case where AFUI hands out a URL and nobody is watching it.
#[derive(Debug, Clone)]
pub struct UiUrlDelivery {
    expiry: UiExpiry,
    bind_ip: IpAddr,
    advertised_host: Option<String>,
}

impl UiUrlDelivery {
    /// Expiry is required, not defaulted: a URL nobody is watching must say
    /// when it stops working.
    #[must_use]
    pub fn new(expiry: UiExpiry) -> Self {
        Self {
            expiry,
            bind_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            advertised_host: None,
        }
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_bind_ip(mut self, bind_ip: IpAddr) -> Self {
        self.bind_ip = bind_ip;
        self
    }

    /// Advertise a different authority than the one bound.
    ///
    /// Binding `0.0.0.0` is how a session becomes reachable from the LAN, but
    /// `0.0.0.0` is not an address anyone can open. The caller knows which of
    /// its interfaces to name; AFUI cannot guess. `host` carries the port when
    /// the port is not implied, for example `192.168.1.4:8080`.
    #[must_use]
    pub fn with_advertised_host(mut self, host: impl Into<String>) -> Self {
        self.advertised_host = Some(host.into());
        self
    }
}

/// A session's one terminal outcome, and whether it has been handed over yet.
///
/// Terminal means terminal: once a slot leaves `Pending` it never returns, so a
/// `UiCompletion` retained past the end of a session cannot complete it again.
/// The outcome is taken out exactly once, by the waiter that owns the session.
enum TerminalSlot<T> {
    Pending,
    Reserved(Outcome<T>),
    Settled(Outcome<T>),
    Taken,
}

struct CompletionState<T> {
    outcome: Mutex<TerminalSlot<T>>,
    notify: Notify,
}

/// Cloneable handle passed to Provider state so a typed handler can finish a session.
pub struct UiCompletion<T> {
    state: Arc<CompletionState<T>>,
}

pub struct UiSession<T> {
    metadata: UiSessionMetadata,
    completion: UiCompletion<T>,
    /// What the Provider asked for; `None` is the isolated default. Kept as an
    /// option so a renderer that serves its own page can tell a policy that was
    /// chosen from one that was not.
    security_policy: Option<UiSecurityPolicy>,
    app_icon: Option<UiAppIcon>,
    subject: Option<String>,
    waits_for_decision: bool,
    runtime: Option<UiSessionRuntimeMount>,
    snapshot_fn: Option<crate::snapshot::SnapshotFn>,
    registry_directory: Option<std::path::PathBuf>,
    /// The session this one was restored from, resolved once: the launch
    /// file's claim unless the host that owns the session said otherwise.
    restored_from: Option<String>,
}

/// What draws a session for a person. It is chosen where the session is
/// delivered, because a page's handlers need the session's completion handle
/// before the page exists.
///
/// Everything else about a session — its context, declaration, focus, delivery,
/// expiry, whether it is waiting on a person, its runtime limits — belongs to
/// [`UiSession`] and means the same under every renderer.
pub enum UiRenderer {
    /// A page the Provider wrote, answering at the router.
    Page(Router),
    /// Declarative messages AFUI's own page draws, and a host may draw natively.
    #[cfg(feature = "template")]
    View(crate::view::ViewRenderer),
}

impl From<Router> for UiRenderer {
    fn from(router: Router) -> Self {
        Self::Page(router)
    }
}

#[cfg(feature = "template")]
impl From<crate::view::ViewRenderer> for UiRenderer {
    fn from(renderer: crate::view::ViewRenderer) -> Self {
        Self::View(renderer)
    }
}

/// What a renderer contributes to mounting a session.
struct Rendered {
    router: Router,
    policy: UiSecurityPolicy,
    app_icon: Option<UiAppIcon>,
    snapshot_fn: Option<crate::snapshot::SnapshotFn>,
    /// Provider labels and assets for View renderers.
    view: Option<crate::UiViewMetadata>,
}

pub struct ActiveUiSession<T> {
    metadata: UiSessionMetadata,
    subject: Option<String>,
    waits_for_decision: std::sync::Mutex<bool>,
    restored_from: Option<String>,
    access_url: String,
    window_url: String,
    access_token: UiAccessToken,
    completion: UiCompletion<T>,
    /// Signalled by the reserved end route this session answers under its own
    /// credential, under every delivery — see [`crate::SESSION_END_PATH`].
    /// [`Self::wait`] and [`Self::open_window`] race on it exactly the way
    /// they race on expiry, and either one turns it into `Outcome::Closed`.
    close: Arc<Notify>,
    /// Deregisters this session from its host when dropped.
    _registration: SessionRegistration,
    /// Withdraws this session from the cross-process registry when dropped.
    _announcement: RegistryHandle,
    /// Why the registry write failed, if it did. Kept rather than returned: a
    /// session with a window or a URL still works without the listing, and
    /// only a `hosted` delivery, which has nothing else, turns it into an
    /// error.
    listing_failure: Option<Error>,
    /// Set only when this session created its own single-session host, which
    /// must then outlive it. A session mounted on a caller-owned host holds
    /// nothing here — the caller decides when that host stops.
    pub(crate) _owned_host: Option<Arc<UiHost>>,
    /// Ends the AFUI-owned runtime with the session.
    runtime_closer: Option<UiSessionRuntimeCloser>,
}

impl<T> Clone for UiCompletion<T> {
    fn clone(&self) -> Self {
        Self {
            state: Arc::clone(&self.state),
        }
    }
}

/// A session's outcome, held for a value that has not been delivered yet.
///
/// While it lives no other ending can win. Dropping it settles the session
/// with the reserved value, so a confirmation a person is still waiting on can
/// be delivered before the session ends, and an ending that loses the race
/// learns it lost.
pub struct UiCompletionReservation<'a, T>(&'a CompletionState<T>);

impl<T> Drop for UiCompletionReservation<'_, T> {
    fn drop(&mut self) {
        let mut slot = crate::lock(&self.0.outcome);
        if let TerminalSlot::Reserved(outcome) = std::mem::replace(&mut *slot, TerminalSlot::Taken)
        {
            *slot = TerminalSlot::Settled(outcome);
            drop(slot);
            self.0.notify.notify_waiters();
        }
    }
}

impl<T> UiCompletion<T> {
    /// Hold the one outcome for `value` without settling yet. `None` when
    /// another ending already won or is being held.
    pub fn reserve(&self, value: T) -> Option<UiCompletionReservation<'_, T>> {
        let mut slot = crate::lock(&self.state.outcome);
        if !matches!(*slot, TerminalSlot::Pending) {
            return None;
        }
        *slot = TerminalSlot::Reserved(Outcome::Completed(value));
        Some(UiCompletionReservation(&self.state))
    }

    /// Complete once. Returns false when another terminal outcome already won.
    ///
    /// The session may end as soon as this returns. To answer a request with
    /// the outcome, [`reserve`](Self::reserve) it instead and drop the
    /// reservation once the answer is out.
    pub async fn complete(&self, value: T) -> bool {
        self.finish(Outcome::Completed(value))
    }

    fn finish(&self, outcome: Outcome<T>) -> bool {
        let mut stored = crate::lock(&self.state.outcome);
        if !matches!(*stored, TerminalSlot::Pending) {
            return false;
        }
        *stored = TerminalSlot::Settled(outcome);
        drop(stored);
        self.state.notify.notify_waiters();
        true
    }

    /// Offer `outcome` as the session's ending, and return the one that won.
    ///
    /// A close, expiry or window-close branch that built an outcome and
    /// returned it directly could lose a `Completed(T)` that became ready in
    /// the same moment, on nothing more than which arm `select!` happened to
    /// pick — and a caller would be told the person closed the window when they
    /// had in fact just answered. So every ending goes through the same slot,
    /// and whoever got there first is the answer.
    async fn settle(&self, outcome: Outcome<T>) -> Outcome<T> {
        self.finish(outcome);
        self.wait().await
    }

    /// End the session on `error`, unless an outcome already won. A failure
    /// after the person answered must not lose the answer, and one before it
    /// must still close the slot, so a late `complete` reports `false` rather
    /// than finishing a session whose caller was already told it failed.
    async fn settle_failed(&self, error: Error) -> Result<Outcome<T>> {
        let won = self.finish(Outcome::Closed);
        let outcome = self.wait().await;
        if won { Err(error) } else { Ok(outcome) }
    }

    /// Take the terminal outcome. Called once, by the waiter that owns the
    /// session — `wait` and `wait_with_window` both consume `self`.
    async fn wait(&self) -> Outcome<T> {
        loop {
            let notified = self.state.notify.notified();
            {
                let mut stored = crate::lock(&self.state.outcome);
                if let TerminalSlot::Settled(_) = *stored {
                    let TerminalSlot::Settled(outcome) =
                        std::mem::replace(&mut *stored, TerminalSlot::Taken)
                    else {
                        unreachable!("checked immediately above while holding the lock")
                    };
                    return outcome;
                }
            }
            notified.await;
        }
    }
}

impl<T> UiSession<T>
where
    T: Send + 'static,
{
    pub fn new(provider_slug: impl Into<String>, ui_kind_slug: impl Into<String>) -> Result<Self> {
        Self::new_with_context(provider_slug, ui_kind_slug, crate::context::from_env()?)
    }

    pub(crate) fn new_with_context(
        provider_slug: impl Into<String>,
        ui_kind_slug: impl Into<String>,
        context: Option<String>,
    ) -> Result<Self> {
        let provider_slug = provider_slug.into();
        let ui_kind_slug = ui_kind_slug.into();
        validate_slug("provider_slug", &provider_slug)?;
        validate_slug("ui_kind_slug", &ui_kind_slug)?;
        Ok(Self {
            metadata: UiSessionMetadata {
                provider_slug,
                ui_kind_slug,
                declaration: None,
                view: None,
                session_id: UiSessionId::generate()?,
                context: context.map(crate::context::validate).transpose()?,
            },
            completion: UiCompletion {
                state: Arc::new(CompletionState {
                    outcome: Mutex::new(TerminalSlot::Pending),
                    notify: Notify::new(),
                }),
            },
            security_policy: None,
            app_icon: None,
            subject: None,
            // A session that hands a value back is, by definition, waiting on
            // whoever supplies it. `T = ()` cannot say that on its own — see
            // `awaiting_person` for the session that has nothing to hand back
            // yet is still, unmistakably, waiting on a person.
            waits_for_decision: TypeId::of::<T>() != TypeId::of::<()>(),
            runtime: None,
            snapshot_fn: None,
            registry_directory: None,
            restored_from: crate::launch::restored_from_session_id(),
        })
    }

    /// Register a provider snapshot callback for when the host requests a snapshot.
    #[must_use]
    pub fn on_snapshot<F>(mut self, f: F) -> Self
    where
        F: Fn() -> crate::snapshot::ProviderSnapshot + Send + Sync + 'static,
    {
        self.snapshot_fn = Some(Arc::new(f));
        self
    }

    /// Invoke the registered snapshot callback if one is present.
    #[must_use]
    pub fn take_snapshot(&self) -> Option<crate::snapshot::ProviderSnapshot> {
        self.snapshot_fn.as_ref().map(|f| f())
    }

    /// Override the inherited launcher label with 1–256 Unicode characters,
    /// excluding control characters. This is not a credential; do not put secrets here.
    pub fn with_context(mut self, context: impl Into<String>) -> Result<Self> {
        self.metadata.context = Some(crate::context::validate(context.into())?);
        Ok(self)
    }

    /// Register this session in `directory` instead of where the launch file
    /// or the machine-wide default says. For a host that serves sessions of
    /// several owners from one process and so cannot name the directory with a
    /// process-wide variable.
    #[must_use]
    pub fn with_registry_directory(mut self, directory: impl Into<std::path::PathBuf>) -> Self {
        self.registry_directory = Some(directory.into());
        self
    }

    /// Record the session this one was restored from, over what the launch
    /// file claims: the host that owns the session knows better.
    #[must_use]
    pub fn with_restored_from(mut self, restored_from: Option<String>) -> Self {
        self.restored_from = restored_from;
        self
    }

    /// Name what this session is about, in the Provider's own words — a table,
    /// a case reference, a wallet.
    ///
    /// This is identity, not presentation: AFUI never parses it and never
    /// decides anything from it. It exists so a person looking at a list of
    /// their open sessions can tell two of the same kind apart.
    #[must_use]
    pub fn with_subject(mut self, subject: impl Into<String>) -> Self {
        self.subject = Some(subject.into());
        self
    }

    /// Declare that this session is waiting on a person, for the one shape the
    /// automatic rule above cannot see: `T = ()`, nothing is ever handed back,
    /// and it is still unmistakably a person being waited on — several
    /// unrelated items settled one at a time, each written to disk as it is
    /// decided, with the window closing the only thing that ends it.
    ///
    /// Every session whose `T` is not `()` already reports this on its own;
    /// call this only for the `T = ()` session it would otherwise miss. Not
    /// calling it on a session that is genuinely watched costs nothing but a
    /// badge somewhere upstream not lighting up — the direction that matters
    /// is the other one, so this defaults to off rather than on.
    #[must_use]
    pub fn awaiting_person(mut self) -> Self {
        self.waits_for_decision = true;
        self
    }

    /// The policy a Provider's own page is served under. Absent, the page is
    /// isolated. A session drawn by AFUI's own renderer is served under the
    /// renderer's policy, so setting one there is refused at mount.
    #[must_use]
    pub fn with_security_policy(mut self, security_policy: UiSecurityPolicy) -> Self {
        self.security_policy = Some(security_policy);
        self
    }

    /// What the Provider named this session for, if it did.
    #[must_use]
    pub fn subject(&self) -> Option<&str> {
        self.subject.as_deref()
    }

    /// Carry this Provider frontend's resolved icon through every delivery.
    ///
    /// AFUI serves it at [`crate::APP_ICON_PATH`] for browser favicons and for
    /// windows opened later with `afui host open`. Absence means no Provider
    /// icon, never the AFUI icon.
    #[must_use]
    pub fn with_app_icon(mut self, app_icon: UiAppIcon) -> Self {
        self.app_icon = Some(app_icon);
        self
    }

    #[must_use]
    pub fn metadata(&self) -> &UiSessionMetadata {
        &self.metadata
    }

    #[must_use]
    pub fn completion(&self) -> UiCompletion<T> {
        self.completion.clone()
    }

    /// Declare a surface's renderer type, schema references and focus keys.
    pub fn with_declaration(mut self, declaration: crate::UiSurfaceDeclaration) -> Result<Self> {
        declaration.validate()?;
        self.metadata.declaration = Some(declaration);
        Ok(self)
    }

    /// Attach AFUI's session runtime.
    ///
    /// Values are latest-value and retained, messages are ordered and
    /// delivered once, and requests are correlated by AFUI. Provider payload
    /// types contain none of those transport fields.
    pub fn with_runtime(self) -> Result<(Self, UiSessionRuntime)> {
        self.with_runtime_options(UiRuntimeOptions::default())
    }

    /// Attach the runtime with explicit options: wire limits (never below the
    /// baseline), the gate, compression, and a policy for offered bytes.
    pub fn with_runtime_options(
        mut self,
        options: UiRuntimeOptions,
    ) -> Result<(Self, UiSessionRuntime)> {
        if self.runtime.is_some() {
            return Err(Error::SessionRuntimeAlreadyAttached);
        }
        let (controller, mount) = UiSessionRuntime::new(options)?;
        self.runtime = Some(mount);
        Ok((self, controller))
    }

    /// Serve on loopback and open an isolated window onto it.
    ///
    /// The window is the bound, so the credential never expires: a person who
    /// leaves the window open is still using it, and `Outcome::Expired` cannot
    /// occur here. The session ends when a handler completes it or the person
    /// closes the window.
    pub async fn window(
        self,
        renderer: impl Into<UiRenderer>,
        config: &UiWindowConfig,
    ) -> Result<Outcome<T>> {
        let active = self
            .serve(renderer, UiUrlDelivery::new(UiExpiry::Never))
            .await?;
        active.open_window(config).await
    }

    /// Serve a managed URL for a person who is not at this machine.
    ///
    /// This gives the session a host of its own. When several sessions belong
    /// together — several attachments to one runtime, several reviews from one
    /// workspace — bind a [`UiHost`] once and use [`UiMount::attach`] instead, so
    /// they share a port. A caller that already has a listener and a router of
    /// its own wants [`UiMount`] and neither of these.
    pub async fn serve(
        self,
        renderer: impl Into<UiRenderer>,
        delivery: UiUrlDelivery,
    ) -> Result<ActiveUiSession<T>> {
        let mut host = UiHost::bind(delivery.bind_ip).await?;
        if let Some(advertised) = delivery.advertised_host {
            host = host.with_advertised_host(advertised);
        }
        let host = Arc::new(host);
        let mut active = host.attach(self, renderer, delivery.expiry)?;
        active._owned_host = Some(host);
        Ok(active)
    }
}

impl UiMount {
    /// Mount a session and return the handle its caller waits on.
    ///
    /// Every session on a mount is reached by its own credential, so a person
    /// can have several open at once and each runtime and terminal outcome stay
    /// bound to the session that owns it.
    ///
    /// The session announces itself to the cross-process registry here, whether
    /// AFUI owns the listener or the caller does — a session `afui host
    /// list` cannot see is a session `afui host serve` cannot reach.
    pub fn attach<T>(
        &self,
        mut session: UiSession<T>,
        renderer: impl Into<UiRenderer>,
        expiry: UiExpiry,
    ) -> Result<ActiveUiSession<T>>
    where
        T: Send + 'static,
    {
        // What the renderer decides about the page, and nothing else. A page
        // is the Provider's own router, served under the Provider's policy; a
        // declarative renderer brings its page, its policy and its replay.
        let Rendered {
            router,
            policy,
            app_icon,
            snapshot_fn,
            view,
        } = match renderer.into() {
            UiRenderer::Page(router) => Rendered {
                router,
                policy: session
                    .security_policy
                    .clone()
                    .unwrap_or_else(UiSecurityPolicy::isolated),
                app_icon: session.app_icon.clone(),
                snapshot_fn: session.snapshot_fn.clone(),
                view: None,
            },
            #[cfg(feature = "template")]
            UiRenderer::View(renderer) => {
                let mounted = renderer.mount(crate::view::ViewMountFacts {
                    metadata: &session.metadata,
                    subject: session.subject.as_deref(),
                    policy_chosen: session.security_policy.is_some(),
                    has_app_icon: session.app_icon.is_some(),
                    runtime_attached: session.runtime.is_some(),
                    snapshot: session.snapshot_fn.clone(),
                })?;
                Rendered {
                    router: mounted.router,
                    policy: mounted.policy,
                    app_icon: mounted.app_icon.or_else(|| session.app_icon.clone()),
                    snapshot_fn: Some(mounted.snapshot),
                    view: Some(mounted.view),
                }
            }
        };
        // A runtime the page cannot reach is a session that opens, connects to
        // nothing, and reports no error. Both halves of that mistake are known
        // here for the first time, so this is where it is caught. Only for a
        // policy AFUI assembled: a hand-written one would have to be parsed to
        // answer, and AFUI does not guess at a caller-owned string.
        if session.runtime.is_some() && policy.page_allows_runtime() == Some(false) {
            return Err(Error::SessionRuntimeUnreachable);
        }
        session.metadata.view = view;
        if let Some(runtime) = &session.runtime {
            runtime.endpoint.set_metadata(session.metadata.clone());
        }
        let endpoint = session
            .runtime
            .as_ref()
            .map(|runtime| runtime.endpoint.clone());
        let access_token = UiAccessToken::issue(expiry)?;
        let registered = self.register(
            &access_token,
            crate::host::SessionMount {
                policy,
                app_icon,
                runtime: session.runtime,
                router,
                subject: session.subject.clone(),
                declaration: session.metadata.declaration.clone(),
                snapshot_fn,
            },
        )?;
        // Announce automatically rather than on request. The `afui` CLI can
        // only schedule what it can see, and a feature that depends on every
        // Provider remembering to opt in is a feature that silently has holes.
        let subject = session.subject;
        let waits_for_decision = session.waits_for_decision;
        let restored_from = session.restored_from;
        let mut entry = registry::session_entry(
            &session.metadata,
            subject.clone(),
            waits_for_decision,
            &registered.access_url,
            (registered.window_url != registered.access_url)
                .then_some(registered.window_url.as_str()),
            restored_from.clone(),
        )?;
        if let Some(endpoint) = self.private_endpoint(&access_token) {
            entry.endpoint = endpoint;
        }
        let (announcement, listing_failure) =
            match registry::publish_in(session.registry_directory.as_deref(), &entry) {
                Ok(announcement) => (announcement, None),
                Err(error) => (registry::unpublished(), Some(error)),
            };
        if let Some(endpoint) = endpoint {
            endpoint.set_input_recorder(announcement.input_recorder());
        }
        Ok(ActiveUiSession {
            metadata: session.metadata,
            subject,
            waits_for_decision: std::sync::Mutex::new(waits_for_decision),
            restored_from,
            access_url: registered.access_url,
            window_url: registered.window_url,
            access_token,
            completion: session.completion,
            close: registered.close,
            _registration: registered.registration,
            _announcement: announcement,
            listing_failure,
            _owned_host: None,
            runtime_closer: registered.runtime_closer,
        })
    }
}

impl<T> ActiveUiSession<T>
where
    T: Send + 'static,
{
    #[must_use]
    pub fn metadata(&self) -> &UiSessionMetadata {
        &self.metadata
    }

    #[must_use]
    pub fn access_url(&self) -> &str {
        &self.access_url
    }

    /// The URL AFUI's own local window opens: the access URL plus the window
    /// key that lets that window, and only it, ask this machine to open a link.
    #[cfg(test)]
    pub(crate) fn window_url(&self) -> &str {
        &self.window_url
    }

    #[must_use]
    pub fn access_token(&self) -> &UiAccessToken {
        &self.access_token
    }

    /// Describe this live session to an AFUI-owned remote page without reading
    /// the cross-process registry. Direct links must still work when registry
    /// publication is disabled, and must expose only the session they own.
    pub(crate) fn remote_entry(&self) -> Result<UiSessionEntry> {
        registry::session_entry(
            &self.metadata,
            self.subject.clone(),
            *crate::lock(&self.waits_for_decision),
            &self.access_url,
            None,
            self.restored_from.clone(),
        )
    }

    /// A handle that finishes this session.
    ///
    /// Usually the Provider takes this from [`UiSession::completion`] before
    /// building its router, because the handler needs it. This accessor is for
    /// completing a session from outside its own pages — a supervisor
    /// cancelling it, or a caller that mounted a router it did not build.
    #[must_use]
    pub fn completion(&self) -> UiCompletion<T> {
        self.completion.clone()
    }

    /// Take why this session is missing from the registry, if its write
    /// failed.
    pub(crate) fn take_listing_failure(&mut self) -> Option<Error> {
        self.listing_failure.take()
    }

    /// Change whether this live session is waiting for the person.
    pub fn set_waits_for_decision(&self, waiting: bool) -> Result<()> {
        let mut current = crate::lock(&self.waits_for_decision);
        if *current != waiting {
            self._announcement.set_waits_for_decision(waiting)?;
            *current = waiting;
        }
        Ok(())
    }

    pub async fn wait(self) -> Result<Outcome<T>> {
        self.wait_or_lapse(std::future::pending()).await
    }

    /// [`Self::wait`], with one more way to end: `lapsed` resolving, which is a
    /// remote view's attention policy running out. It offers `Expired` to the
    /// same slot every other ending goes through, so an answer given in the
    /// same moment still wins and a later `complete` still reports `false`.
    pub(crate) async fn wait_or_lapse(
        &self,
        lapsed: impl std::future::Future<Output = Result<()>>,
    ) -> Result<Outcome<T>> {
        let result = tokio::select! {
            outcome = self.completion.wait() => Ok(outcome),
            // The reserved end route this session answers under its own
            // credential — a person acting through the served shell's "End"
            // control, `afui session close`, or a raw request against the
            // URL itself. It offers `Closed` rather than returning it: if the
            // handler answered in the same moment, that answer is the outcome.
            () = self.close.notified() => Ok(self.completion.settle(Outcome::Closed).await),
            () = expiry_elapsed(&self.access_token) => {
                Ok(self.completion.settle(Outcome::Expired).await)
            }
            lapsed = lapsed => match lapsed {
                Ok(()) => Ok(self.completion.settle(Outcome::Expired).await),
                Err(error) => self.completion.settle_failed(error).await,
            },
        };
        self.record_ending(&result);
        result
    }

    /// Tell the registry how this session ended, before the handle drops and
    /// writes the record.
    fn record_ending(&self, result: &Result<Outcome<T>>) {
        self._announcement.set_ending(match result {
            Ok(outcome) => outcome.session_ending(),
            Err(_) => crate::SessionEnding::Failed,
        });
    }

    pub async fn open_window(self, config: &UiWindowConfig) -> Result<Outcome<T>> {
        let window = self.launch_window(config)?;
        self.wait_with_window(window).await
    }

    pub(crate) fn launch_window(&self, config: &UiWindowConfig) -> Result<UiWindow> {
        let (url, arrived) = self._registration.launch(&self.window_url)?;
        Ok(UiWindow::launch(&url, config)?.track_arrival(arrived))
    }

    pub(crate) async fn wait_with_window(self, mut window: UiWindow) -> Result<Outcome<T>> {
        let outcome = tokio::select! {
            outcome = self.completion.wait() => outcome,
            () = self.close.notified() => self.completion.settle(Outcome::Closed).await,
            closed = window.wait_closed() => match closed {
                Ok(()) => self.completion.settle(Outcome::Closed).await,
                Err(error) => {
                    let failed = self.completion.settle_failed(error).await;
                    self.record_ending(&failed);
                    drop(window);
                    return failed;
                }
            },
            () = expiry_elapsed(&self.access_token) => {
                self.completion.settle(Outcome::Expired).await
            }
        };
        self._announcement.set_ending(outcome.session_ending());
        // Ended here rather than left to the drop: the drain below must run
        // with the credential already revoked.
        self.end();
        // A completion can come from an HTTP handler that still owes the
        // browser a reply. Drain this window’s private host before closing it.
        if matches!(&outcome, Outcome::Completed(_))
            && let Some(host) = &self._owned_host
        {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(1), host.shutdown()).await;
        }
        drop(window);
        Ok(outcome)
    }
}

impl<T> ActiveUiSession<T> {
    /// End the session: revoke the credential so the host stops routing to it.
    ///
    /// The host itself keeps running — other sessions may still be mounted on
    /// it. A session that owns its host takes the host down with it when the
    /// handle drops.
    fn end(&self) {
        self.access_token.revoke();
        if let Some(runtime) = &self.runtime_closer {
            runtime.close();
        }
    }
}

impl<T> Drop for ActiveUiSession<T> {
    fn drop(&mut self) {
        // `_registration` removes the session from its host right after this.
        self.end();
        // Nobody is left to receive an outcome, so a handler still holding a
        // `UiCompletion` must be told it lost rather than that it won. A
        // `complete` holding the lock right now got there first and keeps
        // the slot.
        if let Ok(mut slot) = self.completion.state.outcome.lock()
            && matches!(*slot, TerminalSlot::Pending)
        {
            *slot = TerminalSlot::Taken;
        }
    }
}

/// Resolve when the credential expires, or never when it cannot.
///
/// An idle expiry slides forward from the request path, so this re-reads the
/// deadline rather than sleeping once against a deadline captured up front.
async fn expiry_elapsed(token: &UiAccessToken) {
    loop {
        match token.remaining_ttl() {
            None => std::future::pending::<()>().await,
            Some(remaining) if remaining.is_zero() => return,
            Some(remaining) => tokio::time::sleep(remaining).await,
        }
    }
}

impl UiSessionId {
    pub(crate) fn generate() -> Result<Self> {
        Ok(Self(crate::random::random_hex::<{ Self::TOKEN_BYTES }>()?))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use axum::http::StatusCode;

    use super::*;

    fn session_in_test<T: Send + 'static>(
        provider_slug: &str,
        ui_kind_slug: &str,
    ) -> Result<UiSession<T>> {
        let _guard = crate::ENV_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        UiSession::new(provider_slug, ui_kind_slug)
    }

    #[tokio::test]
    async fn completed_value_returns_to_the_session() {
        let session = session_in_test::<u32>("reviewer", "case_review").unwrap();
        let completion = session.completion();
        assert!(completion.complete(42).await);
        assert_eq!(session.completion.wait().await, Outcome::Completed(42));
    }

    #[tokio::test]
    async fn an_answer_that_arrives_with_the_close_is_still_the_answer() {
        // Close, expiry and window-close used to build an outcome inside their
        // own `select!` arm, so an answer that became ready in the same moment
        // could be reported as `Closed` on nothing but which arm was polled
        // first — telling a caller the person walked away when they had just
        // decided. Every ending goes through one slot now.
        let session = session_in_test::<u32>("reviewer", "case_review").unwrap();
        let completion = session.completion();
        assert!(completion.complete(7).await);

        assert_eq!(
            session.completion.settle(Outcome::Closed).await,
            Outcome::Completed(7),
            "a completed answer outranks a close that arrives after it"
        );
    }

    #[tokio::test]
    async fn a_session_has_exactly_one_ending() {
        let session = session_in_test::<u32>("reviewer", "case_review").unwrap();
        let completion = session.completion();

        // Whoever reaches the slot first wins, and says so.
        assert_eq!(
            session.completion.settle(Outcome::Closed).await,
            Outcome::Closed
        );

        // A handle held past the end cannot reopen the question. This used to
        // return `true`, because waiting took the outcome out and left the slot
        // looking untouched.
        assert!(
            !completion.complete(9).await,
            "a retained completion must not be able to answer a finished session"
        );
        assert!(!completion.complete(10).await);
    }

    #[tokio::test]
    async fn a_dropped_session_cannot_be_completed() {
        // A caller that wraps `wait` in its own timeout drops the session
        // without waiting it out. A handler still holding a completion used to
        // be told it won, for an answer nobody would ever read.
        let session = session_in_test::<u32>("reviewer", "case_review").unwrap();
        let active = session
            .serve(
                Router::new(),
                UiUrlDelivery::new(UiExpiry::After(Duration::from_mins(15))),
            )
            .await
            .unwrap();
        let completion = active.completion();
        drop(active);
        assert!(
            !completion.complete(5).await,
            "an answer to a dropped session must report that it lost"
        );
    }

    #[tokio::test]
    async fn concurrent_sessions_route_results_independently() {
        let first = session_in_test::<u8>("reviewer", "case_review").unwrap();
        let second = session_in_test::<u8>("ledger", "plan_confirm").unwrap();
        let first_completion = first.completion();
        let second_completion = second.completion();
        assert!(second_completion.complete(2).await);
        assert!(first_completion.complete(1).await);
        assert_eq!(first.completion.wait().await, Outcome::Completed(1));
        assert_eq!(second.completion.wait().await, Outcome::Completed(2));
    }

    #[test]
    fn path_slugs_allow_uppercase_and_reject_separators() {
        assert!(session_in_test::<()>("reviewer", "case_review").is_ok());
        assert!(session_in_test::<()>("Reviewer", "case@v1").is_ok());
        assert!(session_in_test::<()>("reviewer", "../review").is_err());
    }

    #[tokio::test]
    async fn a_url_delivery_advertises_the_named_host_rather_than_the_bound_wildcard() {
        let session = session_in_test::<()>("reviewer", "case_review").unwrap();
        let active = session
            .serve(
                Router::new(),
                UiUrlDelivery::new(UiExpiry::After(Duration::from_mins(15)))
                    .with_bind_ip(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
                    .with_advertised_host("192.168.1.4"),
            )
            .await
            .unwrap();
        let url = active.access_url().to_owned();
        assert!(url.starts_with("http://192.168.1.4:"), "{url}");
        assert!(!url.contains("0.0.0.0"), "{url}");
        // The credential lives in the path, and the trailing slash is what
        // makes a page's relative asset references resolve.
        assert!(url.ends_with('/'), "{url}");
    }

    #[tokio::test]
    async fn a_remote_access_lapsing_with_an_answer_still_returns_the_answer() {
        // A link's attention policy used to return `Expired` from its own
        // `select!` arm, past the slot: an answer given in the same moment came
        // back as an expiry, and a handle kept afterwards could still answer.
        let session = session_in_test::<u32>("reviewer", "case_review").unwrap();
        let completion = session.completion();
        let active = session
            .serve(Router::new(), UiUrlDelivery::new(UiExpiry::Never))
            .await
            .unwrap();
        assert!(completion.complete(7).await);
        assert_eq!(
            active
                .wait_or_lapse(std::future::ready(Ok(())))
                .await
                .unwrap(),
            Outcome::Completed(7)
        );

        let session = session_in_test::<u32>("reviewer", "case_review").unwrap();
        let completion = session.completion();
        let active = session
            .serve(Router::new(), UiUrlDelivery::new(UiExpiry::Never))
            .await
            .unwrap();
        assert_eq!(
            active
                .wait_or_lapse(std::future::ready(Ok(())))
                .await
                .unwrap(),
            Outcome::Expired
        );
        assert!(
            !completion.complete(9).await,
            "a lapsed session must not accept an answer"
        );

        // A remote view that fails rather than lapses is an error to the
        // caller, and still closes the slot behind it.
        let session = session_in_test::<u32>("reviewer", "case_review").unwrap();
        let completion = session.completion();
        let active = session
            .serve(Router::new(), UiUrlDelivery::new(UiExpiry::Never))
            .await
            .unwrap();
        assert!(matches!(
            active
                .wait_or_lapse(std::future::ready(Err(Error::InvalidTtl)))
                .await,
            Err(Error::InvalidTtl)
        ));
        assert!(
            !completion.complete(9).await,
            "a failed session must not accept an answer"
        );

        // And one that fails after the person answered keeps the answer.
        let session = session_in_test::<u32>("reviewer", "case_review").unwrap();
        let completion = session.completion();
        let active = session
            .serve(Router::new(), UiUrlDelivery::new(UiExpiry::Never))
            .await
            .unwrap();
        assert!(completion.complete(7).await);
        assert_eq!(
            active
                .wait_or_lapse(std::future::ready(Err(Error::InvalidTtl)))
                .await
                .unwrap(),
            Outcome::Completed(7)
        );
    }

    #[tokio::test]
    async fn a_window_session_can_never_expire() {
        let session = session_in_test::<()>("console", "terminal").unwrap();
        let active = session
            .serve(Router::new(), UiUrlDelivery::new(UiExpiry::Never))
            .await
            .unwrap();
        assert_eq!(active.access_token().remaining_ttl(), None);
        // The expiry race must not be resolvable, or a watch session would die
        // with its window still open.
        assert!(
            tokio::time::timeout(
                Duration::from_millis(50),
                expiry_elapsed(active.access_token()),
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn an_expired_url_delivery_stops_serving_before_the_waiter_notices() {
        let session = session_in_test::<()>("reviewer", "case_review").unwrap();
        let active = session
            .serve(
                Router::new(),
                UiUrlDelivery::new(UiExpiry::After(Duration::from_millis(30))),
            )
            .await
            .unwrap();
        let url = active.access_url().to_owned();
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(active.access_token().is_expired());
        let status = reqwest_status(&url).await;
        assert_eq!(status, Some(StatusCode::NOT_FOUND.as_u16()));
    }

    #[tokio::test]
    async fn a_session_serves_its_provider_icon_ahead_of_the_provider_router() {
        let icon = UiAppIcon::from_svg(
            "<svg xmlns=\"http://www.w3.org/2000/svg\"><circle r=\"1\"/></svg>",
        )
        .unwrap();
        let session = session_in_test::<()>("reviewer", "case_review")
            .unwrap()
            .with_app_icon(icon);
        let active = session
            .serve(Router::new(), UiUrlDelivery::new(UiExpiry::Never))
            .await
            .unwrap();
        let response = http_get(&format!("{}{}", active.access_url(), crate::APP_ICON_PATH))
            .await
            .unwrap();

        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(
            response.contains("content-type: image/svg+xml"),
            "{response}"
        );
        assert!(response.contains("<circle"), "{response}");
    }

    /// A session that brought no router at all still serves the floor its
    /// page stands on. That is the whole point of the route: a frontend
    /// override replaces the Provider's stylesheet, and what a replacement
    /// cannot take away is what a replacement is allowed to omit.
    #[tokio::test]
    async fn a_session_serves_the_baseline_stylesheet_whatever_the_provider_routed() {
        let session = session_in_test::<()>("reviewer", "case_review").unwrap();
        let active = session
            .serve(Router::new(), UiUrlDelivery::new(UiExpiry::Never))
            .await
            .unwrap();
        let response = http_get(&format!(
            "{}{}",
            active.access_url(),
            crate::BASE_STYLE_PATH
        ))
        .await
        .unwrap();

        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(
            response.contains("content-type: text/css; charset=utf-8"),
            "{response}"
        );
        assert!(response.contains("--afui-focus"), "{response}");
    }

    /// Minimal HTTP GET so the test does not add a client dependency.
    async fn reqwest_status(url: &str) -> Option<u16> {
        let response = http_get(url).await?;
        response.split_whitespace().nth(1)?.parse().ok()
    }

    /// Minimal HTTP GET so the test does not add a client dependency.
    async fn http_get(url: &str) -> Option<String> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let rest = url.strip_prefix("http://")?;
        let (authority, path) = rest.split_once('/')?;
        let mut stream = tokio::net::TcpStream::connect(authority).await.ok()?;
        stream
            .write_all(
                format!("GET /{path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n")
                    .as_bytes(),
            )
            .await
            .ok()?;
        let mut response = String::new();
        stream.read_to_string(&mut response).await.ok()?;
        Some(response)
    }
}
