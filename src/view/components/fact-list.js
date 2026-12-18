// FactList shows one record as a list of named values.
defineComponent('FactList', 'view-fact-list', ({c, el, id, surface, base, bind, name}) => {
  const list = document.createElement('dl');
  name(list);
  el.append(list);

  function addFact(parent, label) {
    const key = document.createElement('dt');
    const value = document.createElement('dd');
    value.dataset.part = 'value';
    key.textContent = label;
    parent.append(key, value);
    return (resolved, detail) => {
      if (typeof resolved === 'number') {
        const formatted = formatPresentation('format_number', {value: resolved});
        value.textContent = formatted.value;
        presentationTitle(value, detail ?? formatted.detail);
      } else {
        value.textContent = resolved == null ? '' : typeof resolved === 'object'
          ? JSON.stringify(resolved)
          : String(resolved);
        presentationTitle(value, detail);
      }
    };
  }

  if (Array.isArray(c.facts)) {
    for (const fact of c.facts) bind(fact.value, surface, base, addFact(list, fact.label));
    return;
  }

  bind(c.facts, surface, base, value => {
    const facts = value ?? [];
    const path = surface.componentPaths.get(id) + '/facts';
    if (!Array.isArray(facts)) invalid('Facts must be an array', path, 'view_validation_failed');
    const fragment = document.createDocumentFragment();
    for (const [index, fact] of facts.entries()) {
      if (typeof fact?.label !== 'string') {
        invalid('A fact must have a text label', `${path}/${index}/label`, 'view_validation_failed');
      }
      if (!Object.hasOwn(fact, 'value')) {
        invalid('A fact must have a value', `${path}/${index}/value`, 'view_validation_failed');
      }
      addFact(fragment, fact.label)(fact.value);
    }
    list.replaceChildren(fragment);
  });
});
