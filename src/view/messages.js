function invalid(message, path, code) { throw Object.assign(new Error(message), {path, code}); }
// A view with nothing in it: the state every stream starts from, and the one a replacement without
// operations leaves. `makeElement` supplies the element it is drawn into, so that this stays free of the
// page; `carried` is the local UI state of the view this one takes the place of.
function newView(makeElement, carried) {
  return {element: makeElement(), components: new Map(), componentPaths: new Map(), slots: {content: null, primary_action: null, actions: []}, model: new DataModel(), componentsPath: 'messages', localUiState: carried ?? new Map()};
}
// Applies a whole message stream to a view that starts empty.
function applyMessages(messages, makeElement) {
  return applyBatch(null, messages, makeElement, () => {}, () => {}, () => {}, () => false, {fresh: true});
}

// A binding or a function call is read when it is evaluated; only a literal is held to the vocabulary here.
const isDynamic = value => value !== null && typeof value === 'object' && !Array.isArray(value) && ('@path' in value || '@item' in value || '@call' in value);
// `shape` is what the catalog says a literal looks like: its enumerated values, its properties and which are
// required, whether the object is closed, the type of a scalar. Null means the catalog leaves it open.
function isOpaqueKey(name) {
  return typeof name === "string" && name.length > 0 && new TextEncoder().encode(name).length <= 256 && !/[\u0000-\u0020\u007f-\u009f\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000\ud800-\udfff]/u.test(name);
}

function checkShape(value, shape, path) {
  if (!shape || (shape.dynamic && isDynamic(value))) return;
  if (shape.format === 'opaque-key') {
    if (!isOpaqueKey(value)) invalid('Invalid opaque key', path, 'view_component_id_invalid');
    return;
  }
  if (shape.format === 'json-pointer') {
    if (!isJsonPointer(value)) invalid('Invalid JSON Pointer', path, 'view_validation_failed');
    return;
  }
  if (Object.hasOwn(shape, 'const')) { if (shape.const !== value) invalid('Unrecognised value', path, 'view_validation_failed'); return; }
  if (shape.enum) { if (!shape.enum.includes(value)) invalid('Unrecognised value', path, 'view_validation_failed'); return; }
  if (shape.any) {
    let failure;
    for (const alternative of shape.any) {
      try { checkShape(value, alternative, path); return; } catch (error) { failure = error; }
    }
    throw failure;
  }
  const isObject = value !== null && typeof value === 'object' && !Array.isArray(value);
  if (shape.type === 'null') {
    if (value !== null) invalid('Expected null', path, 'view_validation_failed');
  } else if (shape.type === 'array') {
    if (!Array.isArray(value)) invalid('Expected a list', path, 'view_validation_failed');
    value.forEach((item, index) => checkShape(item, shape.items, `${path}/${index}`));
  } else if (shape.type === 'object') {
    if (!isObject) invalid('Expected an object', path, 'view_validation_failed');
    for (const [key, item] of Object.entries(value)) {
      if (shape.opaqueKeys && !isOpaqueKey(key)) invalid('Invalid opaque key', path, 'view_validation_failed');
      if (Object.hasOwn(shape.properties, key)) checkShape(item, shape.properties[key], `${path}/${key}`);
      else if (shape.closed) invalid('Unrecognised property', `${path}/${key}`, 'view_validation_failed');
    }
    for (const key of shape.required) if (!Object.hasOwn(value, key)) invalid('Missing required property', `${path}/${key}`, 'view_validation_failed');
  } else if (shape.type === 'integer' ? !Number.isInteger(value) : typeof value !== shape.type) invalid('Unexpected type', path, 'view_validation_failed');
}
// Every function an expression calls is one the vocabulary names.
function checkFunctions(value, path, functions) {
  if (Array.isArray(value)) { value.forEach((item, index) => checkFunctions(item, `${path}/${index}`, functions)); return; }
  if (value === null || typeof value !== 'object') return;
  const name = value['@call'];
  if (typeof name === 'string') {
    if (!functions.includes(name)) invalid('Unrecognised function', `${path}/@call`, 'view_validation_failed');
    if (name === 'format_string') {
      checkFunctions(value.args?.value, `${path}/args/value`, functions);
      for (const [key, operand] of Object.entries(value.args?.with ?? {})) {
        checkFunctions(operand, `${path}/args/with/${key}`, functions);
      }
      return;
    }
  }
  for (const [key, item] of Object.entries(value)) checkFunctions(item, `${path}/${key}`, functions);
}
function checkComponent(component, path, vocabulary) {
  const entry = Object.hasOwn(vocabulary.components, component.component) ? vocabulary.components[component.component] : null;
  if (!entry) invalid('Unknown component', `${path}/component`, 'view_validation_failed');
  for (const [key, value] of Object.entries(component)) {
    if (key === 'component') continue;
    if (!Object.hasOwn(entry.properties, key)) invalid('Unrecognised property', `${path}/${key}`, 'view_validation_failed');
    // A `variant` is a hint: one this renderer does not know is drawn as the default (R-VARIANT-1).
    if (key === 'variant' && typeof value === 'string') continue;
    checkShape(value, entry.properties[key], `${path}/${key}`);
  }
  for (const key of entry.required) if (!Object.hasOwn(component, key)) invalid('Missing required property', `${path}/${key}`, 'view_validation_failed');
  for (const [condition, consequence] of entry.conditions ?? []) {
    try { checkShape(component, condition, path); } catch (error) {
      if (error.code !== 'view_validation_failed') throw error;
      continue;
    }
    checkShape(component, consequence, path);
  }
  checkFunctions(component, path, vocabulary.functions);
}

