// Actions: what a Button, and every target that carries one (an Item, a table row, a menu, the toolbar of the view),
// does when the person triggers it. One controller holds the state of one Button for one place it is mounted in; the
// presentation of that state (a button, a menu item, the activation of a whole row) is drawn from it.
//
// An action is an `event` for the provider, or a `focus` request the renderer sends to the host itself. Both go through
// the same controller: the checks, the visibility, the wait for the answer (R-ACTION-3) and the confirmation.

const emitter = () => {
  const listeners = new Set();
  return {notify: () => { for (const listener of [...listeners]) listener(); }, subscribe: listener => { listeners.add(listener); return () => listeners.delete(listener); }};
};
// Evaluates an expression where an action is mounted, for one moment.
function scopeAt(host) {
  const scope = scopeOf(host.surface, host.base, host.indices);
  if (Object.hasOwn(host, 'item')) scope.item = host.item;
  return scope;
}
function watchAt(host, id, value, update, hooks) {
  host.cleanups.push(binding(value, host.surface, host.base, update, host.indices, {at: placeOf(host.surface, id), ...(Object.hasOwn(host, 'item') ? {item: host.item} : {}), ...hooks}));
}

function watchBooleanAt(host, id, value, update, hooks) {
  watchAt(host, id, value, update, {...hooks, read: bool});
}

// The way a pointer gesture opens a focus target, for the ways its keys offer.
function gestureOf(event, offered) {
  const modifier = event.ctrlKey || event.metaKey;
  const wanted = event.button === 1 ? 'background' : modifier && event.shiftKey ? 'new' : modifier ? 'background' : 'default';
  return offered.includes(wanted) ? wanted : 'default';
}
// The dispositions the target of a focus action can be opened with: always `default`, then what the hosts declare for
// every key it names. An action that is not a focus request has only the default.
function gesturesOf(ctl) {
  if (ctl.kind !== 'focus') return ['default'];
  const offered = typeof clientRef?.focusDispositions === 'function' ? clientRef.focusDispositions(Object.keys(ctl.c.action.focus.values)) : null;
  return Array.isArray(offered) ? offered : ['default'];
}

