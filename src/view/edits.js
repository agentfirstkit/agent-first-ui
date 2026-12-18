// What a person's edits are, and what a Provider's changes to the data model do to them. The session keeps the same
// rules (`after_change` in edits.rs), so what the person sees and what the Provider is told never part.
//
// An edit is `{path, value, ...}`: a value the person put at a data-model path. A change is what `DataModel.set` and
// `DataModel.remove` report: `{written: segments}` for a write, or a removal from an object, at a place, and
// `{removed: {array, index}}` for the removal of an array element.
//
// A write at the edit's path or above it takes the edit whole; a write below it takes that part and leaves the rest as
// one edit for each piece the write did not reach; a write elsewhere leaves it alone. An array is not taken apart: a
// write inside an array the edit carries takes the whole array. A value that is not an object has no part to take, so
// it is kept whole. The removal of an array element is a write at the element, and then moves the edits of every later
// element down one index, so each stays with its element.
const editCovers = (outer, inner) => outer.length <= inner.length && outer.every((part, index) => inner[index] === part);
function afterWrite(edit, written) {
  const at = parts(edit.path);
  if (editCovers(written, at)) return [];
  if (!editCovers(at, written)) return [edit];
  const kept = [];
  (function without(place, value, rest) {
    if (Array.isArray(value)) return;
    if (value === null || typeof value !== 'object') { kept.push({...edit, path: pointerOf(place), value}); return; }
    const [head, ...tail] = rest;
    for (const key of Object.keys(value).sort()) {
      if (key !== head) kept.push({...edit, path: pointerOf([...place, key]), value: value[key]});
      else if (tail.length) without([...place, key], value[key], tail);
    }
  })(at, edit.value, written.slice(at.length));
  return kept;
}
// Where a place is once a change is made: null when the change is at the place or above it, one index down when an
// earlier element of an array it is in was removed, and where it was otherwise.
function movedBy(at, change) {
  if (change.written) return editCovers(change.written, at) ? null : at;
  const {array, index} = change.removed;
  if (!editCovers(array, at) || at.length === array.length || !validIndex(at[array.length])) return at;
  const element = Number(at[array.length]);
  if (element === index) return null;
  return element > index ? [...array, String(element - 1), ...at.slice(array.length + 1)] : at;
}
function afterChange(edit, change) {
  if (change.written) return afterWrite(edit, change.written);
  const element = [...change.removed.array, String(change.removed.index)];
  return afterWrite(edit, element).flatMap(kept => {
    const at = movedBy(parts(kept.path), change);
    return at ? [{...kept, path: pointerOf(at)}] : [];
  });
}
