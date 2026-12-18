// Test-only, single-pane host. Production AFUI supplies no window manager.
const card = document.querySelector('.card');
const notice = document.querySelector('#page-notice');
const reopen = document.querySelector('[data-act=reopen]');
let surface = null;
let refreshing = false;
async function attend() {
  if (document.visibilityState !== 'visible') return;
  await fetch('attention', {method:'POST', headers:{'Content-Type':'application/json'},
    body:JSON.stringify({sessions: surface?.proxy_url_secret ? [surface.session_id] : []})});
}
async function refresh() {
  if (refreshing) return;
  refreshing = true;
  try {
    const data = await (await fetch('sessions', {cache:'no-store'})).json();
    surface = data.sessions[0];
    const state = data.page.state;
    notice.dataset.state = state;
    notice.textContent = state === 'expiring' ? 'View expires soon' : state === 'unattended' ? 'View unattended' : '';
    notice.hidden = state === 'live';
    if (!surface) { card.querySelector('iframe')?.remove(); return; }
    card.querySelector('.provider').textContent = surface.provider_slug;
    reopen.hidden = surface.state !== 'dead';
    let frame = card.querySelector('iframe');
    if (!surface.proxy_url_secret) frame?.remove();
    else if (!frame || frame.src !== surface.proxy_url_secret) {
      frame?.remove();
      frame = document.createElement('iframe');
      frame.sandbox = 'allow-scripts allow-forms allow-popups allow-popups-to-escape-sandbox';
      frame.src = surface.proxy_url_secret;
      card.append(frame);
    }
  } finally { refreshing = false; }
}
reopen.addEventListener('click', async () => {
  await fetch(`sessions/${encodeURIComponent(surface.session_id)}/reopen`, {method:'POST'});
  await refresh();
});
document.addEventListener('visibilitychange', attend);
(async () => { await attend(); await refresh(); })();
setInterval(refresh, 250);
setInterval(attend, 250);