function createAction(host, id) {
  const {surface, base, indices} = host;
  const c = surface.components.get(id), at = placeOf(surface, id), signal = emitter();
  const ctl = {
    id, c, host, kind: c.action?.focus ? 'focus' : 'event', visible: true, label: '', icon: undefined,
    variant: ['primary', 'borderless', 'danger'].includes(c.variant) ? c.variant : 'default', icon_only: c.icon_only === true, failed: new Set(), unavailable: false, pending: false, busy: false,
    focusValues: {}, guard: null, controller: null, subscribe: signal.subscribe, notify: signal.notify,
    scope: () => scopeAt(host),
  };
  // A row is drawn again with every refresh of its data, and an action it asked for goes on: what is waiting is remembered by the
  // identity of the row, so that the row that is drawn next is waiting too.
  const flightId = host.flight ? `${host.flight.key}|${id}` : null;
  Object.defineProperty(ctl, 'disabled', {get: () => ctl.busy || ctl.pending || (flightId !== null && host.flight.set.has(flightId)) || ctl.failed.size > 0 || ctl.unavailable});
  host.registry?.set(id, ctl);
  if (c.visible !== undefined) watchBooleanAt(host, id, c.visible, value => { ctl.visible = value; ctl.notify(); }, {failed: () => { ctl.visible = true; ctl.notify(); }});
  watchAt(host, id, c.label, value => { ctl.label = value == null ? '' : String(value); ctl.notify(); });
  if (c.icon != null) watchAt(host, id, c.icon, value => { ctl.icon = value; ctl.notify(); });
  if (c.busy !== undefined) watchBooleanAt(host, id, c.busy, value => { ctl.busy = value; ctl.notify(); }, {failed: () => { ctl.busy = true; ctl.notify(); }});
  (c['@checks'] ?? []).forEach((rule, index) => {
    const update = value => {
      if (value) ctl.failed.delete(index); else ctl.failed.add(index);
      ctl.notify();
    };
    watchBooleanAt(host, id, rule.condition, update, {failed: () => update(false)});
  });
  if (ctl.kind === 'focus') {
    // A focus request needs every value it names: one that is missing or null makes the target unavailable, and is told to
    // the session once, so that null is never sent as if it meant to clear the focus.
    const values = c.action.focus.values, keys = Object.keys(values);
    for (const key of keys) {
      watchAt(host, id, values[key], value => {
        defineDataProperty(ctl.focusValues, key, value);
        if (value == null) reportComponentFault(at, values[key], 'view_focus_value_missing', `The focus value of ${key} is missing or null, so the target cannot be activated`);
        ctl.unavailable = keys.some(name => ctl.focusValues[name] == null);
        ctl.notify();
      });
    }
  }

  // What would be sent now: evaluated where the action is mounted, at the moment it is asked for.
  ctl.operation = () => {
    const scope = ctl.scope();
    if (ctl.kind === 'focus') {
      const values = c.action.focus.values, evaluated = {};
      for (const key of Object.keys(values)) {
        const result = evaluateSafely(values[key], scope);
        if (result.error) return {error: result.error, expression: values[key]};
        if (result.value == null) return {missing: key};
        defineDataProperty(evaluated, key, result.value);
      }
      return {value: {kind: 'focus', values: evaluated}};
    }
    const event = c.action.event, keys = Object.keys(event.context ?? {});
    const expressions = keys.map(key => event.context[key]);
    if (event.user_message != null) expressions.push(event.user_message);
    const results = expressions.map(expression => evaluateSafely(expression, scope));
    const failed = results.findIndex(result => result.error);
    if (failed >= 0) return {error: results[failed].error, expression: expressions[failed]};
    const context = Object.fromEntries(keys.map((key, index) => [key, results[index].value]));
    return {value: {kind: 'event', name: event.name, context, ...(event.user_message == null ? {} : {user_message: String(results[keys.length].value ?? '')})}};
  };

  ctl.fire = (gesture = 'default') => {
    const target = host.anchor();
    const action = beginAction(target), operation = ctl.operation();
    if (operation.error) {
      reportExpressionError(at, operation.expression, operation.error);
      action.onError(operation.error, 'action_error', false);
      return;
    }
    if (operation.missing !== undefined) { action.onError({code: 'focus_value_missing'}, 'action_error', false); return; }
    const request = operation.value, controller = new AbortController();
    const settle = () => {
      ctl.controller = null;
      target.removeAttribute('aria-busy');
      ctl.pending = false;
      if (flightId !== null) host.flight.set.delete(flightId);
      ctl.notify();
    };
    const begin = () => {
      ctl.controller = controller;
      ctl.pending = true;
      if (flightId !== null) host.flight.set.add(flightId);
      target.setAttribute('aria-busy', 'true');
      ctl.notify();
    };
    if (request.kind === 'event') {
      // What the person changed goes out first, on the road the action takes, or the action does not go.
      const inTheWay = editsInTheWay();
      if (inTheWay) { action.onError(inTheWay, 'action_error', false); return; }
      begin();
      send(actionMessage(id, request.name, request.context, request.user_message), {signal: controller.signal, onProgress: action.onProgress})
        .then(reply => { if (!controller.signal.aborted) action.onDone(reply); })
        .catch(error => { if (!controller.signal.aborted) action.onError(error, 'action_rejected'); })
        .finally(settle);
      return;
    }
    // A focus request goes to the host, not to the provider. The host's answer is the result; a refusal is the renderer's own
    // words, and the target is ready to be triggered again.
    const disposition = gesturesOf(ctl).includes(gesture) ? gesture : 'default';
    if (typeof clientRef?.requestFocus !== 'function') { action.onError({code: 'focus_unavailable'}, 'focus_refused', false); return; }
    begin();
    clientRef.requestFocus(request.values, {panel: panelHost.panel ?? undefined, disposition, signal: controller.signal})
      .then(answer => { if (!controller.signal.aborted) { if (answer?.accepted) action.onDone(); else action.onError({code: 'focus_refused'}, 'focus_refused', false); } })
      .catch(error => { if (!controller.signal.aborted) action.onError(error, 'focus_refused', false); })
      .finally(settle);
  };
  ctl.activate = (gesture = 'default') => {
    if (!ctl.visible || ctl.disabled) return;
    if (ctl.guard && !ctl.guard()) return;
    if (c.confirm != null) host.confirmation.ask(ctl, gesture);
    else ctl.fire(gesture);
  };
  if (!host.keepRequests) host.cleanups.push(() => ctl.controller?.abort());
  return ctl;
}

