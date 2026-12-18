//! Synchronous view lifecycle shared by in-process hosts and browser adapters.
use super::edits::{
    ViewEdit, ViewEditOverlay, ViewEditOverlayFull, ViewModelChange, after_change, moved, pointer,
    segments,
};
use super::{
    ViewState, ViewViolation, message,
    state::Applier,
    validate::{afui_catalog, validate_resolved},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};

#[cfg(all(feature = "web", feature = "template"))]
#[path = "web.rs"]
mod web;
#[cfg(all(feature = "web", feature = "template"))]
pub use web::*;

/// How many of a panel's latest writes are kept, to judge an edit that was made before them.
const WRITE_LOG: usize = 1024;
/// How many edits one viewer may have refused at once, each by its own path; beyond that the
/// viewer's refusals are held as one, at the root.
const REFUSED_PATHS: usize = 1024;

/// One panel: the view the Provider wrote, the number of its writes, and each viewer's seat.
///
/// What a viewer sees is the view with that viewer's edits laid over it. The view is shared; the
/// edits are not, so one viewer's typing never shows on another's screen, and the Provider
/// decides what to carry across by writing it back.
pub struct ViewBinding {
    view: ViewState,
    /// The focus keys the panel's declaration lets its view request.
    requests_focus: Vec<String>,
    /// The number of writes the Provider has made to this view, a replacement being one.
    revision: u64,
    /// The latest writes, oldest first, by revision and the changes each made to the data model.
    log: VecDeque<(u64, Vec<ViewModelChange>)>,
    /// The latest revision no longer in `log`; an edit made before it cannot be judged.
    forgotten: u64,
    seats: BTreeMap<String, Seat>,
}

/// What the session holds for one viewer of a panel.
#[derive(Default)]
struct Seat {
    overlay: ViewEditOverlay,
    /// The edits that did not enter the overlay, by path.
    refused: BTreeMap<String, EditRefusal>,
    /// The number of the last edit the viewer made that has been dealt with.
    last_edit: u64,
    /// The revision the viewer was last handed a view at: edits it made before that and sent
    /// after are judged against it, because the page laid them over that view itself.
    floor: u64,
    /// What the viewer was last told about its refused edits, so that it is told again only
    /// when that changes.
    #[cfg(all(feature = "web", feature = "template"))]
    told: Option<Value>,
}

impl Seat {
    /// An edit at `path` could not be kept: it is refused until it is dealt with.
    fn refuse(&mut self, path: &str, code: &'static str, message: &str) -> EditOutcome {
        let refusal = EditRefusal {
            code,
            message: message.to_owned(),
        };
        if self.refused.len() >= REFUSED_PATHS && !self.refused.contains_key(path) {
            // Past what is kept apart, what is refused is held as one: the whole view.
            self.refused.clear();
            self.refused.insert(String::new(), refusal);
        } else {
            self.refused.insert(path.to_owned(), refusal);
        }
        EditOutcome::Refused
    }

    /// Whether `message`, which says which edits are refused, is news to the viewer.
    #[cfg(all(feature = "web", feature = "template"))]
    fn announce(&mut self, message: &Value) -> bool {
        let none = message["edits_refused"]["refused"]
            .as_array()
            .is_none_or(Vec::is_empty);
        match &self.told {
            None if none => false,
            Some(told) if told == message => false,
            _ => {
                self.told = Some(message.clone());
                true
            }
        }
    }
}

#[derive(Clone)]
struct EditRefusal {
    code: &'static str,
    message: String,
}

/// What became of an edit.
#[derive(Debug)]
pub enum EditOutcome {
    /// It is in the overlay, as these edits.
    Kept(Vec<ViewEdit>),
    /// A write of the Provider's since it was made took all of it.
    Overtaken,
    /// It could not be kept, and the viewer's actions are refused until it is dealt with.
    Refused,
}

impl ViewBinding {
    /// Start with an empty panel and the focus keys its actions may request.
    pub fn new(requests_focus: Vec<String>) -> Self {
        Self {
            view: ViewState::default(),
            requests_focus,
            revision: 0,
            log: VecDeque::new(),
            forgotten: 0,
            seats: BTreeMap::new(),
        }
    }

