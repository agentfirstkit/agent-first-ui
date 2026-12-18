// Section and Form: the two ways a titled group of content is drawn.
//
// A Section is a titled region: a section header in a List, a group of fields in a Form, a titled area elsewhere. It draws no
// card of its own, and is not collapsible. A Form is the scope of one submission: its fields and Sections, and a footer with its
// own actions. Its primary action submits only when the fields it holds pass their checks.

// A header's actions are mounted in the header, the first being the primary one; they wrap when the room is short.
function drawActionSlots(ctx, container, placement) {
  const {c, child} = ctx;
  const nodes = [];
  if (typeof c.primary_action === 'string') nodes.push(child(c.primary_action, placement));
  for (const id of actionGroups(c.actions).flat()) nodes.push(child(id, placement));
  container.append(...nodes);
  return nodes;
}

// The `children` of a Section are its content, drawn in the body below the header.
defineComponent('Section', 'view-section', ctx => {
  const {c, el, surface, base, bind} = ctx;
  const header = document.createElement('div'), heading = document.createElement('div'), title = document.createElement('h2');
  const description = document.createElement('p'), actions = document.createElement('div'), body = document.createElement('div');
  header.dataset.part = 'header';
  heading.dataset.part = 'heading';
  title.dataset.part = 'title';
  description.dataset.part = 'description';
  actions.dataset.part = 'actions';
  body.dataset.part = 'body';
  el.setAttribute('role', 'group');
  title.id = `view-section-title-${++descriptionCounter}`;
  el.setAttribute('aria-labelledby', title.id);
  bind(c.title, surface, base, (value, detail) => { title.textContent = value == null ? '' : String(value); presentationTitle(title, detail); });
  heading.append(title, description);
  if (c.description != null) bind(c.description, surface, base, (value, detail) => { description.textContent = value == null ? '' : String(value); description.hidden = !description.textContent; presentationTitle(description, detail); });
  else description.hidden = true;
  drawActionSlots(ctx, actions, 'section');
  actions.hidden = !actions.childElementCount;
  header.append(heading, actions);
  el.append(header, body);
  renderLayout(ctx, body);
});

// The submission a single-line field takes part in: the nearest enclosing Form that has a primary action to run.
// What is left to the field itself is the rule of the control: its value is the edit it has already made.
function submitFrom(field) {
  const scope = field.closest('[data-submit-scope]');
  return Boolean(scope?.submitPrimary?.());
}

// The scope of one submission, which a Form owns: the fields it holds that the person can see, and whether they pass.
// A submission goes only when all of them do, and the person is taken to the first that does not, where its message already is. The
// scope runs its primary action for a field that is submitted, and for the button itself.
function bindSubmitScope(el, body, primary) {
  el.dataset.submitScope = '';
  const shown = node => {
    for (let at = node; at; at = at.parentElement) {
      if (at.hidden && at.getAttribute('role') !== 'tabpanel') return false;
    }
    return true;
  };
  const guard = () => {
    const failing = [...body.querySelectorAll('[data-view-id]')].find(node =>
      node.viewFailed?.size > 0 && node.closest('[data-submit-scope]') === el && shown(node));
    if (!failing) return true;
    for (let at = failing; at && at !== el; at = at.parentElement) {
      at.revealTab?.();
      if (at.tagName === 'DETAILS') at.open = true;
    }
    failing.querySelector('input, textarea, select, button')?.focus();
    return false;
  };
  if (primary?.action) primary.action.guard = guard;
  el.submitPrimary = () => {
    const ctl = primary?.action;
    if (!ctl || !ctl.visible || ctl.disabled) return false;
    ctl.activate('default');
    return true;
  };
}

// The `children` of a Form are its fields and Sections; the footer holds its actions.
defineComponent('Form', 'view-form', ctx => {
  const {c, el, child, cleanups} = ctx;
  const body = document.createElement('div'), footer = document.createElement('div');
  body.dataset.part = 'body';
  footer.dataset.part = 'footer';
  el.setAttribute('role', 'group');
  // Labels beside their controls from `form.wide_threshold_pt`, above them below it.
  watchLayout(el, '--afui-form-wide-threshold', cleanups);
  renderLayout(ctx, body);
  // Use the width of the visible labels, bounded by the theme's column budget.
  let measureFrame = 0;
  const measure = () => {
    if (measureFrame) return;
    measureFrame = requestAnimationFrame(() => {
      measureFrame = 0;
      const labels = [...body.querySelectorAll(
        ':is(view-basic-textfield, view-number-input, view-datetimeinput, view-fileinput) [data-part="label"]'
      )].filter(label => label.closest('view-form') === el && label.getClientRects().length);
      const range = document.createRange();
      const width = Math.max(0, ...labels.map(label => {
        range.selectNodeContents(label);
        return Math.ceil(range.getBoundingClientRect().width);
      }));
      const size = width ? `${width}px` : '';
      if (el.style.getPropertyValue('--view-form-label-content') !== size) {
        el.style.setProperty('--view-form-label-content', size);
      }
    });
  };
  const resize = new ResizeObserver(measure);
  resize.observe(body);
  const changes = new MutationObserver(measure);
  changes.observe(body, {subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: ['hidden']});
  layoutWatchers.add(measure);
  cleanups.push(() => {
    layoutWatchers.delete(measure);
    resize.disconnect();
    changes.disconnect();
    cancelAnimationFrame(measureFrame);
  });
  measure();
  // Actions first and the primary one last, where the platform puts the button that finishes the form.
  const others = actionGroups(c.actions).flat().map(id => child(id, 'form'));
  const primary = typeof c.primary_action === 'string' ? child(c.primary_action, 'form') : null;
  footer.append(...others, ...(primary ? [primary] : []));
  footer.hidden = !footer.childElementCount;
  el.append(body, footer);
  bindSubmitScope(el, body, primary);
});
