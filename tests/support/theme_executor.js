// The web executor of the theme conformance cases. It stands in for the session runtime, shows a sample view, applies a
// host theme the way `afui.setTheme` does (the whole host theme replaces the last), and measures what the page drew.
//
// `install()` runs before the renderer script; `show(messages)`, `setTheme(tokens)` and `measure(rows)` after it.
(() => {
  let options;
  const actions = [];

  function install() {
    const client = {
      request(message) { actions.push(message.name); return new Promise(() => {}); },
      sendMessage() {},
    };
    client.requestFocus = () => new Promise(() => {});
    client.focusDispositions = () => ['default'];
    window.afui = {connect(connectOptions) { options = connectOptions; return client; }};
    document.body.innerHTML = '<main id="app"></main>';
  }

  // The session stamps each replacement with the revision of its write and the edits it holds.
  let revision = 0;
  function show(messages) {
    options.onReady({declaration: {default_panel: 'main', panels: [{id: 'main', reads_focus: [], requests_focus: []}]}});
    options.onMessage({replace: {revision: ++revision, edits: 0, messages}});
  }

  function setTheme(tokens) {
    const style = document.documentElement.style;
    for (const name of [...style].filter(name => name.startsWith('--afui-'))) style.removeProperty(name);
    for (const [name, value] of Object.entries(tokens)) style.setProperty(name, value);
  }

  function element(component, part) {
    const root = document.querySelector(`#app [data-view-id="${CSS.escape(component)}"]`);
    if (!root) throw new Error(`no component ${component}`);
    if (!part) return root;
    const found = root.querySelector(part);
    if (!found) throw new Error(`no ${part} in ${component}`);
    return found;
  }

  function measured(node, what) {
    const style = getComputedStyle(node);
    switch (what) {
      case 'height': return node.getBoundingClientRect().height;
      case 'padding_x': return parseFloat(style.paddingLeft);
      case 'min_width': return parseFloat(style.minWidth);
      case 'radius': return parseFloat(style.borderTopLeftRadius);
      case 'font_size': return parseFloat(style.fontSize);
      case 'line_height': return parseFloat(style.lineHeight);
      case 'gap': return parseFloat(style.rowGap === 'normal' ? style.columnGap : style.rowGap);
      case 'line_count': return parseInt(style.webkitLineClamp || style.getPropertyValue('-webkit-line-clamp'), 10);
      default: throw new Error(`unknown measure ${what}`);
    }
  }

  // Each row: component, part, measure, param, and the value the page must draw.
  function measure(rows) {
    const failures = [];
    for (const row of rows) {
      try {
        const actual = measured(element(row.component, row.part), row.measure);
        if (!(Math.abs(actual - row.value) <= 0.5)) {
          failures.push(`${row.component} ${row.part || '(element)'} ${row.measure}: ${actual}, expected ${row.value} from ${row.param}`);
        }
      } catch (error) {
        failures.push(`${row.component} ${row.part || '(element)'} ${row.measure}: ${error.message}`);
      }
    }
    return failures;
  }

  // The interaction case: where the caret is, what is focused, and how often the view's actions ran.
  function editing(component) {
    const input = element(component, '[data-part=control]');
    const rect = input.getBoundingClientRect();
    return {
      text: input.value,
      focused: document.activeElement === input,
      caret: input.selectionStart,
      // Within a pixel: scrolling into view aligns to fractional layout positions.
      visible: rect.top >= -1 && rect.bottom <= innerHeight + 1,
      submissions: actions.length,
    };
  }

  function focus(component, caret) {
    const input = element(component, '[data-part=control]');
    input.scrollIntoView({block: 'center'});
    input.focus();
    input.setSelectionRange(caret, caret);
  }

  // How far an element answers a pointer, through its center in each direction, and how tall it is drawn.
  function hitArea(component, part) {
    const target = element(component, part);
    const rect = target.getBoundingClientRect();
    const x = rect.left + rect.width / 2, y = rect.top + rect.height / 2;
    const hits = (px, py) => { const hit = document.elementFromPoint(px, py); return hit === target || target.contains(hit); };
    const extent = (from, step, at) => { let edge = from; while (at(edge + step)) edge += step; return edge; };
    const top = extent(y, -0.5, py => hits(x, py)), bottom = extent(y, 0.5, py => hits(x, py));
    const left = extent(x, -0.5, px => hits(px, y)), right = extent(x, 0.5, px => hits(px, y));
    return {coarse: matchMedia('(pointer: coarse)').matches, drawn: rect.height, height: bottom - top, width: right - left};
  }

  window.__themeExecutor = {install, show, setTheme, measure, editing, focus, hitArea, layout: component => element(component).dataset.layout};
})();