    /// The Provider made `changes` to the data model in one write: the revision it makes, and the
    /// viewers whose refusals it changed. A refusal follows its place as an edit does: a change at
    /// it or above it lifts it, and the removal of an earlier array element moves it down.
    fn write(&mut self, changes: Vec<ViewModelChange>) -> (u64, Vec<String>) {
        self.revision += 1;
        let mut lifted = Vec::new();
        for (viewer, seat) in &mut self.seats {
            for change in &changes {
                seat.overlay.reconcile(change);
            }
            let refused = std::mem::take(&mut seat.refused);
            let before: Vec<String> = refused.keys().cloned().collect();
            for (path, refusal) in refused {
                let mut at = Some(segments(&path));
                for change in &changes {
                    at = at.and_then(|at| moved(&at, change));
                }
                if let Some(at) = at {
                    seat.refused.insert(pointer(&at), refusal);
                }
            }
            if !seat.refused.keys().eq(before.iter()) {
                lifted.push(viewer.clone());
            }
        }
        self.log.push_back((self.revision, changes));
        while self.log.len() > WRITE_LOG {
            if let Some((revision, _)) = self.log.pop_front() {
                self.forgotten = revision;
            }
        }
        (self.revision, lifted)
    }

    /// The provider's model with this viewer's edits laid over.
    fn model_seen_by(&self, viewer: &str) -> Value {
        self.seats
            .get(viewer)
            .filter(|seat| !seat.overlay.is_empty())
            .and_then(|seat| seat.overlay.laid_over(&self.view.data_model).ok())
            .unwrap_or_else(|| self.view.data_model.clone())
    }

    /// The view as `viewer` has it, including the viewer's own edits.
    pub fn seen_by(&self, viewer: &str) -> ViewState {
        ViewState {
            components: self.view.components.clone(),
            data_model: self.model_seen_by(viewer),
            content: self.view.content.clone(),
            primary_action: self.view.primary_action.clone(),
            actions: self.view.actions.clone(),
        }
    }

    /// Takes one edit of `viewer`, made on a view at `revision`.
    pub fn take_edit(
        &mut self,
        viewer: &str,
        edit: ViewEdit,
        revision: u64,
        number: u64,
    ) -> EditOutcome {
        let own = edit.path.clone();
        let seat = self.seats.entry(viewer.to_owned()).or_default();
        seat.last_edit = number;
        let refuse =
            |seat: &mut Seat, code: &'static str, message: &str| seat.refuse(&own, code, message);
        let basis = revision.max(seat.floor);
        if basis > self.revision {
            return refuse(
                seat,
                "view_edit_invalid",
                "The edit says it was made on a view the session has not written",
            );
        }
        if basis < self.forgotten {
            return refuse(
                seat,
                "view_edit_stale",
                "The edit was made too long before the view changed for the session to judge it",
            );
        }
        // The edit was made on the view as it stood at `basis`: every change since then is laid
        // on it in turn, so it lands where its place now is, or not at all. What is refused or
        // settled from here on is at that place.
        let mut pieces = vec![edit];
        let mut place = Some(segments(&own));
        for change in self
            .log
            .iter()
            .filter(|(written, _)| *written > basis)
            .flat_map(|(_, changes)| changes)
        {
            pieces = pieces
                .into_iter()
                .flat_map(|piece| after_change(piece, change))
                .collect();
            place = place.and_then(|at| moved(&at, change));
        }
        // A change at the edit's place or above it took the edit, and lifted what was refused
        // there with it.
        let Some(place) = place else {
            return EditOutcome::Overtaken;
        };
        let own = pointer(&place);
        if pieces.is_empty() {
            Self::settle(seat, &own);
            return EditOutcome::Overtaken;
        }
        let refuse =
            |seat: &mut Seat, code: &'static str, message: &str| seat.refuse(&own, code, message);
        let mut next = seat.overlay.clone();
        let fits = || -> Result<(), &'static str> {
            let mut model = next
                .laid_over(&self.view.data_model)
                .map_err(|_| "view_edit_invalid")?;
            for piece in &pieces {
                super::state::set_value(&mut model, &piece.path, &piece.value)
                    .map_err(|_| "view_edit_invalid")?;
            }
            Ok(())
        };
        if let Err(code) = fits() {
            return refuse(seat, code, "The edit does not fit the view's data model");
        }
        for piece in &pieces {
            if let Err(ViewEditOverlayFull) = next.push(piece.clone()) {
                return refuse(
                    seat,
                    "view_overlay_full",
                    "The viewer already has as many edits waiting as the session keeps",
                );
            }
        }
        seat.overlay = next;
        Self::settle(seat, &own);
        EditOutcome::Kept(pieces)
    }

    /// The viewer made an edit at `path` that is not refused: whatever was refused there, or
    /// beneath it, is no longer outstanding.
    fn settle(seat: &mut Seat, path: &str) {
        let at = segments(path);
        seat.refused
            .retain(|refused, _| !covers_path(&at, &segments(refused)));
    }

    /// The message that tells `viewer` which of its edits are refused, empty when none is.
    pub fn refusals_for(&self, viewer: &str) -> Value {
        let refused: Vec<Value> = self
            .seats
            .get(viewer)
            .into_iter()
            .flat_map(|seat| seat.refused.iter())
            .map(|(path, refusal)| {
                json!({"path": path, "code": refusal.code, "message": refusal.message})
            })
            .collect();
        json!({"edits_refused": {"refused": refused}})
    }

    fn first_refused(&self, viewer: &str) -> Option<(&String, &EditRefusal)> {
        self.seats.get(viewer)?.refused.iter().next()
    }
}

