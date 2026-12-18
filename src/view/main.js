// The one view this connection draws: the view of the panel the viewer mounted. None until the first replacement lands.
let currentView = null, failureSent = false, clientRef;
// The one clock every time-dependent value of every view listens to.
const clock = createClock();
// What the page learns of the host around its panel: the panel it mounts, the focus keys the panel reads, and the focus
// the host routes to it now. A view that has no such knowledge never marks an entry as current.
const panelHost = {panel: null, readsFocus: new Set(), focus: {}};
const focusListeners = new Set();
function setFocus(values) {
  panelHost.focus = values && typeof values === 'object' ? values : {};
  for (const listener of [...focusListeners]) listener();
}
const pendingMessages = [];
const app = document.querySelector('#app');
const sessionCatalog = typeof VIEW_SESSION === 'undefined' ? {} : VIEW_SESSION;
// What this renderer recognises: the catalog's components, properties, enumerated values and functions. Anything else
// in a message is not one this renderer can draw.
const vocabulary = typeof VIEW_VOCABULARY === 'undefined' ? null : VIEW_VOCABULARY;
if (!vocabulary) throw new Error('The renderer has no vocabulary');
// The Provider's words for this renderer's labels, from the session's View metadata, which every renderer of the
// session receives alike. A key it does not give shows this renderer's own default, from `sessionCatalog.labels`.
let providerLabels = {};
// The session's assets, from its View metadata: what an `asset:<name>` reference resolves to.
let viewAssets = {};
function label(key) {
  const attribute = 'data-afui-label-' + key.replaceAll('_', '-');
  return app.getAttribute(attribute) ?? document.documentElement.getAttribute(attribute) ?? providerLabels[key]
    ?? sessionCatalog.labels?.[key] ?? '';
}
const slot = name => document.querySelector(`[data-afui-slot="${name}"]`);
if (sessionCatalog.notice != null) {
  let notice = slot('notice');
  if (!notice) {
    notice = document.createElement('p');
    notice.setAttribute('role', 'status');
    notice.dataset.afuiSlot = 'notice';
    app.before(notice);
  }
  notice.textContent = sessionCatalog.notice;
  notice.hidden = false;
}
function errorSlot() {
  let error = slot('error') ?? document.querySelector('#validation-error');
  if (!error) {
    error = document.createElement('p');
    error.id = 'validation-error';
    error.dataset.afuiSlot = 'error';
    error.setAttribute('role', 'alert');
    app.prepend(error);
  }
  return error;
}
function showStatus(message) {
  let region = slot('status');
  if (!region && message) {
    region = document.createElement('p');
    region.dataset.afuiSlot = 'status';
    region.setAttribute('role', 'status');
    region.setAttribute('aria-live', 'polite');
    app.prepend(region);
  }
  if (region) {
    region.textContent = message ?? '';
    region.hidden = !message;
  }
}

let latestAction, errorButton;
function beginAction(element) {
  const region = errorSlot(), action = Symbol();
  latestAction = action;
  region.textContent = '';
  delete region.dataset.errorCode;
  if (errorButton) delete errorButton.dataset.errorCode;
  errorButton = undefined;
  showStatus();
  element.dataset.actionState = 'pending';
  delete element.dataset.errorCode;
  delete element.dataset.progressCode;
  const newest = () => !failureSent && latestAction === action;
  return {
    onProgress(progress) {
      element.dataset.actionState = 'progress';
      if (progress?.code) element.dataset.progressCode = String(progress.code);
      if (newest() && progress?.message) showStatus(String(progress.message));
    },
    onDone(reply) {
      element.dataset.actionState = 'succeeded';
      delete element.dataset.progressCode;
      if (newest()) showStatus(reply?.message ? String(reply.message) : '');
    },
    onError(error, fallback, useMessage = true) {
      element.dataset.actionState = 'failed';
      delete element.dataset.progressCode;
      if (!newest()) return;
      const code = String(error?.code || 'action_failed');
      if (code === 'ui_session_already_settled') fallback = 'action_already_settled';
      if (code === 'ui_request_cancelled') {
        fallback = 'action_cancelled';
        useMessage = false;
      }
      // An action that waits on a change of the person's that was not kept says so in the renderer's words.
      if (code === 'view_edits_unsynced') {
        fallback = 'edit_refused';
        useMessage = false;
      }
      showStatus();
      errorButton = element;
      element.dataset.errorCode = code;
      region.textContent = String((useMessage && error?.message) || label(fallback));
      region.dataset.errorCode = code;
      region.hidden = false;
    },
  };
}

