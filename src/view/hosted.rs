//! Hosted and standalone projections share an action loop.
use super::*;
use crate::{
    UiDeliveryFacts, UiDeliveryPlan, UiFailure, UiParticipants, UiSurfaceDeclaration,
    provider::{Document, Emit, Event, Input, Payload, Provider},
};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, watch};

fn closed() -> crate::Error {
    crate::Error::SessionRuntimeClosed
}
fn failed() -> UiFailure {
    UiFailure::new("view_unavailable", "The view is unavailable")
}
fn payload(value: &impl Serialize) -> crate::Result<Payload> {
    serde_json::to_value(value)
        .map(Payload::Json)
        .map_err(|_| closed())
}

pub(super) enum Call {
    Web(crate::UiRequest),
    Hosted(Box<Reply>),
}
type Key = (String, String);
type Calls = Arc<Mutex<BTreeMap<Key, watch::Sender<bool>>>>;
pub(super) struct Reply {
    calls: Calls,
    key: Key,
    cancel: watch::Receiver<bool>,
    emit: Emit,
}
impl Drop for Reply {
    fn drop(&mut self) {
        if let Ok(mut calls) = self.calls.lock() {
            calls.remove(&self.key);
        }
    }
}
impl Reply {
    fn answer(self, result: Result<Payload, UiFailure>) -> crate::Result<()> {
        if *self.cancel.borrow() {
            return Err(closed());
        }
        (self.emit)(Event::Answer {
            participant_id: self.key.0.clone(),
            request_id: self.key.1.clone(),
            result,
        })
        .map_err(|_| closed())
    }
}
impl Call {
    pub(super) fn belongs_to(&self, runtime: &UiSessionRuntime) -> bool {
        matches!(self,Self::Web(call) if call.belongs_to(runtime))
    }
    pub(super) fn is_cancelled(&self) -> bool {
        *self.subscribe_cancellation().borrow()
    }
    pub(super) fn subscribe_cancellation(&self) -> watch::Receiver<bool> {
        match self {
            Self::Web(call) => call.subscribe_cancellation(),
            Self::Hosted(r) => r.cancel.clone(),
        }
    }
    pub(super) async fn cancelled(&mut self) {
        let _ = self.subscribe_cancellation().wait_for(|c| *c).await;
    }
    pub(super) fn progress(&self, value: &impl Serialize) -> crate::Result<()> {
        match self {
            Self::Web(call) => call.progress(value),
            Self::Hosted(r) => (r.emit)(Event::Progress {
                participant_id: r.key.0.clone(),
                request_id: r.key.1.clone(),
                payload: payload(value)?,
            })
            .map_err(|_| closed()),
        }
    }
    pub(super) fn finish(self, value: &impl Serialize) -> crate::Result<()> {
        match self {
            Self::Web(call) => call.finish(value),
            Self::Hosted(r) => r.answer(Ok(payload(value)?)),
        }
    }
    pub(super) async fn finish_before_session_end(
        self,
        value: &impl Serialize,
    ) -> crate::Result<()> {
        match self {
            Self::Web(call) => call.finish_before_session_end(value).await,
            other => other.finish(value),
        }
    }
    pub(super) fn fail(self, error: UiFailure) -> crate::Result<()> {
        match self {
            Self::Web(call) => call.fail(error),
            Self::Hosted(r) => r.answer(Err(error)),
        }
    }
}

