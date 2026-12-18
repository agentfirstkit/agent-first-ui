// What each `content_type` of a TextInput asks of the keyboard and of autofill.
const CONTENT_TYPES = {
  search: {type: 'search', mode: 'search', autofill: 'off'},
  email: {type: 'email', mode: 'email', autofill: 'email'},
  url: {type: 'url', mode: 'url', autofill: 'url'},
  address: {type: 'text', mode: 'text', autofill: 'street-address'},
  tel: {type: 'tel', mode: 'tel', autofill: 'tel'},
};
// TextInput, BooleanInput and NumberInput share one native input bound to the data model.
const renderInput = ctx => {
  const {c, el, type, surface, base, bind, label: renderLabel, bindInput, describe, checks} = ctx;
  const checkbox = type === 'BooleanInput';
  const numeric = type === 'NumberInput';
  const conversion = numeric && c.unit ? viewerQuantityUnit(c.unit, viewerLocales()) : null;
  const toDisplay = value => conversion ? value * conversion.factor + conversion.offset : value;
  const form = document.createElement('form');
  form.addEventListener('submit', event => event.preventDefault());
  const wrapper = document.createElement('label');
  renderLabel(wrapper);
  const input = document.createElement(type === 'TextInput' && c.multiline === true ? 'textarea' : 'input');
  ctx.name(input);
  input.dataset.part = 'control';
  if (checkbox) {
    input.type = 'checkbox';
  } else if (numeric) {
    input.type = 'number';
    if (c.min != null) input.min = String(toDisplay(c.min));
    if (c.max != null) input.max = String(toDisplay(c.max));
    input.step = c.step == null ? 'any' : String(c.step * (conversion?.factor ?? 1));
  } else {
    if (c.multiline === true) el.dataset.multiline = '';
    if (c.obscured === true) el.dataset.obscured = '';
    // `content_type` is what the text is, for the keyboard, the autofill and the field's style; a secret or a multi-line text
    // is drawn as one (masked, a text area) whatever its type. Neither validates anything.
    const kind = CONTENT_TYPES[c.content_type];
    input.type = c.obscured === true ? 'password' : c.multiline === true ? 'text' : kind?.type ?? 'text';
    if (kind) {
      el.dataset.contentType = c.content_type;
      input.setAttribute('inputmode', kind.mode);
      if (c.obscured !== true) input.setAttribute('autocomplete', kind.autofill);
      if (kind.mode === 'search') input.setAttribute('enterkeyhint', 'search');
    }
  }
  if (!checkbox && c.placeholder != null) bind(c.placeholder, surface, base, value => input.placeholder = String(value ?? ''));
  if (checkbox) wrapper.prepend(input);
  else wrapper.append(input);
  if (conversion) {
    const suffix = document.createElement('span');
    suffix.textContent = unitFormatter(conversion.unit, 'short', 0, viewerLocales()).format(1)
      .replace(new Intl.NumberFormat(viewerLocales()).format(1), '').trim();
    wrapper.append(suffix);
  }
  // A search field that is a line of text has a button that empties it.
  let syncClear = () => {};
  if (type === 'TextInput' && c.content_type === 'search' && c.multiline !== true && c.obscured !== true) {
    const clear = document.createElement('button'), icon = document.createElement('view-icon'), holder = document.createElement('span');
    clear.type = 'button';
    clear.dataset.part = 'clear';
    clear.setAttribute('aria-label', label('search_clear'));
    clear.title = label('search_clear');
    icon.setAttribute('aria-hidden', 'true');
    icon.append(holder);
    drawIcon(holder, 'close');
    clear.append(icon);
    syncClear = () => { clear.hidden = input.value === ''; };
    input.addEventListener('input', syncClear);
    clear.addEventListener('click', () => {
      input.value = '';
      input.dispatchEvent(new Event('input', {bubbles: true}));
      input.focus();
    });
    wrapper.append(clear);
    syncClear();
  }
  form.append(wrapper);
  el.append(form);
  bindInput(input, node => {
    if (checkbox) return node.checked;
    if (!numeric) return node.value;
    if (node.value === '') return null;
    const displayed = node.valueAsNumber;
    const path = bindingPointer(c.value, base);
    const current = path === null ? undefined : surface.model.get(path);
    if (typeof current === 'number' && displayed === toDisplay(current)) return current;
    const raw = conversion ? (displayed - conversion.offset) / conversion.factor : displayed;
    return Number.isFinite(raw) ? raw : null;
  }, (node, value) => {
    if (checkbox) {
      node.checked = value === true;
      return;
    }
    const text = value == null ? '' : String(toDisplay(value));
    const changed = node.value !== text;
    if (node.tagName === 'TEXTAREA') node.textContent = text;
    else node.setAttribute('value', text);
    if (changed) form.reset();
    syncClear();
  }, checkbox ? 'change' : 'input');
  // Enter in a single-line field is a submission, and goes to the nearest Form that has a primary action. What the input
  // method or a newline takes is an edit, not a submission; where nothing takes it, the field's own rule is that its value goes
  // out now. One Enter makes at most one request, and a field outside any Form never reaches the primary action of another.
  if (numeric || (type === 'TextInput' && c.multiline !== true)) {
    let composing = false;
    input.addEventListener('compositionstart', () => { composing = true; });
    input.addEventListener('compositionend', () => { composing = false; });
    input.addEventListener('keydown', event => {
      if (event.key !== 'Enter' || event.isComposing || event.keyCode === 229 || composing || event.shiftKey || event.altKey) return;
      event.preventDefault();
      if (!submitFrom(el)) flushEdits();
    });
  }
  describe(el, input);
  checks(input);
};
defineComponent('TextInput', 'view-basic-textfield', ctx => renderInput(ctx));
defineComponent('BooleanInput', 'view-checkbox', ctx => renderInput(ctx));
defineComponent('NumberInput', 'view-number-input', ctx => renderInput(ctx));
