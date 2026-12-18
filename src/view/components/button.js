// Button: run one action at a time from a person's gesture. The state of the action is held by its controller (actions.js);
// this draws it as a button, wherever the button is mounted. Where it is mounted decides which presentation properties apply:
// alone, all of them; in a toolbar, a section header, the footer of a form or the button area of a dialog, the renderer
// chooses between the icon and the label by the room there is; in a menu, the label, the icon and `danger`.

// Draws the icon and the label of a Button or of the trigger of a Menu, which share one presentation.
function drawPresentation(ctx, button, placement) {
  const {c, surface, base} = ctx;
  if (c.icon != null) {
    const icon = document.createElement('view-icon'), holder = document.createElement('span');
    icon.setAttribute('aria-hidden', 'true');
    icon.append(holder);
    ctx.bind(c.icon, surface, base, value => drawIcon(holder, value));
    button.append(icon);
  }
  // Where the renderer chooses, `icon_only` is not asked: the label is there, and is given up when the room is not.
  if (c.icon_only === true && !placement) {
    button.dataset.iconOnly = '';
    ctx.bind(c.label, surface, base, value => {
      button.title = String(value ?? '');
      ctx.defaultName(button, value);
    });
  } else {
    ctx.label(button);
  }
}

// A `confirm` on the Button is drawn by its owner's confirmation (actions.js), so it asks the same way wherever the Button is mounted.
defineComponent('Button', 'view-basic-button', ctx => {
  const {c, el, id, surface, base, indices, checks, cleanups, state, placement} = ctx;
  el.dataset.variant = ['primary', 'borderless', 'danger'].includes(c.variant) ? c.variant : 'default';
  if (c.variant == null) el.dataset.variantInferred = '';
  const button = document.createElement('button');
  ctx.name(button);
  button.type = 'button';
  drawPresentation(ctx, button, placement);
  el.append(button);
  const updateDisabled = checks(button);
  let ctl;
  const host = {surface, base, indices, cleanups, anchor: () => el, confirmation: null};
  host.confirmation = ownerConfirmation({surface, key: ['button', base, id], cleanups, host: () => dialogHostOf(el), find: () => ctl, identity: () => null});
  ctl = createAction(host, id);
  // The button is disabled for what the controller says: a wait, a failed check, a missing focus value.
  const sync = () => {
    state.pending = ctl.pending;
    state.unavailable = ctl.unavailable || ctl.busy;
    if (ctl.pending || ctl.busy) button.setAttribute('aria-busy', 'true'); else button.removeAttribute('aria-busy');
    updateDisabled();
  };
  ctl.subscribe(sync);
  sync();
  el.action = ctl;
  el.entry = itemOf(ctl);
  button.addEventListener('click', event => ctl.activate(gestureOf(event, gesturesOf(ctl))));
  button.addEventListener('auxclick', event => { if (event.button === 1) ctl.activate(gestureOf(event, gesturesOf(ctl))); });
  queueMicrotask(() => host.confirmation.reconcile());
});