fn covers_path(outer: &[String], inner: &[String]) -> bool {
    outer.len() <= inner.len() && inner[..outer.len()] == *outer
}

/// A non-terminal progress update directed to the viewer that triggered an action.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ViewActionProgress {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
}

/// A terminal reply directed to the viewer that triggered an action.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ViewActionReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
}

impl ViewState {
    /// The operations that build this view from an empty one, as one replacement carries them:
    /// the data model it holds, then its components, then the view's own action slots. An empty
    /// view needs none.
    pub fn operations(&self) -> Vec<Value> {
        let mut operations = Vec::new();
        if self.data_model != json!({}) {
            operations.push(json!({"update_data_model": {"value": self.data_model}}));
        }
        if !self.components.is_empty() {
            operations.push(json!({"update_components": {"components": self.components}}));
        }
        if let Some(update) = self.view_update() {
            operations.push(update);
        }
        operations
    }

    /// The `update_view` that sets the slots this view holds; none when they are empty.
    fn view_update(&self) -> Option<Value> {
        if self.content.is_none() && self.primary_action.is_none() && self.actions.is_empty() {
            return None;
        }
        let mut body = serde_json::Map::new();
        if let Some(content) = &self.content {
            body.insert("content".to_owned(), content.clone());
        }
        if let Some(primary) = &self.primary_action {
            body.insert("primary_action".to_owned(), json!(primary));
        }
        if !self.actions.is_empty() {
            body.insert("actions".to_owned(), json!(self.actions));
        }
        Some(json!({"update_view": body}))
    }
}

struct Projected {
    view: ViewState,
    writes: Vec<(usize, Vec<ViewModelChange>)>,
}

/// A viewer's restored state with the provider revision and acknowledged edit number.
pub struct ViewReplay {
    pub revision: u64,
    pub edits: u64,
    pub view: ViewState,
}

impl ViewBinding {
    /// Commit a batch atomically, then reconcile every viewer's pending edits.
    pub fn apply(&mut self, messages: &[Value]) -> Result<u64, ViewViolation> {
        validate_resolved(afui_catalog()?, messages)?;
        let batch = self.project(messages, |error| error, |error| error)?;
        self.commit(batch, |_, _, _| {});
        Ok(self.revision)
    }

