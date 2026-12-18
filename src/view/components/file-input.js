// FileInput: chooses files for the provider. The value is always a list, empty when no file is chosen, of `{name, ref}`.
// The bytes do not go in the value: each file is offered through the runtime's own channel for bytes a viewer gives the provider
// (`offerBytes`), and `ref` is the reference to the offer. A file is chosen by the system's file picker, or dragged onto the control;
// either is the same choice. An offer is kept as long as the value holds it, and withdrawn when the person removes the file or the
// provider writes a value without it.

// The offers that have been made, for each place a FileInput is drawn, and not for the drawing: a view drawn again still holds them.
const fileOffers = new Map();
const FILE_UNITS = ['byte', 'kilobyte', 'megabyte', 'gigabyte'];
function fileSize(size) {
  let index = 0, value = size;
  while (value >= 1000 && index < FILE_UNITS.length - 1) { value /= 1000; index++; }
  return unitFormatter(FILE_UNITS[index], 'short', index === 0 ? 0 : 1, viewerLocales()).format(value);
}
// Whether a file is one of the media types or extensions `accept` lists; no list accepts any.
function fileAccepted(file, accept) {
  if (!accept?.length) return true;
  const type = (file.type || '').toLowerCase(), name = file.name.toLowerCase();
  return accept.some(entry => {
    const pattern = String(entry).trim().toLowerCase();
    if (pattern.startsWith('.')) return name.endsWith(pattern);
    if (pattern.endsWith('/*')) return type.startsWith(pattern.slice(0, -1));
    return type === pattern;
  });
}

defineComponent('FileInput', 'view-fileinput', ctx => {
  const {c, el, id, surface, base, bind, describe, checks, cleanups} = ctx;
  const path = bindingPointer(c.value, base), multiple = c.multiple === true, at = placeOf(surface, id);
  const offersKey = JSON.stringify(['files', base, id]);
  if (!fileOffers.has(offersKey)) fileOffers.set(offersKey, new Map());
  const offers = fileOffers.get(offersKey);
  const field = document.createElement('div'), control = document.createElement('div'), choose = document.createElement('button');
  const hint = document.createElement('span'), picker = document.createElement('input'), list = document.createElement('ul'), notice = document.createElement('p');
  field.dataset.part = 'field';
  field.setAttribute('role', 'group');
  ctx.name(field);
  ctx.label(field);
  control.dataset.part = 'control';
  choose.type = 'button';
  choose.dataset.part = 'choose';
  choose.textContent = label(multiple ? 'file_choose_many' : 'file_choose');
  hint.dataset.part = 'hint';
  hint.textContent = label('file_drop');
  picker.type = 'file';
  picker.hidden = true;
  picker.tabIndex = -1;
  picker.multiple = multiple;
  if (c.accept?.length) picker.accept = c.accept.join(',');
  list.dataset.part = 'files';
  notice.dataset.part = 'notice';
  notice.setAttribute('role', 'status');
  notice.hidden = true;
  control.append(choose, hint, picker);
  field.append(control, list);
  el.append(field);
  describe(el, choose);
  el.append(notice);
  checks(choose);

  const current = () => {
    const value = path === null ? null : surface.model.get(path);
    return Array.isArray(value) ? value.filter(entry => typeof entry?.name === 'string') : [];
  };
  const write = files => { if (path !== null) editModel(surface, path, files); };
  const tell = text => { notice.textContent = text; notice.hidden = !text; };
  // The files the person chose, of the kinds accepted: with `multiple` they are added, and otherwise the one chosen replaces the file held.
  const take = chosen => {
    const all = [...chosen], accepted = all.filter(file => fileAccepted(file, c.accept));
    tell(accepted.length < all.length ? label('file_not_accepted') : '');
    if (!accepted.length) return;
    const entries = (multiple ? accepted : accepted.slice(0, 1)).map(file => {
      const offer = clientRef.offerBytes(file, {mediaType: file.type || 'application/octet-stream', revokeOnRelease: true});
      offers.set(offer.ref.ref_id, offer);
      return {name: file.name, ref: offer.ref};
    });
    write(multiple ? [...current(), ...entries] : entries);
  };
  choose.addEventListener('click', () => picker.click());
  picker.addEventListener('change', () => { take(picker.files); picker.value = ''; });
  control.addEventListener('dragover', event => { event.preventDefault(); control.dataset.dragging = ''; });
  control.addEventListener('dragleave', () => delete control.dataset.dragging);
  control.addEventListener('drop', event => {
    event.preventDefault();
    delete control.dataset.dragging;
    take(event.dataTransfer?.files ?? []);
  });
  const remove = entry => {
    tell('');
    write(current().filter(held => held !== entry && snapshotKey(held) !== snapshotKey(entry)));
  };

  bind(c.value, surface, base, value => {
    const held = Array.isArray(value) ? value : [];
    const shown = held.filter(entry => typeof entry?.name === 'string');
    if (value != null && (!Array.isArray(value) || shown.length !== held.length)) {
      reportComponentFault(at, c.value, 'view_file_value_invalid', 'The value of a file input is a list of entries that each have a name, so what is not is not shown');
    }
    // An offer the value no longer holds is withdrawn.
    const kept = new Set(shown.map(entry => entry.ref?.ref_id));
    for (const [ref, offer] of [...offers]) if (!kept.has(ref)) { offer.revoke(); offers.delete(ref); }
    list.replaceChildren(...shown.map(entry => {
      const item = document.createElement('li'), name = document.createElement('span'), size = document.createElement('span'), button = document.createElement('button');
      name.dataset.part = 'name';
      name.textContent = entry.name;
      size.dataset.part = 'size';
      const sizeBytes = entry.ref?.size_bytes;
      size.textContent = Number.isFinite(sizeBytes) ? fileSize(sizeBytes) : '';
      button.type = 'button';
      button.dataset.part = 'remove';
      button.setAttribute('aria-label', fill('file_remove', {name: entry.name}));
      button.title = button.getAttribute('aria-label');
      const icon = document.createElement('view-icon'), holder = document.createElement('span');
      icon.setAttribute('aria-hidden', 'true');
      icon.append(holder);
      drawIcon(holder, 'close');
      button.append(icon);
      button.addEventListener('click', () => remove(entry));
      item.append(name, size, button);
      return item;
    }));
    list.hidden = shown.length === 0;
    choose.textContent = label(multiple || shown.length === 0 ? (multiple ? 'file_choose_many' : 'file_choose') : 'file_replace');
  });
  cleanups.push(() => { picker.value = ''; });
});
