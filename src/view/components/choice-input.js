// ChoiceInput: single or multiple selection, as a list, chips or a filterable list.
let choiceDescriptionId = 0;
// What a picker is drawn as when its author does not say (R-CHOICE-2), by the number of options and the width of their labels at the
// moment it is drawn: a few short options are segments (chips), many to choose one of are a popup, and the rest are a list of choices.
const CHOICE_SEGMENT_OPTIONS = 4, CHOICE_SEGMENT_WIDTH = 14, CHOICE_POPUP_OPTIONS = 8;
// A `custom` entry counts as one more option, named by the label of its TextInput (R-CHOICE-3).
function choicePresentation(c, surface, base, indices) {
  const multiple = c.multiple === true;
  const field = c.custom == null ? null : surface.components.get(c.custom);
  const options = [...(c.options ?? []), ...(field ? [field] : [])];
  const widest = Math.max(0, ...options.map(option => [...String(evaluateSafely(option.label, scopeOf(surface, base, indices)).value ?? '')].length));
  if (options.some(option => option.description != null) || c.filterable) return 'list';
  if (options.length <= CHOICE_SEGMENT_OPTIONS && widest <= CHOICE_SEGMENT_WIDTH) return 'segmented';
  return !multiple && !options.some(option => option.icon != null) && options.length >= CHOICE_POPUP_OPTIONS ? 'popup' : 'list';
}

// The entry of a choice whose answer is text the person writes (R-CHOICE-3): the TextInput that `custom` names, drawn below the
// options while the entry is chosen. Its text is a path of its own, so the choice's value only ever holds options. Whether the
// entry is open and the text it last held are local UI state, kept for the component and its instance across redraws.
function customEntry(ctx, path, multiple) {
  const {c, id, surface, base, bind, bindBoolean, child} = ctx;
  if (c.custom == null) return null;
  const field = surface.components.get(c.custom);
  const textPath = bindingPointer(field.value, base);
  const node = document.createElement('div');
  node.dataset.part = 'custom';
  node.hidden = true;
  node.append(child(c.custom));
  const stateKey = JSON.stringify(['choice-custom', base, id]);
  const state = () => surface.localUiState.get(stateKey) ?? {open: false, text: ''};
  const keep = change => surface.localUiState.set(stateKey, {...state(), ...change});
  let text = '', available = true;
  const entry = {
    node,
    label: field.label,
    get text() { return text; },
    get available() { return available; },
    // Chosen while open or holding text, and, for a single choice, while no option is.
    chosen: optionChosen => available && (state().open || text !== '') && (multiple || !optionChosen),
    // Each gesture writes the part it empties first, so a single choice never holds both.
    choose(optionChosen) {
      if (!multiple && optionChosen && path !== null) editModel(surface, path, null);
      keep({open: true});
      const kept = state().text;
      if (text === '' && kept !== '' && textPath !== null) editModel(surface, textPath, kept);
      node.hidden = false;
      node.querySelector('input, textarea')?.focus();
      entry.redraw();
    },
    // The entry stops being chosen, or stays unchosen: it gives up its text, and remembers it when it was chosen.
    release(wasChosen) {
      keep(wasChosen ? {open: false, text} : {open: false});
      if (text !== '' && textPath !== null) editModel(surface, textPath, '');
      entry.redraw();
    },
    // Set by the choice: draw the answer again.
    redraw: () => {},
  };
  // Writing in the field keeps the entry open, even once the text is emptied again.
  node.addEventListener('input', () => { if (!state().open) keep({open: true}); });
  bind(field.value, surface, base, value => { text = value == null ? '' : String(value); entry.redraw(); });
  if (field.visible !== undefined) bindBoolean(field.visible, surface, base, value => { available = value; entry.redraw(); }, {failed: () => { available = true; entry.redraw(); }});
  return entry;
}

