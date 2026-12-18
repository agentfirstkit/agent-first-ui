// Text, shown literally. `heading` makes it a heading of that outline level.
defineComponent('Text', 'view-basic-text', ctx => {
  const {c, el, surface, base, bind} = ctx;
  // The outline level a Markdown after it starts under.
  if ([1,2,3].includes(c.heading)) el.dataset.heading = String(c.heading);
  bind(c.text,surface,base,(value, detail) => {
    const text=value == null ? '' : String(value);
    const node=document.createElement([1,2,3].includes(c.heading) ? `h${c.heading}` : 'p');
    if (c.variant === 'caption') node.setAttribute('data-variant','caption');
    node.textContent=text; presentationTitle(node, detail); el.replaceChildren(node);
  });
});
