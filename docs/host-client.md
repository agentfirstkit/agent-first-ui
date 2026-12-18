# Native host client boundaries

The `web` feature of the crate exposes `UiSessionIsolation`,
`resolve_session_mount` and `session_mount_url` for a native viewer that
consumes a session host. The functions parse and build URLs; the viewer keeps
its own HTTP client and owns no listener.

Use `session_control_url` with `UiSessionControl::End` or
`UiSessionControl::Snapshot` when a host already has a session access URL.
Send a POST to the returned address. The session path and query credential
stay on the same origin. The caller owns the HTTP client and authorization
to use that session.

Take the isolation from `UiControlClient::server()`. Spell each live
session's address from its `UiControlMount` against the
authenticated host URL with `session_mount_url`, which applies the same checks
as `resolve_session_mount`. Refusal is `None`; do not substitute the original
address or open a different origin as a fallback. The result remains a
credential, so keep it out of ordinary lists, logs and diagnostics.
The `Expiring { expires_at_epoch_ms }` branch of the session or server state
carries its countdown deadline.

The shared validator checks:

- `opaque-origin`: the same host, port and scheme, with a `/s/<credential>/` path.
- `own-origin`: one `s-<credential>` label below the host, the same port/scheme,
  and the origin's root path.
- `port-origin`: the same host on a distinct explicit HTTP port and a
  `/<credential>/` path.

Only HTTP and HTTPS host URLs are accepted. All shapes refuse URL userinfo,
queries and fragments on the host and mount. Credential syntax is
checked rather than accepted as an arbitrary path. This is addressing
validation, not authentication or a replacement for attention/reopen handling.

A native viewer using `port-origin` must still create one independent
nonpersistent browser data store for each mounted session. Cookies are scoped
by host rather than port; separate ports alone cannot provide that boundary.
Opening a replacement mount creates a fresh store. Leaving the view stops its
attention and discards its painted content; it does not end the provider.

Native content zoom belongs to the browser engine's page-zoom API. Do not
rewrite provider CSS/JavaScript, scale a screenshot or alter CSP to implement
host controls. Domain actions, byte bodies and change notifications continue
through the same session runtime in every delivery shape.

## What a native viewer tells and answers