defineComponent('ChoiceInput', 'view-choicepicker', ctx => {
  const {c, el, id, surface, base, indices, bind, defaultName, label: renderLabel, describe, checks} = ctx;
  const multiple = c.multiple === true;
  const presentation = choicePresentation(c, surface, base, indices);
  const chips = presentation === 'segmented';
  el.dataset.displayStyle = chips ? 'chips' : presentation === 'popup' ? 'popup' : 'checkbox';
  el.dataset.presentation = presentation;

  const legend = document.createElement('div');
  renderLabel(legend);
  el.append(legend);
  el.setAttribute('role', multiple ? 'group' : 'radiogroup');
  if (c.label != null) bind(c.label, surface, base, value => defaultName(el, value));

  const path = bindingPointer(c.value, base);
  const options = c.options ?? [];
  const custom = customEntry(ctx, path, multiple);
  // The value as the model holds it, and whether it chooses an option of a single choice.
  let current = null;
  const optionChosen = () => !multiple && options.some(option => option.value === current);
  const customChosen = () => custom?.chosen(optionChosen()) ?? false;
  // Choosing an option of a single choice, or null to clear it.
  const pick = value => {
    if (path === null) return;
    if (custom) custom.release(customChosen());
    editModel(surface, path, value);
  };
  // Clearing takes away whichever part is chosen.
  const clearChoice = () => {
    if (customChosen()) custom.release(true);
    else if (path !== null && current != null) editModel(surface, path, null);
  };
  // A popup is one native select: the person's choice is its one value, and no choice is the empty entry.
  if (presentation === 'popup') {
    const select = document.createElement('select');
    select.dataset.part = 'control';
    if (c.label != null) bind(c.label, surface, base, value => defaultName(select, value));
    select.append(document.createElement('option'));
    const entries = options.map(option => {
      const entry = document.createElement('option');
      entry.value = option.value;
      bind(option.label, surface, base, (value, detail) => { entry.textContent = value ?? ''; presentationTitle(entry, detail); });
      select.append(entry);
      return entry;
    });
    const other = custom && document.createElement('option');
    if (other) {
      other.dataset.custom = '';
      bind(custom.label, surface, base, value => { other.textContent = value ?? ''; });
      select.append(other);
    }
    select.addEventListener('change', () => {
      if (other?.selected) custom.choose(optionChosen());
      else if (select.selectedIndex === 0) clearChoice();
      else pick(entries[select.selectedIndex - 1].value);
    });
    const show = () => {
      const written = customChosen();
      if (other) {
        other.hidden = !custom.available;
        custom.node.hidden = !written;
      }
      if (written) other.selected = true;
      else select.selectedIndex = entries.findIndex(entry => entry.value === current) + 1;
    };
    bind(c.value, surface, base, value => { current = value; show(); });
    if (custom) custom.redraw = show;
    el.setAttribute('role', 'group');
    el.append(select);
    if (custom) el.append(custom.node);
    describe(el, select);
    checks(select);
    return;
  }

  // Segments are never filterable (a filterable picker is a list), so every segment is always offered.
  const inputs = [], items = [];
  let customInput = null, customItem = null;
  const syncTabs = () => {
    if (!chips || multiple) return;
    const offered = inputs.filter(input => input !== customInput || custom.available);
    const target = offered.find(input => input.getAttribute('aria-checked') === 'true') ?? offered[0];
    for (const input of inputs) input.tabIndex = input === target ? 0 : -1;
  };

  let query = '';
  const applyFilter = () => {
    for (const item of items) {
      item.hidden = (item === customItem && !custom.available) || !item.textContent.toLocaleLowerCase().includes(query);
    }
  };
  if (c.filterable) {
    const search = document.createElement('input');
    search.type = 'search';
    search.setAttribute('aria-label', label('filter_aria_label'));
    search.placeholder = label('filter_placeholder');
    search.addEventListener('input', () => { query = search.value.toLocaleLowerCase(); applyFilter(); });
    el.append(search);
  }

  const entries = custom ? [...options, {label: custom.label, custom: true}] : options;
  for (const option of entries) {
    const isCustom = option.custom === true;
    const input = document.createElement(chips ? 'button' : 'input');
    const text = document.createElement('span');
    text.className = 'view-option-text';
    bind(option.label, surface, base, (value, detail) => {
      text.textContent = value ?? '';
      presentationTitle(text, detail);
      applyFilter();
    });
    let copy = text;
    if (option.description != null) {
      const suffix = ++choiceDescriptionId;
      const description = document.createElement('span');
      description.className = 'view-option-description';
      description.id = `view-option-description-${suffix}`;
      text.id = `view-option-name-${suffix}`;
      input.setAttribute('aria-labelledby', text.id);
      bind(option.description, surface, base, (value, detail) => {
        description.textContent = value ?? '';
        presentationTitle(description, detail);
        description.hidden = !description.textContent;
        if (description.hidden) input.removeAttribute('aria-describedby');
        else input.setAttribute('aria-describedby', description.id);
        applyFilter();
      });
      copy = document.createElement('span');
      copy.className = 'view-option-copy';
      copy.append(text, description);
    }

    const icon = option.icon == null ? null : document.createElement('span');
    if (icon) {
      icon.className = 'view-option-icon';
      icon.setAttribute('aria-hidden', 'true');
      bind(option.icon, surface, base, value => drawIcon(icon, value));
    }

    let item = input;
    if (isCustom) input.dataset.custom = '';
    if (chips) {
      input.type = 'button';
      input.setAttribute('role', multiple ? 'checkbox' : 'radio');
      if (!isCustom) input.setAttribute('data-value', option.value);
      if (icon) input.append(icon);
      input.append(copy);
      if (!multiple) input.addEventListener('keydown', event => {
        if (!['ArrowRight', 'ArrowDown', 'ArrowLeft', 'ArrowUp'].includes(event.key)) return;
        event.preventDefault();
        const offered = inputs.filter(other => !items[inputs.indexOf(other)].hidden);
        const offset = ['ArrowRight', 'ArrowDown'].includes(event.key) ? 1 : -1;
        const next = offered[(offered.indexOf(input) + offset + offered.length) % offered.length];
        if (next) {
          next.focus();
          next.click();
        }
      });
    } else {
      input.type = multiple ? 'checkbox' : 'radio';
      input.setAttribute('name', JSON.stringify([id, base]));
      if (!isCustom) input.value = option.value;
      item = document.createElement('label');
      item.append(input);
      if (icon) item.append(icon);
      item.append(copy);
    }
    if (isCustom) {
      customInput = input;
      customItem = item;
    }
    el.append(item);
    items.push(item);
    inputs.push(input);
    applyFilter();
    input.addEventListener(chips ? 'click' : 'change', () => {
      if (path === null) return;
      if (isCustom) {
        const on = chips ? !customChosen() : input.checked;
        if (on) custom.choose(optionChosen());
        else custom.release(true);
      } else if (!multiple) {
        pick(chips && current === option.value ? null : option.value);
      } else if (chips) {
        const old = Array.isArray(current) ? current : [];
        const chosen = old.includes(option.value) ? old.filter(value => value !== option.value) : [...old, option.value];
        editModel(surface, path, chosen);
      } else {
        editModel(surface, path, inputs.filter(item => item !== customInput && item.checked).map(item => item.value));
      }
      show();
    });
  }
  if (custom) el.append(custom.node);
  const clear = !multiple && !chips && path !== null ? document.createElement('button') : null;
  if (clear) {
    clear.type = 'button';
    clear.textContent = label('search_clear');
    clear.addEventListener('click', () => {
      const selected = inputs.find(input => input.checked);
      clearChoice();
      (selected ?? inputs[0])?.focus();
    });
    el.append(clear);
  }
  function show() {
    const written = customChosen();
    if (custom) custom.node.hidden = !written;
    if (clear) clear.hidden = !written && !optionChosen();
    for (const input of inputs) {
      const candidate = chips ? input.dataset.value : input.value;
      const selected = input === customInput ? written
        : multiple ? Array.isArray(current) && current.includes(candidate) : current === candidate;
      if (chips) input.setAttribute('aria-checked', String(selected));
      else input.checked = selected;
    }
    applyFilter();
    syncTabs();
  }
  bind(c.value, surface, base, value => { current = value; show(); });
  if (custom) custom.redraw = show;
  describe(el, el);
  checks(el);
});
