//! One decision shared by multiple viewers. Only a successful action ends it.
use super::{ViewBinding, ViewEdit, ViewViolation, message::EditReport, validate::afui_catalog};
use crate::{
    Outcome, UiFailure, codes, lock,
    provider::{Document, Emit, Event, Input, Payload, Provider, State},
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Mutex};

type EditListener = dyn Fn(&str, &[ViewEdit]) + Send + Sync;
struct Pending {
    view: ViewBinding,
    attached: BTreeSet<String>,
    outcome: Option<Outcome<Value>>,
}

/// A single-panel view whose handler checks the action against the domain
/// and returns the decision, without committing external side effects.
pub struct Decision<F> {
    document: Document,
    pending: Mutex<Pending>,
    decide: F,
    assets: std::collections::BTreeMap<String, (std::fs::File, u64)>,
    on_edit: Option<Box<EditListener>>,
}

fn invalid(error: ViewViolation) -> UiFailure {
    UiFailure::new(error.code, error.message).with_details(json!({"path":error.path}))
}

impl<F: Fn(&Value, Value) -> Result<Value, UiFailure> + Send + Sync> Decision<F> {
    pub fn new(document: Document, messages: &[Value], decide: F) -> Result<Self, UiFailure> {
        document
            .validate()
            .map_err(|_| codes::PROTOCOL_INVALID.error("invalid view declaration"))?;
        let [panel] = document.declaration.panels.as_slice() else {
            return Err(codes::PROTOCOL_INVALID.error("a decision needs one panel"));
        };
        if document.declaration.contract != super::VIEW_CONTRACT {
            return Err(codes::PROTOCOL_INVALID.error("a decision requires a view"));
        }
        let mut view = ViewBinding::new(panel.requests_focus.clone());
        view.apply(messages).map_err(invalid)?;
        Ok(Self {
            document,
            pending: Mutex::new(Pending {
                view,
                attached: BTreeSet::new(),
                outcome: None,
            }),
            decide,
            assets: Default::default(),
            on_edit: None,
        })
    }

    /// Record only edits accepted by the view binding.
    #[must_use]
    pub fn on_edit(mut self, listener: impl Fn(&str, &[ViewEdit]) + Send + Sync + 'static) -> Self {
        self.on_edit = Some(Box::new(listener));
        self
    }

    /// Hold media files by descriptor and expose only their reference and size.
    pub fn with_assets(
        mut self,
        root: &std::path::Path,
        files: &std::collections::BTreeMap<String, std::path::PathBuf>,
    ) -> Result<Self, UiFailure> {
        use crate::media;
        let unreadable = || UiFailure::new("asset_unreadable", "The asset could not be opened");
        let view = self.document.view.as_mut().ok_or_else(unreadable)?;
        for (id, path) in files {
            crate::validate_key("asset", id).map_err(|_| unreadable())?;
            let media_type = media::media_type_of(path)
                .ok_or_else(|| UiFailure::new("asset_format_invalid", "Unsupported media type"))?;
            let (directory, relative) = if path.is_absolute() {
                (
                    path.parent().ok_or_else(unreadable)?,
                    std::path::Path::new(path.file_name().ok_or_else(unreadable)?),
                )
            } else {
                (root, path.as_path())
            };
            let dir = walkdir::cursor::Dir::open(directory).map_err(|_| unreadable())?;
            let file = media::open_file_beneath(dir, relative).ok_or_else(unreadable)?;
            let meta = file.metadata().map_err(|_| unreadable())?;
            if !meta.is_file() || meta.len() > media::MAX_MEDIA_BYTES {
                return Err(UiFailure::new(
                    "asset_rejected",
                    "The asset exceeds the media policy",
                ));
            }
            self.assets.insert(id.clone(), (file, meta.len()));
            view.assets.insert(
                id.clone(),
                crate::UiBytesRef {
                    ref_id: id.clone(),
                    media_type: media_type.into(),
                    size_bytes: Some(meta.len()),
                    url: None,
                },
            );
        }
        Ok(self)
    }

    pub fn outcome(&self) -> Option<Outcome<Value>> {
        lock(&self.pending).outcome.clone()
    }
}

impl Pending {
    fn require(&self, id: &str) -> Result<(), UiFailure> {
        if self.attached.contains(id) {
            Ok(())
        } else {
            Err(codes::PARTICIPANT_UNKNOWN.error("viewer is not attached"))
        }
    }
}

