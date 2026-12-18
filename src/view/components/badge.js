// All level-bearing components use the same catalog levels and non-colour cues.
const levelIcons = Object.freeze({neutral: 'more_horiz', info: 'info', success: 'check', warning: 'warning', danger: 'error'});
function levelIcon(level, path) {
  if (typeof level !== 'string' || !Object.hasOwn(levelIcons, level)) invalid('Unrecognised level', path, 'view_validation_failed');
  return levelIcons[level];
}

function showLevel(node, glyph, level, path) {
  drawIcon(glyph, levelIcon(level, path));
  node.dataset.level = level;
}
function bindLevel({c, bind, surface, base, id}, update) {
  const setLevel = value => update(value, surface.componentPaths.get(id) + '/level');
  bind(c.level === undefined ? 'neutral' : c.level, surface, base, setLevel, {failed: () => setLevel('neutral')});
}

function createBadge(setName = (node, value) => node.setAttribute('aria-label', value)) {
  const node = document.createElement('span');
  node.className = 'view-badge';
  node.setAttribute('role', 'img');
  const glyph = document.createElement('span');
  const caption = document.createElement('span');
  node.append(glyph, caption);
  function updateName() {
    const level = node.dataset.level;
    setName(node, [caption.textContent, level && label('level_' + level)].filter(Boolean).join(', '));
  }
  return {
    node,
    setLevel(level, path) {
      showLevel(node, glyph, level, path);
      updateName();
    },
    setText(value, detail) {
      caption.textContent = value ?? '';
      presentationTitle(caption, detail);
      updateName();
    },
  };
}

defineComponent('Badge', 'view-status-badge', ctx => {
  const {c, el, surface, base, bind, name, defaultName} = ctx;
  const badge = createBadge(defaultName);
  name(badge.node);
  el.append(badge.node);
  bind(c.text, surface, base, badge.setText);
  bindLevel(ctx, badge.setLevel);
});
