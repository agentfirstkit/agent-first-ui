defineComponent('Disclosure', 'view-disclosure', ctx => {
  const {c, el, id, surface, base, bind, cleanups, name} = ctx;
  const details = document.createElement('details'), summary = document.createElement('summary');
  name(summary);
  const title = document.createElement('span'), body = document.createElement('div');
  title.className = 'view-disclosure-title';
  body.className = 'view-disclosure-body';
  summary.append(title);
  bind(c.title, surface, base, (value, detail) => { title.textContent = value ?? ''; presentationTitle(title, detail); });
  if (c.description != null) {
    const subtitle = document.createElement('span');
    subtitle.className = 'view-disclosure-subtitle';
    bind(c.description, surface, base, (value, detail) => { subtitle.textContent = value ?? ''; presentationTitle(subtitle, detail); });
    summary.append(subtitle);
  }
  renderLayout(ctx, body);
  details.append(summary, body);
  el.append(details);
  const stateKey = JSON.stringify(['disclosure', base, id]);
  details.open = surface.localUiState.get(stateKey) ?? false;
  const toggle = () => surface.localUiState.set(stateKey, details.open);
  details.addEventListener('toggle', toggle);
  cleanups.push(() => details.removeEventListener('toggle', toggle));
});
