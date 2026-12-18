# Find and host surfaces

Use `afui host list` to inspect live registrations. `--context VALUE` matches
an exact opaque ownership label. Entries include provider identity, UI kind,
subject, ownership, attention/decision facts and optional type declarations.
The declaration names the type/version, state/action/reply schema references
and focus keys. Never infer a type from the provider's process name.

`afui host open SESSION_ID` opens a window onto one running session.
`afui session close SESSION_ID` calls its reserved end endpoint; it ends that
session rather than merely hiding a pane, and its creator gets `Closed`, the
same as when a person closes the window. A list entry disappears when its
announcement ends and releases its lock.

## Host controls

`afui host serve --listen 127.0.0.1:8787 --context PROJECT` exposes discovery,
attention and reverse proxies. It has no window-management page or cards. The
host owns splits, tabs, layout, focus wiring and warnings. Reading the control
root does not display a dashboard. Exact options come from `--help`.

The readiness progress event carries the control capability as `serve_url`.
Keep its trailing slash and append `control`, the one control address, a
WebSocket. Everything else is a request on that connection:

- Connect with `UiControlClient`: sessions and the server's own state arrive as values, with
  each live session's mount credential (expired mounts have none) and its
  type and focus declaration.
- `attend(session_ids)`: report visible surfaces. Being connected and reading
  the table do not attend. Stop attendance on lock/backgrounding.
- `reopen(session_id)`: reopen one expired mount with a new credential.
- `end(session_id)` ends the provider session itself; `snapshot(session_id)`
  returns its snapshot. Neither needs a live mount.

Remove a view's content when its mount disappears or changes. Never leave its
last painted state visible after expiry. Keep the provider process separate
from the view's attention lifetime. Reopening must be an explicit host action.

For native hosts with independent nonpersistent WebView stores per session,
select `--session-origin-ports`. Cookies cross ports in a shared browser store,
so a separate port alone is insufficient. `--session-origin-host HOST` uses
wildcard names instead; each `s-...HOST` name must resolve to this listener.
Path mounts require the host to enforce opaque-origin frame isolation.

AFUI binds a port but does not provide reachability or TLS. Widen binding only
behind an authorized network boundary. A direct `link` redirects to one
provider page and expires as a delivery. `afui host open` opens one session locally.

## Native runtime and authored surfaces

With the `web` feature, `runtime_client::UiRuntimeClient` connects natively;
the client starts no listener and reads no registry.
The page and native renderer consume the same session contract and credentials.
See [surface authoring](surfaces.md) to create a script provider.
