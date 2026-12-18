defineComponent('CodeBlock', 'view-codeblock', ({c, el, surface, base, bind, name, defaultName}) => {
  const pre = document.createElement('pre'), code = document.createElement('code');
  el.dataset.wrap = String(c.wrap === true);
  pre.tabIndex = 0;
  pre.dataset.part = 'code';
  name(pre);
  if (c.label != null) {
    const header = document.createElement('div');
    header.className = 'view-codeblock-header';
    el.append(header);
    bind(c.label, surface, base, (value, detail) => {
      presentationTitle(header, detail);
      header.textContent = value ?? '';
      defaultName(pre, header.textContent);
    });
  }
  if (c.language != null) bind(c.language, surface, base, value => {
    if (value) code.dataset.language = String(value);
    else delete code.dataset.language;
  });
  bind(c.code, surface, base, (value, detail) => { code.textContent = value ?? ''; presentationTitle(code, detail); });
  pre.append(code);
  // The code is selectable, and the renderer gives a way to copy all of it at once.
  const copy = document.createElement('button'), icon = document.createElement('view-icon'), holder = document.createElement('span');
  copy.type = 'button';
  copy.dataset.part = 'copy';
  copy.setAttribute('aria-label', label('menu_copy'));
  copy.title = label('menu_copy');
  icon.setAttribute('aria-hidden', 'true');
  icon.append(holder);
  drawIcon(holder, 'copy');
  copy.append(icon);
  copy.addEventListener('click', () => copyText(code.textContent));
  el.append(pre, copy);
});
