// The standard entries of an image or a video, for a pointer's secondary gesture and for the keyboard on the focused element: copy where it
// comes from, and save it. An image is focusable for this, except inside an Item, which is the target there and has its own menu.
function attachMediaMenu(node, focusable) {
  const source = () => node.currentSrc || node.getAttribute('src') || '';
  const save = () => {
    const link = document.createElement('a');
    link.href = source();
    link.download = '';
    document.body.append(link);
    link.click();
    link.remove();
  };
  const open = point => {
    if (!source()) return;
    const entry = (key, icon, run) => ({kind: 'item', id: key, label: label(key), icon, danger: false, disabled: false, shown: () => true, subscribe: () => () => {}, run});
    showMenu([entry('media_copy', 'link', () => copyText(new URL(source(), document.baseURI).href)), entry('media_save', 'save', save)], {point});
  };
  node.addEventListener('contextmenu', event => { event.preventDefault(); event.stopPropagation(); open({x: event.clientX, y: event.clientY}); });
  node.addEventListener('keydown', event => {
    if (event.key !== 'ContextMenu' && !(event.key === 'F10' && event.shiftKey)) return;
    event.preventDefault();
    const rect = node.getBoundingClientRect();
    open({x: rect.left, y: rect.bottom});
  });
  if (focusable) {
    node.tabIndex = 0;
    queueMicrotask(() => { if (node.closest('view-item')) node.removeAttribute('tabindex'); });
  }
}
// The source an element loads for a URL property's value. `asset:<name>` names one of the session's byte offers and resolves to its
// address, whether the value was written literally or bound from the data model: this is the one place either is resolved. A name the
// session's assets do not have loads nothing and is reported once; any other value is used as written.
function bytesSource(at, property, value) {
  const text = String(value ?? '');
  if (!text.startsWith('asset:')) return text;
  const name = text.slice('asset:'.length);
  if (Object.prototype.hasOwnProperty.call(viewAssets, name)) {
    try { return clientRef.bytesUrl(viewAssets[name]); } catch (_failure) {}
  }
  reportComponentFault(at, property, 'view_asset_undeclared', 'An asset: reference names no asset of this session, so nothing is loaded');
  return '';
}
// Image, Video and AudioPlayer share one body: each is a media element whose source is a binding.
const renderMedia = ctx => {
  const {c, el, type, surface, base, bind, defaultName} = ctx;
  const node=document.createElement(type==='Image'?'img':type==='Video'?'video':'audio'); ctx.name(node); if(type !== 'AudioPlayer') attachMediaMenu(node, type === 'Image'); if(type !== 'Image') { node.controls=true; node.textContent=type==='Video' ? label('video_unsupported') : label('audio_unsupported'); } const at=placeOf(surface, ctx.id); bind(c.url,surface,base,value => node.setAttribute('src',bytesSource(at, c.url, value))); if(type==='Video' && c.poster != null) bind(c.poster,surface,base,value => node.setAttribute('poster',bytesSource(at, c.poster, value))); if(type==='Image') { node.setAttribute('data-variant',['avatar','banner'].includes(c.variant) ? c.variant : 'figure'); bind(c.description ?? '',surface,base,value => node.setAttribute('alt',String(value ?? ''))); } else if(c.description) { const description=document.createElement('span'); bind(c.description,surface,base,value => { description.textContent=value ?? ''; defaultName(node, value); }); el.append(description); } el.append(node);
};
defineComponent('Image', 'view-image', ctx => renderMedia(ctx));
defineComponent('Video', 'view-video', ctx => renderMedia(ctx));
defineComponent('AudioPlayer', 'view-audioplayer', ctx => renderMedia(ctx));
