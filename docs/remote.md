# Remote surfaces and host controls

AFUI serves authenticated discovery, attention and isolated reverse proxies.
The host owns the window, layout and warnings. There is no AFUI dashboard,
card page, shell asset route or frontend override for window management.
`GET` on a registry-backed control root returns `404`. A direct link instead
redirects to its sole provider page. `afui host open` still opens one session
in a standalone window.

## Attention policy

By default a page waits for an answer, withdrawal, or the owning process to end.
The global AFUI config uses `attention.idle_timeout_s` (default 0) and
`attention.grace_period_s` (default 300). The file is
`~/Library/Application Support/afui/config.json` on macOS,
`$XDG_CONFIG_HOME/afui/config.json` on Linux (or `~/.config/afui/config.json`),
and `%APPDATA%\afui\config.json` on Windows. The launch file’s `config_directory_path` replaces the
parent directory. Zero idle disables expiry; zero grace removes the warning.
CLI `--idle-minutes` and `--grace-minutes` override one shared server's policy;
direct delivery uses the global policy.

Hosts report attendance for visible surfaces and stop on backgrounding or
lock. Traffic through a mount also counts; being connected and reading the table do not. After
the warning, AFUI revokes mount credentials and closes established streams.
The host removes the content rather than retaining a stale screen.
Registry-backed sessions remain running and listed. Attendance resumes the
control view, while each lapsed mount requires explicit reopening. A direct
link ends with `Expired` instead.

## A host's own client

A host may run `SessionServer::new(listen).with_resolver(policy).with_context_filter(tag)`, hand its
client `ServedSessions::access_url()`, and use the control connection. `afui host serve --context <VALUE>` is the CLI equivalent.
The filter follows the registry, matches the complete opaque `context` string,
and excludes unlabelled sessions. Omitting it exposes the whole live registry.
A label is routing metadata, with the same local registry access threshold as
any other session; it does not add host authorization or a delivery mode.

The entry URL includes a bearer credential and a trailing slash. Append the
paths below to it without discarding that path. The URL remains usable until
the shared server exits, even after attendance lapses. Native clients can omit
`Origin`. If present, it must equal `http://<Host>` or `https://<Host>`, including
any port; `null` and foreign origins receive `403`. This check applies to the
upgrade of the control connection. Keep the original `Host` when putting a TLS terminator in front.

### Rust transport composition

Use `transport::Dialer` to map logical origins to asynchronous byte streams.
The dialer receives a `&url::Origin` containing the logical scheme, host and
port. Paths, queries and session credentials stay with the HTTP client.
Pass it to `UiRuntimeClient::connect_with_dialer` or
`UiControlClient::connect_with_dialer`. The runtime uses that dialer for its
main connection, bytes connection and retries. A local policy refusal ends
the connection attempt permanently. Transient failures on the main connection
retry with backoff. Use `retarget_with_dialer` to replace the endpoint and
connection policy together while retaining the participant and its resume state.

Use `transport::ListenerFactory` to reserve addresses synchronously and yield
asynchronously prepared streams. Set the upstream policy with `with_resolver` and the listener factory on
`SessionServer::with_transport`. The same factory binds dynamic origin ports
before AFUI publishes them. `UiHost::bind_with_listener` accepts a factory for
a Provider host. The API command can use `run_api_serve_with_listener`.
Accepted streams can supply opaque `transport::ConnectionInfo` metadata
available in local HTTP request extensions.

By default AFUI uses TCP. The default dialer rejects secure URL schemes
before opening a stream. A custom carrier can secure a logical HTTP origin.
The HTTP request keeps its logical Host, Origin and access credential. Both
ends must agree on the carrier before opening the connection. Browser pages
use the browser's HTTP and WebSocket stacks and can use a browser-trusted TLS
entry point.

### Read the current sessions

`UiControlClient::sessions()` and `subscribe_sessions()` give the table; there is
no AFDATA event envelope on the connection. These are all the fields a session
carries, in session id order:

