defineComponent('Callout', 'view-callout', ctx => {
  const {c, el, bind, surface, base, defaultName} = ctx;
  const glyph = document.createElement('span');
  const title = document.createElement('strong');
  const body = document.createElement('p');
  el.append(glyph, title, body);
  const updateName = () => defaultName(el, title.textContent || label('level_' + el.dataset.level));
  bindLevel(ctx, (level, path) => {
    showLevel(el, glyph, level, path);
    el.setAttribute('role', ['warning', 'danger'].includes(level) ? 'alert' : 'status');
    updateName();
  });
  bind(c.title, surface, base, (value, detail) => {
    title.textContent = value ?? '';
    title.hidden = !title.textContent;
    presentationTitle(title, detail);
    updateName();
  });
  bind(c.text, surface, base, (value, detail) => {
    body.textContent = value ?? '';
    presentationTitle(body, detail);
  });
});