struct Live {
    view: Panel,
    emit: Option<Emit>,
    outcome: Option<Outcome<Value>>,
}
struct Private {
    document: Document,
    live: Mutex<Live>,
    roster: watch::Sender<UiParticipants>,
    calls: Calls,
    events: mpsc::Sender<ViewEvent>,
}
impl Private {
    fn end(&self, outcome: Outcome<Value>) -> crate::Result<()> {
        let mut live = self.live.lock().map_err(|_| closed())?;
        if live.outcome.is_some() {
            return Err(closed());
        }
        live.outcome = Some(outcome.clone());
        let emit = live.emit.take().ok_or_else(closed)?;
        emit(Event::End { outcome }).map_err(|_| closed())
    }
}
impl Provider for Private {
    fn document(&self) -> &Document {
        &self.document
    }
    fn handle(&self, input: Input, emit: Emit) -> Result<(), UiFailure> {
        let panel = &self.document.declaration.default_panel;
        let mut live = self.live.lock().map_err(|_| failed())?;
        if live.outcome.is_some() {
            return Ok(());
        }
        live.emit = Some(emit.clone());
        let id = match input {
            Input::Attach { participant } => {
                if mounts(&participant.role, panel) != Some(panel.as_str()) {
                    return Err(failed());
                }
                let id = participant.id.clone();
                self.roster.send_modify(|all| {
                    Arc::make_mut(all).insert(id.clone(), participant);
                });
                live.view.replay(&id);
                id
            }
            Input::Presentation {
                participant_id,
                visibility,
            } => {
                self.roster.send_modify(|all| {
                    if let Some(p) = Arc::make_mut(all).get_mut(&participant_id) {
                        p.visibility = visibility;
                    }
                });
                return Ok(());
            }
            Input::Detach { participant_id } => {
                self.roster.send_modify(|all| {
                    Arc::make_mut(all).remove(&participant_id);
                });
                live.view.forget(&participant_id);
                for ((id, _), cancel) in self.calls.lock().map_err(|_| failed())?.iter() {
                    if id == &participant_id {
                        cancel.send_replace(true);
                    }
                }
                return Ok(());
            }
            Input::Cancel {
                participant_id,
                request_id,
            } => {
                if let Some(cancel) = self
                    .calls
                    .lock()
                    .map_err(|_| failed())?
                    .get(&(participant_id, request_id))
                {
                    cancel.send_replace(true);
                }
                return Ok(());
            }
            Input::Message {
                participant_id: id,
                payload: Payload::Json(value),
            } if self.roster.borrow().contains_key(&id) => {
                for edit in live.view.accept_report(&id, &value)? {
                    self.events
                        .try_send(ViewEvent::Edit {
                            participant_id: id.clone(),
                            panel: panel.clone(),
                            path: edit.path,
                            value: edit.value,
                        })
                        .map_err(|_| failed())?;
                }
                id
            }
            Input::Request {
                participant_id,
                request_id,
                payload: Payload::Json(value),
            } if self.roster.borrow().contains_key(&participant_id) => {
                let data_model = live
                    .view
                    .act(&participant_id, &value, |_, model| model)
                    .map_err(|e| UiFailure::new(e.code, e.message))?;
                let key = (participant_id.clone(), request_id);
                let (tx, cancel) = watch::channel(false);
                {
                    let mut calls = self.calls.lock().map_err(|_| failed())?;
                    if calls.contains_key(&key) {
                        return Err(failed());
                    }
                    calls.insert(key.clone(), tx);
                }
                let call = Call::Hosted(Box::new(Reply {
                    calls: self.calls.clone(),
                    key,
                    cancel,
                    emit,
                }));
                return self
                    .events
                    .try_send(ViewEvent::Action(ViewAction {
                        participant_id,
                        panel: panel.clone(),
                        payload: value,
                        data_model,
                        call,
                    }))
                    .map_err(|_| failed());
            }
            Input::Close => {
                drop(live);
                return self.end(Outcome::Closed).map_err(|_| failed());
            }
            Input::Watch { .. } => return Ok(()),
            _ => return Err(failed()),
        };
        emit(Event::Snapshot {
            state: live.view.provider_state(&id),
            participant_id: id,
        })
    }
}

