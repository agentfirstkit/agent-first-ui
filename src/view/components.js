// A component type is a tag and a function that fills the element for one component. Each type lives in its own
// file under components/; the renderer in main.js builds the element, the bindings and the checks, then hands the
// context to the type's function.
const componentTypes = {};
function defineComponent(type, tag, render) { componentTypes[type] = {tag, render}; }

// A layout switch the theme decides. A container query cannot read a custom property, so the renderer measures: the
// element's `data-layout` is `wide` from the width the theme parameter names, and `narrow` below it. A new host theme
// changes the threshold without a resize, so a change to the root element's style measures again. Switching only
// re-lays out what is already drawn; no element is replaced, so drafts, selection, an input method's composition and
// focus stay where they were.
const layoutWatchers = new Set();
let themeWatcher = null;
function themeLength(element, variable) {
  const text = getComputedStyle(element).getPropertyValue(variable).trim();
  const value = parseFloat(text);
  if (!Number.isFinite(value)) return 0;
  if (text.endsWith('rem')) return value * parseFloat(getComputedStyle(document.documentElement).fontSize);
  if (text.endsWith('em')) return value * parseFloat(getComputedStyle(element).fontSize);
  return value;
}
// Whatever is being edited stays in view when a theme or a layout switch moves it.
function keepEditingVisible() {
  requestAnimationFrame(() => {
    const active = document.activeElement;
    if (!active || active === document.body || !active.closest?.('view-surface')) return;
    const rect = active.getBoundingClientRect();
    if (rect.top < 0 || rect.bottom > innerHeight) active.scrollIntoView({block: 'nearest'});
  });
}
function watchLayout(element, variable, cleanups, changed) {
  // Applied in the next task rather than inside the observer's callback: a layout switch resizes what is observed, and
  // doing that during delivery is a ResizeObserver loop.
  let frame = 0;
  const apply = () => {
    frame = 0;
    const width = element.clientWidth;
    if (!element.isConnected || !width) return;
    const layout = width >= themeLength(element, variable) ? 'wide' : 'narrow', before = element.dataset.layout;
    if (before === layout) return;
    element.dataset.layout = layout;
    changed?.();
    // The first measurement is where the element starts, not a move.
    if (before) keepEditingVisible();
  };
  const update = () => { if (!frame) frame = setTimeout(apply, 0); };
  const observer = new ResizeObserver(update);
  observer.observe(element);
  layoutWatchers.add(update);
  if (!themeWatcher) {
    const themeOf = () => { const style = document.documentElement.style; return [...style].filter(name => name.startsWith('--afui-')).map(name => `${name}:${style.getPropertyValue(name)}`).join(';'); };
    let theme = themeOf();
    themeWatcher = new MutationObserver(() => {
      const next = themeOf();
      if (next === theme) return;
      theme = next;
      for (const watcher of layoutWatchers) watcher();
      keepEditingVisible();
    });
    themeWatcher.observe(document.documentElement, {attributes: true, attributeFilter: ['style']});
  }
  cleanups.push(() => { observer.disconnect(); layoutWatchers.delete(update); if (frame) clearTimeout(frame); });
}
