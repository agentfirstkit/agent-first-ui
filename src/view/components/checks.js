function bindChecks({c, el, type, state, bind, bindBoolean, surface, base}, controls) {
  const rules = c['@checks'] ?? [];
  const failed = new Set();
  const updateDisabled = () => {
    if (type === 'Button') controls[0].disabled = state.pending || state.unavailable === true || failed.size > 0;
  };
  // The fields of a form are read by its submit, which holds what fails.
  if (type !== 'Button') el.viewFailed = failed;
  if (!rules.length) return updateDisabled;

  const notice = document.createElement('div');
  notice.className = 'view-checks';
  notice.setAttribute('role', 'alert');
  el.append(notice);
  const lines = rules.map(() => {
    const line = document.createElement('p');
    line.id = 'view-check-' + ++descriptionCounter;
    line.hidden = true;
    notice.append(line);
    return line;
  });
  const checkIds = new Set(lines.map(line => line.id));
  function refreshLinks() {
    const active = lines.filter(line => !line.hidden).map(line => line.id);
    for (const control of controls) {
      const previous = control.getAttribute('aria-describedby') || '';
      const others = previous.split(/\s+/).filter(id => id && !checkIds.has(id));
      const references = [...others, ...active].join(' ');
      if (references) control.setAttribute('aria-describedby', references);
      else control.removeAttribute('aria-describedby');
    }
  }
  rules.forEach((rule, index) => {
    const line = lines[index];
    let passed = true, message = '';
    function update() {
      if (passed) failed.delete(index); else failed.add(index);
      const text = passed ? '' : message;
      if (line.textContent !== text) line.textContent = text;
      if (line.hidden !== !text) {
        line.hidden = !text;
        refreshLinks();
      }
      updateDisabled();
    }
    const setCondition = value => { passed = value; update(); };
    bindBoolean(rule.condition, surface, base, setCondition, {failed: () => setCondition(false)});
    if (rule.message !== undefined) bind(rule.message, surface, base, value => {
      message = value == null ? '' : String(value);
      update();
    });
  });
  return updateDisabled;
}
