// The web executor of the renderer conformance cases. It runs in the page beside the renderer, stands in for the
// session runtime with the `afui.connect` stub, performs each abstract step with real DOM operations, and reads each
// assertion from the DOM and from the renderer's data model. Wire formats appear here only to deliver a payload and to
// read what the renderer sent; a case never sees them.
//
// `install(errorCodes)` runs before the renderer script and `run(testCase)` after it; `run` resolves to the list of
// failures, which is empty when the case holds.
(() => {
  const outbound = [];
  const edits = [];
  const faults = [];
  // Everything the renderer sent the provider, in the order it sent it: an edit, a fault, an action.
  const sent = [];
  let backlogFull = false;
  const replied = new Set();
  const providerTexts = new Set();
  let options;
  let composing = false;
  // The host the page is in: what it declares for the panel, what it can distinguish when it opens a focus request, and the focus
  // requests the renderer has made of it.
  let hostDispositions = {};
  let hostMetadata = null;
  const focusRequests = [];
  const copied = [];
  // The byte offers the renderer made to the provider through the runtime, and what each held.
  const offered = [];
  // The components the view was last sent, so that a control can be found by the path it is bound to.
  let shadow = new Map();

  const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
  const settle = () => sleep(25);
  const escape = value => CSS.escape(value);
  const same = (a, b) => JSON.stringify(sortKeys(a)) === JSON.stringify(sortKeys(b));
  function sortKeys(value) {
    if (Array.isArray(value)) return value.map(sortKeys);
    if (value && typeof value === 'object') return Object.fromEntries(Object.keys(value).sort().map(key => [key, sortKeys(value[key])]));
    return value;
  }

  function install(errorCodes) {
    function runtimeError(code, message) {
      const {class: category, retryable} = errorCodes[code];
      return {code, message, class: category, retryable};
    }
    const client = {
      request(message, requestOptions) {
        const entry = {message, options: requestOptions};
        outbound.push(entry);
        sent.push({action: message.name});
        // An action waits for a reply.
        return new Promise((resolve, reject) => { entry.resolve = resolve; entry.reject = reject; });
      },
      sendMessage(message) {
        // The road to the provider takes an edit, or has no room for it yet.
        if (backlogFull) throw Object.assign(new Error('the runtime has not acknowledged the earlier messages yet'), runtimeError('ui_backlog_full', 'the runtime has not acknowledged the earlier messages yet'));
        if (message.fault) { faults.push(message.fault); sent.push({fault: message.fault.fatal ? 'fatal' : 'non-fatal'}); }
        else { edits.push(message.edit); sent.push({edit: message.edit.path}); }
      },
    };
    client.requestFocus = (values, requestOptions) => {
      const entry = {values, panel: requestOptions?.panel, disposition: requestOptions?.disposition ?? 'default'};
      focusRequests.push(entry);
      return new Promise((resolve, reject) => { entry.resolve = resolve; entry.reject = reject; });
    };
    // What the hosts offer for every one of the keys, after `default`.
    client.focusDispositions = keys => ['default', ...['new', 'background'].filter(value => keys.length > 0 && keys.every(key => (hostDispositions[key] ?? []).includes(value)))];
    client.offerBytes = (source, offerOptions) => {
      const entry = {id: `offer-${offered.length + 1}`, name: source.name, media_type: offerOptions?.mediaType ?? source.type, size_bytes: source.size, withdrawn: false, text: null};
      source.text().then(text => { entry.text = text; });
      offered.push(entry);
      return {ref: {ref_id: entry.id, media_type: entry.media_type, size_bytes: source.size}, revoke() { entry.withdrawn = true; }};
    };
    Object.defineProperty(navigator, 'clipboard', {value: {writeText: text => { copied.push(text); return Promise.resolve(); }}, configurable: true});
    window.afui = {runtimeError, connect(connectOptions) { options = connectOptions; return client; }};
    document.body.innerHTML = '<main id="app"></main>';
    installClock();
  }

  // ---- the clock. The renderer reads the time and keeps its timer through the page's own `Date.now` and
  // `setInterval`, so the runner holds both: the time is the one it set, and a timer fires only when it moves the time past
  // it. The viewer reads English whatever the machine does.
  const clock = {now: Date.parse('2026-01-01T00:00:00Z'), timers: new Map(), next: 1};
  function installClock() {
    Date.now = () => clock.now;
    window.setInterval = (fn, ms) => { const id = clock.next++; clock.timers.set(id, {fn, ms, due: clock.now + ms}); return id; };
    window.clearInterval = id => { clock.timers.delete(id); };
    Object.defineProperty(navigator, 'languages', {get: () => ['en-US'], configurable: true});
  }
  function advanceClock(to) {
    for (;;) {
      const next = [...clock.timers.values()].filter(timer => timer.due <= to).sort((a, b) => a.due - b.due)[0];
      if (!next) break;
      clock.now = next.due;
      next.due += next.ms;
      next.fn();
    }
    clock.now = to;
  }
  function setClock(at) {
    clock.now = Date.parse(at);
    for (const timer of clock.timers.values()) timer.due = clock.now + timer.ms;
    // The jump is itself a tick, since the renderer cannot have known the time between.
    for (const timer of [...clock.timers.values()]) timer.fn();
  }

  // ---- what the renderer was sent, for finding controls
  function track(payload) {
    const replace = payload.replace;
    if (replace) shadow = new Map();
    for (const message of replace ? replace.messages ?? [] : [payload]) {
      for (const component of message.update_components?.components ?? []) shadow.set(component.id, component);
    }
  }

  // ---- finding things
  const viewElement = () => document.querySelector('#app view-surface');
  const displayed = () => Boolean(viewElement()) && !viewElement().hidden;
  function findComponent(root, component, instance) {
    const found = [...root.querySelectorAll(`[data-view-id="${escape(component)}"]`)];
    return instance === undefined ? found[0] : found.find(node => node.dataset.viewScope === instance);
  }
  function componentElement(component, instance) {
    const root = viewElement();
    if (!root) throw new Error('no displayed view');
    const element = findComponent(root, component, instance);
    if (!element) throw new Error(`no component ${component}${instance ? ' at ' + instance : ''}`);
    return element;
  }
  const typeOf = element => element.dataset.viewComponent;
  const model = () => window.__conformance.view()?.model;
  function boundComponent(path) {
    for (const component of shadow.values()) if (component.value?.['@path'] === path) return component;
    throw new Error(`no control is bound to ${path}`);
  }
  const focusables = element => [...element.querySelectorAll('input,textarea,select,button,summary')];
  const firstInput = element => element.querySelector('[data-part=control]:is(input, textarea)') ?? element.querySelector('input:not([type=search]),textarea');

  // The element a step or an assertion names: a component, one instance of it, a row of a table, a part of either.
  function targetOf(item) {
    let element = componentElement(item.component, item.instance);
    if (item.row !== undefined) {
      element = element.querySelector(`tbody tr[data-row-key="${escape(String(item.row))}"]`);
      if (!element) throw new Error(`no row ${item.row} in ${item.component}`);
    }
    if (item.part) {
      const part = element.querySelector(`[data-part="${item.part}"]`);
      if (!part) throw new Error(`no ${item.part} in ${item.component}`);
      element = part;
    }
    return element;
  }
  const popups = () => [...document.querySelectorAll('.view-menu-popup')];
  const closeMenus = () => { for (let index = 0; index < 4 && popups().length; index++) document.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape', bubbles: true, cancelable: true})); };
  function menuLabels(popup) {
    return [...popup.children].map(node => {
      if (node.getAttribute('role') === 'separator') return '-';
      let text = node.textContent;
      if (node.getAttribute('aria-haspopup') === 'menu') text += ' >';
      if (node.getAttribute('aria-disabled') === 'true') text += ' (disabled)';
      return text;
    });
  }
  const openPopup = () => popups().at(-1);
  const center = element => { const rect = element.getBoundingClientRect(); return {clientX: rect.left + rect.width / 2, clientY: rect.top + rect.height / 2}; };

  // ---- steps
  async function receive(step) {
    track(step.payload);
    options.onMessage(step.payload);
  }
  function edit(step) {
    const component = boundComponent(step.path);
    const element = componentElement(component.id);
    const kind = typeOf(element);
    if (kind === 'TextInput') {
      // The field of a custom entry is reached by choosing the entry first, as a person would.
      const owner = customOwner(component.id);
      if (owner && componentElement(owner.id).querySelector('[data-part="custom"]').hidden) chooseCustom(owner.id, true);
      const input = firstInput(element);
      if (step.composition === 'update') {
        if (!composing) { input.dispatchEvent(new CompositionEvent('compositionstart', {bubbles: true})); composing = true; }
        input.value = step.value;
        input.dispatchEvent(new InputEvent('input', {bubbles: true, isComposing: true, data: step.value}));
      } else if (step.composition === 'commit') {
        input.value = step.value;
        input.dispatchEvent(new InputEvent('input', {bubbles: true, isComposing: true, data: step.value}));
        input.dispatchEvent(new CompositionEvent('compositionend', {bubbles: true, data: step.value}));
        composing = false;
      } else {
        input.value = step.value;
        input.dispatchEvent(new Event('input', {bubbles: true}));
      }
    } else if (kind === 'BooleanInput') {
      const input = element.querySelector('input');
      input.checked = step.value === true;
      input.dispatchEvent(new Event('change', {bubbles: true}));
    } else if (kind === 'NumberInput') {
      const input = element.querySelector('input');
      input.value = String(step.value);
      input.dispatchEvent(new Event('input', {bubbles: true}));
    } else if (kind === 'ChoiceInput' && element.dataset.presentation === 'popup') {
      const select = element.querySelector('select');
      select.selectedIndex = [...select.options].slice(1).findIndex(option => option.value === step.value) + 1;
      select.dispatchEvent(new Event('change', {bubbles: true}));
    } else if (kind === 'ChoiceInput') {
      const wanted = Array.isArray(step.value) ? step.value : [step.value];
      const inputs = [...element.querySelectorAll('input:not([type=search]):not([data-custom]),button[data-value]')]
        .filter(input => !input.closest('[data-part="custom"]'));
      if (component.multiple !== true) {
        const target = inputs.find(input => (input.dataset.value ?? input.value) === step.value);
        const selected = inputs.find(input => input.checked || input.getAttribute('aria-checked') === 'true');
        if (target && target !== selected) target.click();
        else if (!target && selected) {
          if (element.dataset.presentation === 'segmented') selected.click();
          else [...element.querySelectorAll('button')].find(button => !button.hidden)?.click();
        }
      } else if (element.dataset.displayStyle === 'chips') {
        for (const input of inputs) if ((input.getAttribute('aria-checked') === 'true') !== wanted.includes(input.dataset.value)) input.click();
      } else {
        for (const input of inputs) input.checked = wanted.includes(input.value);
        inputs[0].dispatchEvent(new Event('change', {bubbles: true}));
      }
    } else throw new Error(`edit does not know how to change a ${kind}`);
  }
  function activate(step) {
    const element = targetOf(step);
    if (step.target) {
      const selector = step.target === 'confirm' ? '.view-confirm-accept' : '.view-confirm-cancel';
      element.querySelector(`dialog[open] ${selector}`).click();
      return;
    }
    // An Item or a row is activated where it is, not at the button that opens its menu.
    const surface = typeOf(element) === 'Item' && !step.part ? element.querySelector('[data-part="activate"]') ?? element : element;
    const gesture = step.gesture ?? 'default';
    if (gesture === 'default') {
      if (step.row !== undefined && !step.part) surface.querySelector('td')?.click();
      else (surface.matches('button') ? surface : surface.querySelector('button') ?? surface).click();
      return;
    }
    const target = step.row !== undefined && !step.part ? surface.querySelector('td') : surface;
    if (gesture === 'new') target.dispatchEvent(new MouseEvent('click', {bubbles: true, cancelable: true, shiftKey: true, ctrlKey: true}));
    else if (gesture === 'background') target.dispatchEvent(new MouseEvent('click', {bubbles: true, cancelable: true, ctrlKey: true}));
    else {
      target.dispatchEvent(new MouseEvent('mousedown', {bubbles: true, cancelable: true, button: 1}));
      target.dispatchEvent(new MouseEvent('auxclick', {bubbles: true, cancelable: true, button: 1}));
    }
  }
  // The person chooses files for a FileInput, with the system's picker or by dragging them onto it.
  function chooseFiles(step) {
    const element = componentElement(step.component, step.instance);
    const transfer = new DataTransfer();
    for (const file of step.files) transfer.items.add(new File([file.content ?? ''], file.name, {type: file.media_type ?? ''}));
    if (step.via === 'drop') element.querySelector('[data-part=control]').dispatchEvent(new DragEvent('drop', {bubbles: true, cancelable: true, dataTransfer: transfer}));
    else {
      const input = element.querySelector('input[type=file]');
      input.files = transfer.files;
      input.dispatchEvent(new Event('change', {bubbles: true}));
    }
  }
  function removeFile(step) {
    const element = componentElement(step.component, step.instance);
    const entry = [...element.querySelectorAll('[data-part=files] li')].find(item => item.querySelector('[data-part=name]').textContent === step.name);
    if (!entry) throw new Error(`${step.component} lists no file ${step.name}`);
    entry.querySelector('[data-part=remove]').click();
  }
  // A key pressed with the keyboard focus on the element; what a browser does on its own for Enter on a button is done here too.
  function key(step) {
    const element = targetOf(step);
    const focusTarget = element.matches('input, textarea, button, [tabindex]') ? element : firstInput(element) ?? element.querySelector('[data-part="activate"], button') ?? element;
    focusTarget.focus();
    const modifiers = step.modifiers ?? [];
    const event = new KeyboardEvent('keydown', {
      key: step.key, bubbles: true, cancelable: true, isComposing: step.composing === true, keyCode: step.composing === true ? 229 : undefined,
      shiftKey: modifiers.includes('shift'), ctrlKey: modifiers.includes('ctrl'), metaKey: modifiers.includes('meta'), altKey: modifiers.includes('alt'),
    });
    const notPrevented = focusTarget.dispatchEvent(event);
    if (notPrevented && step.key === 'Enter' && !step.composing && focusTarget.matches('button')) focusTarget.click();
  }
  function openMenu(step) {
    closeMenus();
    const via = step.via ?? 'button';
    if (via === 'overflow') { document.querySelector('[data-part="toolbar"] [data-part="overflow"] button').click(); return; }
    const element = targetOf(step);
    if (via === 'button') {
      const trigger = typeOf(element) === 'Menu' ? element.querySelector('button') : element.matches('button') ? element : element.querySelector('[data-part="more"]');
      trigger.click();
    } else {
      // A link, an image and a video have the menu on the thing itself.
      const origin = ['Link', 'Markdown'].includes(typeOf(element)) ? element.querySelector('a[href]') : ['Image', 'Video'].includes(typeOf(element)) ? element.querySelector('img, video') : element;
      if (via === 'contextmenu') origin.dispatchEvent(new MouseEvent('contextmenu', {bubbles: true, cancelable: true, button: 2, ...center(origin)}));
      else (element.querySelector('[data-part="activate"]') ?? origin).dispatchEvent(new KeyboardEvent('keydown', {key: 'ContextMenu', bubbles: true, cancelable: true}));
    }
  }
  function chooseMenuItem(step) {
    const path = Array.isArray(step.item) ? step.item : [step.item];
    for (const name of path) {
      const popup = openPopup();
      if (!popup) throw new Error('no menu is open');
      const item = [...popup.querySelectorAll('[role=menuitem]')].find(node => node.textContent === name);
      if (!item) throw new Error(`the menu has no ${name}: ${JSON.stringify(menuLabels(popup))}`);
      item.click();
    }
  }
  function answerFocus(step) {
    const request = [...focusRequests].reverse().find(entry => !entry.answered);
    if (!request) throw new Error('the renderer has no focus request waiting for an answer');
    request.answered = true;
    if (step.accepted === undefined) request.reject(Object.assign(new Error('the host is gone'), {code: 'ui_runtime_closed'}));
    else request.resolve({accepted: step.accepted});
  }
  function latestRequest() {
    const request = [...outbound].reverse().find(entry => !replied.has(entry));
    if (!request) throw new Error('the renderer has no request waiting for a reply');
    return request;
  }
  function reply(step) {
    const request = latestRequest();
    if (step.message !== undefined) providerTexts.add(step.message);
    if (step.kind === 'progress') { request.options?.onProgress?.({code: step.code, message: step.message}); return; }
    replied.add(request);
    if (step.kind === 'error') request.reject(Object.assign(new Error(step.message ?? ''), {code: step.code}));
    else request.resolve(step.message === undefined ? {} : {message: step.message});
  }
  // The ChoiceInput whose custom entry is the TextInput `id`, if any.
  const customOwner = id => [...shadow.values()].find(component => component.component === 'ChoiceInput' && component.custom === id);
  // The person chooses the custom entry of a ChoiceInput, or takes it away: a clear of a single choice, turning it off in a multiple one.
  function chooseCustom(component, on, instance) {
    const element = componentElement(component, instance);
    const chosen = !element.querySelector('[data-part="custom"]').hidden;
    if (chosen === on) return;
    if (element.dataset.presentation === 'popup') {
      const select = element.querySelector('select');
      select.selectedIndex = on ? [...select.options].findIndex(option => option.dataset.custom !== undefined) : 0;
      select.dispatchEvent(new Event('change', {bubbles: true}));
    } else if (element.dataset.displayStyle === 'chips') {
      element.querySelector('[data-custom]').click();
    } else {
      const entry = element.querySelector('[data-custom]');
      if (entry.type === 'radio' && !on) [...element.querySelectorAll(':scope > button')].find(button => !button.hidden).click();
      else {
        entry.checked = on;
        entry.dispatchEvent(new Event('change', {bubbles: true}));
      }
    }
  }
  function setUiState(step) {
    const element = componentElement(step.component, step.instance);
    const {state, value} = step;
    if (state === 'choice-custom') chooseCustom(step.component, value, step.instance);
    else if (state === 'open') {
      const details = element.querySelector('details');
      if (details.open !== value) details.querySelector('summary').click();
    } else if (state === 'selected-tab') {
      element.querySelectorAll('[role=tab]')[value].click();
    } else if (state === 'sort') {
      const select = element.querySelector('.view-table-sort select');
      const columns = shadow.get(step.component).columns;
      select.value = value === null ? '' : `${columns.findIndex(column => column.key === value.key)}:${value.direction}`;
      select.dispatchEvent(new Event('change', {bubbles: true}));
    } else if (state === 'scroll') {
      const item = element.children[value.item];
      window.scrollTo(0, item.getBoundingClientRect().top + window.scrollY);
    } else if (state === 'focus') {
      const target = firstInput(element) ?? focusables(element)[0];
      if (value) target.focus(); else target.blur();
    } else if (state === 'selection') {
      firstInput(element).setSelectionRange(value.start, value.end);
    }
  }

  // ---- assertions
  const hiddenWithin = (element, top) => { for (let node = element; node && node !== top; node = node.parentElement) if (node.hidden) return true; return false; };
  function readUiState(element, state) {
    if (state === 'open') return element.querySelector('details').open;
    if (state === 'choice-custom') return !element.querySelector('[data-part="custom"]').hidden;
    if (state === 'confirmation-open') return element.querySelector('dialog')?.open ?? false;
    if (state === 'selected-tab') return [...element.querySelectorAll('[role=tab]')].findIndex(tab => tab.getAttribute('aria-selected') === 'true');
    if (state === 'sort') {
      const sorted = [...element.querySelectorAll('th[aria-sort]')].find(th => th.getAttribute('aria-sort') !== 'none');
      return sorted ? {key: sorted.dataset.column, direction: sorted.getAttribute('aria-sort')} : null;
    }
    if (state === 'scroll') return {item: [...element.children].findIndex(child => child.getBoundingClientRect().bottom > 1)};
    if (state === 'focus') return element.contains(document.activeElement);
    if (state === 'selection') {
      const input = document.activeElement;
      return element.contains(input) && typeof input.selectionStart === 'number' ? {start: input.selectionStart, end: input.selectionEnd} : null;
    }
    throw new Error(`unknown local UI state ${state}`);
  }
  function displayedText(element) {
    const kind = typeOf(element);
    if (kind === 'TextInput') return firstInput(element).value;
    if (kind === 'Callout') return element.querySelector('p').textContent;
    if (kind === 'CodeBlock') return element.querySelector('code').textContent;
    return element.textContent;
  }
  function noticeText() {
    const regions = [document.querySelector('[data-afui-slot=status]'), document.querySelector('[data-afui-slot=error]')];
    return regions.filter(region => region && !region.hidden).map(region => region.textContent).join('');
  }
  const actions = () => outbound;
  // What a Markdown shows, as the elements it is made of: the tags of the subset, a link with its address, a list that starts after 1 with
  // where it starts, a code block with its language, and the text with `&`, `<` and `>` written out. A link that leads nowhere is its text.
  function structureOf(node) {
    if (node.nodeType === Node.TEXT_NODE) return node.textContent.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;');
    const inside = [...node.childNodes].map(structureOf).join('');
    const tag = node.tagName.toLowerCase();
    if (tag === 'view-markdown' || tag === 'span') return inside;
    if (tag === 'br') return '<br>';
    const attributes = tag === 'a' ? ` href="${node.getAttribute('href')}"` : tag === 'ol' && node.hasAttribute('start') ? ` start="${node.getAttribute('start')}"` : tag === 'code' && node.dataset.language ? ` language="${node.dataset.language}"` : '';
    return `<${tag}${attributes}>${inside}</${tag}>`;
  }

  function check(expect, before, reportsFrom) {
    const failures = [];
    const need = (name, ok, detail) => { if (!ok) failures.push(`${name}: ${detail}`); };
    for (const item of expect.model ?? []) {
      const actual = model()?.get(item.path);
      if (item.absent) need('model', actual === undefined, `${item.path} should be absent, is ${JSON.stringify(actual)}`);
      else need('model', same(actual, item.value), `${item.path} is ${JSON.stringify(actual)}, expected ${JSON.stringify(item.value)}`);
    }
    if ('displayed' in expect) need('displayed', displayed() === expect.displayed, `the view is ${displayed() ? 'shown' : 'not shown'}`);
    for (const item of expect.check_messages ?? []) {
      const element = componentElement(item.component, item.instance);
      const region = element.querySelector('.view-checks');
      const lines = [...region.children].filter(line => line.getClientRects().length);
      need('check_messages', same(lines.map(line => line.textContent), item.messages), `${item.component} messages are ${JSON.stringify(lines.map(line => line.textContent))}`);
      const inputs = [...element.querySelectorAll(typeOf(element) === 'FileInput' ? '[data-part=choose]' : 'input, textarea, button, select')];
      const targets = typeOf(element) === 'ChoiceInput' ? [element] : inputs;
      const text = [...(item.helper === undefined ? [] : [item.helper]), ...item.messages];
      for (const target of targets) {
        const refs = (target.getAttribute('aria-describedby') || '').split(/\s+/).filter(Boolean);
        need('check_messages', same(refs.map(id => document.getElementById(id)?.textContent), text), `${item.component} has incorrect accessible descriptions`);
      }
      let bottom = Math.max(...inputs.map(node => node.getBoundingClientRect().bottom));
      for (const line of lines) {
        const rect = line.getBoundingClientRect();
        need('check_messages', rect.height > 0 && rect.top >= bottom - 0.5, `${item.component} needs a separate line below its control`);
        bottom = rect.bottom;
      }
    }
    for (const item of expect.component_visible ?? []) {
      const root = viewElement();
      const element = root && findComponent(root, item.component, item.instance);
      const visible = Boolean(element) && !hiddenWithin(element, root.parentElement);
      need('component_visible', visible === item.visible, `${item.component} is ${visible ? 'visible' : 'not visible'}`);
    }
    for (const item of expect.progress ?? []) {
      const element = componentElement(item.component, item.instance);
      const bar = element.querySelector('progress');
      if (item.indeterminate) need('progress', element.dataset.state === 'indeterminate' && !bar.hasAttribute('value'), `${item.component} is ${element.dataset.state}`);
      else {
        const ratio = bar.hasAttribute('value') ? bar.value / bar.max : null;
        need('progress', element.dataset.state === 'determinate' && ratio !== null && Math.abs(ratio - item.ratio) < 1e-6, `${item.component} ratio is ${ratio}, expected ${item.ratio}`);
      }
      if (item.label !== undefined) {
        const caption = element.querySelector('.view-progress-label')?.textContent;
        need('progress', caption === item.label, `${item.component} label is ${JSON.stringify(caption)}`);
      }
      if (item.accessible_name !== undefined || item.label !== undefined) {
        const name = bar.getAttribute('aria-label');
        const expected = item.accessible_name ?? item.label;
        need('progress', name === expected, `${item.component} accessible name is ${JSON.stringify(name)}, expected ${JSON.stringify(expected)}`);
      }
    }
    for (const item of expect.text ?? []) {
      const actual = displayedText(componentElement(item.component, item.instance));
      if (item.shows === 'value') need('text', actual !== '', `${item.component} shows ${JSON.stringify(actual)}, not a value`);
      else need('text', actual === item.text, `${item.component} shows ${JSON.stringify(actual)}, expected ${JSON.stringify(item.text)}`);
    }
    for (const item of expect.markdown ?? []) {
      const actual = structureOf(componentElement(item.component, item.instance));
      need('markdown', actual === item.structure, `${item.component} is ${JSON.stringify(actual)}, expected ${JSON.stringify(item.structure)}`);
    }
    for (const item of expect.files ?? []) {
      const value = model()?.get(item.path);
      const held = Array.isArray(value) ? value : [];
      need('files', held.length === item.entries.length, `${item.path} holds ${held.length} files, expected ${item.entries.length}`);
      item.entries.forEach((want, index) => {
        const got = held[index];
        if (!got) return;
        need('files', same(Object.keys(got).sort(), ['name', 'ref']), `file ${index} has fields ${Object.keys(got)}`);
        need('files', got.name === want.name && got.ref?.media_type === want.ref.media_type
          && got.ref?.size_bytes === want.ref.size_bytes, `file ${index} is ${JSON.stringify(got)}`);
        const offer = offered.find(entry => entry.id === got.ref?.ref_id);
        need('files', Boolean(offer) && !offer.withdrawn, `file ${index} has no offer that holds its bytes`);
        const content = item.contents?.[index];
        if (content !== undefined) need('files', offer?.text === content, `file ${index} offers ${JSON.stringify(offer?.text)}, expected ${JSON.stringify(content)}`);
      });
    }
    if (expect.file_offers) {
      const actual = offered.map(entry => ({name: entry.name, withdrawn: entry.withdrawn}));
      need('file_offers', same(actual, expect.file_offers), `${JSON.stringify(actual)} offered, expected ${JSON.stringify(expect.file_offers)}`);
    }
    for (const item of expect.field_hints ?? []) {
      const element = componentElement(item.component, item.instance), input = element.querySelector('[data-part=control]');
      const keyboard = {search: 'search', email: 'email', url: 'url', tel: 'phone'}[input.getAttribute('inputmode')] ?? 'default';
      if (item.keyboard !== undefined) need('field_hints', keyboard === item.keyboard, `${item.component} asks for the ${keyboard} keyboard`);
      if (item.autofill !== undefined) need('field_hints', (input.getAttribute('autocomplete') ?? 'default') === item.autofill, `${item.component} autofills ${input.getAttribute('autocomplete')}`);
      if (item.masked !== undefined) need('field_hints', (input.type === 'password') === item.masked, `${item.component} is ${input.type === 'password' ? '' : 'not '}masked`);
      if (item.clearable !== undefined) { const clear = element.querySelector('[data-part=clear]'); need('field_hints', Boolean(clear && !clear.hidden) === item.clearable, `${item.component} has ${clear && !clear.hidden ? 'a' : 'no'} clear button`); }
    }
    for (const item of expect.choice_presentation ?? []) need('choice_presentation', componentElement(item.component, item.instance).dataset.presentation === item.presentation, `${item.component} is drawn as ${componentElement(item.component, item.instance).dataset.presentation}`);
    for (const item of expect.button_area ?? []) {
      const area = componentElement(item.component, item.instance).querySelector(':scope > [data-part=footer], :scope > dialog > [data-part=footer]');
      const labels = [...area.children].filter(node => !node.hidden).map(node => node.textContent.trim());
      need('button_area', same(labels, item.labels), `${item.component} has the buttons ${JSON.stringify(labels)}`);
    }
    for (const item of expect.headings ?? []) {
      const heading = componentElement(item.component, item.instance).querySelector('h1, h2, h3, h4, h5, h6');
      const level = heading ? Number(heading.tagName.slice(1)) : null;
      need('headings', level === item.level, `${item.component} is at level ${level}, expected ${item.level}`);
    }
    for (const item of expect.accessible_names ?? []) {
      const element = componentElement(item.component, item.instance);
      const control = element.querySelector('button, input, textarea, select, a, [role=img]') ?? element;
      if (item.role !== undefined) need('accessible_names', control.getAttribute('role') === item.role, `${item.component} needs role ${item.role}`);
      const named = node => node.nodeType === Node.TEXT_NODE ? node.textContent
        : node.nodeType === Node.ELEMENT_NODE && node.getAttribute('aria-hidden') !== 'true' ? [...node.childNodes].map(named).join('') : '';
      const name = control.getAttribute('aria-label') ?? named(control).trim();
      need('accessible_names', name === item.name, `${item.component} is named ${JSON.stringify(name)}, expected ${JSON.stringify(item.name)}`);
    }
    for (const item of expect.instances ?? []) {
      const root = viewElement();
      const count = root ? root.querySelectorAll(`[data-view-id="${escape(item.component)}"]`).length : 0;
      need('instances', count === item.count, `${item.component} has ${count} instances, expected ${item.count}`);
    }
    for (const {component, row, column, level, name} of expect.table_badges ?? []) {
      const table = componentElement(component);
      const badge = table.querySelector(`[data-row-key="${escape(row)}"] [data-column="${escape(column)}"] .view-badge`);
      need('table_badges', badge?.dataset.level === level && badge?.getAttribute('aria-label') === name,
        `${component}/${row}/${column} should present a Badge named ${JSON.stringify(name)} at level ${level}`);
    }
    for (const item of expect.table_rows ?? []) {
      const element = componentElement(item.component, item.instance);
      const keys = [...element.querySelectorAll('tbody tr:not([data-table-empty])')].map(row => row.dataset.rowKey);
      need('table_rows', same(keys, item.row_keys.map(String)), `${item.component} shows ${JSON.stringify(keys)}, expected ${JSON.stringify(item.row_keys)}`);
    }
    for (const {component, name, layout, entries} of expect.fact_lists ?? []) {
      const list = componentElement(component).querySelector('dl');
      const labels = [...list.querySelectorAll(':scope > dt')];
      const values = [...list.querySelectorAll(':scope > dd')];
      const actual = labels.map((label, index) => [label.textContent, values[index]?.textContent]);
      need('fact_lists', values.length === labels.length && same(actual, entries),
        `${component} shows ${JSON.stringify(actual)}, expected ${JSON.stringify(entries)}`);
      need('fact_lists', list.getAttribute('aria-label') === name,
        `${component} should have accessible name ${JSON.stringify(name)}`);
      const positioned = labels.every((label, index) => {
        const row = label.getBoundingClientRect(), value = values[index]?.getBoundingClientRect();
        return value && (layout === 'stack' ? value.top >= row.bottom : Math.abs(value.top - row.top) < 1);
      });
      need('fact_lists', positioned, `${component} should use ${layout} layout`);
    }
    for (const {component, variant, name} of expect.image_variants ?? []) {
      const image = componentElement(component).querySelector('img');
      const style = getComputedStyle(image);
      const rem = parseFloat(getComputedStyle(document.documentElement).fontSize);
      const close = (actual, expected) => Math.abs(parseFloat(actual) - expected) < 0.5;
      const appearance = {
        figure: () => style.objectFit === 'contain',
        avatar: () => style.objectFit === 'cover' && close(style.width, rem * 2.5)
          && close(style.height, rem * 2.5) && parseFloat(style.borderTopLeftRadius) >= rem * 1.25,
        banner: () => style.objectFit === 'cover' && close(style.maxHeight, rem * 12),
      };
      need('image_variants', image.dataset.variant === variant && appearance[variant](),
        `${component} has ${style.objectFit}, ${style.width} × ${style.height}, radius ${style.borderTopLeftRadius} and max height ${style.maxHeight}; expected ${variant}`);
      const actualName = image.getAttribute('aria-label') ?? image.alt;
      need('image_variants', actualName === name,
        `${component} has accessible name ${JSON.stringify(actualName)}, expected ${JSON.stringify(name)}`);
    }
    for (const {component, chosen} of expect.choice_custom ?? []) {
      const element = componentElement(component);
      const field = element.querySelector('[data-part="custom"]');
      const entry = element.querySelector('[data-custom]');
      const marked = entry == null ? null : entry.matches('option') ? entry.selected : entry.matches('button') ? entry.getAttribute('aria-checked') === 'true' : entry.checked;
      need('choice_custom', field != null && !field.hidden === chosen && marked === chosen,
        `${component}'s custom entry is ${field == null ? 'missing' : `${field.hidden ? 'hidden' : 'shown'} and ${marked ? 'marked' : 'not marked'}`}`);
    }
    for (const {component, value, name, description} of expect.option_descriptions ?? []) {
      const group = componentElement(component);
      const control = [...group.querySelectorAll('input[value], button[data-value]')]
        .find(node => (node.dataset.value ?? node.value) === value);
      const title = document.getElementById(control.getAttribute('aria-labelledby'));
      const help = document.getElementById(control.getAttribute('aria-describedby'));
      need('option_descriptions', title?.textContent === name,
        `${component}/${value} has name ${JSON.stringify(title?.textContent)}, expected ${JSON.stringify(name)}`);
      need('option_descriptions', (help?.textContent ?? null) === description,
        `${component}/${value} has description ${JSON.stringify(help?.textContent)}, expected ${JSON.stringify(description)}`);
      if (help && title) {
        need('option_descriptions', !help.hidden && help.getBoundingClientRect().top >= title.getBoundingClientRect().bottom,
          `${component}/${value} must show its description below its label`);
      }
    }
    for (const {component, align} of expect.row_alignment ?? []) {
      const row = componentElement(component);
      const style = getComputedStyle(row);
      const actual = style.alignItems.replace(/^(flex|flow)-/, '');
      need('row_alignment', actual === align && style.flexWrap === 'wrap',
        `${component} has alignment ${style.alignItems} and wrapping ${style.flexWrap}, expected ${align} and wrap`);
    }
    for (const item of expect.ui_state ?? []) {
      const actual = readUiState(componentElement(item.component, item.instance), item.state);
      need('ui_state', same(actual, item.value), `${item.component}${item.instance ?? ''} ${item.state} is ${JSON.stringify(actual)}, expected ${JSON.stringify(item.value)}`);
    }
    for (const item of expect.action_state ?? []) {
      const actual = targetOf(item).dataset.actionState ?? 'idle';
      need('action_state', actual === item.state, `${item.component} is ${actual}, expected ${item.state}`);
    }
    if (expect.menu_items) {
      const popup = openPopup();
      need('menu_items', Boolean(popup) && same(menuLabels(popup), expect.menu_items), `the open menu shows ${popup ? JSON.stringify(menuLabels(popup)) : 'nothing'}, expected ${JSON.stringify(expect.menu_items)}`);
    }
    for (const item of expect.parts ?? []) {
      let element = null;
      try { element = targetOf(item); } catch { /* The part is not there. */ }
      const present = Boolean(element);
      const root = viewElement();
      const visible = present && element.getClientRects().length > 0 && !hiddenWithin(element, root.parentElement);
      if ('present' in item) need('parts', present === item.present, `${item.component}${item.row !== undefined ? '/' + item.row : ''}/${item.part ?? ''} is ${present ? 'there' : 'not there'}`);
      if ('visible' in item) need('parts', visible === item.visible, `${item.component}${item.row !== undefined ? '/' + item.row : ''}/${item.part ?? ''} is ${visible ? 'visible' : 'not visible'}`);
    }
    if (expect.toolbar) {
      const bar = document.querySelector('[data-part="toolbar"]');
      const labelOf = node => node.dataset.part === 'action-group-boundary' ? '-' : (node.querySelector('button')?.textContent.trim() || node.querySelector('button')?.getAttribute('aria-label') || '');
      const shown = [...(bar?.children ?? [])].filter(node => node.dataset.part !== 'overflow' && !node.hidden && !('folded' in node.dataset) && !('collapsed' in node.dataset));
      need('toolbar', same(shown.map(labelOf), expect.toolbar.visible), `the toolbar shows ${JSON.stringify(shown.map(labelOf))}, expected ${JSON.stringify(expect.toolbar.visible)}`);
      const trigger = bar?.querySelector('[data-part="overflow"]');
      let folded = [];
      if (trigger && !trigger.hidden) {
        trigger.querySelector('button').click();
        folded = menuLabels(openPopup());
        closeMenus();
      }
      need('toolbar', same(folded, expect.toolbar.overflow), `the toolbar folds ${JSON.stringify(folded)}, expected ${JSON.stringify(expect.toolbar.overflow)}`);
    }
    if (expect.focus_requests) {
      const made = focusRequests.map(({values, panel, disposition}) => ({values, panel, disposition}));
      const wanted = expect.focus_requests;
      need('focus_requests', made.length === wanted.length && wanted.every((want, index) => same(made[index].values, want.values) && made[index].disposition === (want.disposition ?? 'default') && (want.panel === undefined || made[index].panel === want.panel)),
        `${JSON.stringify(made)} requested, expected ${JSON.stringify(wanted)}`);
    }
    for (const item of expect.current ?? []) {
      const element = targetOf({component: item.component, instance: item.instance, row: item.row});
      const marked = element.hasAttribute('data-current') && (element.querySelector('[data-part="activate"]')?.getAttribute('aria-current') ?? element.getAttribute('aria-current')) === 'true';
      need('current', marked === item.current, `${item.component}${item.row !== undefined ? '/' + item.row : ''} is ${marked ? '' : 'not '}current`);
    }
    if (expect.copied) need('copied', same(copied, expect.copied), `${JSON.stringify(copied)} copied, expected ${JSON.stringify(expect.copied)}`);
    for (const item of expect.geometry ?? []) {
      const elements = item.targets.map(target => targetOf(target));
      const rects = elements.map(element => element.getBoundingClientRect());
      const near = (a, b) => Math.abs(a - b) < 0.75;
      const overlap = (a, b) => a.left < b.right - 0.5 && b.left < a.right - 0.5 && a.top < b.bottom - 0.5 && b.top < a.bottom - 0.5;
      let ok;
      if (item.relation === 'same-size') ok = rects.every(rect => rect.width > 0 && near(rect.width, rects[0].width) && near(rect.height, rects[0].height));
      else if (item.relation === 'same-left') ok = rects.every(rect => near(rect.left, rects[0].left));
      else if (item.relation === 'same-right') ok = rects.every(rect => near(rect.right, rects[0].right));
      else if (item.relation === 'same-top') ok = rects.every(rect => near(rect.top, rects[0].top));
      // The first line's baseline of single-line targets in one typeface: the middle of the line box, moved down by the
      // part of the font size the typeface puts below its middle.
      else if (item.relation === 'same-baseline') {
        const baselines = elements.map((element, index) => rects[index].top + rects[index].height / 2 + 0.3 * parseFloat(getComputedStyle(element).fontSize));
        ok = baselines.every(baseline => Math.abs(baseline - baselines[0]) < 1.5);
      }
      else if (item.relation === 'no-overlap') ok = rects.every((rect, index) => rects.every((other, at) => at === index || !overlap(rect, other)));
      else if (item.relation === 'below') ok = rects[1].top >= rects[0].bottom - 0.5;
      else ok = rects[0].left >= rects[1].left - 0.5 && rects[0].right <= rects[1].right + 0.5 && rects[0].top >= rects[1].top - 0.5 && rects[0].bottom <= rects[1].bottom + 0.5;
      need('geometry', ok, `${item.relation} does not hold for ${JSON.stringify(item.targets)}: ${JSON.stringify(rects.map(({left, top, width, height}) => [left, top, width, height].map(Math.round)))}`);
    }
    if (expect.vertical_scrolls) {
      const panel = viewElement();
      const scrollers = [...panel.querySelectorAll('*')].filter(node => !['TEXTAREA', 'DIALOG', 'SELECT', 'INPUT'].includes(node.tagName) && ['auto', 'scroll'].includes(getComputedStyle(node).overflowY));
      need('vertical_scrolls', scrollers.length === expect.vertical_scrolls.inside, `${scrollers.length} vertical scroll containers inside the panel (${scrollers.map(node => node.tagName.toLowerCase() + '.' + node.className).join(', ')}), expected ${expect.vertical_scrolls.inside}`);
      need('vertical_scrolls', (document.scrollingElement.scrollHeight > innerHeight) === expect.vertical_scrolls.page, `the page ${document.scrollingElement.scrollHeight > innerHeight ? 'scrolls' : 'does not scroll'}`);
    }
    for (const item of expect.sticky ?? []) {
      const found = item.part === 'toolbar' ? document.querySelector('[data-part="toolbar"]') : targetOf(item);
      const element = found.matches('thead') ? found.querySelector('th') : found;
      const natural = element.getBoundingClientRect().top + scrollY;
      window.scrollTo(0, natural + 150);
      const top = element.getBoundingClientRect().top;
      window.scrollTo(0, 0);
      need('sticky', getComputedStyle(element).position === 'sticky' && top >= -0.5 && top <= 64, `${item.part} is at ${top} after the page scrolled past it`);
    }
    for (const item of expect.disabled ?? []) {
      const element = targetOf(item);
      const control = element.matches('button') ? element : element.querySelector('[data-part="activate"], button') ?? element;
      const off = control.disabled === true || control.getAttribute('aria-disabled') === 'true';
      need('disabled', off === item.disabled, `${item.component}${item.row !== undefined ? '/' + item.row : ''} is ${off ? '' : 'not '}disabled`);
    }
    for (const item of expect.busy ?? []) {
      const element = targetOf(item);
      const control = element.matches('button') ? element : element.querySelector('[data-part="activate"], button') ?? element;
      const busy = control.getAttribute('aria-busy') === 'true';
      need('busy', busy === item.busy, `${item.component} is ${busy ? '' : 'not '}busy`);
    }
    for (const item of expect.tooltips ?? []) {
      const element = targetOf(item);
      const tip = element.title || element.querySelector('[title]')?.title;
      need('tooltips', tip === item.text, `${item.component} shows the tip ${JSON.stringify(tip)}, expected ${JSON.stringify(item.text)}`);
    }
    for (const item of expect.text_selectable ?? []) {
      const style = getComputedStyle(targetOf(item));
      const selectable = (style.userSelect || style.webkitUserSelect) !== 'none';
      need('text_selectable', selectable === item.selectable, `${item.component}/${item.part ?? ''} text is ${selectable ? '' : 'not '}selectable`);
    }
    // A pointer and a keyboard see the target respond: a style rule for the state, in the stylesheet, reaches the target and changes how it looks.
    for (const item of expect.feedback ?? []) {
      const element = targetOf(item);
      const looks = ['background', 'background-color', 'box-shadow', 'outline', 'outline-color', 'border-color', 'opacity', 'transform', 'color'];
      const pseudo = {hover: ':hover', press: ':active', focus: ':focus-visible'};
      const rules = list => [...list].flatMap(rule => rule.selectorText !== undefined ? [rule] : rule.cssRules ? rules(rule.cssRules) : []);
      const all = [...document.styleSheets].flatMap(sheet => { try { return rules(sheet.cssRules); } catch { return []; } });
      for (const state of item.states) {
        const found = all.some(rule => rule.selectorText?.includes(pseudo[state])
          && looks.some(property => rule.style.getPropertyValue(property))
          && rule.selectorText.split(/,(?![^(]*\))/).some(selector => selector.includes(pseudo[state]) && (() => { const bare = selector.replaceAll(pseudo[state], '').trim(); if (bare === '') return true; try { return element.matches(bare) || element.closest(bare) !== null || element.querySelector(bare) !== null; } catch { return false; } })()));
        need('feedback', found, `${item.component}${item.part ? '/' + item.part : ''} has no visible response to ${state}`);
      }
    }
    if (expect.edits_sent) {
      const sent = edits.map(({path, value, revision}) => ({path, value, revision}));
      const wanted = expect.edits_sent;
      need('edits_sent', sent.length === wanted.length && wanted.every((want, index) => sent[index].path === want.path && same(sent[index].value, want.value) && (want.revision === undefined || sent[index].revision === want.revision)),
        `${JSON.stringify(sent)} sent, expected ${JSON.stringify(wanted)}`);
    }
    if (expect.sent_in_order) {
      need('sent_in_order', same(sent, expect.sent_in_order), `${JSON.stringify(sent)} sent, expected ${JSON.stringify(expect.sent_in_order)}`);
    }
    if ('refusal_shown' in expect) {
      const region = document.querySelector('[data-afui-slot=edits]');
      const shown = Boolean(region) && !region.hidden && region.textContent !== '';
      need('refusal_shown', shown === expect.refusal_shown, `the person is ${shown ? '' : 'not '}told that a change was not kept`);
    }
    if ('notice' in expect) {
      const actual = noticeText();
      if (expect.notice === null) need('notice', actual === '', `shows ${JSON.stringify(actual)}, expected none`);
      else if (typeof expect.notice === 'string') need('notice', actual === expect.notice, `shows ${JSON.stringify(actual)}, expected ${JSON.stringify(expect.notice)}`);
      else need('notice', actual !== '' && ![...providerTexts].includes(actual), `shows ${JSON.stringify(actual)}, expected a generic text`);
    }
    for (const text of expect.text_includes ?? []) need('text_includes', document.body.innerText.includes(text), `${JSON.stringify(text)} is not shown`);
    for (const item of expect.links ?? []) {
      const element = componentElement(item.component, item.instance);
      const anchor = element.querySelector('a[href]');
      if (item.address === null) need('links', anchor === null, `${item.component} leads to ${anchor?.getAttribute('href')}`);
      else {
        need('links', anchor !== null && anchor.href === item.address, `${item.component} leads to ${anchor?.href ?? 'nowhere'}, expected ${item.address}`);
        const rel = (anchor?.getAttribute('rel') ?? '').split(/\s+/);
        need('links', rel.includes('noopener') && rel.includes('noreferrer'), `${item.component} opens with rel ${JSON.stringify(anchor?.getAttribute('rel'))}`);
        need('links', anchor?.target === '_blank', `${item.component} would open in the page it is in`);
      }
    }
    for (const text of expect.text_excludes ?? []) need('text_excludes', !document.body.innerText.includes(text), `${JSON.stringify(text)} is shown`);
    if ('actions_sent' in expect) need('actions_sent', actions().length === expect.actions_sent, `${actions().length} sent, expected ${expect.actions_sent}`);
    if (expect.last_action) {
      const sent = actions().at(-1)?.message;
      if (!sent) failures.push('last_action: no action was sent');
      else {
        const want = expect.last_action, action = sent;
        need('last_action', action.name === want.name && action.source_component_id === want.source_component, `sent ${JSON.stringify([action.name, action.source_component_id])}`);
        if (want.context) need('last_action', same(action.context, want.context), `context is ${JSON.stringify(action.context)}`);
        if (want.timestamp) need('last_action', /^\d{4}-\d\d-\d\dT/.test(action.timestamp) && !Number.isNaN(Date.parse(action.timestamp)), `timestamp is ${action.timestamp}`);
      }
    }
    if ('clock_running' in expect) need('clock_running', (clock.timers.size > 0) === expect.clock_running, `the renderer is ${clock.timers.size > 0 ? '' : 'not '}following the clock`);
    if ('rebuilt' in expect) {
      const element = viewElement();
      const rebuilt = Boolean(before.view) && Boolean(element) && (element !== before.view.element || element.firstElementChild !== before.view.tree);
      need('rebuilt', rebuilt === expect.rebuilt, `the view was ${rebuilt ? '' : 'not '}drawn again`);
    }
    if (expect.reports) {
      const reports = faults.slice(reportsFrom);
      const shown = reports.map(error => ({severity: error.fatal ? 'fatal' : 'non-fatal', error}));
      need('reports', shown.length === expect.reports.length, `${shown.length} reported: ${JSON.stringify(reports)}`);
      expect.reports.forEach((want, index) => {
        const got = shown[index];
        if (!got) return;
        need('reports', got.severity === want.severity, `report ${index} is ${got.severity}`);
        if (want.code !== undefined) need('reports', got.error.code === want.code, `report ${index} code is ${got.error.code}`);
        if (want.path !== undefined) need('reports', got.error.path === want.path, `report ${index} path is ${got.error.path}`);
        for (const text of want.detail_excludes ?? []) need('reports', !JSON.stringify(got.error).includes(text), `report ${index} contains ${text}`);
      });
    }
    if ('faulted' in expect) need('faulted', (document.querySelector('#app').dataset.afuiState === 'failed') === expect.faulted, `the renderer is ${document.querySelector('#app').dataset.afuiState ?? 'running'}`);
    return failures;
  }

  async function run(testCase) {
    const failures = [];
    // The host the page is in, as the session's metadata says it, and the focus it routes to the panel at the start.
    const host = testCase.host ?? {};
    hostDispositions = host.dispositions ?? {};
    const panel = host.panel ?? 'main';
    hostMetadata = {declaration: {default_panel: panel, panels: [{id: panel, reads_focus: host.reads_focus ?? [], requests_focus: host.requests_focus ?? []}]}};
    options.onReady(hostMetadata);
    if (host.focus) options.onFocus(host.focus);
    for (const [index, step] of testCase.steps.entries()) {
      const current = viewElement();
      const before = {view: current ? {element: current, tree: current.firstElementChild} : null};
      const reportsFrom = faults.length;
      try {
        // A menu that an earlier step opened is closed, unless this step chooses from it.
        if (step.op !== 'menu-choose') closeMenus();
        if (step.op === 'receive') await receive(step);
        else if (step.op === 'restart') options.onRestart({});
        else if (step.op === 'resume') { options.onConnectionState?.({state: 'reconnecting'}); options.onConnectionState?.({state: 'live'}); options.onReady?.(hostMetadata); }
        else if (step.op === 'declined') options.onConnectionState?.({state: 'closed', error: {code: step.code, details: step.detail}});
        else if (step.op === 'edit') edit(step);
        else if (step.op === 'activate') activate(step);
        else if (step.op === 'choose-files') chooseFiles(step);
        else if (step.op === 'remove-file') removeFile(step);
        else if (step.op === 'key') key(step);
        else if (step.op === 'menu') openMenu(step);
        else if (step.op === 'menu-choose') chooseMenuItem(step);
        else if (step.op === 'host') {
          if ('dispositions' in step) hostDispositions = step.dispositions;
          if ('focus' in step) options.onFocus(step.focus);
        }
        else if (step.op === 'answer-focus') answerFocus(step);
        else if (step.op === 'reply') reply(step);
        else if (step.op === 'set-ui-state') setUiState(step);
        else if (step.op === 'wait') await sleep(step.ms);
        else if (step.op === 'runtime') backlogFull = step.backlog === 'full';
        else if (step.op === 'set-clock') setClock(step.at);
        else if (step.op === 'advance-clock') advanceClock(clock.now + step.seconds * 1000);
        else throw new Error(`unknown step ${step.op}`);
        await settle();
        // One assertion at a time, so that one that cannot be read does not hide the others.
        for (const key of Object.keys(step.expect ?? {})) {
          try { for (const failure of check({[key]: step.expect[key]}, before, reportsFrom)) failures.push(`step ${index} (${step.op}): ${failure}`); }
          catch (error) { failures.push(`step ${index} (${step.op}): ${key}: ${error.message}`); }
        }
      } catch (error) {
        failures.push(`step ${index} (${step.op}): ${error.message}`);
        break;
      }
    }
    return failures;
  }

  window.__executor = {install, run};
})();
