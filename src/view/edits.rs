//! What a person's edits are, and what a Provider's changes to the data model do to them.
//!
//! An edit is a value a person put at a data-model path. The session keeps each viewer's edits
//! apart from the view the Provider wrote, and the rules here decide how the two meet, for the
//! session and for every renderer alike. A write or a removal at the edit's path or above it
//! replaces what the person did; one below it leaves the rest of what the person did standing;
//! one elsewhere changes nothing. Removing an element of an array is the one change that moves
//! paths: the edits of the elements after it move down one index with their elements.

use super::ViewViolation;
use super::state::set_value;
use serde_json::Value;

/// The most edits one viewer's overlay holds.
pub(super) const OVERLAY_ENTRIES: usize = 1024;
/// The most bytes one viewer's overlay holds, in paths and values.
pub(super) const OVERLAY_BYTES: usize = 1024 * 1024;

/// One value a person put at a path.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewEdit {
    /// The path as a JSON Pointer, in its canonical spelling.
    pub(super) path: String,
    pub(super) value: Value,
}

/// Decoded JSON Pointer segments, preserving empty object keys.
pub(super) fn segments(path: &str) -> Vec<String> {
    if path.is_empty() {
        return Vec::new();
    }
    path.strip_prefix('/')
        .unwrap_or(path)
        .split('/')
        .map(|part| part.replace("~1", "/").replace("~0", "~"))
        .collect()
}

/// The JSON Pointer of decoded segments. No segments means the root.
pub(super) fn pointer(segments: &[String]) -> String {
    let mut path = String::new();
    for segment in segments {
        path.push('/');
        path.push_str(&segment.replace('~', "~0").replace('/', "~1"));
    }
    path
}

/// The canonical spelling of a path: what two spellings of one place agree on.
pub(super) fn canonical(path: &str) -> String {
    pointer(&segments(path))
}

/// Whether `outer` is `inner` or a place above it.
fn covers(outer: &[String], inner: &[String]) -> bool {
    outer.len() <= inner.len() && inner[..outer.len()] == *outer
}

impl ViewEdit {
    /// Creates an edit with a canonical path. The overlay checks if it fits the model when applied.
    pub fn new(path: &str, value: Value) -> Self {
        Self {
            path: canonical(path),
            value,
        }
    }

    /// The edit's canonical JSON Pointer.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The value the person entered.
    pub fn value(&self) -> &Value {
        &self.value
    }

    /// What this edit weighs in an overlay.
    fn weight(&self) -> usize {
        self.path.len() + self.value.to_string().len()
    }
}

/// What a Provider write at `written` leaves of `edit`: nothing when the write is at the edit's
/// path or above it; when it is below, the rest of the edit's value, as one edit for each piece
/// the write did not reach; the edit itself when the write is elsewhere.
///
/// An array is not taken apart: a write inside an array the edit carries takes the whole array
/// from the edit. A value that is not an object has no part to take, so it is kept whole.
pub(super) fn after_write(edit: ViewEdit, written: &[String]) -> Vec<ViewEdit> {
    let at = segments(&edit.path);
    if covers(written, &at) {
        return Vec::new();
    }
    if !covers(&at, written) {
        return vec![edit];
    }
    let mut kept = Vec::new();
    without(&at, edit.value, &written[at.len()..], &mut kept);
    kept
}

fn without(at: &[String], value: Value, rest: &[String], kept: &mut Vec<ViewEdit>) {
    match value {
        Value::Object(mut fields) => {
            let Some((head, tail)) = rest.split_first() else {
                return;
            };
            let reached = fields.remove(head);
            for (key, child) in fields {
                let mut place = at.to_vec();
                place.push(key);
                kept.push(ViewEdit {
                    path: pointer(&place),
                    value: child,
                });
            }
            if let Some(child) = reached
                && !tail.is_empty()
            {
                let mut place = at.to_vec();
                place.push(head.clone());
                without(&place, child, tail, kept);
            }
        }
        Value::Array(_) => {}
        value => kept.push(ViewEdit {
            path: pointer(at),
            value,
        }),
    }
}

