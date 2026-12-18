//! A rendered template shown to a person: the session it runs in, until an
//! action the template accepts ends it. Compiled when `session` is on as well,
//! because rendering alone binds no port.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::{RenderedTemplate, ShowEdit, ShowSnapshot, Template, TemplateError, check_submission};
/// The one panel a show has: its view is what the request's messages build.
const PANEL: &str = "surface";

use crate::view::{ViewEvent, ViewHostContext, ViewOptions, ViewRenderer, ViewSession};
use crate::{Outcome, UiDeliveryPlan, UiSession};

/// Where a template's session is mounted: its own listener, or a host's.
enum Delivery<'a> {
    Plan(UiDeliveryPlan),
    Hosted(ViewHostContext<'a>),
}

use super::ShowOutcome;

/// A session serving a template, until an action the template accepts ends it.
pub struct ActiveTemplate {
    session: ViewSession<Value>,
    template: Template,
    data: Value,
    submit_schema: Option<Value>,
    ended_by: Arc<Mutex<Option<Value>>>,
    edits: ShowEdits,
}

/// What a show keeps of what people changed, by panel, so that its snapshot can give it back.
type ShowEdits = Arc<Mutex<BTreeMap<String, Vec<ShowEdit>>>>;

/// How many changes a show keeps for its snapshot.
fn keep_edit(edits: &ShowEdits, panel: String, path: String, value: Value) {
    if let Ok(mut held) = edits.lock() {
        super::record_edit(held.entry(panel).or_default(), path, value);
    }
}

impl ShowSnapshot {
    /// Start this show on its requested delivery plan.
    pub async fn start(
        self,
        plan: UiDeliveryPlan,
        relaunch: Option<crate::Relaunch>,
        safe_mode: bool,
        caller_notice: Option<&str>,
    ) -> Result<ActiveTemplate, TemplateError> {
        self.rendered
            .start(plan, relaunch, self.edits, safe_mode, caller_notice)
            .await
    }

    /// Mount this show on a shared listener using the host's context.
    pub async fn start_hosted(
        self,
        hosted: crate::view::ViewHostContext<'_>,
        relaunch: Option<crate::Relaunch>,
        safe_mode: bool,
        caller_notice: Option<&str>,
    ) -> Result<ActiveTemplate, TemplateError> {
        self.rendered
            .start_inner(
                Delivery::Hosted(hosted),
                relaunch,
                self.edits,
                safe_mode,
                caller_notice,
            )
            .await
    }
}

impl RenderedTemplate {
    pub(crate) async fn start(
        self,
        plan: UiDeliveryPlan,
        relaunch: Option<crate::Relaunch>,
        restored_edits: BTreeMap<String, Vec<ShowEdit>>,
        safe_mode: bool,
        notice: Option<&str>,
    ) -> Result<ActiveTemplate, TemplateError> {
        self.start_inner(
            Delivery::Plan(plan),
            relaunch,
            restored_edits,
            safe_mode,
            notice,
        )
        .await
    }