    // Delivery adapters can check replay size before making the batch visible.
    fn project<E>(
        &self,
        messages: &[Value],
        apply_error: impl Fn(ViewViolation) -> E,
        tree_error: impl Fn(ViewViolation) -> E,
    ) -> Result<Projected, E> {
        let mut view = Applier::new(self.view.clone());
        let mut writes = Vec::new();
        for (index, message) in messages.iter().enumerate() {
            let changes = view.apply(message).map_err(&apply_error)?;
            view.state()
                .validate_component_tree()
                .and_then(|()| view.state().validate_focus(&self.requests_focus))
                .map_err(&tree_error)?;
            if message.get("update_data_model").is_some() || message.get("replace").is_some() {
                writes.push((index, changes));
            }
        }
        Ok(Projected {
            view: view.finish(),
            writes,
        })
    }

    fn commit(&mut self, batch: Projected, mut written: impl FnMut(usize, u64, Vec<String>)) {
        self.view = batch.view;
        for (index, changes) in batch.writes {
            let (revision, freed) = self.write(changes);
            written(index, revision, freed);
        }
    }

    /// Start or resume a viewer at a consistent revision with its own pending edits.
    pub fn replay(&mut self, viewer: &str) -> ViewReplay {
        let seat = self.seats.entry(viewer.to_owned()).or_default();
        seat.floor = self.revision;
        self.snapshot(viewer)
    }

    /// Read the current projection without advancing the viewer's edit basis.
    /// Publishing a snapshot does not imply the viewer has received it yet.
    pub fn snapshot(&self, viewer: &str) -> ViewReplay {
        ViewReplay {
            revision: self.revision,
            edits: self.seats.get(viewer).map_or(0, |seat| seat.last_edit),
            view: self.seen_by(viewer),
        }
    }

    /// Release this viewer's private edits on permanent departure.
    pub fn forget(&mut self, viewer: &str) {
        self.seats.remove(viewer);
    }

    fn action_model(&self, viewer: &str) -> Result<Value, ViewViolation> {
        if let Some((path, refusal)) = self.first_refused(viewer) {
            return Err(ViewViolation {
                code: "view_edits_unsynced",
                path: path.clone(),
                message: format!(
                    "the edit at {path} was not kept ({}), so the Provider would not see what the person entered",
                    refusal.code
                ),
            });
        }
        Ok(self.model_seen_by(viewer))
    }

    /// Validate an action against the catalog and pass its author's model to the handler.
    pub fn act<T>(
        &self,
        viewer: &str,
        action: &Value,
        handle: impl FnOnce(&Value, Value) -> T,
    ) -> Result<T, ViewViolation> {
        let model = self.action_model(viewer)?;
        let payload = message::read_action(afui_catalog()?, action)?;
        Ok(handle(payload, model))
    }
}

/// What a renderer reported of itself, with the viewer and the panel it was drawing.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewFault {
    /// The viewer whose renderer reported it.
    pub participant_id: String,
    /// The panel the viewer had mounted.
    pub panel: String,
    /// Whether the renderer can no longer show the view. It then shows only a notice, ignores
    /// whatever the session sends, and reports nothing more.
    pub fatal: bool,
    /// What kind of condition it is, stable enough to act on: one of the codes the catalog lists
    /// in `#/$defs/FaultCode`, or `view_fault_invalid`, the session's own, for a report that did
    /// not follow `#/renderer/fault`.
    pub code: String,
    /// A JSON Pointer to the place in the message or replacement the renderer was reading,
    /// counted from its first message; empty when the fault concerns no place.
    pub path: String,
    /// What the renderer says went wrong. It holds no value from the content.
    pub message: String,
}

impl ViewFault {
    /// Read an ordered fault report with the host's own viewer and panel
    /// identities. An unreadable report still reaches the host without
    /// forwarding any unvalidated message or content.
    pub fn from_report(participant_id: &str, panel: String, report: &Value) -> Self {
        let participant_id = participant_id.to_owned();
        match afui_catalog().and_then(|catalog| message::FaultReport::parse(catalog, report)) {
            Ok(read) => Self {
                participant_id,
                panel,
                fatal: read.fatal,
                code: read.code,
                path: read.path,
                message: read.message,
            },
            Err(unreadable) => Self {
                participant_id,
                panel,
                fatal: message::FaultReport::said_fatal(report),
                code: "view_fault_invalid".to_owned(),
                path: unreadable.path,
                message: "The fault report does not follow the view protocol".to_owned(),
            },
        }
    }
}