/// One change the Provider made to a data model, as it bears on the edits laid over it: what
/// [`ViewStream::apply`](super::ViewStream::apply) reports of an incremental message, for
/// [`ViewEditOverlay::reconcile`]. Places are decoded JSON Pointer segments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewModelChange {
    /// A value written at a place, or what was at a place removed from an object or not there.
    Written(Vec<String>),
    /// The element at `index` of the array at `array` removed, the elements after it moving down
    /// one index.
    ElementRemoved { array: Vec<String>, index: usize },
}

/// What `change` leaves of `edit`. A write takes the edit as [`after_write`] says. The removal of
/// an array element is a write at the element, which takes the edits of that element, and then
/// moves the edits of every later element down one index, so each stays with its element.
pub(super) fn after_change(edit: ViewEdit, change: &ViewModelChange) -> Vec<ViewEdit> {
    match change {
        ViewModelChange::Written(written) => after_write(edit, written),
        ViewModelChange::ElementRemoved { array, index } => {
            let mut element = array.clone();
            element.push(index.to_string());
            after_write(edit, &element)
                .into_iter()
                .filter_map(|mut kept| {
                    kept.path = pointer(&moved(&segments(&kept.path), change)?);
                    Some(kept)
                })
                .collect()
        }
    }
}

/// Where a place is once `change` is made: nowhere when the change is at the place or above it,
/// one index down when an earlier element of an array it is in was removed, and where it was
/// otherwise. It is the rule [`after_change`] moves an edit by, for a place that has no value.
pub(super) fn moved(at: &[String], change: &ViewModelChange) -> Option<Vec<String>> {
    match change {
        ViewModelChange::Written(written) => (!covers(written, at)).then(|| at.to_vec()),
        ViewModelChange::ElementRemoved { array, index } => {
            let mut at = at.to_vec();
            if covers(array, &at)
                && let Some(segment) = at.get_mut(array.len())
                && let Some(element) = element_index(segment)
            {
                if element == *index {
                    return None;
                }
                if element > *index {
                    *segment = (element - 1).to_string();
                }
            }
            // A place above the array, or beside it, stays where it is.
            Some(at)
        }
    }
}

/// The index an array segment names, written as JSON Pointer writes one: digits without a
/// leading zero.
pub(super) fn element_index(segment: &str) -> Option<usize> {
    if segment.is_empty()
        || (segment.starts_with('0') && segment.len() > 1)
        || !segment.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    segment.parse().ok()
}

/// Why an edit did not enter an overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewEditOverlayFull;

impl std::fmt::Display for ViewEditOverlayFull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the view edit overlay is full")
    }
}

impl std::error::Error for ViewEditOverlayFull {}

/// One viewer's edits that the Provider has not yet written back, oldest first.
#[derive(Debug, Default, Clone)]
pub struct ViewEditOverlay {
    entries: Vec<(ViewEdit, usize)>,
    bytes: usize,
}

impl ViewEditOverlay {
    /// Whether this overlay holds any edits.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Takes `edit` after the ones held. It replaces the ones at its own path and below, which
    /// it overwrites; one that does not fit the bounds is refused and nothing changes.
    pub fn push(&mut self, edit: ViewEdit) -> Result<(), ViewEditOverlayFull> {
        let at = segments(&edit.path);
        let weight = edit.weight();
        let (count, bytes) = self
            .entries
            .iter()
            .filter(|(held, _)| !covers(&at, &segments(&held.path)))
            .fold((0, 0), |(count, bytes), (_, size)| {
                (count + 1, bytes + size)
            });
        if count + 1 > OVERLAY_ENTRIES || bytes + weight > OVERLAY_BYTES {
            return Err(ViewEditOverlayFull);
        }
        self.entries
            .retain(|(held, _)| !covers(&at, &segments(&held.path)));
        self.entries.push((edit, weight));
        self.bytes = bytes + weight;
        Ok(())
    }

    /// What the held edits become once the Provider has made `change`: a change at an edit's
    /// path or above it takes the edit, one below it takes that part, and the removal of an
    /// earlier array element moves the edit down one index with its element.
    pub fn reconcile(&mut self, change: &ViewModelChange) {
        if self.entries.is_empty() {
            return;
        }
        let held = std::mem::take(&mut self.entries);
        for (edit, _) in held {
            for kept in after_change(edit, change) {
                let weight = kept.weight();
                self.entries.push((kept, weight));
            }
        }
        self.bytes = self.entries.iter().map(|(_, size)| size).sum();
    }

