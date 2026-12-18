// Item: one entry of a List, with named slots (media, title, description, trailing and children for the rest). It draws no border
// or background of its own: the List decides. An Item with a primary action is one activatable target; its secondary actions are
// a menu, opened from the "more" button, which has a rail of its own so that it never moves or covers the rest of the entry.

// What is current: a focus request whose every key the panel reads and whose every value is the focus the host routes now.
function isCurrentFocus(ctl) {
  if (!ctl || ctl.kind !== 'focus') return false;
  const keys = Object.keys(ctl.c.action.focus.values);
  return keys.length > 0 && keys.every(key => panelHost.readsFocus.has(key) && ctl.focusValues[key] != null && snapshotKey(ctl.focusValues[key]) === snapshotKey(panelHost.focus[key]));
}
// The merged menu of a target, in one order for every renderer: the primary action, its other ways of opening, the author's
// actions, a divider, then the renderer's standard items.
function mergedMenu(primary, authored, standard) {
  const entries = [];
  if (primary) {
    entries.push(itemOf(primary));
    const offered = gesturesOf(primary);
    for (const [gesture, key, icon] of [['new', 'focus_open_new', 'open_elsewhere'], ['background', 'focus_open_background', 'open_elsewhere']]) {
      if (!offered.includes(gesture)) continue;
      entries.push({kind: 'item', id: `${primary.id}:${gesture}`, label: label(key), icon, danger: false, get disabled() { return primary.disabled; }, shown: () => primary.visible, subscribe: primary.subscribe, run: () => primary.activate(gesture)});
    }
  }
  entries.push(...authored, {kind: 'divider', shown: () => true, subscribe: () => () => {}}, ...standard);
  return entries;
}
const copyEntry = (text, key = 'menu_copy', icon = 'copy') => ({kind: 'item', id: key, label: label(key), icon, danger: false, disabled: false, shown: () => true, subscribe: () => () => {}, run: () => copyText(text)});
// The element with text to copy that a pointer is over, within `root`. Text is found by where it is, since what is drawn over it
// does not take the pointer.
function copyUnder(root, event) {
  if (event?.clientX === undefined) return null;
  const over = [...root.querySelectorAll('[data-copy]')].filter(node => {
    const rect = node.getBoundingClientRect();
    return rect.width > 0 && event.clientX >= rect.left && event.clientX <= rect.right && event.clientY >= rect.top && event.clientY <= rect.bottom;
  });
  return over.at(-1) ?? null;
}

