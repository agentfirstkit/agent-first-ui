// JSON Pointer uses the empty string for the root and preserves empty segments.
const parts = path => path === '' ? [] : path.slice(1).split('/').map(part => part.replace(/~1/g, '/').replace(/~0/g, '~'));
const dataError = message => Object.assign(new Error(message), {name:'DataError'});
const validIndex = key => /^(0|[1-9][0-9]*)$/.test(key);
const pointerOf = segments => segments.map(part => '/' + part.replace(/~/g, '~0').replace(/\//g, '~1')).join('');
const canonical = path => pointerOf(parts(path));
const isJsonPointer = path => typeof path === 'string' && (path === '' || (path.startsWith('/') && !/~(?![01])/u.test(path)));
function bindingPointer(binding, itemPointer = null) {
  if (typeof binding?.['@path'] === 'string') return binding['@path'];
  if (typeof binding?.['@item'] === 'string' && itemPointer !== null) return itemPointer + binding['@item'];
  return null;
}
function readPointer(value, path) {
  for (const part of parts(path)) {
    if (value === null || typeof value !== 'object' || (Array.isArray(value) && !validIndex(part))) return undefined;
    value = Object.hasOwn(value, part) ? value[part] : undefined;
  }
  return value;
}
function defineDataProperty(target, key, value) {
  Object.defineProperty(target, key, {value, enumerable: true, configurable: true, writable: true});
}
function setModelValue(target, key, value) {
  if (Array.isArray(target)) target[key] = value;
  else defineDataProperty(target, key, value);
}
// The places an `update_data_model` removes, in the order they are taken away. Every pointer names a place in the
// model as it was before the message, so the places go from the last to the first: what lies after a place, or
// inside it, goes before the place itself, and the removal of an array element never moves a place still to go.
// The session orders them the same way (`removal_order` in state.rs).
function removalOrder(paths) {
  const places = paths.map(parts);
  if (places.some(place => !place.length)) throw dataError('The root of the data model is not removed');
  const order = (a, b) => {
    for (let i = 0; i < Math.min(a.length, b.length); i++) {
      if (a[i] === b[i]) continue;
      if (validIndex(a[i]) && validIndex(b[i])) return Number(a[i]) - Number(b[i]);
      return a[i] < b[i] ? -1 : 1;
    }
    return a.length - b.length;
  };
  return places.sort((a, b) => order(b, a)).filter((place, index, all) => index === 0 || order(place, all[index - 1]) !== 0);
}
class DataModel {
  constructor(initial = {}) { this.value = structuredClone(initial); this.observers = []; }
  get(path = '') { return readPointer(this.value, path); }
  // Writes a value at a path, a null as a null; the containers the path needs and does not find are made.
  set(path, value) {
    const keys = parts(path);
    const before = this.snapshot();
    if (keys.length && (this.value === null || typeof this.value !== 'object')) throw dataError('Cannot set path');
    if (!keys.length) this.value = structuredClone(value);
    else {
      let current = this.value;
      for (let i = 0; i < keys.length - 1; i++) {
        const key = keys[i];
        if (Array.isArray(current) && (!validIndex(key) || Number(key) > 10000)) throw dataError('Invalid list index');
        if (Object.hasOwn(current, key) && current[key] != null && typeof current[key] !== 'object') throw dataError('Cannot set path');
        if (!Object.hasOwn(current, key) || current[key] == null) setModelValue(current, key, validIndex(keys[i + 1]) ? [] : {});
        current = current[key];
      }
      const last = keys.at(-1);
      if (Array.isArray(current) && (!validIndex(last) || Number(last) > 10000)) throw dataError('Invalid list index');
      if (Array.isArray(current)) while (current.length < Number(last)) current.push(null);
      setModelValue(current, last, structuredClone(value));
    }
    this.notify(keys, before);
    return {written: keys};
  }
  // Takes away what is at a path and says what that changed: `{removed: {array, index}}` when it was an element of an
  // array, whose later elements move down one index, and `{written: path}` otherwise. Whether a segment is an index is
  // read from the model, never from how it looks: a member named "0" of an object is a key like any other. Nothing
  // there is nothing to remove; it is still a change at that place, which takes the edits there.
  remove(path) {
    const keys = parts(path);
    if (!keys.length) throw dataError('The root of the data model is not removed');
    const before = this.snapshot();
    let current = this.value;
    for (const key of keys.slice(0, -1)) {
      if (!current || typeof current !== 'object' || !Object.hasOwn(current, key) || (Array.isArray(current) && !validIndex(key))) return {written: keys};
      current = current[key];
    }
    const last = keys.at(-1), array = keys.slice(0, -1);
    if (Array.isArray(current)) {
      if (!validIndex(last) || Number(last) >= current.length) return {written: keys};
      current.splice(Number(last), 1);
      // The elements after it moved: what reads any of them is told, from the array down.
      this.notify(array, before);
      return {removed: {array, index: Number(last)}};
    }
    if (!current || typeof current !== 'object' || !Object.hasOwn(current, last)) return {written: keys};
    delete current[last];
    this.notify(keys, before);
    return {written: keys};
  }
  snapshot() { return this.observers.map(observer => structuredClone(this.get(observer.path))); }
  observe(path, callback) { const observer = { path: canonical(path), callback, active: true }; this.observers.push(observer); return () => { observer.active=false; this.observers = this.observers.filter(item => item !== observer); }; }
  dispose() { for(const observer of this.observers) observer.active=false; this.observers = []; }
  // Tells every observer whose path is at, above or below the changed place, and whose value is not what it was.
  notify(keys, before) {
    const changed = pointerOf(keys);
    const contains = (a, b) => a === '' || a === b || b.startsWith(a + '/');
    for (const [index, observer] of [...this.observers].entries()) if (observer.active && (contains(changed, observer.path) || contains(observer.path, changed)) && JSON.stringify(before[index]) !== JSON.stringify(this.get(observer.path))) observer.callback(this.get(observer.path));
  }
}