function send(message, options) {
  if (clientRef) return clientRef.request(message, options);
  return new Promise((resolve, reject) => pendingMessages.push({message, options, resolve, reject}));
}
// Keep unsent and recently sent edits for handover. Provider writes reconcile this tail using edits.js.
const EDIT_QUIET_MS = 300, EDIT_WAIT_MS = 1000, EDIT_SENT_KEPT = 128;
let appliedRevision = 0, editsSent = 0, editTimer = null;
let tail = [];
// Refusals by canonical path, both local and from the session.
const refused = new Map();
function showRefused() {
  let region = slot('edits');
  if (!region && refused.size) {
    region = document.createElement('p');
    region.dataset.afuiSlot = 'edits';
    region.setAttribute('role', 'alert');
    app.prepend(region);
  }
  if (!region) return;
  const [first] = refused.values();
  region.hidden = !first;
  region.textContent = first ? label('edit_refused') : '';
  if (first) { region.dataset.errorCode = first.code; region.dataset.paths = [...refused.keys()].join(' '); }
  else { delete region.dataset.errorCode; delete region.dataset.paths; }
}
const settleRefused = (covering, local) => {
  for (const [path, entry] of refused) if ((local === undefined || entry.local === local) && editCovers(covering, parts(path))) refused.delete(path);
};
function editModel(surface, path, value) {
  path = canonical(path);
  let validationFault;
  try { surface.model.set(path, value); }
  catch (error) {
    if (error.code !== 'view_validation_failed') throw error;
    validationFault = error;
  }
  const at = parts(path), now = performance.now();
  const same = tail.find(entry => !entry.sent && entry.path === path);
  tail = tail.filter(entry => !editCovers(at, parts(entry.path)));
  tail.push({path, value: structuredClone(value), basis: appliedRevision, sent: false, first: same?.first ?? now, last: now});
  settleRefused(at, true);
  showRefused();
  scheduleEdits();
  if (validationFault) reportFailure('view_message_invalid', validationFault.message, validationFault.path, validationFault.code);
}
function scheduleEdits() {
  clearTimeout(editTimer);
  editTimer = null;
  const waiting = tail.filter(entry => !entry.sent);
  if (!waiting.length) return;
  const due = Math.min(...waiting.map(entry => Math.min(entry.last + EDIT_QUIET_MS, entry.first + EDIT_WAIT_MS)));
  editTimer = setTimeout(flushEdits, Math.max(0, due - performance.now()));
}
// Flush oldest first. Keep retryable failures queued and expose permanent refusals.
function flushEdits() {
  clearTimeout(editTimer);
  editTimer = null;
  if (!clientRef && tail.some(entry => !entry.sent)) { editTimer = setTimeout(flushEdits, EDIT_QUIET_MS); return false; }
  for (const entry of [...tail]) {
    if (entry.sent) continue;
    try {
      clientRef.sendMessage({edit: {path: entry.path, value: entry.value, revision: entry.basis, number: editsSent + 1}});
      entry.sent = true;
      entry.number = ++editsSent;
    } catch (error) {
      if (error?.retryable) { editTimer = setTimeout(flushEdits, EDIT_QUIET_MS); return false; }
      tail = tail.filter(held => held !== entry);
      refused.set(entry.path, {code: String(error?.code || 'ui_edit_unsendable'), local: true});
      showRefused();
    }
  }
  const sent = tail.filter(entry => entry.sent);
  if (sent.length > EDIT_SENT_KEPT) tail = tail.filter(entry => !entry.sent || sent.indexOf(entry) >= sent.length - EDIT_SENT_KEPT);
  return true;
}
// A pending message blocks the next action until ordered delivery can resume.
function editsInTheWay() {
  if (!flushEdits() || !flushFaults()) return afui.runtimeError('ui_backlog_full', 'The earlier changes are still being sent.');
  if (refused.size) return {code: 'view_edits_unsynced', message: label('edit_refused')};
  return null;
}
// The Provider's changes to the data model take what they reach of the edits held here, sent or not, and move the
// ones of later array elements with their elements, as they did in the session. A refusal follows its place the same
// way: a change at it or above it lifts it.
function providerChanged(changes, revision) {
  appliedRevision = revision;
  for (const change of changes) {
    tail = tail.flatMap(entry => afterChange(entry, change));
    const held = [...refused];
    refused.clear();
    for (const [path, entry] of held) {
      const at = movedBy(parts(path), change);
      if (at) refused.set(pointerOf(at), entry);
    }
  }
  tail = tail.map(entry => ({...entry, basis: Math.max(entry.basis, appliedRevision)}));
  showRefused();
  scheduleEdits();
}
// Each refusal list replaces the previous one.
function sessionRefused(list) {
  for (const [path, entry] of refused) if (!entry.local) refused.delete(path);
  for (const item of list ?? []) if (typeof item?.path === 'string') refused.set(canonical(item.path), {code: String(item.code ?? 'view_edit_invalid'), local: false});
  showRefused();
}
addEventListener('focusout', () => { flushEdits(); }, true);
addEventListener('pagehide', () => { flushEdits(); flushFaults(); });
function reportFailure(kind, message, path, viewCode) {
  if (failureSent) return;
  failureSent = true;
  // A fatal fault is one of the two the catalog's `FaultCode` names: content that is not valid, or a failure of this
  // renderer's own, which is what an error carrying any other code is.
  const code = kind === 'view_message_invalid' && (viewCode ?? 'view_validation_failed') === 'view_validation_failed' ? 'view_validation_failed' : 'view_renderer_failure';
  app.dataset.afuiState = 'failed';
  if (currentView) disposeSurface(currentView);
  // Leave only the fatal notice.
  for (const element of document.querySelectorAll('view-surface')) element.remove();
  for (const name of ['status', 'error']) { const region = slot(name) ?? (name === 'error' ? document.querySelector('#validation-error') : null); if (region) { region.textContent = ''; region.hidden = true; } }
  let region = slot('fatal');
  if (!region) {
    region = document.createElement('p');
    region.setAttribute('role', 'alert');
    region.dataset.afuiSlot = 'fatal';
    app.prepend(region);
  }
  region.dataset.errorCode = code;
  region.textContent = label('renderer_failure');
  region.hidden = false;
  reportFault(true, code, String(message || label('renderer_failure')), path ? '/' + path : '');
}
// Report a non-fatal fault once per component, code and expression.
const componentFaults = new Set();
function reportComponentFault(at, expression, code, message) {
  const key = JSON.stringify([at.id, code, expression]);
  if (componentFaults.has(key)) return;
  componentFaults.add(key);
  console.warn(code, message);
  reportFault(false, code, String(message), at.path ? '/' + at.path : '');
}
function reportExpressionError(at, expression, error) {
  reportComponentFault(at, expression, 'view_expression_error', error?.message || 'The expression could not be evaluated');
}
const placeOf = (surface, id) => ({id, path: surface.componentPaths.get(id)});
// Faults share the edit queue’s delivery order. Preserve the fatal fault under backpressure.
const FAULTS_HELD = 64;
const faultsHeld = [];
let faultTimer = null;
function reportFault(fatal, code, message, path) {
  if (faultsHeld.length >= FAULTS_HELD) {
    const mild = faultsHeld.findIndex(held => !held.fault.fatal);
    if (mild >= 0) faultsHeld.splice(mild, 1);
  }
  faultsHeld.push({fault: {fatal, code, path, message}});
  flushFaults();
}
// Flush faults only after outstanding edits.
function flushFaults() {
  clearTimeout(faultTimer);
  faultTimer = null;
  if (!faultsHeld.length) return true;
  if (!clientRef || !flushEdits()) { faultTimer = setTimeout(flushFaults, EDIT_QUIET_MS); return false; }
  while (faultsHeld.length) {
    try { clientRef.sendMessage(faultsHeld[0]); } catch (error) {
      if (error?.retryable) { faultTimer = setTimeout(flushFaults, EDIT_QUIET_MS); return false; }
    }
    faultsHeld.shift();
  }
  return true;
}
addEventListener('error', event => reportFailure('view_page_failed', event.message));
addEventListener('unhandledrejection', event => reportFailure('view_page_failed', event.reason));
// Reading now marks the binding for clock updates.
function scopeOf(surface, base, indices = []) {
  const scope = {model: surface.model, base, indices, clockRead: false};
  Object.defineProperty(scope, 'now', {get() { scope.clockRead = true; return clock.now(); }, enumerable: true});
  return scope;
}
function actionMessage(id, name, context, userMessage) {
  return {name, source_component_id: id, timestamp: new Date().toISOString(), ...(userMessage === undefined ? {} : {user_message: userMessage}), context};
}
function childListRefs(children, path) {
  if (Array.isArray(children)) return children.map((id, index) => ({id, path: `${path}/${index}`}));
  return typeof children?.component === 'string' ? [{id: children.component, path: `${path}/component`}] : [];
}