defineComponent('Item', 'view-item', ctx => {
  const {c, el, id, surface, base, indices, cleanups, bind, child} = ctx;
  const registry = new Map();
  const host = {surface, base, indices, cleanups, registry, anchor: () => el, confirmation: null};
  // An entry of a template is found again by its place, and only while the value at that place is the one the confirmation was asked on.
  const place = () => indices.length ? snapshotKey(surface.model.get(base)) : null;
  host.confirmation = ownerConfirmation({surface, key: ['item', base, id], cleanups, host: () => el,
    find: (identity, actionId) => identity?.place === place() ? registry.get(actionId) ?? null : null, identity: () => ({place: place()})});
  const primary = c.primary_action ? createAction(host, c.primary_action) : null;
  const members = createMembers(host, c.actions);

  const activate = primary ? document.createElement('button') : null;
  const media = document.createElement('div'), main = document.createElement('div'), title = document.createElement('div');
  const description = document.createElement('div'), extra = document.createElement('div'), trailing = document.createElement('div');
  const rail = document.createElement('div'), more = document.createElement('button');
  media.dataset.part = 'media';
  main.dataset.part = 'main';
  title.dataset.part = 'title';
  description.dataset.part = 'description';
  extra.dataset.part = 'children';
  trailing.dataset.part = 'trailing';
  rail.dataset.part = 'rail';
  for (const node of [title, description, trailing]) node.dataset.copy = '';
  if (c.media != null) media.append(child(c.media));
  if (c.children != null) renderLayout({...ctx, c: {children: c.children}}, extra);
  if (c.trailing != null) {
    const node = child(c.trailing);
    trailing.append(node);
    const sync = () => { trailing.hidden = node.hidden; };
    sync();
    const observer = new MutationObserver(sync);
    observer.observe(node, {attributes: true, attributeFilter: ['hidden']});
    cleanups.push(() => observer.disconnect());
  } else trailing.hidden = true;
  extra.hidden = c.children == null;
  description.hidden = c.description == null;
  title.hidden = c.title == null;
  main.append(title, description, extra);
  more.type = 'button';
  more.dataset.part = 'more';
  more.setAttribute('aria-haspopup', 'menu');
  more.setAttribute('aria-expanded', 'false');
  more.setAttribute('aria-label', label('menu_more'));
  const icon = document.createElement('view-icon'), holder = document.createElement('span');
  icon.setAttribute('aria-hidden', 'true');
  icon.append(holder);
  drawIcon(holder, 'more_horiz');
  more.append(icon);
  rail.append(more);
  if (activate) {
    activate.type = 'button';
    activate.dataset.part = 'activate';
    ctx.name(activate);
    el.append(activate);
  }
  el.append(media, main, trailing, rail);
  if (!activate) ctx.name(el);

  let titleText = '';
  const name = () => { if (activate && ctx.c['@accessibility']?.label == null) activate.setAttribute('aria-label', titleText || primary.label); };
  if (c.title != null) bind(c.title, surface, base, (value, detail) => { titleText = value == null ? '' : String(value); title.textContent = titleText; presentationTitle(title, detail); name(); });
  if (c.description != null) bind(c.description, surface, base, (value, detail) => {
    description.textContent = value == null ? '' : String(value);
    description.hidden = value == null;
    presentationTitle(description, detail);
  });

  // What the menu holds, and so whether there is a "more" button at all. The text of an activatable target cannot be selected, so
  // the menu is where it is copied from, one text at a time.
  let copySource = null;
  const standard = () => {
    const text = (copySource ?? title).textContent;
    return primary && text ? [copyEntry(text)] : [];
  };
  const entries = () => mergedMenu(primary, members.entries, standard());
  const refresh = () => {
    more.hidden = shownEntries(entries()).length === 0;
    el.toggleAttribute('data-activatable', Boolean(primary?.visible));
    if (activate) {
      activate.disabled = !primary.visible || primary.disabled;
      name();
    }
    const current = isCurrentFocus(primary);
    el.toggleAttribute('data-current', current);
    if (activate) { if (current) activate.setAttribute('aria-current', 'true'); else activate.removeAttribute('aria-current'); }
  };
  const watched = [members, ...(primary ? [primary] : []), ...members.entries];
  for (const source of watched) cleanups.push(source.subscribe(refresh));
  focusListeners.add(refresh);
  cleanups.push(() => focusListeners.delete(refresh));
  refresh();

  const openMenu = (options, source) => {
    copySource = source;
    const list = entries();
    if (!shownEntries(list).length) return false;
    toggleMenu(list, options);
    return true;
  };
  more.addEventListener('click', event => { event.stopPropagation(); openMenu({anchor: more}, null); });
  el.addEventListener('contextmenu', event => {
    if (event.target.closest('input, textarea, select, a')) return;
    if (openMenu({point: {x: event.clientX, y: event.clientY}}, copyUnder(el, event))) event.preventDefault();
  });
  if (activate) {
    activate.addEventListener('click', event => primary.activate(gestureOf(event, gesturesOf(primary))));
    activate.addEventListener('auxclick', event => { if (event.button === 1) primary.activate(gestureOf(event, gesturesOf(primary))); });
    activate.addEventListener('mousedown', event => { if (event.button === 1) event.preventDefault(); });
    activate.addEventListener('keydown', event => {
      if (event.key === 'ContextMenu' || (event.key === 'F10' && event.shiftKey)) {
        event.preventDefault();
        const rect = el.getBoundingClientRect();
        openMenu({point: {x: rect.left + 8, y: rect.bottom}}, null);
      }
    });
  }
  queueMicrotask(() => host.confirmation.reconcile());
});