// ---- what a menu is made of. An entry is an item, a divider or a submenu; each says whether it is shown, and tells when that
// changes.
const itemOf = ctl => ({
  kind: 'item', id: ctl.id, ctl, shown: () => ctl.visible, subscribe: ctl.subscribe,
  get label() { return ctl.label; }, get icon() { return ctl.icon; }, get danger() { return ctl.variant === 'danger'; },
  get disabled() { return ctl.disabled; }, run: gesture => ctl.activate(gesture),
});
const isDivider = entry => entry.kind === 'divider';
// Collapses the dividers a list is left with: leading, trailing and consecutive ones. The one function is used on the part of
// a toolbar that is shown and on the part that is folded into its menu, and in every menu.
function normalizeDividers(list) {
  const kept = [];
  for (const entry of list) {
    if (isDivider(entry) && (!kept.length || isDivider(kept.at(-1)))) continue;
    kept.push(entry);
  }
  while (kept.length && isDivider(kept.at(-1))) kept.pop();
  return kept;
}
// What a person sees of a list of entries: the members that are shown, with the dividers that are left between them.
const shownEntries = entries => normalizeDividers(entries.filter(entry => entry.shown()));

const actionSeparator = () => ({kind: 'divider', shown: () => true, subscribe: () => () => {}});

function actionGroups(list = []) {
  const groups = [];
  let ungrouped = [];
  for (const member of list) {
    if (typeof member === 'string') {
      ungrouped.push(member);
    } else {
      if (ungrouped.length) groups.push(ungrouped);
      groups.push(member.actions);
      ungrouped = [];
    }
  }
  if (ungrouped.length) groups.push(ungrouped);
  return groups;
}

function createMembers(host, list) {
  const signal = emitter();
  const members = {entries: [], subscribe: signal.subscribe, notify: signal.notify};
  const build = (memberHost, id) => {
    const entry = createEntry(memberHost, id);
    memberHost.cleanups.push(entry.subscribe(signal.notify));
    return entry;
  };
  if (Array.isArray(list)) {
    members.entries = list.flatMap(item => typeof item === 'string'
      ? [build(host, item)]
      : [actionSeparator(), ...item.actions.map(id => build(host, id)), actionSeparator()]);
  } else if (typeof list?.component === 'string') {
    const path = bindingPointer(list.each, host.base);
    let cleanups = [];
    const dispose = () => { for (const stop of cleanups) stop(); cleanups = []; };
    const rebuild = () => {
      dispose();
      const result = evaluateSafely(list.each, scopeAt(host));
      if (result.error) reportExpressionError(placeOf(host.surface, list.component), list.each, result.error);
      const values = result.value;
      members.entries = (Array.isArray(values) ? values : []).map((item, index) => {
        const scoped = path === null ? {base: null, item} : {base: `${path}/${index}`};
        return build({...host, ...scoped, indices: [...host.indices, index], cleanups}, list.component);
      });
      signal.notify();
    };
    rebuild();
    if (path !== null) host.cleanups.push(host.surface.model.observe(path, rebuild));
    host.cleanups.push(dispose);
  }
  return members;
}
function createMenu(host, id) {
  const {surface} = host, c = surface.components.get(id), signal = emitter();
  const entry = {kind: 'menu', id, visible: true, label: '', icon: undefined, variant: ['primary', 'borderless', 'danger'].includes(c.variant) ? c.variant : 'default', icon_only: c.icon_only === true, subscribe: signal.subscribe, notify: signal.notify};
  if (c.visible !== undefined) watchBooleanAt(host, id, c.visible, value => { entry.visible = value; signal.notify(); }, {failed: () => { entry.visible = true; signal.notify(); }});
  watchAt(host, id, c.label, value => { entry.label = value == null ? '' : String(value); signal.notify(); });
  if (c.icon != null) watchAt(host, id, c.icon, value => { entry.icon = value; signal.notify(); });
  const members = createMembers(host, c.children);
  members.subscribe(signal.notify);
  Object.defineProperty(entry, 'entries', {get: () => members.entries});
  // A menu none of whose members is shown is not shown, and that goes up to the menu it is in.
  entry.shown = () => entry.visible && shownEntries(members.entries).length > 0;
  return entry;
}
function createEntry(host, id) {
  const type = host.surface.components.get(id).component;
  if (type === 'Button') return itemOf(createAction(host, id));
  return createMenu(host, id);
}