function actionRefs(actions, path) {
  if (!Array.isArray(actions)) return childListRefs(actions, path);
  return actions.flatMap((item, index) => typeof item === 'string'
    ? [{id: item, path: `${path}/${index}`}]
    : childListRefs(item.actions, `${path}/${index}/actions`));
}

function childRefs(component) {
  const refs = [];
  for (const key of ['media', 'trailing', 'custom', 'primary_action', 'row_primary_action']) {
    if (typeof component[key] === 'string') refs.push({id: component[key], path: `/${key}`});
  }
  for (const key of ['actions', 'row_actions']) refs.push(...actionRefs(component[key] ?? [], `/${key}`));
  refs.push(...(component.component === 'Menu'
    ? actionRefs(component.children, '/children')
    : childListRefs(component.children, '/children')));
  return refs;
}
// `allowedParents` / `allowedChildren` (UNALLOWED_PARENT, UNALLOWED_CHILD) are not enforced: the catalog
// declares none, and the Provider's catalog only adds functions. `@metadata` and extension keys are ignored.
function checkTree(surface) {
  const visiting = new Set(), visited = new Set();
  for (const start of surface.components.keys()) {
    const stack = [{id:start, path:surface.componentPaths.get(start)}];
    while (stack.length) {
      const {id, path, leaving} = stack.pop();
      if (leaving) {
        visiting.delete(id);
        visited.add(id);
      } else if (!visited.has(id)) {
        const component = surface.components.get(id);
        if (!component) invalid('Component reference does not exist', path, 'view_validation_failed');
        if (visiting.has(id)) invalid('Component reference forms a cycle', path, 'view_validation_failed');
        visiting.add(id);
        stack.push({id, leaving:true});
        const base = surface.componentPaths.get(id);
        for (const ref of childRefs(component).reverse()) stack.push({id:ref.id, path:base + ref.path});
      }
    }
  }
}