    /// `base` with the held edits written into it, oldest first.
    pub fn laid_over(&self, base: &Value) -> Result<Value, ViewViolation> {
        let mut model = base.clone();
        for (edit, _) in &self.entries {
            set_value(&mut model, &edit.path, &edit.value)?;
        }
        Ok(model)
    }

    /// The held edits in the order the viewer made them.
    pub fn edits(&self) -> impl Iterator<Item = &ViewEdit> {
        self.entries.iter().map(|(edit, _)| edit)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    fn after(path: &str, value: Value, written: &str) -> Vec<(String, Value)> {
        after_write(ViewEdit::new(path, value), &segments(written))
            .into_iter()
            .map(|edit| (edit.path, edit.value))
            .collect()
    }

    #[test]
    fn a_write_at_the_path_or_above_it_takes_the_edit() {
        assert_eq!(after("/a/b", json!(1), "/a/b"), vec![]);
        assert_eq!(after("/a/b", json!(1), "/a"), vec![]);
        assert_eq!(after("/a/b", json!(1), ""), vec![]);
    }

    #[test]
    fn a_write_elsewhere_leaves_the_edit_alone() {
        assert_eq!(
            after("/a/b", json!(1), "/a/c"),
            vec![("/a/b".to_owned(), json!(1))]
        );
        assert_eq!(
            after("/a/b", json!(1), "/ab"),
            vec![("/a/b".to_owned(), json!(1))]
        );
    }

    #[test]
    fn a_write_below_the_path_leaves_the_rest_of_the_value() {
        let mut kept = after("/form", json!({"a": 1, "b": {"x": 2, "y": 3}}), "/form/b/x");
        kept.sort_by(|left, right| left.0.cmp(&right.0));
        assert_eq!(
            kept,
            vec![
                ("/form/a".to_owned(), json!(1)),
                ("/form/b/y".to_owned(), json!(3)),
            ]
        );
        // The only part is the one written.
        assert_eq!(after("/form", json!({"a": 1}), "/form/a"), vec![]);
    }

    #[test]
    fn an_array_is_not_taken_apart_and_a_scalar_has_no_part_to_take() {
        assert_eq!(after("/tags", json!(["a", "b"]), "/tags/0"), vec![]);
        assert_eq!(
            after("/form", json!({"list": [1, 2], "n": 1}), "/form/list/1"),
            vec![("/form/n".to_owned(), json!(1))]
        );
        assert_eq!(
            after("/form", json!("text"), "/form/a"),
            vec![("/form".to_owned(), json!("text"))]
        );
    }

    #[test]
    fn paths_are_compared_by_their_decoded_segments() {
        assert_eq!(canonical("a//b/"), "/a//b/");
        assert_eq!(canonical(""), "");
        assert_eq!(segments("/a~1b/c~0d"), vec!["a/b", "c~d"]);
        assert_eq!(
            after("/a~1b", json!(1), "/a/b"),
            vec![("/a~1b".to_owned(), json!(1))]
        );
    }

    #[test]
    fn an_overlay_is_bounded_and_a_later_edit_replaces_the_ones_it_overwrites() {
        let mut overlay = ViewEditOverlay::default();
        overlay.push(ViewEdit::new("/a/b", json!(1))).unwrap();
        overlay.push(ViewEdit::new("/c", json!(2))).unwrap();
        overlay.push(ViewEdit::new("/a", json!({"b": 3}))).unwrap();
        let held: Vec<&str> = overlay.edits().map(|edit| edit.path.as_str()).collect();
        assert_eq!(held, vec!["/c", "/a"]);
        assert_eq!(
            overlay.laid_over(&json!({})).unwrap(),
            json!({"c": 2, "a": {"b": 3}})
        );
        let mut full = ViewEditOverlay::default();
        for index in 0..OVERLAY_ENTRIES {
            full.push(ViewEdit::new(&format!("/k{index}"), json!(index)))
                .unwrap();
        }
        assert_eq!(
            full.push(ViewEdit::new("/more", json!(1))),
            Err(ViewEditOverlayFull)
        );
        // The one that replaces a held one does fit.
        full.push(ViewEdit::new("/k0", json!("again"))).unwrap();
        let mut heavy = ViewEditOverlay::default();
        assert_eq!(
            heavy.push(ViewEdit::new("/big", json!("x".repeat(OVERLAY_BYTES)))),
            Err(ViewEditOverlayFull)
        );
        assert!(heavy.is_empty());
    }

    #[test]
    fn a_write_changes_what_an_overlay_holds_by_the_one_rule() {
        let mut overlay = ViewEditOverlay::default();
        overlay
            .push(ViewEdit::new("/form", json!({"a": 1, "b": 2})))
            .unwrap();
        overlay.push(ViewEdit::new("/other", json!(3))).unwrap();
        overlay.reconcile(&ViewModelChange::Written(segments("/form/a")));
        assert_eq!(
            overlay.laid_over(&json!({"form": {"a": 9}})).unwrap(),
            json!({"form": {"a": 9, "b": 2}, "other": 3})
        );
        overlay.reconcile(&ViewModelChange::Written(segments("")));
        assert!(overlay.is_empty());
    }

    #[test]
    fn a_person_s_null_is_stored() {
        let mut overlay = ViewEditOverlay::default();
        overlay
            .push(ViewEdit::new("/selected", json!(null)))
            .unwrap();
        assert_eq!(
            overlay.laid_over(&json!({"selected": "row"})).unwrap(),
            json!({"selected": null})
        );
    }

    fn removed(path: &str, value: Value, array: &str, index: usize) -> Vec<(String, Value)> {
        let change = ViewModelChange::ElementRemoved {
            array: segments(array),
            index,
        };
        after_change(ViewEdit::new(path, value), &change)
            .into_iter()
            .map(|edit| (edit.path, edit.value))
            .collect()
    }

    #[test]
    fn removing_an_array_element_takes_its_edits_and_moves_the_later_ones_down() {
        // The element itself, and everything in it, goes with it.
        assert_eq!(removed("/rows/1/note", json!("x"), "/rows", 1), vec![]);
        assert_eq!(removed("/rows/1", json!({"id": "B"}), "/rows", 1), vec![]);
        // A later element's edit stays with its element.
        assert_eq!(
            removed("/rows/1/note", json!("x"), "/rows", 0),
            vec![("/rows/0/note".to_owned(), json!("x"))]
        );
        assert_eq!(
            removed("/rows/12", json!(1), "/rows", 3),
            vec![("/rows/11".to_owned(), json!(1))]
        );
        // An earlier element's edit, and one elsewhere, are where they were.
        assert_eq!(
            removed("/rows/0/note", json!("x"), "/rows", 1),
            vec![("/rows/0/note".to_owned(), json!("x"))]
        );
        assert_eq!(
            removed("/other/1", json!("x"), "/rows", 0),
            vec![("/other/1".to_owned(), json!("x"))]
        );
        // An edit that carries the array is not taken apart: a removal inside it takes the array.
        assert_eq!(removed("/rows", json!([1, 2]), "/rows", 0), vec![]);
        assert_eq!(
            removed("", json!({"rows": [1], "n": 1}), "/rows", 0),
            vec![("/n".to_owned(), json!(1))]
        );
        // Arrays inside arrays move by their own index only.
        assert_eq!(
            removed("/grid/2/3", json!(1), "/grid/2", 1),
            vec![("/grid/2/2".to_owned(), json!(1))]
        );
        assert_eq!(
            removed("/grid/2/3", json!(1), "/grid", 0),
            vec![("/grid/1/3".to_owned(), json!(1))]
        );
    }

    #[test]
    fn an_overlay_follows_the_removal_of_an_element_before_the_one_edited() {
        let mut overlay = ViewEditOverlay::default();
        overlay
            .push(ViewEdit::new("/rows/1/note", json!("draft")))
            .unwrap();
        overlay.reconcile(&ViewModelChange::ElementRemoved {
            array: segments("/rows"),
            index: 0,
        });
        assert_eq!(
            overlay
                .laid_over(&json!({"rows": [{"id": "B"}, {"id": "C"}]}))
                .unwrap(),
            json!({"rows": [{"id": "B", "note": "draft"}, {"id": "C"}]})
        );
    }
}