| Field | Type / presence | Meaning |
| --- | --- | --- |
| `session_id` | string | Stable registered session identity |
| `provider_slug` | string | Provider identity |
| `ui_kind_slug` | string | Provider's UI kind |
| `declaration` | object, optional | Type name, version, schema references, and declared focus read/request keys |
| `subject` | string, optional | Provider's own description |
| `context` | string, optional | Opaque non-secret launcher label; AFUI does not parse it |
| `waits_for_decision` | boolean | Whether a person is being waited on |
| `state` | `Live`, `Expiring { expires_at_epoch_ms }` or `Dead` (this mount lapsed) | This mount's clock |
| `mount` | credential and optional port, absent while `Dead` | The mount's own credential; the port only with `port-origin` |

`UiControlClient::server()` and `subscribe_server()` give the server's own state:

| Field | Type / presence | Meaning |
| --- | --- | --- |
| `state` | `Live`, `Expiring { expires_at_epoch_ms }` or `Unattended` | The server's clock |
| `isolation` | `Opaque` for path mounts, `Host` with a session origin host, `Port` for isolated native stores | Which boundary keeps frames apart |

Spell each live address with `session_mount_url` against the entry URL and
load it in the client's session view; preserve the isolation. Do not print or
persist these credentials. The upstream `access_url_secret` and local
`window_url_secret` never cross the connection. Keep a live view in place while
its mount is unchanged. Remove its content when the mount disappears;
retaining the last screen would defeat expiry. Ignore additive fields; use these
documented state values as the current contract. A registry failure leaves the
last published table in place rather than publishing an empty one.

### Native hosts without a page or wildcard DNS

`SessionServer::with_session_origin_ports()` and CLI `--session-origin-ports`
select `port-origin`. This shape requires a separate non-persistent browser
**data store for every session**, with a separate WebView. Destroy that view
and store whenever its mount address changes or disappears. Browser pages and
shared browser profiles are unsupported: cookies in a shared store are visible
across ports even though localStorage, documents and fetch obey origin boundaries.
This is a documented boundary, not a switch to disable the path sandbox.
The builder and CLI reject combining this option with `--session-origin-host`.

The control connection has these additional rules:

- `access_url` remains `http://<advertised-host>:<control-port>/<entry-credential>/`.
  The control connection is the WebSocket at `{access_url}control`; the root
  GET has no page. Every other route under the entry credential is `404`.
- The server's `Published.server` reports port isolation. Each live
  session's `mount` carries `mount_secret` and `mount_port`; the mount address is
  `http://<advertised-host>:<mount-port>/<mount-credential>/`, spelled by
  `session_mount_url`. It is absolute, credential-bearing, and ends in a slash.
  The mount credential is independent of the entry and upstream credentials.
  Expired mounts have none.
- Each mount listener binds the control listener's IP with OS-assigned port `0`.
  The advertised hostname is retained, while any advertised control port is
  replaced by the actual mount port. No port range, DNS, TLS, forwarding or
  transport is configured here. The client must be able to reach these ports.
- A child listener accepts only its own exact Host and credential path; it does
  not expose another mount or control route. Wrong Host/path is `404`.
  Native requests may omit Origin. A supplied Origin must match that listener's
  authority, including port, with HTTP or HTTPS; foreign or `null` origins are `403`.
- Responses preserve the Provider's CSP except the existing frame ancestry
  rewrite to `frame-ancestors 'self'`. The control page is a different origin
  and cannot frame it. No AFUI sandbox policy is added; a Provider's own sandbox
  remains effective. `Referrer-Policy: no-referrer` remains enforced. The proxy
  strips browser Cookie in requests and keeps upstream Set-Cookie in a private
  per-mount jar, never in the browser, just as in the other shapes.
- Mount traffic and explicit attendance share the existing page/mount clocks.
  Being connected does not attend. Reopen requires an explicit request and
  allocates a fresh credential/listener. A 250 ms reconciliation loop withdraws
  ended or lapsed mounts, interrupts their streams and releases their ports,
  whether or not a host is connected. Shutdown revokes every mount and aborts child listeners.
  The OS may reuse a released port; a previous credential never opens the new
  mount. The host must discard the previous data store rather than reuse it.
  Listener allocation/serving failures are errors, not a fallback to path mode.

### The control connection

`UiControlClient::connect(access_url, host_id)` opens the control connection at
`{access_url}control`. It uses the session protocol, directly or inside a
protected link, and carries [control protocol](../spec/afui-control-v1/control.md)
messages for native hosts and their test fixtures. The endpoint returns `403`
for a foreign or `null` `Origin`, and `404` for an absent or incorrect entry credential.

The server publishes `Published` values to every host, using opaque keys:

