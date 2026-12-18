const inventory = afui.connect({onValue(key, state) {
  if (key === 'state' && state) document.getElementById('items').textContent = JSON.stringify(state.items, null, 2);
}});
document.getElementById('next').addEventListener('click', () => {
  inventory.requestFocus({'inspector:item': 'item-next'});
});