// Every update follows one rule: what it gives overwrites, what it does not give is left as it is, and taking something
// away is said in its `remove`. Within one message the removals come first and what is given after them; `state.rs`
// applies them the same way.
//
// `options` carries the vocabulary every component is checked against and, for a replacement (`fresh`), the local UI
// state of the view it replaces, which the new view takes over; `dataChanged`, when given, hears the changes each
// `update_data_model` made to the data model, with the revision the message carries. Without `fresh` the messages are
// applied to `current`; with it they are applied to an empty view, and `current` is not touched. What is returned is
// the view that stands afterwards.
function applyBatch(current, messages, makeElement, validate, render, clear, changed, options = {}) {
  const fresh = options.fresh === true;
  let view = fresh ? newView(makeElement, options.carried) : current;
  const updates = [];
  // A fresh view is wholly new, and one that components were added to is a copy: the view held stays what it was
  // until it is known that these messages leave a view that can be drawn.
  let structural = fresh, slotsChanged = false;
  const own = () => {
    if (structural) return;
    view = {...current, components: new Map(current.components), componentPaths: new Map([...current.components.keys()].map(id => [id, `components/${encodeURIComponent(id)}`]))};
    structural = true;
  };
  const removals = (data, path, allowed = isOpaqueKey) => {
    const list = data.remove ?? [];
    if (!Array.isArray(list) || !list.length || list.some(item => !allowed(item))) invalid('Invalid removal', `${path}/remove`, 'view_validation_failed');
    return list;
  };
  const applyComponents = (list, componentsPath, removed) => {
    own();
    view.componentsPath = componentsPath;
    // An id the view does not hold is passed over.
    for (const id of removed) { view.components.delete(id); view.componentPaths.delete(id); }
    for (const [i,component] of list.entries()) {
      if (options.vocabulary) checkComponent(component, `${componentsPath}/${i}`, options.vocabulary);
      view.components.set(component.id,component);
      view.componentPaths.set(component.id,`${componentsPath}/${i}`);
    }
  };
  for (const [index,message] of messages.entries()) {
    const path = `messages/${index}`;
    const keys = ['update_components','update_data_model','update_view'].filter(key => key in message);
    if (keys.length !== 1) invalid('Invalid message kind',path,'view_validation_failed');
    const key = keys[0], data = message[key];
    if (key === 'update_data_model') {
      const writes = Object.hasOwn(data, 'value'), removes = Object.hasOwn(data, 'remove');
      if (!writes && !removes) invalid('update_data_model needs a value or a removal',`${path}/update_data_model/value`,'view_validation_failed');
      if (!writes && Object.hasOwn(data, 'path')) invalid('A path names where a value is written',`${path}/update_data_model/path`,'view_validation_failed');
      if (Object.hasOwn(data, 'path') && !isJsonPointer(data.path)) invalid('Invalid JSON Pointer', `${path}/update_data_model/path`, 'view_validation_failed');
      if (removes) removals(data, `${path}/update_data_model`, isJsonPointer);
      updates.push({data, path:`${path}/update_data_model`});
    } else if (key === 'update_view') {
      const slots = {...view.slots};
      const removed = Object.hasOwn(data, 'remove') ? removals(data, `${path}/update_view`, name => ['content', 'primary_action', 'actions'].includes(name)) : [];
      if (!removed.length && !['content', 'primary_action', 'actions'].some(slot => Object.hasOwn(data, slot))) invalid('update_view names no slot',`${path}/update_view`,'view_validation_failed');
      for (const slot of removed) slots[slot] = slot === 'actions' ? [] : null;
      for (const slot of ['content', 'primary_action', 'actions']) if (Object.hasOwn(data, slot)) slots[slot] = data[slot];
      if (JSON.stringify(slots) !== JSON.stringify(view.slots)) { own(); view.slots = slots; slotsChanged = true; }
    } else {
      const removed = Object.hasOwn(data, 'remove') ? removals(data, `${path}/update_components`) : [];
      if (!Object.hasOwn(data, 'components') && !removed.length) invalid('update_components needs components or a removal',`${path}/update_components/components`,'view_validation_failed');
      applyComponents(data.components ?? [],`${path}/update_components/components`, removed);
    }
  }
  if (structural) validate(view);
  // The removals first, each naming a place in the model as it was before the message, then the write; what each
  // changed is returned in the order it was made. The root holds an object, and is never removed.
  const applyUpdate = (model, {data}) => {
    const changes = removalOrder(data.remove ?? []).map(place => model.remove(pointerOf(place)));
    if (Object.hasOwn(data, 'value')) {
      const at = data.path ?? '';
      if (!parts(at).length && (data.value === null || typeof data.value !== 'object' || Array.isArray(data.value))) throw dataError('The root of the data model is an object');
      changes.push(model.set(at, data.value));
    }
    return changes;
  };
  const preview = new DataModel(view.model.value);
  for (const operation of updates) {
    try { applyUpdate(preview, operation); }
    catch (error) { invalid(error.message, operation.path, 'view_validation_failed'); }
  }
  // The data a view starts with is in place before its components read it.
  const rebuild = structural && (fresh || slotsChanged || changed(current.components, view.components));
  if (rebuild && !fresh) clear(view);
  for (const operation of updates) {
    const changes = applyUpdate(view.model, operation);
    options.dataChanged?.(changes, operation.data.revision);
  }
  if (rebuild) render(view);
  return rebuild || !structural ? view : current;
}