// ---- the confirmation of an action. It belongs to the thing that owns the action, which says where the action is found again:
// the same Button, the same Item, the row that has the key. An open confirmation is kept as local UI state; it survives data
// refreshes and redraws as long as its owner finds the action again, and it sends nothing when it cannot.
function ownerConfirmation(owner) {
  const {surface} = owner, stateKey = JSON.stringify(['confirmation', owner.key]);
  let dialog = null, stopWatching = null;
  const owned = () => {
    const record = surface.localUiState.get(stateKey);
    return record ? {record, ctl: owner.find(record.identity, record.actionId)} : {};
  };
  const close = () => {
    stopWatching?.();
    stopWatching = null;
    surface.localUiState.delete(stateKey);
    const closing = dialog;
    dialog = null;
    if (closing) { if (closing.open) closing.close(); closing.remove(); }
  };
  const fill = ctl => {
    const confirm = ctl.c.confirm, scope = ctl.scope();
    const text = expression => { const result = expression == null ? {} : evaluateSafely(expression, scope); return result.error ? {} : result; };
    const title = text(confirm.title), message = text(confirm.message), accept = text(confirm.confirm_label);
    const heading = dialog.querySelector('h2');
    heading.textContent = title.value ?? '';
    heading.hidden = !heading.textContent;
    if (heading.hidden) dialog.removeAttribute('aria-labelledby'); else dialog.setAttribute('aria-labelledby', heading.id);
    const paragraph = dialog.querySelector('p');
    paragraph.textContent = message.value ?? '';
    presentationTitle(paragraph, message.detail);
    dialog.querySelector('.view-confirm-accept').textContent = accept.value || label('confirm_accept');
  };
  const refresh = () => {
    if (!dialog) return;
    const {ctl} = owned();
    if (ctl) fill(ctl); else close();
  };
  const open = () => {
    const host = owner.host();
    if (dialog || !host?.isConnected) return;
    const {ctl} = owned();
    if (!ctl) { close(); return; }
    const sequence = ++confirmId;
    dialog = document.createElement('dialog');
    dialog.className = 'view-confirmation';
    dialog.setAttribute('aria-label', label('confirm_title'));
    const title = document.createElement('h2'), message = document.createElement('p');
    title.id = `view-confirm-title-${sequence}`;
    message.id = `view-confirm-message-${sequence}`;
    dialog.setAttribute('aria-describedby', message.id);
    const actions = document.createElement('div'), cancel = document.createElement('button'), accept = document.createElement('button');
    actions.className = 'view-confirm-actions';
    cancel.type = accept.type = 'button';
    cancel.className = 'view-confirm-cancel';
    accept.className = 'view-confirm-accept';
    cancel.autofocus = true;
    cancel.textContent = label('confirm_cancel');
    actions.append(cancel, accept);
    dialog.append(title, message, actions);
    host.append(dialog);
    fill(ctl);
    dialog.showModal();
    stopWatching = surface.model.observe('', refresh);
    cancel.addEventListener('click', close);
    dialog.addEventListener('cancel', event => { event.preventDefault(); close(); });
    accept.addEventListener('click', () => {
      if (!dialog?.open) return;
      // What is sent is checked once more where the action is now: that it is still shown, still allowed, and still the same.
      const {record, ctl: current} = owned();
      close();
      if (!current || !current.visible || current.disabled || (current.guard && !current.guard())) return;
      const operation = current.operation();
      if (!operation.value || snapshotKey(operation.value) !== record.operation) return;
      current.fire(record.gesture);
    });
  };
  owner.cleanups.push(() => { stopWatching?.(); if (dialog?.open) dialog.close(); });
  return {
    ask(ctl, gesture) {
      const operation = ctl.operation();
      if (!operation.value) { ctl.fire(gesture); return; }
      surface.localUiState.set(stateKey, {actionId: ctl.id, identity: owner.identity(ctl), operation: snapshotKey(operation.value), gesture});
      open();
    },
    // Called when the owner has been drawn or its data has changed: an open confirmation is shown again, or ends.
    reconcile() {
      if (!surface.localUiState.has(stateKey)) return;
      if (dialog) refresh(); else open();
    },
  };
}
let confirmId = 0;

// The text a copy takes, from the one place a pointer or the focus is on; copying never takes a whole row.
function copyText(text) {
  const legacy = () => {
    const field = document.createElement('textarea');
    field.value = text;
    field.style.position = 'fixed';
    field.style.opacity = '0';
    document.body.append(field);
    field.select();
    try { document.execCommand('copy'); } catch { /* No clipboard to copy to. */ }
    field.remove();
  };
  if (navigator.clipboard?.writeText) navigator.clipboard.writeText(text).catch(legacy);
  else legacy();
}
