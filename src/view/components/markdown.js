// Markdown: formatted text in a pure subset of CommonMark (R-MARKDOWN-1). Paragraphs, emphasis, inline code, links, lists, quotes,
// code blocks and headings are read; whatever else the text holds (raw HTML, images, tables, strikethrough, bare addresses,
// setext underlines, thematic breaks, references, entities) stays in the text as it was written. The result is built from DOM
// nodes and text nodes, never from markup made out of the text, so no text can introduce an element.

const MD_MAX_DEPTH = 12;
const MD_PUNCTUATION = /[\p{P}\p{S}]/u;
const MD_ASCII_PUNCTUATION = /[!-/:-@[-`{-~]/;
const MD_FENCE = /^ {0,3}(`{3,}|~{3,})(.*)$/;
const MD_HEADING = /^ {0,3}(#{1,6})(?:[ \t]+(.*?))?[ \t]*$/;
const MD_QUOTE = /^ {0,3}>/;
const MD_ITEM = /^( {0,3})([-+*]|\d{1,9}[.)])(?: +|$)/;
const mdIndent = line => line.match(/^ */)[0].length;
const mdBlank = line => /^[ \t]*$/.test(line);
const mdFenceOf = line => {
  const match = MD_FENCE.exec(line);
  return match && !(match[1][0] === '`' && match[2].includes('`')) ? match : null;
};
// What may end a paragraph: a fence, a heading, a quote, a list item that has content, an ordered one only when it counts from 1.
const mdInterrupts = line => {
  if (mdFenceOf(line) || MD_HEADING.test(line) || MD_QUOTE.test(line)) return true;
  const item = MD_ITEM.exec(line);
  return Boolean(item) && line.slice(item[0].length).trim() !== '' && (!/\d/.test(item[2][0]) || parseInt(item[2], 10) === 1);
};

// ---- blocks
function mdBlocks(lines, depth) {
  const blocks = [];
  let at = 0;
  while (at < lines.length) {
    const line = lines[at];
    if (mdBlank(line)) { at++; continue; }
    let match;
    if (depth < MD_MAX_DEPTH && (match = mdFenceOf(line))) {
      const [, fence, info] = match, indent = mdIndent(line), code = [];
      at++;
      for (; at < lines.length; at++) {
        const closing = /^ {0,3}(`+|~+)[ \t]*$/.exec(lines[at]);
        if (closing && closing[1][0] === fence[0] && closing[1].length >= fence.length) { at++; break; }
        code.push(lines[at].replace(new RegExp(`^ {0,${indent}}`), ''));
      }
      blocks.push({t: 'code', text: code.join('\n'), language: info.trim().split(/\s+/)[0] || ''});
    } else if (depth < MD_MAX_DEPTH && (match = MD_HEADING.exec(line))) {
      blocks.push({t: 'h', depth: match[1].length, text: (match[2] ?? '').replace(/(^|[ \t]+)#+[ \t]*$/, '').trim()});
      at++;
    } else if (depth < MD_MAX_DEPTH && MD_QUOTE.test(line)) {
      const inner = [];
      while (at < lines.length) {
        const next = lines[at];
        if (MD_QUOTE.test(next)) inner.push(next.replace(/^ {0,3}> ?/, ''));
        // A line that continues the paragraph the quote is in belongs to the quote without its marker.
        else if (!mdBlank(next) && inner.length && !mdBlank(inner.at(-1)) && !mdFenceOf(inner.at(-1)) && !mdInterrupts(next)) inner.push(next);
        else break;
        at++;
      }
      blocks.push({t: 'quote', blocks: mdBlocks(inner, depth + 1)});
    } else if (depth < MD_MAX_DEPTH && (match = MD_ITEM.exec(line))) {
      const list = mdList(lines, at, match, depth);
      blocks.push(list.block);
      at = list.next;
    } else if (mdIndent(line) >= 4) {
      // Indented code runs to the last indented line, with the blank lines between.
      let end = at;
      for (let probe = at; probe < lines.length && (mdBlank(lines[probe]) || mdIndent(lines[probe]) >= 4); probe++) if (!mdBlank(lines[probe])) end = probe;
      const code = lines.slice(at, end + 1).map(entry => entry.slice(4));
      at = end + 1;
      blocks.push({t: 'code', text: code.join('\n'), language: ''});
    } else {
      const para = [line.trimStart()];
      at++;
      while (at < lines.length && !mdBlank(lines[at]) && (depth >= MD_MAX_DEPTH || !mdInterrupts(lines[at]))) para.push(lines[at++].trimStart());
      blocks.push({t: 'p', text: para.join('\n').trimEnd()});
    }
  }
  return blocks;
}

// The list that starts at `lines[at]`: its items, each a list of blocks, and where the list ends.
function mdList(lines, start, first, depth) {
  const ordered = /\d/.test(first[2][0]), marker = ordered ? first[2].slice(-1) : first[2];
  const items = [];
  let at = start, loose = false;
  while (at < lines.length) {
    const match = MD_ITEM.exec(lines[at]);
    if (!match || (ordered ? !/\d/.test(match[2][0]) || match[2].slice(-1) !== marker : match[2] !== marker)) break;
    const width = match[1].length + match[2].length;
    const spaces = match[0].length - width;
    // Five or more spaces after the marker start code inside the item, and the item's text begins one space after the marker.
    const indent = lines[at].length === match[0].length || spaces > 4 ? width + 1 : width + spaces;
    const body = [lines[at].slice(indent)];
    at++;
    while (at < lines.length) {
      const next = lines[at];
      if (mdBlank(next)) {
        let after = at;
        while (after < lines.length && mdBlank(lines[after])) after++;
        if (after < lines.length && mdIndent(lines[after]) >= indent) { while (at < after) { body.push(''); at++; } continue; }
        break;
      }
      if (mdIndent(next) >= indent) body.push(next.slice(indent));
      else if (!mdBlank(body.at(-1)) && !mdInterrupts(next) && !MD_ITEM.test(next)) body.push(next.trimStart());
      else break;
      at++;
    }
    // A blank line between two things at the item's own level makes the list loose.
    body.forEach((line, index) => { if (line === '' && index + 1 < body.length && mdIndent(body[index + 1]) < 2 && !MD_ITEM.test(body[index + 1])) loose = true; });
    items.push(mdBlocks(body, depth + 1));
    let after = at;
    while (after < lines.length && mdBlank(lines[after])) after++;
    const following = after < lines.length ? MD_ITEM.exec(lines[after]) : null;
    if (after > at && following && (ordered ? /\d/.test(following[2][0]) && following[2].slice(-1) === marker : following[2] === marker)) { loose = true; at = after; }
    else if (after > at) break;
  }
  return {block: {t: 'list', ordered, start: ordered ? parseInt(first[2], 10) : 1, loose, items}, next: at};
}

// ---- inline
// The destination and the title after the `]` of a link, or null when what follows is not an inline link.
function mdLinkTail(text, from) {
  if (text[from] !== '(') return null;
  let at = from + 1;
  const space = () => { while (at < text.length && /[ \t\n]/.test(text[at])) at++; };
  const unescape = () => { if (text[at] === '\\' && MD_ASCII_PUNCTUATION.test(text[at + 1] ?? '')) { at++; } return text[at++]; };
  space();
  let destination = '';
  if (text[at] === '<') {
    at++;
    while (at < text.length && !'<>\n'.includes(text[at])) destination += unescape();
    if (text[at] !== '>') return null;
    at++;
  } else {
    let open = 0;
    while (at < text.length && !/[\s\u0000-\u001f\u007f]/.test(text[at])) {
      if (text[at] === '(') open++;
      else if (text[at] === ')') { if (open === 0) break; open--; }
      destination += unescape();
    }
    if (open !== 0) return null;
  }
  const gap = at;
  space();
  let title = null;
  if (at > gap && '"\'('.includes(text[at] ?? '#')) {
    const closing = text[at] === '(' ? ')' : text[at];
    at++;
    title = '';
    while (at < text.length && text[at] !== closing) title += unescape();
    if (text[at] !== closing) return null;
    at++;
    space();
  }
  return text[at] === ')' ? {destination, title, end: at + 1} : null;
}

// Emphasis by the rules of CommonMark over the delimiter runs `*` and `_` that `mdInline` found.
function mdEmphasis(items) {
  let closer = 0, bottom = {};
  while (closer < items.length) {
    const end = items[closer];
    if (end.t !== 'delim' || !end.canClose || end.length === 0) { closer++; continue; }
    const key = `${end.char}${end.canOpen}${end.original % 3}`;
    let opener = closer - 1;
    for (; opener > (bottom[key] ?? -1); opener--) {
      const start = items[opener];
      if (start.t !== 'delim' || !start.canOpen || start.char !== end.char || start.length === 0) continue;
      const odd = (start.canClose || end.canOpen) && (start.original + end.original) % 3 === 0 && !(start.original % 3 === 0 && end.original % 3 === 0);
      if (!odd) break;
    }
    if (opener <= (bottom[key] ?? -1)) { bottom[key] = closer - 1; closer++; continue; }
    const start = items[opener], use = start.length >= 2 && end.length >= 2 ? 2 : 1;
    start.length -= use;
    end.length -= use;
    items.splice(opener + 1, closer - opener - 1, {t: use === 2 ? 'strong' : 'em', children: items.slice(opener + 1, closer)});
    closer = opener + 2;
    if (end.length === 0) items.splice(closer, 1);
    if (start.length === 0) { items.splice(opener, 1); closer--; }
    bottom = {};
  }
  return items;
}

function mdInline(text) {
  const items = [], openers = [];
  let buffer = '', at = 0;
  const flush = () => { if (buffer) items.push({t: 'text', value: buffer}); buffer = ''; };
  while (at < text.length) {
    const char = text[at];
    if (char === '\\' && at + 1 < text.length && MD_ASCII_PUNCTUATION.test(text[at + 1])) { buffer += text[at + 1]; at += 2; }
    else if (char === '\\' && text[at + 1] === '\n') { flush(); items.push({t: 'break'}); at += 2; }
    else if (char === '\n') {
      const hard = / {2,}$/.test(buffer);
      buffer = buffer.replace(/ +$/, '');
      flush();
      items.push(hard ? {t: 'break'} : {t: 'text', value: ' '});
      at++;
    } else if (char === '`') {
      let run = 1;
      while (text[at + run] === '`') run++;
      let close = at + run, found = -1;
      while (close < text.length) {
        const next = text.indexOf('`', close);
        if (next < 0) break;
        let length = 1;
        while (text[next + length] === '`') length++;
        if (length === run) { found = next; break; }
        close = next + length;
      }
      if (found < 0) { buffer += '`'.repeat(run); at += run; continue; }
      flush();
      let code = text.slice(at + run, found).replace(/\n/g, ' ');
      if (code.startsWith(' ') && code.endsWith(' ') && code.trim() !== '') code = code.slice(1, -1);
      items.push({t: 'code', value: code});
      at = found + run;
    } else if (char === '*' || char === '_') {
      let run = 1;
      while (text[at + run] === char) run++;
      const before = [...text.slice(Math.max(0, at - 2), at)].at(-1) ?? ' ';
      const after = at + run >= text.length ? ' ' : String.fromCodePoint(text.codePointAt(at + run));
      const spaceBefore = /\s/u.test(before), spaceAfter = /\s/u.test(after), punctBefore = MD_PUNCTUATION.test(before), punctAfter = MD_PUNCTUATION.test(after);
      const left = !spaceAfter && (!punctAfter || spaceBefore || punctBefore), right = !spaceBefore && (!punctBefore || spaceAfter || punctAfter);
      flush();
      items.push({t: 'delim', char, length: run, original: run, canOpen: char === '*' ? left : left && (!right || punctBefore), canClose: char === '*' ? right : right && (!left || punctAfter)});
      at += run;
    } else if (char === '!' && text[at + 1] === '[') {
      // An image is not part of the subset: it stays in the text as it was written.
      let depth = 0, close = at + 1;
      for (; close < text.length; close++) {
        if (text[close] === '\\') close++;
        else if (text[close] === '[') depth++;
        else if (text[close] === ']' && --depth === 0) break;
      }
      const tail = close < text.length ? mdLinkTail(text, close + 1) : null;
      if (tail) { buffer += text.slice(at, tail.end); at = tail.end; } else { buffer += '!'; at++; }
    } else if (char === '[') {
      flush();
      const opener = {t: 'open', active: true};
      items.push(opener);
      openers.push(opener);
      at++;
    } else if (char === ']') {
      const opener = openers.pop();
      const tail = opener?.active ? mdLinkTail(text, at + 1) : null;
      if (!tail) {
        // Without an opener that can lead to a link the bracket is only text, and so is the opener.
        if (opener) { opener.t = 'text'; opener.value = '['; }
        buffer += ']';
        at++;
        continue;
      }
      flush();
      const position = items.indexOf(opener);
      const children = mdEmphasis(items.splice(position + 1));
      items.pop();
      items.push({t: 'link', href: tail.destination, title: tail.title, children});
      for (const earlier of openers) earlier.active = false;
      at = tail.end;
    } else { buffer += char; at++; }
  }
  flush();
  for (const item of items) if (item.t === 'open') { item.t = 'text'; item.value = '['; }
  return mdEmphasis(items);
}

// ---- drawing
function mdDraw(items, parent, links) {
  for (const item of items) {
    if (item.t === 'text') parent.append(document.createTextNode(item.value));
    else if (item.t === 'delim') parent.append(document.createTextNode(item.char.repeat(item.length)));
    else if (item.t === 'open') parent.append(document.createTextNode('['));
    else if (item.t === 'break') parent.append(document.createElement('br'));
    else if (item.t === 'code') { const code = document.createElement('code'); code.textContent = item.value; parent.append(code); }
    else if (item.t === 'link') {
      const node = links(item);
      mdDraw(item.children, node, links);
      parent.append(node);
    } else {
      const node = document.createElement(item.t);
      mdDraw(item.children, node, links);
      parent.append(node);
    }
  }
}
function mdDrawBlocks(blocks, parent, hooks, tight = false) {
  for (const block of blocks) {
    if (block.t === 'p') {
      const node = tight ? parent : document.createElement('p');
      mdDraw(mdInline(block.text), node, hooks.link);
      if (!tight) parent.append(node);
    } else if (block.t === 'h') {
      const level = hooks.level(block.depth), node = document.createElement(`h${level}`);
      mdDraw(mdInline(block.text), node, hooks.link);
      parent.append(node);
    } else if (block.t === 'code') {
      const pre = document.createElement('pre'), code = document.createElement('code');
      code.textContent = block.text;
      if (block.language) code.dataset.language = block.language;
      pre.append(code);
      parent.append(pre);
    } else if (block.t === 'quote') {
      const node = document.createElement('blockquote');
      mdDrawBlocks(block.blocks, node, hooks);
      parent.append(node);
    } else {
      const node = document.createElement(block.ordered ? 'ol' : 'ul');
      if (block.ordered && block.start !== 1) node.setAttribute('start', String(block.start));
      for (const item of block.items) {
        const entry = document.createElement('li');
        mdDrawBlocks(item, entry, hooks, !block.loose);
        node.append(entry);
      }
      parent.append(node);
    }
  }
}

// The level a heading of the text starts under: that of the nearest heading before it that holds it (the title of the Section it
// is in, or a Text heading before it among the things it is among), or the panel's own title, which is level 1. Read where the
// component is, so it is only known once the component is in the page.
function markdownOutline(el) {
  for (let node = el; node && node.tagName !== 'VIEW-PANEL'; node = node.parentElement) {
    for (let before = node.previousElementSibling; before; before = before.previousElementSibling) {
      if (before.dataset.viewComponent === 'Text' && before.dataset.heading) return Number(before.dataset.heading);
    }
    const parent = node.parentElement;
    if (parent?.dataset.viewComponent === 'Section' && node.dataset.part === 'body') return 2;
  }
  return 1;
}

defineComponent('Markdown', 'view-markdown', ctx => {
  const {c, el, id, surface, base, bind} = ctx;
  const at = placeOf(surface, id);
  let source = '', outline = 0;
  // Faults are told once the component is where the person sees it, since only then is the level of its headings known.
  const draw = quiet => {
    outline = markdownOutline(el);
    const fragment = document.createDocumentFragment();
    mdDrawBlocks(mdBlocks(source.replace(/\r\n?/g, '\n').replace(/^\t+/gm, tabs => '    '.repeat(tabs.length)).split('\n'), 0), fragment, {
      level: depth => {
        if (outline + depth > 6 && !quiet) reportComponentFault(at, 'heading', 'view_markdown_heading_clamped', 'A heading is deeper than the outline goes, and is shown at its deepest level');
        return Math.min(outline + depth, 6);
      },
      link: link => {
        const target = linkTarget(link.href);
        if (!target) {
          if (link.href !== '' && !quiet) reportComponentFault(at, link.href, 'view_link_url_refused', 'A link is followed only to an http, https or mailto address');
          return document.createElement('span');
        }
        const anchor = document.createElement('a');
        anchor.href = target;
        anchor.target = '_blank';
        anchor.rel = 'noopener noreferrer';
        if (link.title) anchor.title = link.title;
        attachLinkMenu(anchor);
        return anchor;
      },
    });
    el.replaceChildren(fragment);
  };
  bind(c.text, surface, base, value => { source = value == null ? '' : String(value); draw(!el.isConnected); });
  queueMicrotask(() => { if (el.isConnected) draw(false); });
});
