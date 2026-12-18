// Tabs and Tab. Each Tab draws its own button and its own panel, so that its title, its visibility and the instance of a
// template it stands for are bound where the Tab is; Tabs gathers the buttons into one tab list and decides which panel
// is shown. Every panel stays mounted so that a Form can check fields in every tab. A Tab that is not visible offers no
// button, and when the selected tab is hidden the first visible one is shown.
defineComponent('Tab', 'view-tab', ctx => {
  const {c, el, surface, base, bind, bindBoolean} = ctx;
  const button = document.createElement('button'), panel = document.createElement('div');
  button.type = 'button';
  button.setAttribute('role', 'tab');
  panel.setAttribute('role', 'tabpanel');
  const token = ++descriptionCounter;
  button.id = `view-tab-${token}`;
  panel.id = `view-tab-panel-${token}`;
  button.setAttribute('aria-controls', panel.id);
  panel.setAttribute('aria-labelledby', button.id);
  bind(c.title, surface, base, (value, detail) => {
    button.textContent = value ?? '';
    presentationTitle(button, detail);
  });
  if (c.visible !== undefined) bindBoolean(c.visible, surface, base, value => { button.hidden = !value; el.tabChanged?.(); }, {failed: () => { button.hidden = false; el.tabChanged?.(); }});
  renderLayout({...ctx, c: {children: c.children}}, panel);
  ctx.name(button);
  el.tabButton = button;
  el.tabPanel = panel;
  el.append(panel);
});

defineComponent('Tabs', 'view-tabs', ctx => {
  const {el, id, surface, base} = ctx;
  const stateKey = JSON.stringify(['tab', base, id]);
  const list = document.createElement('div');
  const holder = document.createElement('div');
  list.setAttribute('role', 'tablist');
  ctx.name(list);
  el.append(list, holder);
  // A tab is known by its component and the instance it stands for, so the selection follows it through a redraw.
  const keyOf = tab => JSON.stringify([tab.dataset.viewId, tab.dataset.viewScope]);
  const tabs = () => [...holder.children].filter(node => node.tabButton);
  let selected = surface.localUiState.get(stateKey);
  const show = () => {
    const all = tabs(), offered = all.filter(tab => !tab.hidden && !tab.tabButton.hidden);
    const current = offered.find(tab => keyOf(tab) === selected) ?? offered[0];
    for (const tab of all) {
      const chosen = tab === current;
      tab.tabButton.setAttribute('aria-selected', String(chosen));
      tab.tabButton.tabIndex = chosen ? 0 : -1;
      tab.tabPanel.hidden = !chosen;
    }
  };
  const choose = tab => {
    selected = keyOf(tab);
    surface.localUiState.set(stateKey, selected);
    show();
  };
  const sync = () => {
    const all = tabs();
    list.replaceChildren(...all.map(tab => tab.tabButton));
    for (const tab of all) {
      if (tab.tabWired) continue;
      tab.tabWired = true;
      tab.tabChanged = show;
      tab.tabPanel.revealTab = () => choose(tab);
      tab.tabButton.addEventListener('click', () => choose(tab));
      tab.tabButton.addEventListener('keydown', event => {
        if (!['ArrowRight', 'ArrowLeft'].includes(event.key)) return;
        event.preventDefault();
        const offered = tabs().filter(node => !node.hidden && !node.tabButton.hidden);
        const at = offered.indexOf(tab);
        const next = offered[(at + (event.key === 'ArrowRight' ? 1 : -1) + offered.length) % offered.length];
        choose(next);
        next.tabButton.focus();
      });
    }
    show();
  };
  renderLayout(ctx, holder);
  sync();
  // A template adds and drops tabs as its array changes.
  const observer = new MutationObserver(sync);
  observer.observe(holder, {childList: true});
  ctx.cleanups.push(() => observer.disconnect());
});
