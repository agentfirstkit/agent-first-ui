const renderLayout = (ctx, container = ctx.el) => {
  const {c, el, type, surface, base, indices, child, bind, cleanups, owned} = ctx;
  const place = node => container.insertBefore(node, empty && empty.parentNode === container ? empty : null);
  const items = [];
  let empty = null;
  if (type === 'List' && c.empty_text != null) {
    empty = document.createElement('p');
    empty.className = 'view-list-empty';
    bind(c.empty_text, surface, base, (value, detail) => { empty.textContent = value == null ? '' : String(value); presentationTitle(empty, detail); });
    el.append(empty);
  }
  const sync = () => { if (empty) empty.hidden = items.length > 0; };
  if (Array.isArray(c.children)) {
    for (const item of c.children) { const node = child(item); items.push(node); place(node); }
  } else if (typeof c.children?.component === 'string') {
    const template = c.children, path = bindingPointer(template.each, base);
    if (path === null) {
      const {error} = evaluateSafely(template.each, scopeOf(surface, base, indices));
      if (error) reportExpressionError(placeOf(surface, template.component), template.each, error);
      sync();
      return;
    }
    const render = () => {
      const values = surface.model.get(path), count = Array.isArray(values) ? values.length : 0;
      while (items.length > count) { const node = items.pop(); owned.delete(node); disposeComponent(node); node.remove(); }
      while (items.length < count) {
        const index = items.length, node = renderComponent(surface, template.component, `${path}/${index}`, [...indices, index]);
        owned.add(node); items.push(node); place(node);
      }
      sync();
    };
    render();
    cleanups.push(surface.model.observe(path, render));
  }
  sync();
};
defineComponent('List', 'view-list', ctx => {
  const {el} = ctx;
  el.setAttribute('role', 'list');
  renderLayout(ctx);
  // Reserve the same media space across rows when at least one row shows media.
  const updateMedia = () => {
    const media = [...el.querySelectorAll('[data-part="media"] > [data-view-component]:not([hidden])')]
      .filter(node => {
        const section = node.closest('view-section');
        return node.closest('view-list') === el && !node.closest('view-item')?.hidden
          && !(section?.hidden && el.contains(section));
      });
    el.toggleAttribute('data-media', media.length > 0);
  };
  const targets = () => [...el.querySelectorAll('[data-part=activate]')].filter(node => !node.disabled && node.getClientRects().length);
  // One entry is in the tab order at a time; the arrow keys move it.
  const roving = active => {
    for (const item of el.querySelectorAll('view-item')) {
      const on = item.contains(active);
      for (const node of item.querySelectorAll('[data-part=activate], [data-part=more]')) node.tabIndex = on ? 0 : -1;
    }
  };
  const settle = () => { const [first] = targets(); if (first && !el.querySelector('[data-part=activate][tabindex="0"]')) roving(first); };
  el.addEventListener('focusin', event => { if (event.target.closest('view-item')) roving(event.target); });
  el.addEventListener('keydown', event => {
    if (!event.target.matches('[data-part=activate]') || event.altKey || event.ctrlKey || event.metaKey) return;
    const all = targets(), at = all.indexOf(event.target);
    let next;
    if (event.key === 'Home') next = all[0];
    else if (event.key === 'End') next = all.at(-1);
    else if (event.key === 'ArrowDown') next = all[at + 1];
    else if (event.key === 'ArrowUp') next = all[at - 1];
    else return;
    event.preventDefault();
    next?.focus();
  });
  queueMicrotask(settle);
  updateMedia();
  const observer = new MutationObserver(() => { updateMedia(); settle(); });
  observer.observe(el, {childList: true, subtree: true, attributes: true, attributeFilter: ['hidden']});
  ctx.cleanups.push(() => observer.disconnect());
});