    async fn start_inner(
        self,
        delivery: Delivery<'_>,
        relaunch: Option<crate::Relaunch>,
        restored_edits: BTreeMap<String, Vec<ShowEdit>>,
        safe_mode: bool,
        notice: Option<&str>,
    ) -> Result<ActiveTemplate, TemplateError> {
        let template = self.binding_template();
        let ended_by: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
        let kind = template.template_slug.as_deref().unwrap_or("show");
        let mut options = ViewOptions {
            frontend_kind: Some("show".to_owned()),
            safe_mode,
            assets: self.request.assets.clone(),
            ..ViewOptions::default()
        };
        if let Delivery::Hosted(hosted) = &delivery {
            options.workspace_root = Some(hosted.workspace_root.to_owned());
            // A host serves sessions of several owners, so the launch file of
            // the process is not what names this one's configuration.
            options.config_directory = Some(match hosted.config_directory {
                Some(directory) => directory.to_owned(),
                None => crate::pack::default_afui_root().map_err(session_failure)?,
            });
        }
        let mut session = match &delivery {
            Delivery::Hosted(hosted) => {
                UiSession::<Value>::new_with_context("afui", kind, Some(hosted.context.to_owned()))
                    .map_err(session_failure)?
                    .with_registry_directory(hosted.registry_directory)
                    .with_restored_from(hosted.restored_from.clone())
            }
            Delivery::Plan(_) => UiSession::<Value>::new("afui", kind).map_err(session_failure)?,
        }
        .with_subject(self.request.title.as_deref().unwrap_or("View"))
        .with_declaration(ViewRenderer::declaration(
            PANEL,
            vec![crate::UiPanelDeclaration {
                id: PANEL.into(),
                title: "View".into(),
                reads_focus: Vec::new(),
                requests_focus: Vec::new(),
            }],
        ))
        .map_err(session_failure)?;
        let mut opening = self.request.messages.clone();
        // What a person had changed, by panel; a panel this show does not declare is not one it
        // can restore into.
        for (panel, edits) in &restored_edits {
            if panel == PANEL {
                for edit in edits {
                    opening.push(
                        json!({"update_data_model": {"path": &edit.path, "value": &edit.value}}),
                    );
                }
            }
        }
        options.messages.insert(PANEL.to_owned(), opening);
        let edits: ShowEdits = Arc::new(Mutex::new(restored_edits));
        {
            let rendered = self.clone();
            let snapshot_template = template.clone();
            let ended_by = Arc::clone(&ended_by);
            let edits = Arc::clone(&edits);
            session = session.on_snapshot(move || {
                let action = ended_by.lock().ok().and_then(|held| held.clone());
                let relaunch = relaunch.as_ref().filter(|_| action.is_none()).cloned();
                let state = relaunch.as_ref().and_then(|_| {
                    let edits = edits.lock().ok()?.clone();
                    serde_json::to_value(ShowSnapshot {
                        rendered: rendered.clone(),
                        edits,
                    })
                    .ok()
                });
                let body_html = snapshot_template
                    .render_snapshot(&rendered.data, action.as_ref())
                    .ok()
                    .flatten();
                crate::snapshot::ProviderSnapshot {
                    data: Some(json!({"decision": action})),
                    body_html,
                    state,
                    relaunch,
                }
            });
        }
        let (session, runtime) = session
            .with_runtime_options(ViewRenderer::runtime_options())
            .map_err(session_failure)?;
        let renderer = ViewRenderer::build(&session, Arc::new(runtime), options, notice)
            .map_err(session_failure)?;
        let delivery = match delivery {
            Delivery::Hosted(hosted) => {
                UiDeliveryPlan::start_hosted(hosted.host, session, renderer.clone())
            }
            Delivery::Plan(plan) => plan.start(session, renderer.clone()).await,
        }
        .map_err(session_failure)?;
        let session = ViewSession::new(renderer, delivery);
        Ok(ActiveTemplate {
            session,
            template,
            data: self.data,
            submit_schema: self.submit_schema,
            ended_by,
            edits,
        })
    }
}

impl Template {
    /// Render `data` and put it in front of a person.
    ///
    /// `expect_contract`, when given, must be the contract this template declares; it is checked,
    /// like the data and the rendered request, before anything is opened.
    pub async fn start(
        &self,
        data: Value,
        plan: UiDeliveryPlan,
        expect_contract: Option<&super::TemplateContract>,
    ) -> Result<ActiveTemplate, TemplateError> {
        self.prepare(data, expect_contract)?
            .start(plan, None, BTreeMap::new(), false, None)
            .await
    }
}

impl ActiveTemplate {
    #[must_use]
    pub fn facts(&self) -> crate::UiDeliveryFacts {
        self.session.facts()
    }

    #[must_use]
    pub fn frontend_id(&self) -> Option<&str> {
        self.session.frontend_id()
    }