- `subscribe_sessions()` is the table of sessions the server shows, one value per
  session, with its state (`Live`, `Expiring { expires_at_epoch_ms }`, `Dead`)
  and, until it lapses, the mount's
  credential and port. A session that ends disappears. The server follows the
  registry every 250 ms while a host is connected, so sessions appearing,
  warning, lapsing and ending are pushed rather than polled for. A host that
  connects late is told the same expiry as one that connected first.
- `subscribe_server()` is the server's own clock: `Live`, `Expiring` with its end,
  or `Unattended`, and which isolation shape frames are built for.

Build a mount's address with `session_mount_url(base, isolation, mount_secret,
mount_port)`; `None` means the credential would leave the declared boundary and
nothing is opened.

### State that a person is attending

`UiControlClient::attend(session_ids)` is one claim that a person is attending
those sessions. Send it immediately when the host becomes visible, then while
visible and attending the named views. Stop on backgrounding, device lock, or
when no person is attending. It renews the server's clock; only the named live
mounts have their own clocks renewed. Unknown ids are ignored. Being connected,
reading the table and asking for a snapshot are not attendance.

Read the resolved policy from `ServedSessions::attention_policy()`; the CLI
reports `idle_timeout_s` and `grace_period_s` in its serving progress event.
With expiry enabled, use a heartbeat interval of
`min(30 seconds, idle_timeout / 3)` (preserving subsecond precision for short
test policies). With expiry disabled, 30 seconds while visible is sufficient. Send
immediately on return and on an explicit keep-open action; grace time is
warning, not extra idle time to spend. The interval is the caller's: the client
sends once per call.

A malformed claim still renews the server but names no mounts. A heartbeat can
resume an unattended shared page, but cannot revive old mounts: the host must
explicitly reopen each one. Newly arriving sessions can mount automatically
after attendance resumes.

### Reopen a view, end its session, take its snapshot

Each is a request on the control connection, answered once. The server looks at
the registry first and publishes what it found before it answers, so a host that
reads its table after an answer is not reading anything older.

- `reopen(session_id)` clears a remembered lapse and returns the fresh mount
  credential and port. `ui_control_no_lapse` when there is no lapse to clear. A
  revoked address never becomes valid again. Reopening resumes server
  attendance.
- `end(session_id)` forwards AFUI's reserved end request to that session. The
  owner receives `Closed`, which supplies no decision; upstream owners retain
  their own ending contract. Acceptance is not evidence that the owner has
  already finished withdrawing its registry entry: wait for the session to
  disappear from the table.
- `snapshot(session_id)` forwards the reserved snapshot request and returns the
  session's `UiSnapshot`, up to what one control message can carry.

Ending and snapshot need no live mount: for a lapsed view the session's own
address in the registry is reached directly, and neither renews any clock. Each
has a five-second total budget (`ui_control_timeout`); an upstream that is
unreachable or answers with a failure is `ui_control_upstream_failed`. A session
this server does not show, including one the context filter hides, is
`ui_control_session_unknown`.

Session proxy requests retain the header allowlist, private cookie jars, origin
isolation, and attention-driven stream revocation described below. A host uses
this interface as it stands; there is no second host-only control API. Direct
single-use `link` pages use the same live routes, but terminal expiry invalidates
their entry and returns `410` for control requests instead of the shared page's
persistent `unattended` view.

## What the proxy forwards and holds

In the default opaque-origin mode, a sandboxed page's `connect-src 'self'`
can be refused by WebKit even when its runtime connection works. The proxy
replaces that connection source with explicit HTTP and WebSocket sources for
the public authority and this mount's path; their secure upgrades work behind
a TLS terminator. A `default-src 'self'` fallback gets an explicit `connect-src`
without changing other resource directives. Explicit external connection
sources and `connect-src 'none'` remain as declared. The iframe and response
sandboxes remain in place, and no sibling mount is added to those sources.

The proxy is **not a transport**: it binds a port, and
crossing anything to reach that port is WireGuard, Tailscale, an SSH tunnel, or
a TLS reverse proxy, which already exist and are better at it. And it does not
hand its own credential to anything it frames: each Provider UI is reached by a
separate mount credential governed by the remote attention policy, on an origin
that is not the page's, and requests are forwarded upstream through a header
allowlist that has no line for a `Cookie`, an `Authorization`, an `Origin`, or a
`Referer`.

A TLS terminator in front has to pass the original `Host` through (nginx needs an
explicit `proxy_set_header Host $host`). Every request to the listener, the
control connection included, is checked by comparing its `Origin` with `Host`,
so a rewritten `Host` gets the control upgrade answered `403`.

Cookies still work, because a Provider that identifies a visitor by one — a VNC
takeover panel, say — would otherwise be unproxyable. They are simply held here
rather than by the browser: each proxied session gets a jar of its own, and what
is in it goes to that session and nowhere else. The same goes for an upgraded
connection: a WebSocket is relayed once both ends have agreed to switch, which is
what a remote framebuffer needs and what nothing above it can see anyway.

Each jar holds at most 256 cookie names. Updating or deleting an existing name
still works at capacity, and a cookie lives at most 400 days whatever its
`Max-Age` asks.

Reaching the Provider — the connection and the HTTP handshake — has a five-second
budget, after which the page gets `502`. Once the request is delivered there is
no clock: a route that takes a minute to answer works remotely as it does in a
window, and a streaming body has no total duration limit. The wait ends when the
browser stops waiting, which closes the connection to the Provider too, or when
the remote mount's attention and revocation rules end the session.

Every proxied response carries `Referrer-Policy: no-referrer`, so a Provider
page that loads something from elsewhere does not tell that site which session
address it came from. Every Content Security Policy the Provider sent, report-only
ones included, keeps its directives except `frame-ancestors`, which is rewritten
— or added — to name this page; a Provider that limited framing only with
`X-Frame-Options`, which cannot name a page, gets that same `frame-ancestors`
in its place. On a session's own origin the value includes `'self'` too, so a
Provider UI that frames its own pages still can. A Provider that limited framing
in neither way gets no `frame-ancestors` added, for the same reason: frames it
nests inside itself keep loading.
`Service-Worker-Allowed` is dropped, because widening a worker's scope past its
own path would, on a shared origin, reach every session. A request path with a
`.` or `..` segment, raw or percent-encoded, is answered `404` rather than
forwarded: a browser resolves those before it asks, and an upstream resolving
one after the proxy joined it onto its base would answer outside that base. A
redirect that stays on the session drops the query the upstream was announced
with — a handoff credential, say — so it never lands in the address bar or
history; the proxy adds it back on the next request anyway.

A host may offer to open a session separately when its isolation boundary
allows it. Path mounts stay opaque: the proxied response carries `sandbox
allow-scripts allow-forms allow-popups allow-popups-to-escape-sandbox` as its
own policy header, so opening that address by hand does not grant storage or
access to the host origin. Provider policies can narrow this but never widen
it. Hostname-isolated mounts can have their own storage; per-port native mounts
still require independent nonpersistent data stores.

Popups are the one thing the sandbox lets out, and they leave it: a link a
framed page opens with `runtime.openExternal` becomes an ordinary tab of the
person's browser rather than a copy of the frame, which is what makes
`openExternal` work inside a framed session at all. Top navigation, pointer
lock and modal dialogs stay denied.

## One origin per session, when a framed UI needs storage

By default every session is a path on the one origin this listener owns, and the
frames are sandboxed into an *opaque* origin — which is what isolates them from
each other and from the host's own page, and also what denies them `localStorage`. A
third-party client that reads storage without guarding it therefore refuses to
load, and a remote-framebuffer client is quite likely to do exactly that in
several places at once.

`--session-origin-host <HOST>` moves the isolation onto a boundary the browser
draws anyway. Each session becomes `s-<credential>.<HOST>`, an origin of its own,
so the frame can be same-origin with itself and keeps its storage while still
being unable to reach the host's page or any other session. The control entry
is served on `<HOST>` and nothing else answers there.

```bash
afui host serve --listen 127.0.0.1:8787 --session-origin-host localhost
```

`localhost` costs nothing: Chrome, Firefox and Safari all resolve `*.localhost`
to this machine with no DNS entry at all. Any other host is a real deployment and
needs what one always does: a wildcard record for `*.<HOST>` pointing here and,
behind TLS, a certificate that covers `*.<HOST>`. The control
entry must then be reached at exactly `<HOST>`; a request arriving under any
other name is refused.

The host controls and proxy belong to the `web` feature and are also
used by direct link delivery.
