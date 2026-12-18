// Progress: read-only; no finite value means unknown extent.
defineComponent('Progress', 'view-progress', ({c, el, surface, base, bind, name, defaultName}) => {
  const bar = document.createElement('progress');
  name(bar);
  let value = null, max = 1;
  const show = () => {
    bar.max = max;
    const known = typeof value === 'number' && Number.isFinite(value);
    if (known) bar.value = Math.min(Math.max(value, 0), max); else bar.removeAttribute('value');
    el.dataset.state = known ? 'determinate' : 'indeterminate';
  };
  if (c.label != null) {
    const caption = document.createElement('span');
    caption.className = 'view-progress-label';
    caption.setAttribute('aria-hidden', 'true');
    bind(c.label, surface, base, text => { caption.textContent = text ?? ''; defaultName(bar, text); });
    el.append(caption);
  }
  if (c.max != null) bind(c.max, surface, base, limit => { max = Number.isFinite(limit) && limit > 0 ? limit : 1; show(); });
  if (c.value != null) bind(c.value, surface, base, current => { value = current; show(); });
  show();
  el.append(bar);
});