// The view's own toolbar slots name components the view holds.
function checkSlots(surface) {
  const {primary_action: primaryAction, actions, content} = surface.slots;
  const refs = [...childListRefs(content, '/content'), ...actionRefs(actions, '/actions')];
  if (primaryAction) refs.push({id: primaryAction, path: '/primary_action'});
  for (const {id, path} of refs) {
    if (!surface.components.has(id)) invalid('Component reference does not exist', `messages/update_view${path}`, 'view_validation_failed');
  }
}

function expressionPaths(value, itemPointer) {
  const paths = new Set();
  function collect(item) {
    if (!item || typeof item !== 'object') return;
    const pointer = bindingPointer(item, itemPointer);
    if (pointer !== null) paths.add(pointer);
    if (item['@call'] === 'format_string') {
      collect(item.args?.value);
      for (const operand of Object.values(item.args?.with ?? {})) collect(operand);
      return;
    }
    for (const child of Object.values(item)) collect(child);
  }
  collect(value);
  return paths;
}

function subscribeViewClock(update) {
  return clock.subscribe(() => {
    if (failureSent) return;
    try { update(); }
    catch (error) { reportFailure('view_message_invalid', error.message, error.path, error.code); }
  });
}

// Follow data and clock dependencies. On expression failure the host chooses the missing-value presentation.
function binding(value, surface, base, update, indices = [], hooks = {}) {
  const scope = scopeOf(surface, base, indices);
  if (Object.hasOwn(hooks, 'item')) scope.item = hooks.item;
  let stopClock = null, shown, stopped = false;
  const refresh = ticked => {
    if (stopped) return;
    scope.clockRead = false;
    const result = evaluateSafely(value, scope, hooks.read);
    if (scope.clockRead && !stopClock) stopClock = subscribeViewClock(() => refresh(true));
    else if (!scope.clockRead && stopClock) { stopClock(); stopClock = null; }
    if (result.error) {
      if (hooks.at) reportExpressionError(hooks.at, value, result.error);
      if (hooks.failed) hooks.failed(result.error); else update(null);
      shown = undefined;
      return;
    }
    const now = JSON.stringify([result.value, result.detail]);
    if (ticked && now === shown) return;
    shown = now;
    update(result.value, result.detail);
  };
  refresh(false);
  const stops = [...expressionPaths(value, base)].map(path => surface.model.observe(path, () => refresh(false)));
  return () => { stopped = true; for (const stop of stops) stop(); stopClock?.(); stopClock = null; };
}
let descriptionCounter = 0;
const componentDisposers = new WeakMap();
function disposeComponent(element) { if(element) { componentDisposers.get(element)?.(); componentDisposers.delete(element); } }
// `placement` says where a component that is an action is mounted: the toolbar, a section header, a form or the buttons of a dialog.
function renderComponent(surface, id, base = null, indices = [], placement) {
  const c = surface.components.get(id), type = c.component;
  const accessibility = c['@accessibility'];
  const el = document.createElement(componentTypes[type].tag); el.setAttribute('data-view-component',type); el.setAttribute('data-view-id',id); if (placement) el.dataset.placement = placement;
  el.dataset.viewScope = base;
  const cleanups=[], owned=new Set(), state={pending:false};
  const at = placeOf(surface, id);
  const bind=(value,model,scope,update,hooks)=>cleanups.push(binding(value,model,scope,update,indices,{at,...hooks}));
  const bindBoolean = (value, model, scope, update, hooks) => bind(value, model, scope, update, {...hooks, read: bool});
  const nameTargets = [];
  const name = (node, qualifier) => nameTargets.push({node, qualifier});
  const defaultName = (node, value) => {
    if (accessibility?.label == null) node.setAttribute('aria-label', String(value ?? ''));
  };
  const child = (childId, childPlacement) => { const node=renderComponent(surface,childId,base,indices,childPlacement); owned.add(node); return node; };
  const renderLabel = target => { if (c.label != null) { const node=document.createElement('span'); node.dataset.part='label'; bind(c.label,surface,base,(value, detail) => { node.textContent = value ?? ''; presentationTitle(node, detail); }); target.append(node); } };
  const describe = (container, ...controls) => {
    if (c.description == null || !controls.length) return;
    const node = document.createElement('span');
    node.id = `view-description-${++descriptionCounter}`;
    node.className = 'view-field-description';
    for (const control of controls) control.setAttribute('aria-describedby', node.id);
    bind(c.description, surface, base, (value, detail) => {
      presentationTitle(node, detail);
      node.textContent = value == null ? '' : String(value);
      node.hidden = !node.textContent;
    });
    container.append(node);
  };
  const bindInput = (input, read, write, event='input') => {
    const bindValue = type === 'BooleanInput' ? bindBoolean : bind;
    bindValue(c.value,surface,base,value => write(input,value));
    const path = bindingPointer(c.value, base);
    const commit = () => { if (path !== null) editModel(surface, path, read(input)); };
    // Commit only the finished composition.
    let composing = false;
    if (event === 'input') {
      input.addEventListener('compositionstart',() => { composing = true; });
      input.addEventListener('compositionend',() => { composing = false; commit(); });
    }
    input.addEventListener(event,inputEvent => { if (!composing && !inputEvent.isComposing) commit(); });
  };
  const checks = (...controls) => bindChecks({c, el, type, state, bind, bindBoolean, surface, base}, controls);
  if (c.visible !== undefined) bindBoolean(c.visible, surface, base, value => { el.hidden = !value; }, {failed: () => { el.hidden = false; }});
  componentTypes[type].render({c, el, id, type, surface, base, indices, placement, bind, bindBoolean, child, label:renderLabel, describe, bindInput, checks, cleanups, owned, state, name, defaultName});
  if (accessibility?.hidden !== undefined) bindBoolean(accessibility.hidden, surface, base, value => {
    if (value) el.setAttribute('aria-hidden', 'true');
    else el.removeAttribute('aria-hidden');
  });
  if (!nameTargets.length) name(el);
  for (const [key, attr] of [['label', 'aria-label'], ['description', 'aria-description']]) {
    if (accessibility?.[key] == null) continue;
    bind(accessibility[key], surface, base, value => {
      for (const {node, qualifier} of nameTargets) {
        const text = String(value ?? '');
        node.setAttribute(attr, key === 'label' && qualifier && text ? `${text} (${qualifier})` : text);
        // A pointer sees the description as a tip over the thing it describes, unless that already carries one of its own.
        if (key === 'description' && (!node.title || node.dataset.tip !== undefined)) { node.title = text; node.dataset.tip = ''; }
      }
    });
  }
  componentDisposers.set(el,()=>{ for(const node of owned) disposeComponent(node); for(const stop of cleanups) stop(); owned.clear(); });
  return el;
}

