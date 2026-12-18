# Control protocol `afui.control.v1`

This is the protocol between a session server (`afui host serve`, or a
`SessionServer` in a program) and the hosts connected to it: which sessions the
server shows and in what state, a person's attendance, and the requests that
reopen a view, end a session or take its snapshot. `control.proto` beside this
file gives the shape of every message. See [wire samples](samples/) for binary
payloads and their decoded values.

## Where it runs

A host opens the control connection at `{access_url}control` of the server's
entry URL. It is a connection of the session protocol
(`../afui-session-v2/session.md`) in the host role, and every message of this
protocol travels as the binary payload of a session protocol frame:

| Message | Carried as |
| --- | --- |
| `Published` with `session` | one value per listed session, for every host; cleared when the session ends |
| `Published` with `server` | the server's own value, for every host |
| `Attend` | a message, host to server |
| `Request` | a request, host to server |
| `Reply` | the answer to that request |

Each value key is opaque and unique on the connection. Use the `Published`
payload to distinguish session and server values. A countdown's
`expires_at_epoch_ms` is part of the `expiring` state. The server publishes a
value again only when it changes. It ignores countdown drift under one second.

A `Mount` carries a credential in `mount_secret` and, for a per-port origin,
the port in `mount_port`. A session with a lapsed mount has no `Mount`.
`Reopened` returns the fresh `Mount`.

## Requests

A request is answered once, after the server has published what it found in
the registry, so a host that reads its values after the answer is not reading
anything older.

- `reopen` mounts a lapsed view again with a fresh credential and answers
  `Reopened` with it; `ui_control_no_lapse` when there is no lapse to clear.
- `end` forwards the end of the session and answers `Ended`.
- `snapshot` forwards the snapshot request and answers the session's
  `Snapshot`; `ui_control_upstream_failed` when the session answered with
  something that is not one.

A session the server does not show is `ui_control_session_unknown`; one that did
not answer within five seconds is `ui_control_timeout`; one that could not be
reached is `ui_control_upstream_failed`. A request that is not a `Request` is
`ui_protocol_invalid`. A reply the host cannot read, because it is malformed
or not one the host knows, is `ui_control_reply_invalid`.
