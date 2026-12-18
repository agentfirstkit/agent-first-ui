// Menu: the actions of one trigger, opened as a popup. The popup is also what the "more" button of an Item or a table row and
// the folded end of the toolbar open, so a menu looks and behaves the same wherever it comes from.

// The menus that are open, outermost first: each with the element it came from and the one that had the focus.
const openMenus = [];
function closeMenus(restoreFocus = true) {
  const anchor = openMenus[0]?.anchor;
  while (openMenus.length) {
    const menu = openMenus.pop();
    for (const stop of menu.stops) stop();
    menu.popup.remove();
    menu.anchor?.setAttribute('aria-expanded', 'false');
  }
  document.removeEventListener('pointerdown', menuOutside, true);
  document.removeEventListener('keydown', menuKeys, true);
  removeEventListener('resize', closeMenusAtResize);
  if (restoreFocus && anchor?.isConnected) anchor.focus({preventScroll: true});
}
const closeMenusAtResize = () => closeMenus(false);
function menuOutside(event) {
  if (openMenus.some(menu => menu.popup.contains(event.target) || menu.anchor?.contains(event.target))) return;
  closeMenus(false);
}
function menuKeys(event) {
  const menu = openMenus.at(-1);
  if (!menu) return;
  const items = [...menu.popup.querySelectorAll('[role=menuitem]')];
  const at = items.indexOf(document.activeElement);
  const move = index => { event.preventDefault(); items[(index + items.length) % items.length]?.focus(); };
  if (event.key === 'Escape') { event.preventDefault(); if (openMenus.length > 1) closeSubmenu(); else closeMenus(); }
  else if (event.key === 'ArrowDown') move(at + 1);
  else if (event.key === 'ArrowUp') move(at < 0 ? -1 : at - 1);
  else if (event.key === 'Home') move(0);
  else if (event.key === 'End') move(-1);
  else if (event.key === 'ArrowRight' && items[at]?.getAttribute('aria-haspopup') === 'menu') { event.preventDefault(); items[at].click(); }
  else if (event.key === 'ArrowLeft' && openMenus.length > 1) { event.preventDefault(); closeSubmenu(); }
  else if (event.key === 'Tab') closeMenus(false);
}
function closeSubmenu() {
  const menu = openMenus.pop();
  for (const stop of menu.stops) stop();
  menu.popup.remove();
  menu.anchor?.setAttribute('aria-expanded', 'false');
  menu.anchor?.focus({preventScroll: true});
}

function placeMenu(popup, anchor, point, beside) {
  const rect = anchor ? anchor.getBoundingClientRect() : {left: point.x, right: point.x, top: point.y, bottom: point.y};
  popup.style.left = '0px';
  popup.style.top = '0px';
  const {width, height} = popup.getBoundingClientRect();
  let left = beside ? rect.right : rect.left, top = beside ? rect.top : rect.bottom;
  if (left + width > innerWidth - 4) left = beside ? rect.left - width : innerWidth - width - 4;
  if (top + height > innerHeight - 4) top = beside ? innerHeight - height - 4 : rect.top - height;
  popup.style.left = `${Math.max(4, left)}px`;
  popup.style.top = `${Math.max(4, top)}px`;
}

// Opens a menu made of `entries` below `anchor`, or at `point`. A submenu is opened from the item that holds it.
function showMenu(entries, {anchor, point, parent} = {}) {
  if (!parent) closeMenus(false);
  const popup = document.createElement('div');
  popup.className = 'view-menu-popup';
  popup.setAttribute('role', 'menu');
  const stops = [];
  const draw = () => {
    const focused = [...popup.querySelectorAll('[role=menuitem]')].indexOf(document.activeElement);
    popup.replaceChildren(...shownEntries(entries).map(entry => {
      if (entry.kind === 'divider') {
        const rule = document.createElement('hr');
        rule.setAttribute('role', 'separator');
        return rule;
      }
      const item = document.createElement('button'), icon = document.createElement('view-icon'), text = document.createElement('span');
      item.type = 'button';
      item.setAttribute('role', 'menuitem');
      if (entry.danger) item.dataset.variant = 'danger';
      icon.setAttribute('aria-hidden', 'true');
      icon.append(document.createElement('span'));
      if (entry.icon != null) drawIcon(icon.firstChild, entry.icon);
      text.textContent = entry.label;
      item.append(icon, text);
      if (entry.kind === 'menu') {
        item.setAttribute('aria-haspopup', 'menu');
        item.setAttribute('aria-expanded', 'false');
        item.addEventListener('click', () => {
          if (openMenus.at(-1)?.anchor === item) return;
          while (openMenus.length && openMenus.at(-1).popup !== popup) closeSubmenu();
          showMenu(entry.entries, {anchor: item, parent: popup});
        });
      } else {
        if (entry.disabled) item.setAttribute('aria-disabled', 'true');
        item.addEventListener('click', () => {
          if (entry.disabled) return;
          closeMenus(false);
          entry.run('default');
        });
      }
      return item;
    }));
    if (focused >= 0) popup.querySelectorAll('[role=menuitem]')[focused]?.focus({preventScroll: true});
  };
  draw();
  const watched = [...entries];
  for (const entry of watched) stops.push(entry.subscribe(draw));
  document.body.append(popup);
  placeMenu(popup, anchor, point, Boolean(parent));
  anchor?.setAttribute('aria-expanded', 'true');
  openMenus.push({popup, anchor, stops});
  if (openMenus.length === 1) {
    document.addEventListener('pointerdown', menuOutside, true);
    document.addEventListener('keydown', menuKeys, true);
    addEventListener('resize', closeMenusAtResize);
  }
  popup.querySelector('[role=menuitem]:not([aria-disabled])')?.focus({preventScroll: true});
  return popup;
}
// A trigger that opens a menu again while it is open closes it.
function toggleMenu(entries, options) {
  if (options.anchor && openMenus[0]?.anchor === options.anchor) { closeMenus(); return; }
  showMenu(entries, options);
}

// Where a dialog that an action asks for is drawn: with the component, or, for a component folded into the toolbar's menu and
// so not drawn, with the panel.
const dialogHostOf = el => el.closest('[data-folded]') ? el.closest('view-panel') : el;

// The trigger of a Menu shares the presentation of a Button (label, icon, icon_only, variant); its `children` are the entries of the popup.
defineComponent('Menu', 'view-menu', ctx => {
  const {c, el, id, surface, base, indices, cleanups, placement} = ctx;
  const registry = new Map();
  const host = {surface, base, indices, cleanups, registry, anchor: () => el, confirmation: null};
  host.confirmation = ownerConfirmation({surface, key: ['menu', base, id], cleanups, host: () => dialogHostOf(el), find: (_, actionId) => registry.get(actionId) ?? null, identity: () => null});
  const entry = createMenu(host, id);
  const trigger = document.createElement('button');
  trigger.type = 'button';
  trigger.setAttribute('aria-haspopup', 'menu');
  trigger.setAttribute('aria-expanded', 'false');
  ctx.name(trigger);
  drawPresentation(ctx, trigger, placement);
  el.append(trigger);
  el.entry = entry;
  const sync = () => { el.hidden = !entry.shown(); };
  entry.subscribe(sync);
  sync();
  trigger.addEventListener('click', () => toggleMenu(entry.entries, {anchor: trigger}));
  queueMicrotask(() => host.confirmation.reconcile());
});
