// The panel: what a view is drawn as. The toolbar holds the view's own actions, and the content decides how the rest
// is presented: one component by its own archetype, several as segments. The page itself is the one thing that scrolls, vertically, for every archetype, so that no combination of
// containers makes a nested vertical scroll and every sticky header (the toolbar, the header of a table, the title of a
// section in a list) stays at the top of the same scroll.
//
//   List, Table    a collection that runs to the edges of the panel, with a header that stays in view
//   Form, Section  grouped fields with room around them
//   Tabs           each tab is drawn as the archetype of its own child
//   Column         segments: each child a section of its own, a List or a Table in one as long as its content
const ARCHETYPES = {List: 'collection', Table: 'collection', Form: 'form', Section: 'form', Tabs: 'tabs'};

// The toolbar draws the view's primary action first, then its actions in the order they are declared. What does not fit is
// folded from the end into a menu, and the dividers that are left at the ends of either part, or twice in a row, go.
function drawToolbar(surface, owned, cleanups) {
  const {primary_action: primaryAction, actions} = surface.slots;
  const bar = document.createElement('div'), overflow = document.createElement('div'), more = document.createElement('button');
  bar.className = 'view-toolbar';
  bar.dataset.part = 'toolbar';
  bar.setAttribute('role', 'toolbar');
  bar.setAttribute('aria-label', label('toolbar'));
  overflow.dataset.part = 'overflow';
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
  overflow.append(more);
  const groups = actionGroups([...(primaryAction ? [primaryAction] : []), ...actions]);
  const nodes = groups.flatMap((group, index) => {
    const boundary = document.createElement('span');
    boundary.dataset.part = 'action-group-boundary';
    boundary.setAttribute('aria-hidden', 'true');
    boundary.entry = actionSeparator();
    return [...(index ? [boundary] : []), ...group.map(id => {
      const node = renderComponent(surface, id, null, [], 'toolbar');
      owned.add(node);
      if (id === primaryAction) node.dataset.primary = '';
      return node;
    })];
  });
  bar.append(...nodes, overflow);
  const shown = () => nodes.filter(node => node.entry.shown());
  let folded = [];
  const layout = () => {
    for (const node of nodes) { node.removeAttribute('data-folded'); node.removeAttribute('data-collapsed'); }
    overflow.hidden = false;
    folded = [];
    const members = new Set(normalizeDividers(shown().map(node => node.entry)));
    const present = nodes.filter(node => members.has(node.entry));
    for (const node of nodes) if (!members.has(node.entry)) node.dataset.collapsed = '';
    if (!bar.isConnected || !bar.clientWidth) { overflow.hidden = true; return; }
    const style = getComputedStyle(bar), gap = parseFloat(style.columnGap) || 0;
    const available = bar.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
    const widths = present.map(node => node.getBoundingClientRect().width);
    const full = widths.reduce((sum, width) => sum + width, 0) + gap * Math.max(0, present.length - 1);
    let cut = present.length;
    if (full > available) {
      const reserved = overflow.getBoundingClientRect().width + gap;
      cut = 0;
      let used = 0;
      while (cut < present.length && used + widths[cut] + (cut ? gap : 0) + reserved <= available) { used += widths[cut] + (cut ? gap : 0); cut++; }
    }
    const visible = new Set(normalizeDividers(present.slice(0, cut).map(node => node.entry)));
    for (const node of present.slice(0, cut)) {
      if (!visible.has(node.entry)) node.dataset.collapsed = '';
    }
    const hidden = present.slice(cut);
    folded = normalizeDividers(hidden.map(node => node.entry));
    for (const node of hidden) node.dataset.folded = '';
    overflow.hidden = !folded.length;
  };
  more.addEventListener('click', () => toggleMenu(folded, {anchor: more}));
  // A narrow toolbar shows a button with an icon as the icon alone, which changes what fits.
  watchLayout(bar, '--afui-collection-bar-threshold', cleanups, layout);
  const observer = new ResizeObserver(layout);
  observer.observe(bar);
  cleanups.push(() => observer.disconnect());
  for (const node of nodes) cleanups.push(node.entry.subscribe(layout));
  return bar;
}

function drawPanel(surface) {
  const panel = document.createElement('view-panel'), body = document.createElement('div');
  const owned = new Set(), cleanups = [];
  const content = surface.slots.content;
  // Content that is one component, named directly, is drawn as that component; anything else is a column of segments.
  const single = Array.isArray(content) && content.length === 1 ? surface.components.get(content[0]) : null;
  panel.dataset.archetype = single ? ARCHETYPES[single.component] ?? 'content' : 'segments';
  body.dataset.part = 'body';
  // Tables, fact lists and buttons take their narrow layout below `collection.narrow_threshold_pt`.
  watchLayout(panel, '--afui-collection-narrow-threshold', cleanups);
  const hasSlots = surface.slots.primary_action || surface.slots.actions.length;
  if (hasSlots) {
    panel.dataset.toolbar = '';
    panel.append(drawToolbar(surface, owned, cleanups));
  }
  const child = id => {
    const node = renderComponent(surface, id);
    owned.add(node);
    return node;
  };
  if (single) body.append(child(content[0]));
  else if (content != null) renderLayout({c: {children: content}, el: body, surface, base: null, indices: [], child, owned, cleanups}, body);
  panel.append(body);
  componentDisposers.set(panel, () => { for (const node of owned) disposeComponent(node); for (const stop of cleanups) stop(); owned.clear(); });
  return panel;
}