struct Hosted {
    provider: Arc<Private>,
    inbox: tokio::sync::Mutex<mpsc::Receiver<ViewEvent>>,
    facts: UiDeliveryFacts,
    frontend: UiFrontend,
    done: watch::Receiver<bool>,
    #[cfg(unix)]
    control: std::os::unix::net::UnixStream,
}
impl Drop for Hosted {
    fn drop(&mut self) {
        #[cfg(unix)]
        let _ = self.control.shutdown(std::net::Shutdown::Both);
    }
}
enum Delivery {
    Web(ViewSession<Value>),
    Private(Box<Hosted>),
}
pub struct ViewPanel(Delivery);

impl ViewPanel {
    pub async fn start(
        plan: UiDeliveryPlan,
        provider: &str,
        kind: &str,
        subject: &str,
        shape: crate::SurfaceShape,
        declaration: UiSurfaceDeclaration,
        options: ViewOptions,
    ) -> crate::Result<Self> {
        #[cfg(unix)]
        if let Some(launch) = plan.provider_launch() {
            let [panel] = declaration.panels.as_slice() else {
                return Err(crate::Error::TransportUnsupported);
            };
            if !options.assets.is_empty() {
                return Err(crate::Error::TransportUnsupported);
            }
            let root = match options.workspace_root {
                Some(root) => root,
                None => std::env::current_dir().map_err(crate::Error::Io)?,
            };
            let frontend_kind = options.frontend_kind.as_deref().unwrap_or(kind);
            let frontend = match options.config_directory {
                Some(config) => UiFrontend::resolve_with_config_root(
                    &root,
                    provider,
                    frontend_kind,
                    options.ui_api_version,
                    options.safe_mode,
                    &config,
                ),
                None => UiFrontend::resolve_with_safe_mode(
                    &root,
                    provider,
                    frontend_kind,
                    options.ui_api_version,
                    options.safe_mode,
                ),
            }?;
            let mut view = Panel::new(panel.requests_focus.clone());
            for (id, messages) in options.messages {
                if id != panel.id {
                    return Err(panel_undeclared(&id));
                }
                view.apply(&messages).map_err(view_invalid)?;
            }
            for p in options.initial_projections {
                if p.panel != panel.id {
                    return Err(panel_undeclared(&p.panel));
                }
                view.apply(&render_projection(
                    &frontend,
                    &p.entry,
                    &p.fallback,
                    &p.document,
                )?)
                .map_err(view_invalid)?;
            }
            super::check_label_overrides(&options.labels)?;
            let document = Document {
                provider_slug: provider.into(),
                ui_kind_slug: kind.into(),
                declaration,
                waits_for_decision: shape == crate::SurfaceShape::Decide,
                catalog: crate::operations::UiOperations::<()>::new()
                    .expose_all()
                    .session_document(),
                view: Some(crate::UiViewMetadata {
                    labels: options.labels,
                    assets: Default::default(),
                }),
            };
            document.validate()?;
            let launch = launch.clone();
            let (events, inbox) = mpsc::channel(256);
            let provider = Arc::new(Private {
                document,
                live: Mutex::new(Live {
                    view,
                    emit: None,
                    outcome: None,
                }),
                roster: watch::channel(Default::default()).0,
                calls: Default::default(),
                events,
            });
            let worker = provider.clone();
            let facts = UiDeliveryFacts {
                mode: plan.mode(),
                session_id: crate::UiSessionId::generate()?.0,
                link_url_secret: None,
                idle_timeout_s: None,
                grace_period_s: None,
            };
            let socket = tokio::task::spawn_blocking(move || {
                crate::provider::unix::connect(&launch, &worker.document)
            })
            .await
            .map_err(|_| closed())?
            .map_err(|_| closed())?
            .ok_or_else(closed)?;
            let control = socket.try_clone().map_err(crate::Error::Io)?;
            let (ended, done) = watch::channel(false);
            let worker = provider.clone();
            tokio::task::spawn_blocking(move || {
                if crate::provider::unix::serve(socket, &*worker).is_err()
                    && let Ok(mut live) = worker.live.lock()
                {
                    live.outcome = None;
                }
                if let Ok(calls) = worker.calls.lock() {
                    for cancel in calls.values() {
                        cancel.send_replace(true);
                    }
                }
                ended.send_replace(true);
            });
            return Ok(Self(Delivery::Private(Box::new(Hosted {
                provider,
                facts,
                frontend,
                inbox: tokio::sync::Mutex::new(inbox),
                control,
                done,
            }))));
        }
        let (session, runtime) = UiSession::new(provider, kind)?
            .with_subject(subject)
            .with_declaration(declaration)?
            .with_runtime_options(ViewRenderer::runtime_options())?;
        let renderer = ViewRenderer::new(&session, Arc::new(runtime), options)?;
        let delivery = plan.start(session, renderer.clone()).await?;
        Ok(Self(Delivery::Web(ViewSession::new(renderer, delivery))))
    }
    pub fn facts(&self) -> UiDeliveryFacts {
        match &self.0 {
            Delivery::Web(web) => web.facts(),
            Delivery::Private(h) => h.facts.clone(),
        }
    }
    pub fn frontend_id(&self) -> Option<&str> {
        match &self.0 {
            Delivery::Web(web) => web.frontend_id(),
            Delivery::Private(h) => h.frontend.frontend_id(),
        }
    }
    pub fn subscribe_participants(&self) -> watch::Receiver<UiParticipants> {
        match &self.0 {
            Delivery::Web(web) => web.inner.runtime.subscribe_participants(),
            Delivery::Private(h) => h.provider.roster.subscribe(),
        }
    }
    pub async fn recv(&self) -> crate::Result<Option<ViewEvent>> {
        match &self.0 {
            Delivery::Web(web) => web.recv().await,
            Delivery::Private(h) => {
                let mut done = h.done.clone();
                let mut inbox = h.inbox.lock().await;
                tokio::select! {biased;
                    _=done.wait_for(|v|*v)=>Ok(None),
                    event=inbox.recv()=>Ok(event)
                }
            }
        }
    }
    pub fn send(&self, panel: &str, messages: &[Value]) -> crate::Result<()> {
        match &self.0 {
            Delivery::Web(web) => web.send(panel, messages),
            Delivery::Private(h) => {
                if panel != h.provider.document.declaration.default_panel {
                    return Err(panel_undeclared(panel));
                }
                let mut live = h.provider.live.lock().map_err(|_| closed())?;
                live.view.apply(messages).map_err(view_invalid)?;
                if let Some(emit) = &live.emit {
                    for id in h.provider.roster.borrow().keys() {
                        emit(Event::Snapshot {
                            participant_id: id.clone(),
                            state: live.view.provider_state(id),
                        })
                        .map_err(|_| closed())?;
                    }
                }
                Ok(())
            }
        }
    }
    pub async fn decide_with(
        &self,
        action: ViewAction,
        result: Value,
        reply: &ViewActionReply,
    ) -> crate::Result<bool> {
        match &self.0 {
            Delivery::Web(web) => web.decide_with(action, result, reply).await,
            Delivery::Private(h) => {
                if !matches!(&action.call,Call::Hosted(r) if Arc::ptr_eq(&r.calls,&h.provider.calls))
                {
                    return Err(closed());
                }
                if action.is_cancelled() {
                    return Ok(false);
                }
                action.accept_with(reply)?;
                h.provider.end(Outcome::Completed(result))?;
                Ok(true)
            }
        }
    }
    pub async fn wait(self) -> crate::Result<Outcome<Value>> {
        match self.0 {
            Delivery::Web(web) => web.wait().await,
            Delivery::Private(mut h) => {
                h.done.wait_for(|v| *v).await.map_err(|_| closed())?;
                h.provider
                    .live
                    .lock()
                    .map_err(|_| closed())?
                    .outcome
                    .take()
                    .ok_or_else(closed)
            }
        }
    }
}
