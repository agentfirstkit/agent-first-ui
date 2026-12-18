// Compare whole seconds and decimal fractions separately to preserve sub-millisecond precision.
function tableInstant(value) {
  const match = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.(\d+))?(Z|[+-]\d{2}:\d{2})$/i.exec(value);
  if (!match) return null;
  const [, year, month, day, hour, minute, second, fraction = '', offset] = match;
  const date = new Date(`${year}-${month}-${day}T00:00:00Z`);
  if (date.getUTCDate() !== Number(day) || +hour > 23 || +minute > 59 || +second > 59) return null;
  const epoch = Date.parse(`${year}-${month}-${day}T${hour}:${minute}:${second}${offset}`);
  return Number.isFinite(epoch) ? [epoch, fraction.replace(/0+$/, '')] : null;
}
function tableSortValue(value) {
  if (value == null) return {rank: 5};
  if (typeof value === 'number') return {rank: 0, value};
  if (typeof value === 'string') {
    const instant = tableInstant(value);
    return instant ? {rank: 1, value: instant} : {rank: 2, value};
  }
  if (typeof value === 'boolean') return {rank: 3, value: +value};
  return {rank: 4};
}
function tableOrder(rows, sort, textForRow) {
  const entries = rows.flatMap((row, index) => [{row, index}]);
  if (!sort) return entries;
  const collator = new Intl.Collator(viewerLocales(), {numeric: true});
  const sign = sort.direction === 'descending' ? -1 : 1;
  const compare = (a, b) => a < b ? -1 : a > b ? 1 : 0;
  for (const entry of entries) {
    if (textForRow) {
      const text = textForRow(entry.row, entry.index);
      entry.sort = text == null ? {rank: 5} : {rank: 2, value: text};
    } else {
      entry.sort = tableSortValue(Object.hasOwn(entry.row ?? {}, sort.key) ? entry.row[sort.key] : undefined);
    }
  }
  return entries.sort((left, right) => {
    const a = left.sort, b = right.sort;
    if (a.rank === 5 || b.rank === 5) return a.rank - b.rank || left.index - right.index;
    let order = a.rank - b.rank;
    if (!order) {
      if (a.rank === 1) order = compare(a.value[0], b.value[0]) || compare(a.value[1], b.value[1]);
      else if (a.rank === 2) order = collator.compare(a.value, b.value);
      else order = compare(a.value, b.value);
    }
    return sign * order || left.index - right.index;
  });
}
defineComponent('Table', 'view-table', ({c, el, id, surface, base, bind, indices, cleanups, name, defaultName}) => {
  const hasRowActions = c.row_primary_action != null || c.row_actions != null;
  const selectionPath = bindingPointer(c.selection, base);
  const sortPath = bindingPointer(c.sort, base);
  const sortStateKey = JSON.stringify(['tableSort', base, id]);
  let selected = null, rowKeys = [], rows = [];
  let sort = sortPath !== null ? null : surface.localUiState.get(sortStateKey) ?? null;
  const sortable = c.columns.filter(column => column.sortable !== false);
  const orderMenu = document.createElement('select');
  const sortLabel = document.createElement('label');
  sortLabel.className = 'view-table-sort';
  sortLabel.append(label('table_sort'), ' ', orderMenu);
  if (sortable.length) el.append(sortLabel);
  orderMenu.add(new Option(label('table_sort_original'), ''));
  const headers = [];
  const validSort = value => sortable.some(column => column.key === value?.key)
    && ['ascending', 'descending'].includes(value.direction) ? value : null;
  sort = validSort(sort);
  const writeSort = value => {
    if (sortPath !== null) editModel(surface, sortPath, value);
    else {
      sort = value;
      surface.localUiState.set(sortStateKey, value);
      render();
    }
  };
  orderMenu.addEventListener('change', () => {
    const [index, direction] = orderMenu.value.split(':');
    writeSort(direction ? {key: c.columns[Number(index)].key, direction} : null);
  });
  const scroll = document.createElement('div'), table = document.createElement('table');
  scroll.className = 'view-table-scroll';
  scroll.tabIndex = 0;
  scroll.setAttribute('role', 'region');
  name(scroll);
  el.append(scroll);
  scroll.append(table);
  if (selectionPath !== null) {
    el.dataset.selectable = 'true';
    table.setAttribute('role', 'grid');
  }
  if (c.caption != null) {
    const caption = table.createCaption();
    bind(c.caption, surface, base, (value, detail) => {
      presentationTitle(caption, detail);
      caption.textContent = value ?? '';
      defaultName(scroll, caption.textContent);
    });
  }
  const head = table.createTHead(), header = head.insertRow(), body = table.createTBody();
  head.dataset.part = 'header';
  const labels = [];
  c.columns.forEach((column, index) => {
    const th = document.createElement('th');
    th.scope = 'col';
    th.dataset.column = column.key;
    th.dataset.align = column.align ?? 'start';
    header.append(th);
    const button = column.sortable !== false ? document.createElement('button') : null;
    const name = document.createElement('span');
    const indicator = document.createElement('span');
    const options = [];
    if (button) {
      button.type = 'button';
      indicator.setAttribute('aria-hidden', 'true');
      button.append(name, indicator);
      th.append(button);
      for (const direction of ['ascending', 'descending']) {
        const option = new Option('', index + ':' + direction);
        orderMenu.add(option);
        options.push([option, direction]);
      }
      button.addEventListener('click', () => {
        const direction = sort?.key === column.key ? sort.direction : null;
        writeSort(direction === 'descending' ? null : {key: column.key, direction: direction === 'ascending' ? 'descending' : 'ascending'});
      });
    } else th.append(name);
    headers.push({th, indicator, column, index, button});
    bind(column.label, surface, base, (value, detail) => {
      labels[index] = name.textContent = value ?? '';
      presentationTitle(name, detail);
      for (const [option, direction] of options) {
        option.textContent = labels[index] + ' ' + label('table_sort_' + direction);
      }
      for (const row of body.rows) {
        if (!row.dataset.tableEmpty) row.cells[index].dataset.label = labels[index];
      }
    });
  });
  if (hasRowActions) {
    const rail = document.createElement('th');
    rail.dataset.part = 'rail';
    rail.setAttribute('aria-hidden', 'true');
    header.append(rail);
  }
  let empty, emptyText = label('table_empty'), emptyDetail;
  if (c.empty_text != null) bind(c.empty_text, surface, base, (value, detail) => {
    emptyText = value ?? label('table_empty');
    emptyDetail = detail;
    if (empty) {
      empty.textContent = emptyText;
      presentationTitle(empty, emptyDetail);
    }
  });
  const dataRows = () => [...body.rows].filter(row => !row.dataset.tableEmpty);
  const sync = () => selectionPath !== null && dataRows().forEach((row, index) => {
    const on = selected !== null && selected !== undefined && rowKeys[index] === selected;
    row.dataset.selected = String(on);
    row.setAttribute('aria-selected', String(on));
  });
  const toggle = index => {
    const key = rowKeys[index];
    editModel(surface, selectionPath, selected !== null && selected === key ? null : key);
  };
  const rowsPath = bindingPointer(c.rows, base);
  function rowScope(data, index) {
    const rowBase = rowsPath === null ? null : `${rowsPath}/${index}`;
    const scope = scopeOf(surface, rowBase, [...indices, index]);
    if (rowBase === null) scope.item = data;
    return scope;
  }

  function cellValue(column, row, scope, report) {
    if (column.text !== undefined) {
      const result = evaluateSafely(column.text, scope);
      if (result.error && report) reportExpressionError(placeOf(surface, id), column.text, result.error);
      return {value: result.error ? null : result.value, detail: result.detail, present: true};
    }
    const present = row != null && typeof row === 'object' && Object.hasOwn(row, column.key);
    return {value: present ? row[column.key] : undefined, present};
  }

  // ---- the actions of a row: its primary action and its menu, evaluated in the scope of the row's own data. A row is found
  // again by the value of its `row_key` when every row has a distinct one, and by its place only while the value there is the
  // one it was when it was asked for.
  const rowInfos = new Map();
  const flight = new Set();
  let rowCleanups = [];
  const keysUnique = list => {
    if (c.row_key === undefined || !Array.isArray(list)) return false;
    const seen = new Set();
    for (const row of list) {
      const key = row?.[c.row_key];
      if (key == null || seen.has(JSON.stringify(key))) return false;
      seen.add(JSON.stringify(key));
    }
    return true;
  };
  const rowConfirmation = hasRowActions ? ownerConfirmation({surface, key: ['table', base, id], cleanups, host: () => el,
    find: (identity, actionId) => {
      let found;
      if (identity.key !== undefined) found = keysUnique(rows) ? [...rowInfos.values()].find(info => JSON.stringify(info.data[c.row_key]) === identity.key) : undefined;
      else { found = rowInfos.get(identity.index); if (found && snapshotKey(rows[identity.index]) !== identity.snapshot) found = undefined; }
      return found?.registry.get(actionId) ?? null;
    },
    identity: ctl => ctl.host.rowIdentity()}) : null;
  const refreshRows = () => { for (const info of rowInfos.values()) info.refresh(); };
  if (hasRowActions) {
    focusListeners.add(refreshRows);
    cleanups.push(() => focusListeners.delete(refreshRows), () => { for (const stop of rowCleanups) stop(); });
    if (c.row_primary_action != null) el.dataset.activatable = '';
  }
  const openRowMenu = (info, options, source) => {
    info.copySource = source;
    const list = info.entries();
    if (!shownEntries(list).length) return false;
    toggleMenu(list, options);
    return true;
  };
  function setupRow(row, data, originalIndex, key, index, scope) {
    const registry = new Map(), stops = [];
    rowCleanups.push(() => { for (const stop of stops) stop(); });
    const info = {data, key, registry, copySource: null};
    const host = {
      surface, base: scope.base, indices: scope.indices, ...(!Object.hasOwn(scope, 'item') ? {} : {item: scope.item}), cleanups: stops, registry,
      anchor: () => [...body.rows].find(candidate => candidate.dataset.rowKey === String(key)) ?? el,
      confirmation: rowConfirmation, flight: {set: flight, key: JSON.stringify(c.row_key !== undefined && keysUnique(rows) ? ['key', key] : ['index', originalIndex])},
      keepRequests: true,
      rowIdentity: () => keysUnique(rows) ? {key: JSON.stringify(data[c.row_key])} : {index: originalIndex, snapshot: snapshotKey(data)},
    };
    const primary = c.row_primary_action != null ? createAction(host, c.row_primary_action) : null;
    const members = createMembers(host, c.row_actions);
    const rail = row.insertCell(), more = document.createElement('button'), open = document.createElement('button');
    rail.dataset.part = 'rail';
    more.type = open.type = 'button';
    more.dataset.part = 'more';
    open.dataset.part = 'open';
    more.setAttribute('aria-haspopup', 'menu');
    more.setAttribute('aria-expanded', 'false');
    more.setAttribute('aria-label', label('menu_more'));
    for (const [button, name] of [[more, 'more_horiz'], [open, 'arrow_forward']]) {
      const icon = document.createElement('view-icon'), holder = document.createElement('span');
      icon.setAttribute('aria-hidden', 'true');
      icon.append(holder);
      drawIcon(holder, name);
      button.append(icon);
    }
    rail.append(open, more);
    open.hidden = !primary;
    info.entries = () => {
      const text = (info.copySource ?? row.cells[0])?.textContent;
      return mergedMenu(primary, members.entries, primary && text ? [copyEntry(text)] : []);
    };
    info.refresh = () => {
      more.hidden = shownEntries(info.entries()).length === 0;
      row.toggleAttribute('data-activatable', Boolean(primary?.visible));
      open.disabled = !primary || !primary.visible || primary.disabled;
      if (primary) open.setAttribute('aria-label', primary.label);
      const current = isCurrentFocus(primary);
      row.toggleAttribute('data-current', current);
      if (current) row.setAttribute('aria-current', 'true'); else row.removeAttribute('aria-current');
    };
    for (const source of [members, ...(primary ? [primary] : []), ...members.entries]) stops.push(source.subscribe(info.refresh));
    info.refresh();
    rowInfos.set(originalIndex, info);
    more.addEventListener('click', event => { event.stopPropagation(); openRowMenu(info, {anchor: more}, null); });
    open.addEventListener('click', event => { event.stopPropagation(); primary.activate('default'); });
    row.addEventListener('contextmenu', event => {
      if (event.target.closest('input, textarea, select, a')) return;
      if (openRowMenu(info, {point: {x: event.clientX, y: event.clientY}}, copyUnder(row, event))) event.preventDefault();
    });
    if (primary) {
      row.addEventListener('mousedown', event => { if (event.button === 1) event.preventDefault(); });
      row.addEventListener('auxclick', event => { if (event.button === 1 && !selectionPath !== null && !event.target.closest('button, a')) primary.activate(gestureOf(event, gesturesOf(primary))); });
    }
    row.addEventListener('keydown', event => {
      if (event.target !== row) return;
      if (event.key === 'ContextMenu' || (event.key === 'F10' && event.shiftKey)) {
        event.preventDefault();
        const rect = row.getBoundingClientRect();
        openRowMenu(info, {point: {x: rect.left + 8, y: rect.bottom}}, null);
      }
    });
    return {primary, info};
  }

  // Cells that read time update in place. Only a sort key whose displayed
  // text changes can require a different row order.
  let timed = [], stopClock = null;
  const writeCell = (entry, ticked) => {
    const {cell, column, scope} = entry;
    scope.clockRead = false;
    const {value, detail, present} = cellValue(column, entry.row, scope, true);
    let level;
    if (entry.badge) {
      const result = evaluateSafely(column.level, scope);
      if (result.error) {
        reportExpressionError(placeOf(surface, id), column.level, result.error);
        level = 'neutral';
      } else level = result.value;
    }
    entry.reads = scope.clockRead;
    const text = !present ? label('table_missing') : value == null ? label('table_null') : display(value);
    const shown = JSON.stringify([text, detail, level]);
    if (ticked && shown === entry.shown) return false;
    const sortTextChanged = entry.badge && column.key === sort?.key && entry.text !== text;
    entry.shown = shown;
    entry.text = text;
    cell.dataset.cellState = !present ? 'missing' : value == null ? 'null' : value === '' ? 'empty' : 'value';
    if (entry.badge) {
      entry.badge.setLevel(level, entry.levelPath);
      entry.badge.setText(text, detail);
    } else {
      cell.textContent = text;
      presentationTitle(cell, detail);
    }
    return sortTextChanged;
  };
  const keepTime = () => {
    if (timed.length && !stopClock) stopClock = subscribeViewClock(() => {
      let reorder = false;
      for (const entry of timed) if (writeCell(entry, true)) reorder = true;
      if (reorder) {
        const active = document.activeElement;
        const focus = body.contains(active) ? active.closest('tr')?.dataset.rowKey : null;
        render();
        if (focus != null) dataRows().find(row => row.dataset.rowKey === focus)?.focus({preventScroll: true});
      }
    });
    else if (!timed.length && stopClock) { stopClock(); stopClock = null; }
  };
  cleanups.push(() => { stopClock?.(); stopClock = null; });
  const render = () => {
    timed = [];
    for (const stop of rowCleanups) stop();
    rowCleanups = [];
    rowInfos.clear();
    const focused = body.contains(document.activeElement) ? document.activeElement.closest('tr')?.dataset.rowKey : null;
    for (const {th, indicator, column, index, button} of headers) {
      if (!button) continue;
      const direction = column.key === sort?.key ? sort.direction : 'none';
      th.setAttribute('aria-sort', direction);
      indicator.textContent = direction === 'ascending' ? ' ▲' : direction === 'descending' ? ' ▼' : '';
      if (direction !== 'none') orderMenu.value = index + ':' + direction;
    }
    if (!sort) orderMenu.value = '';
    body.replaceChildren();
    rowKeys = [];
    empty = null;
    if (!Array.isArray(rows) || !rows.length) {
      const row = body.insertRow();
      row.dataset.tableEmpty = 'true';
      empty = row.insertCell();
      empty.colSpan = c.columns.length + (hasRowActions ? 1 : 0);
      empty.textContent = emptyText;
      presentationTitle(empty, emptyDetail);
      keepTime();
      return;
    }
    const sortColumn = c.columns.find(column => column.key === sort?.key);
    const textForRow = sortColumn?.level === undefined ? undefined : (row, index) => {
      const {value} = cellValue(sortColumn, row, rowScope(row, index), false);
      return value == null ? null : display(value);
    };
    tableOrder(rows, sort, textForRow).forEach(({row: data, index: originalIndex}, index) => {
      const scope = rowScope(data, originalIndex);
      const row = body.insertRow();
      const key = c.row_key ? data?.[c.row_key] ?? originalIndex : originalIndex;
      rowKeys.push(key);
      row.dataset.rowKey = String(key);
      // With a selection a click only selects, and the primary action goes by the keyboard, the menu and, where a pointer is
      // coarse, a visible control at the end of the row; without one a click is the primary action.
      const primaryHere = c.row_primary_action != null;
      let acted = null;
      if (selectionPath !== null) row.setAttribute('aria-selected', 'false');
      if (selectionPath || primaryHere) row.tabIndex = 0;
      row.addEventListener('click', event => {
        if (event.target.closest('button, a, input, select, textarea')) return;
        if (selectionPath !== null) {
          const sel = window.getSelection();
          if (sel && !sel.isCollapsed && el.contains(sel.anchorNode)) return;
          toggle(index);
        } else acted?.primary?.activate(gestureOf(event, acted.primary ? gesturesOf(acted.primary) : ['default']));
      });
      row.addEventListener('keydown', event => {
        if (event.target !== row || !(selectionPath || primaryHere)) return;
        if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
          event.preventDefault();
          const next = dataRows()[index + (event.key === 'ArrowDown' ? 1 : -1)];
          if (next) next.focus();
        } else if (event.key === 'Enter' && primaryHere) {
          event.preventDefault();
          acted.primary.activate('default');
        } else if (event.key === 'Enter' || event.key === ' ') {
          if (!selectionPath) return;
          event.preventDefault();
          toggle(index);
        }
      });
      c.columns.forEach((column, columnIndex) => {
        const cell = row.insertCell();
        cell.dataset.column = column.key;
        cell.dataset.part = 'cell';
        cell.dataset.align = column.align ?? 'start';
        cell.dataset.label = labels[columnIndex] ?? '';
        if (column.monospace) cell.dataset.monospace = 'true';
        const entry = {cell, column, scope, row: data, shown: undefined};
        if (column.level !== undefined) {
          entry.badge = createBadge();
          entry.levelPath = surface.componentPaths.get(id) + '/columns/' + columnIndex + '/level';
          cell.append(entry.badge.node);
        }
        writeCell(entry, false);
        if (entry.reads) timed.push(entry);
        cell.dataset.copy = '';
      });
      if (hasRowActions) acted = setupRow(row, data, originalIndex, key, index, scope);
    });
    keepTime();
    sync();
    if (hasRowActions) queueMicrotask(() => rowConfirmation.reconcile());
    if (focused != null) dataRows().find(row => row.dataset.rowKey === focused)?.focus({preventScroll: true});
  };
  if (selectionPath !== null) bind(c.selection, surface, base, value => { selected = value ?? null; sync(); });
  for (const pointer of expressionPaths(c.columns.flatMap(column => [column.text, column.level]), null)) {
    if (pointer === rowsPath || (rowsPath !== null && pointer.startsWith(rowsPath + '/'))) continue;
    cleanups.push(surface.model.observe(pointer, render));
  }
  if (sortPath !== null) bind(c.sort, surface, base, value => {
    sort = validSort(value);
    render();
  });
  if (Array.isArray(c.rows)) { rows = c.rows; render(); }
  else bind(c.rows, surface, base, value => { rows = value; render(); });
});