impl ViewBinding {
    /// Full, viewer-specific projection for a Provider snapshot.
    pub fn provider_state(&self, id: &str) -> State {
        let replay = self.snapshot(id);
        State {
            revision: replay
                .revision
                .saturating_add(replay.edits)
                .saturating_add(1),
            values: [
                (
                    "view".into(),
                    Payload::Json(json!({"replace": {
                        "revision": replay.revision, "edits": replay.edits,
                        "messages": replay.view.operations()
                    }})),
                ),
                ("refusals".into(), Payload::Json(self.refusals_for(id))),
            ]
            .into(),
        }
    }

    /// Apply an ordered viewer report, returning only newly accepted edits.
    pub fn accept_report(&mut self, id: &str, value: &Value) -> Result<Vec<ViewEdit>, UiFailure> {
        let edit = EditReport::parse(afui_catalog().map_err(invalid)?, value).map_err(invalid)?;
        let last = self.snapshot(id).edits;
        if edit.number == last.saturating_add(1) {
            if let super::EditOutcome::Kept(edits) = self.take_edit(
                id,
                ViewEdit::new(&edit.path, edit.value),
                edit.revision,
                edit.number,
            ) {
                return Ok(edits);
            }
        } else if edit.number > last {
            return Err(codes::PROTOCOL_INVALID.error("missing view edit"));
        }
        Ok(Vec::new())
    }
}

impl<F: Fn(&Value, Value) -> Result<Value, UiFailure> + Send + Sync> Provider for Decision<F> {
    fn document(&self) -> &Document {
        &self.document
    }
    fn handle(&self, input: Input, emit: Emit) -> Result<(), UiFailure> {
        let mut pending = lock(&self.pending);
        if pending.outcome.is_some() {
            return Err(codes::SESSION_ENDED.error("the decision has ended"));
        }
        let events = match input {
            Input::Attach { participant } => {
                let id = participant.id;
                pending.attached.insert(id.clone());
                pending.view.replay(&id);
                vec![Event::Snapshot {
                    state: pending.view.provider_state(&id),
                    participant_id: id,
                }]
            }
            Input::Detach { participant_id } => {
                pending.attached.remove(&participant_id);
                pending.view.forget(&participant_id);
                vec![]
            }
            Input::Message {
                participant_id: id,
                payload: Payload::Json(value),
            } => {
                pending.require(&id)?;
                let edits = pending.view.accept_report(&id, &value)?;
                if !edits.is_empty()
                    && let Some(listener) = &self.on_edit
                {
                    listener(&id, &edits);
                }
                vec![Event::Snapshot {
                    state: pending.view.provider_state(&id),
                    participant_id: id,
                }]
            }
            Input::Request {
                participant_id,
                request_id,
                payload: Payload::Json(action),
            } => {
                pending.require(&participant_id)?;
                let result = pending
                    .view
                    .act(&participant_id, &action, &self.decide)
                    .map_err(invalid)??;
                let outcome = Outcome::Completed(result);
                pending.outcome = Some(outcome.clone());
                vec![
                    Event::Answer {
                        participant_id,
                        request_id,
                        result: Ok(Payload::Json(json!({}))),
                    },
                    Event::End { outcome },
                ]
            }
            Input::Release { participant_id, .. } => {
                pending.require(&participant_id)?;
                vec![]
            }
            Input::Read {
                participant_id,
                request_id,
                ref_id,
                offset,
                limit,
            } => {
                pending.require(&participant_id)?;
                let invalid = || codes::BYTES_RANGE_INVALID.error("invalid asset range");
                let (file, length) = self.assets.get(&ref_id).ok_or_else(invalid)?;
                let remaining = length.checked_sub(offset).ok_or_else(invalid)?;
                let len = crate::provider::read_limit(limit)?.min(remaining as usize);
                let data = crate::byte_source::read_file_range(file, offset, len)
                    .map_err(|_| invalid())?;
                if data.len() != len {
                    return Err(invalid());
                }
                vec![Event::Chunk {
                    participant_id,
                    request_id,
                    data,
                    end: len as u64 == remaining,
                }]
            }
            Input::Close => {
                pending.outcome = Some(Outcome::Closed);
                vec![Event::End {
                    outcome: Outcome::Closed,
                }]
            }
            Input::Watch { .. } | Input::Presentation { .. } | Input::Cancel { .. } => vec![],
            _ => return Err(codes::REQUEST_UNSUPPORTED.error("unsupported decision input")),
        };
        drop(pending);
        events.into_iter().try_for_each(|event| emit(event))
    }
}