    /// The session underneath, for a caller that also wants to push updates or read the viewers.
    #[must_use]
    pub fn session(&self) -> &ViewSession<Value> {
        &self.session
    }

    /// Wait for the action that ends the session, or for a person to close it or it to expire.
    ///
    /// An action is judged by the submit schema first: one that does not satisfy it is refused and
    /// the page stays open. The first that does ends the session.
    pub async fn wait(self) -> Result<Outcome<ShowOutcome>, TemplateError> {
        self.wait_with(|_| std::future::ready(Ok(()))).await
    }

    /// Let the host persist or reject a validated result before the page receives confirmation.
    pub async fn wait_with<F>(
        self,
        before_complete: impl Fn(&ShowOutcome) -> F,
    ) -> Result<Outcome<ShowOutcome>, TemplateError>
    where
        F: Future<Output = Result<(), crate::UiFailure>>,
    {
        let Self {
            session,
            template,
            data,
            submit_schema,
            ended_by,
            edits,
        } = self;
        let contract = template.contract.clone();
        let ended = |outcome: Outcome<Value>| match outcome {
            Outcome::Completed(value) => Outcome::Completed(ShowOutcome {
                contract: contract.clone(),
                action: value["action"].clone(),
                result: value["result"].clone(),
            }),
            Outcome::Closed => Outcome::Closed,
            Outcome::Expired => Outcome::Expired,
        };
        let failed = session_failure;
        loop {
            let Some(event) = session.recv().await.map_err(failed)? else {
                return session.wait().await.map(ended).map_err(failed);
            };
            match event {
                ViewEvent::Action(action) => {
                    let payload = action.payload().clone();
                    if let Some(schema) = &submit_schema
                        && let Err(refusal) = check_submission(schema, &payload)
                    {
                        match action
                            .reject(crate::UiFailure::new("submit_invalid", refusal))
                            .await
                        {
                            Ok(()) => continue,
                            Err(error) => return Err(failed(error)),
                        }
                    }
                    let result = template.render_result(&data, &payload)?;
                    if let Err(error) = before_complete(&ShowOutcome {
                        contract: template.contract.clone(),
                        action: payload.clone(),
                        result: result.clone(),
                    })
                    .await
                    {
                        action.reject(error).await.map_err(failed)?;
                        continue;
                    }
                    if let Ok(mut held) = ended_by.lock() {
                        *held = Some(payload.clone());
                    }
                    action.accept_before_session_end().await.map_err(failed)?;
                    return session
                        .finish(json!({
                            "contract": template.contract,
                            "action": payload,
                            "result": result,
                        }))
                        .await
                        .map(ended)
                        .map_err(failed);
                }
                // A fault that leaves the view undisplayable ends the show; one that does not
                // changes nothing a person is looking at.
                ViewEvent::Fault(fault) if fault.fatal => {
                    let code = if fault.code == "view_validation_failed" {
                        "view_message_invalid"
                    } else {
                        "view_page_failed"
                    };
                    let mut error = TemplateError::new(code, fault.message);
                    error.path = Some(fault.path).filter(|path| !path.is_empty());
                    return Err(error);
                }
                ViewEvent::Fault(_) => {}
                // The refused connection was told why and showed the person a sentence; the show
                // goes on for the connections that draw it.
                ViewEvent::ParticipantRefused(_) => {}
                // A show keeps what a person changed for its snapshot, and does nothing else with it.
                ViewEvent::Edit {
                    panel, path, value, ..
                } => keep_edit(&edits, panel, path, value),
            }
        }
    }
}

/// A failure of the session, under the recovery category AFUI gives it; a
/// view the renderer refused keeps the renderer's own code, the way one the
/// request check refused does.
fn session_failure(error: crate::Error) -> TemplateError {
    if let crate::Error::ViewInvalid { code, message } = &error {
        return TemplateError::new(&format!("view_{code}"), message.clone());
    }
    TemplateError::new(
        &format!("show_{}", error.kind().as_str()),
        error.to_string(),
    )
}