function snapshotKey(value) {
  if (Array.isArray(value)) return `[${value.map(snapshotKey).join(',')}]`;
  if (value && typeof value === 'object') return `{${Object.keys(value).sort().map(key=>`${JSON.stringify(key)}:${snapshotKey(value[key])}`).join(',')}}`;
  return JSON.stringify(value);
}
function disposeSurface(surface) {
  disposeComponent(surface.element.firstElementChild);
  surface.model.dispose();
  surface.element.remove();
}

const hasTree = surface => surface.components.size > 0;
function drawView(surface) {
  surface.element.hidden = !hasTree(surface);
  surface.element.replaceChildren(...(hasTree(surface) ? [drawPanel(surface)] : []));
}
function applyTo(fresh, messages, carried) {
  return applyBatch(currentView, messages, () => document.createElement('view-surface'), surface => {
    if (!hasTree(surface)) return;
    checkTree(surface);
    checkSlots(surface);
  }, drawView, surface => disposeComponent(surface.element.firstElementChild),
  (previous, next) => snapshotKey([...previous]) !== snapshotKey([...next]), {vocabulary, carried, fresh, dataChanged: fresh ? undefined : providerChanged});
}
// Where the person's focus is, by component and its place among the instances of a template, with the
// selection inside a text field, so that a view drawn again can give it back.
function focusMark() {
  const active = document.activeElement;
  if (!active || !app.contains(active)) return null;
  const component = active.closest('[data-view-id]'), surface = active.closest('view-surface');
  if (!component || !surface) return null;
  const sameId = [...surface.querySelectorAll('[data-view-id]')].filter(node => node.dataset.viewId === component.dataset.viewId);
  const inside = [...component.querySelectorAll('input,textarea,select,button,summary,[tabindex]')];
  let selection = null;
  try { if (typeof active.selectionStart === 'number') selection = [active.selectionStart, active.selectionEnd, active.selectionDirection]; } catch { /* Not every input has a selection. */ }
  return {id: component.dataset.viewId, instance: sameId.indexOf(component), inside: inside.indexOf(active), selection, node: active};
}
function focusRestore(mark) {
  if (!mark || document.activeElement === mark.node && mark.node.isConnected) return;
  const surface = app.querySelector('view-surface');
  const component = [...(surface?.querySelectorAll('[data-view-id]') ?? [])].filter(node => node.dataset.viewId === mark.id)[mark.instance];
  const target = component && [...component.querySelectorAll('input,textarea,select,button,summary,[tabindex]')][mark.inside];
  if (!target) return;
  target.focus({preventScroll: true});
  if (mark.selection) { try { target.setSelectionRange(...mark.selection); } catch { /* Not every input has a selection. */ } }
}
function processMessages(messages, resetting, replacement) {
  errorSlot();
  if (!resetting && !currentView) return;
  const focus = focusMark();
  const view = applyTo(resetting, messages, resetting ? currentView?.localUiState : undefined);
  if (resetting) {
    if (currentView) disposeSurface(currentView);
    appliedRevision = replacement.revision;
    if (replacement.handover) {
      // The session started this viewer over with the edits of it that it had taken: what it had not is laid over again.
      // An edit whose path the new model cannot hold is left out of the display and not sent again; it never faults the view.
      tail = tail.filter(entry => !entry.sent || entry.number > replacement.edits);
      for (const [path, entry] of refused) if (!entry.local) refused.delete(path);
      for (const entry of tail) {
        try { view.model.set(entry.path, entry.value); }
        catch (error) { if (error?.name !== 'DataError') throw error; }
      }
    } else {
      // A replacement of the Provider's is a write at the root, which takes every edit.
      tail = [];
      refused.clear();
    }
    showRefused();
    scheduleEdits();
    app.append(view.element);
  }
  currentView = view;
  focusRestore(focus);
}
// What the session adds to the Provider's writes (`#/session/replace`, `#/session/update_data_model`) is part of their
// shape: a replacement or a data model update without it is not a message the session sends, and is not valid.
const isCount = (value, least) => Number.isInteger(value) && value >= least;
function stamped(message) {
  const replace = message?.replace, update = message?.update_data_model;
  if (replace && typeof replace === 'object') {
    if (!isCount(replace.revision, 0)) invalid('A replacement says the revision it is as of', 'revision', 'view_validation_failed');
    if (!isCount(replace.edits, 0)) invalid('A replacement says the last edit it holds', 'edits', 'view_validation_failed');
  } else if (update && typeof update === 'object' && !isCount(update.revision, 1)) {
    invalid('A data model update says the revision of its write', 'messages/0/update_data_model/revision', 'view_validation_failed');
  }
}
// Until the session starts this viewer over, nothing but a replacement is heard.
let awaitingStart = true;
function commit(messages, resetting, replacement) {
  if (failureSent) return;
  try { processMessages(messages, resetting, replacement); }
  catch (error) { reportFailure('view_message_invalid', error.message, error.path, error.code); }
  document.documentElement.dataset.rendererReady = 'true';
}
// The panel this page mounts, which the kernel names in the viewer role of its hello; none means the session's default panel.
const panelId = typeof afui.panel === 'function' ? afui.panel() : null;
// The session declined this connection before it was listed: this renderer cannot draw it, or the panel it mounts is not
// offered. Nothing is drawn. The sentence says who has to update, and is made from the structured detail the session
// sent and this renderer's own labels, never from the words the session used.
function fill(key, values) {
  return label(key).replace(/\{(\w+)\}/g, (_, name) => String(values[name] ?? ''));
}
const majorOf = version => Number.parseInt(String(version ?? '').split('.')[0], 10);
function refusalSentence(reason, detail) {
  if (reason === 'ui_panel_undeclared') return fill('view_panel_missing', {name: detail?.panel});
  if (reason === 'ui_contract_unsupported') {
    const missing = Array.isArray(detail?.missing) ? detail.missing : [];
    const version = missing.find(item => item?.kind === 'version');
    if (version) {
      const key = majorOf(version.offered) > majorOf(version.requires) ? 'view_session_outdated' : 'view_renderer_outdated';
      return fill(key, version);
    }
    const extension = missing.find(item => item?.kind === 'extension');
    if (extension) return fill('view_extension_missing', extension);
  }
  return label('view_refused');
}
function refuse(reason, detail) {
  if (failureSent) return;
  failureSent = true;
  app.dataset.afuiState = 'failed';
  for (const element of document.querySelectorAll('view-surface')) element.remove();
  let region = slot('fatal');
  if (!region) {
    region = document.createElement('p');
    region.setAttribute('role', 'alert');
    region.dataset.afuiSlot = 'fatal';
    app.prepend(region);
  }
  region.dataset.errorCode = reason;
  region.textContent = refusalSentence(reason, detail);
  region.hidden = false;
  document.documentElement.dataset.rendererReady = 'true';
}
const client = afui.connect({
  // A connection that draws says what it can draw, so the session can refuse it before it is listed.
  implements: sessionCatalog.implements,
  onConnectionState(state) {
    // Every reason a session refuses a drawing connection is final: the connection is not retried.
    if (state.state === 'closed' && ['ui_panel_undeclared', 'ui_contract_unsupported', 'ui_implements_required'].includes(state.error?.code)) refuse(state.error.code, state.error.details);
  },
  onMessage(message) {
    if (failureSent) return;
    try {
      stamped(message);
      if (message?.replace) {
        const {revision, edits, messages} = message.replace;
        const replacement = {revision, edits, handover: awaitingStart};
        awaitingStart = false;
        commit(Array.isArray(messages) ? messages : [], true, replacement);
      } else if (awaitingStart) return;
      else if (message?.edits_refused) sessionRefused(message.edits_refused.refused);
      else commit([message], false);
    } catch (error) { reportFailure('view_message_invalid', error.message, error.path, error.code); }
  },
  onRestart() {
    awaitingStart = true;
  },
  onReady(metadata) {
    // The metadata is what the session says of itself; a connection that resumes may not carry it again.
    if (metadata?.view) {
      providerLabels = metadata.view.labels ?? {};
      viewAssets = metadata.view.assets ?? {};
    }
    if (metadata?.declaration) {
      const {declaration} = metadata;
      const mounted = declaration.panels?.find(panel => panel.id === (panelId ?? declaration.default_panel));
      panelHost.panel = mounted?.id ?? panelId ?? null;
      panelHost.readsFocus = new Set(mounted?.reads_focus ?? []);
      for (const listener of [...focusListeners]) listener();
    }
    if (!awaitingStart) commit([], false);
  },
  onFocus: setFocus,
}); clientRef = client;
for (const item of pendingMessages.splice(0)) clientRef.request(item.message, item.options).then(item.resolve, item.reject);
flushFaults();
