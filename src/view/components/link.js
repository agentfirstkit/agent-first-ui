// Link: text that leads outside the view. Only an address on the web or a mail address is followed; the text of any
// other address is shown as it is, with nothing to follow, and the Provider is told once.
const LINK_SCHEMES = ['http:', 'https:', 'mailto:'];
function linkTarget(value) {
  if (typeof value !== 'string') return null;
  try {
    const url = new URL(value);
    return LINK_SCHEMES.includes(url.protocol) ? url.href : null;
  } catch { return null; }
}
// The standard entry of a link: it copies the address it leads to, from the secondary gesture of a pointer and, for the keyboard, from the
// key that opens a context menu. A pointer is not made to open a link to copy its address.
function attachLinkMenu(anchor) {
  const open = point => { if (anchor.href) showMenu([copyEntry(anchor.href, 'link_copy', 'link')], {point}); };
  anchor.addEventListener('contextmenu', event => { event.preventDefault(); event.stopPropagation(); open({x: event.clientX, y: event.clientY}); });
  anchor.addEventListener('keydown', event => {
    if (event.key !== 'ContextMenu' && !(event.key === 'F10' && event.shiftKey)) return;
    event.preventDefault();
    const rect = anchor.getBoundingClientRect();
    open({x: rect.left, y: rect.bottom});
  });
}
defineComponent('Link', 'view-link', ctx => {
  const {c, el, id, surface, base, bind} = ctx;
  const anchor = document.createElement('a');
  const fallback = document.createElement('span');
  anchor.target = '_blank';
  anchor.rel = 'noopener noreferrer';
  attachLinkMenu(anchor);
  ctx.name(anchor);
  ctx.name(fallback);
  bind(c.text, surface, base, (value, detail) => {
    for (const node of [anchor, fallback]) {
      node.textContent = value == null ? '' : String(value);
      presentationTitle(node, detail);
    }
  });
  bind(c.url, surface, base, value => {
    const target = linkTarget(value);
    if (value != null && value !== '' && !target) {
      reportComponentFault(placeOf(surface, id), c.url, 'view_link_url_refused', 'A link is followed only to an http, https or mailto address');
    }
    if (target) anchor.href = target;
    else anchor.removeAttribute('href');
    const current = target ? anchor : fallback;
    if (el.firstChild !== current) el.replaceChildren(current);
  });
});