A native viewer connects with
`UiRuntimeClient::connect_with_options(access_url, participant_id, role, options)`
with the hello in `UiRuntimeConnectOptions::hello`. `role` is
`UiParticipantRole::Viewer { panel, locale, implements }` for a connection that draws a panel (`None` for the
declaration's default), in the person's `locale`, a BCP 47 tag the renderer formats numbers,
dates and plurals in, and `UiParticipantRole::Host(UiHostOffer)` only for the connection that
answers host requests: a connection that draws a session is not the one that answers for
it, and a native host that does both holds two connections under two identities. The `ClientHello` holds the self-reported `caller` kind and optional Provider `content`.
The runtime reads no content fields. Keep one identity per participant: a second connection under
the same identity replaces the first, which is closed with reason `ui_participant_replaced` and
does not reconnect. An identity belongs to one renderer: when a host hands a session to
another renderer (a native view that cannot draw it, the session's web page instead), the
other renderer is a new viewer under a new identity and starts from the Provider's own
state, and what the first one had typed leaves with it.

`subscribe_metadata()` yields what the session says of itself once the welcome arrives. Its
`declaration.requires` names the version and extensions a renderer must implement.
For a View session, `view.labels` carries the Provider's words by catalog label key. A native renderer
shows them in place of its own defaults, so every renderer of the session says the same
words; for a key not there it shows its own default, in its own locale.

A connection that draws a view session sets the viewer role’s `implements` to
the `UiContract` it implements and may name the panel it mounts. A host connection has no renderer contract.
The runtime checks the panel and offered contract before listing the viewer and requires
an implementation for every View viewer. A refusal closes the connection: the client closes with `ConnectionState::Closed(error)`, whose
`UiFailure::code` is the refusal's code and whose `details` say what the session
required and what is lacking. It does not reconnect. The same requirement is in `declaration.requires` on the session’s
listing entry, readable before connecting, so a host that cannot draw a session can open its
web page without connecting first.

The Provider may ask the participant something. `subscribe_events()` yields each one
as `ClientEvent::Request { request_id, payload }`, and `RequestCancelled` when
the Provider withdraws it. `progress_request(request_id, payload)` reports
progress and `finish_request(request_id, result)` answers it once, with a value
or a failure. A request the Provider has
not seen answered is delivered again after a reconnect, so answer by
`request_id`. Event sequence numbers are not contiguous for one participant, because
events addressed to others are skipped; only a number at or below one already
seen is ignored. When the session started over instead (the welcome says
`restarted` after an earlier one), every request open at this end, asked or
being answered, ends: the client's own fail with `ui_request_interrupted`, the
Provider's are withdrawn with `RequestCancelled`, and none is sent again.

## What a native host answers

A host is the application that owns a session's place on screen. It declares
the host methods it answers in its role, `UiParticipantRole::Host(offer)` with
`UiHostOffer::default().with_focus(dispositions).with_open_external()`.
The focus offer names the dispositions it supports for each key. A method is a field of the session protocol's
`HostMethod`; its body is that field's message and its answer the field of the
same name in `HostResult`. A request for a method no listed host offers ends at
its asker with `ui_request_unsupported`, so a host declares exactly what it
handles.

`subscribe_host_requests()` holds the requests the host has not answered, each
a `HostRequest { request_id, method }` (`wire::host_method::Method::Focus`,
`OpenExternal`, ...). Answer each once with
`answer_host_request(request_id, Ok(wire::HostResult::focus(accepted)))`,
`Ok(wire::HostResult::open_external())`, or an error, which reaches the asker in
the session's one error shape. A request leaves the list when it is answered,
when its asker withdraws it, and when its asker started over. Supporting a new
method is one more arm in that match.

The lifecycle is the one every request has. The runtime hands a request to the
host on the host's ordered path under an id of its own, so a reconnect of the
same host instance delivers it once and keeps it open: answer it after the
reconnect as before. A host that starts over — a new instance after a crash or
a restart — is never handed the requests its old instance held; they end at
their askers with `ui_request_interrupted`. A link the old instance opened is
therefore not opened again, and the asker decides whether to ask anew.
`open_external` asks for a plain `http`/`https` URL; check it again before
handing it to a browser, never through a shell.

## Reading selected content

With `web`, keep the `UiBytesOffer` returned by `offer_bytes`
while a value refers to its content. Dropping the handle withdraws the
reference and interrupts pending reads. A viewer can offer an open file
or memory directly. For a fixed-size object held elsewhere, use
`UiBytesSource::ranges(length, read)`. The callback receives an absolute
offset and a positive byte limit bounded by the remaining length. It
may return a short nonempty chunk. Independent reads can overlap and a
cancelled read can drop its future. No callback runs at the end of the object.

Use `UiBytesSource::open` to obtain a `UiBytesReader` when serving those
same sources over another transport. The reader exposes the known length
and checks range results without requiring a listener or a public URL.

## Streams supplied by a supervisor

With the `web` feature, a provider can attach to a `UiMount` and serve
its router over a connected stream. A local supervisor can create Unix
socket pairs and give each process one end. No process needs to bind a TCP
port. The mount URL supplies the logical authority and the credential path.
The client dialer receives only the origin. It must route the expected origin
to the correct provider and reject other origins.

Serve each stream as an HTTP connection with upgrades enabled. A runtime
client may need multiple streams, including a separate byte transfer
connection. Reconnection requires a fresh stream. A single inherited
descriptor is sufficient only for one connection. The supervisor owns
descriptor delivery, lifetime and replacement. Credentials and session
authorization still apply on every stream.

The caller can deliver the active session's access URL privately without
polling the registry. Attaching still announces the session. Use a private
registry directory for sessions whose logical authority is meaningful only
to the supervisor. A browser needs a reachable origin or a separate web
adapter.

The Unix test in `tests/transport.rs` exercises message delivery and a range
read over two connected socket pairs. It emulates the handoff in one
process. It does not implement process launch or descriptor passing.

`transport::Listener` yields a stream and its actual connection metadata.
Leave `peer_addr` empty for transports without an IP peer. A listener
returned by `ListenerFactory::bind` additionally implements `IpListener`
and reports the reserved address.

For a private view, configure `SessionServer::unbound().with_resolver(policy)`
with the sessions directory, filter and attention policy. Use
`SessionResolver::from_env()?` for launcher-selected Unix endpoints,
`with_local(host)` for the owning `UiHost::in_process()` and
`with_external(dialer)` only at an approved network boundary. A context
label alone conveys no authorization.

Call `on_streams("console.invalid", listener, transport::memory_channel)`.
Keep `entrances()`, pass `access_url()` and the control dialer to
`UiControlClient::connect_with_dialer`, and drive `run` until shutdown.
The control listener handles control traffic. Each mount gets its own
logical port and stream pair. Supply a channel factory to choose the medium.
Use `SessionEntrances::dialer` with a snapshot credential or
`registration(&entry).await?` after authorizing the registration. Preserve
the mount authority in HTTP Host and use a separate ephemeral browser store
per mount. Replacement, expiry and shutdown invalidate old entrances.
For direct sessions use the resolved dialer for runtime reconnects, byte
reads, and `transport::close_session`.
