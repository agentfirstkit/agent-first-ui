# Agent-First UI

When an agent needs a person, AFUI gives it a place to put them: an interface the agent describes by meaning — questions, choices, forms, tables, actions — never by markup or styling, drawn by a renderer that owns the look, in an isolated session where both sides act and see each other's changes live, for as long as the work lasts.

> **Ask your agent:** "Show me that in a window and wait for my answer before you continue."

## Ask a question without building a page

The standard question template comes with `afui`. `afui show ask` puts questions with suggested answers in front of a person and
returns one structured result, with room for their own words — no Provider or
HTML needed. `afui show view` draws view messages you write yourself the same
way. See [Show a person a page](docs/show.md).

## The problem: an agent that needs you has nowhere to put you

An agent can ask a question in chat. What it cannot do in chat is show you
twelve drafts and let you approve four, put a diff in front of you, stream live
service state while you issue an inspection command, or hand you a form that
validates as you type. So the moment a task needs something shaped like a page,
the agent either flattens it into text or invents a web server — a port, a token,
a browser tab left open, and no reliable way to know when that interaction
ended.

AFUI is that missing step: one person, one interface, one bounded lifetime. A
Provider may use only the terminal outcome, or attach the typed session runtime
for retained state, calls, progress, ordered events, and managed byte bodies.

## What AFUI owns, and what stays yours

You describe the interface — as View messages that AFUI's renderer draws, or as
your own Axum `Router` when the work needs a page of its own — and decide what a
finished interaction means. AFUI brings the mechanics nobody wants to write
twice:

- a revocable access credential, and the decision of when it lapses;
- secure response headers, exact-origin and exact-host checks;
- an isolated desktop window with non-persistent web data — never your browser,
  never your cookies;
- one versioned live runtime with AFUI-owned correlation, reconnect, replay,
  cancellation, bounds, and retained latest state;
- cleanup, and a typed outcome: `Completed(T)`, `Closed`, or `Expired`.

A session carries stable `provider_slug`, `ui_kind_slug`, and `session_id`, so several
interfaces can be open at once and each remains bound to the process that owns
it.

AFUI never interprets what you put on the page. It does not know what a case,
an invoice, or a query is.

## How a session reaches a person

A **window** is the common one: AFUI opens it, the person acts, the call
returns their answer. A window bounds its own session — someone who leaves it
open all afternoon is still using it — so a window credential does not expire.
It ends when a handler completes it or the person closes the window.

A **link** is for when the person is not at this machine. AFUI keeps the
Provider session on loopback and hands out one public URL that redirects to a
reverse-proxied copy of exactly that session. AFUI supplies the attention
policy, grace period, proxy isolation and public credential; the Provider never
chooses or implements its lifetime.

A **hosted** delivery is registered and nothing more, for a host to present — in its
own window, or on another device where the person actually is, such as a phone
while the agent works on a laptop. `afui host serve` exposes the sessions on
this machine to that host's own client and reverse-proxies each one, so that
`127.0.0.1`, which on a phone is the phone, stops being the problem. It serves
discovery, attention and proxies, never a dashboard: the host owns its windows
and panes.

A direct link and a host-served mount share one attention policy. Expiry is off
by default; turn it on with `attention.idle_timeout_s` or `--idle-minutes`, and
a lapse follows the idle time with a 5-minute grace period. When expiry is on, a
lapse ends a direct link with `Expired`; a host-served mount only loses its credential, and the session
behind it keeps running until it is reopened or ended. AFUI does not supply
network reachability or TLS: put a trusted tunnel, VPN or TLS reverse proxy in
front.

`UiDeliveryPlan` resolves all three from one plan instead of each Provider
writing its own `match`, and a launch file naming a registry makes `hosted`
the default. The modes, the launch file and how a host opens a registered
session are in [Delivery](docs/providers.md#delivery-window-link-or-hosted);
the attention clock and the host HTTP contract are in
[Remote access](docs/remote.md).

## Several at once, on one port

Sessions and ports are orthogonal. Bind a `UiHost` once and `attach` as many
sessions as you like: each is reached by its own credential, each outcome and
live runtime stays with its owner, and ending one leaves its neighbours serving. That
also survives the places a session has to live — a container with one mapped
port, a machine behind a firewall, a single tunnel.

A Provider that already runs a server does not have to give the port up. A
`UiMount` is the same routing without a listener of its own: nest its `router()`
under a prefix on the Axum router you already have, and `attach` sessions to it.
They are ordinary sessions — same credentials, same expiry and revocation, same
security policy, same typed outcome, and still listed by `afui host list`.

Not every interface worth listing is one this crate serves. `UiUpstream` names
one that already exists somewhere else — a third-party web client behind its
own listener and its own credential, say — and the same deliveries apply to
it. Its owner keeps one obligation AFUI cannot perform remotely: keep the
private credential live while the delivery exists, and revoke it when the
delivery ends. See [When the page is not this crate's to serve](docs/providers.md#when-the-page-is-not-this-crates-to-serve).

## Finding what is already open

A session lives inside whichever process created it, so nothing could see across
them. Every active session announces itself, and `afui host list` shows
what is waiting — including whether it is waiting on a *decision* or merely
being watched, and how long it has been open — `afui host open <id>` puts a
window onto one, and `afui session close <id>` asks it to end: whoever
created it gets `Outcome::Closed`, on any delivery, the same as if they had
closed a window themselves. The command reports that the request was accepted;
the owning process notices a moment later.

The credential never appears in that listing — a session URL carries one, and
stdout is where an agent reads. `open` hands the URL straight to a window
instead of printing it. How entries are written, protected, checked for
liveness and pruned is in [Registry, launch files and discovery](docs/providers.md#registry-launch-files-and-discovery).

## Write a surface with a script

`afui session serve-script --request-file /absolute/launch.json` publishes a
page directory and a type declaration, with the script's stdin/stdout as
AFDATA JSONL. The script receives requests and focus, and emits complete state,
ordered events and replies. Its exit ends the surface. The child inherits no
environment; credentials must be explicitly supplied in `environment_secret`.
See the embedded [surface authoring guide](skills/agent-first-ui/references/surfaces.md).

## What you depend on

Choose the features for the capabilities your program uses:

| Feature | What it adds | What it costs |
| --- | --- | --- |
| *(none)* | View binding, themes, trusted packs, manifests, operations, positional byte sources and the Provider protocol | synchronous library, no network runtime |
| `template` | render pages and view templates and validate offline schemas | MiniJinja and JSON Schema |
| `web` | browser delivery, session clients and servers, authenticated HTTP APIs | Tokio, HTTP and WebSocket support |
| `cli` | command arguments, tool discovery and output | AFDATA CLI and skill administration |

These switches are independent. Use `default-features = false` for Core and
add only the capabilities you use. For example, `template` and `cli` together
support offline rendering. The HTTP command adapters require `web` and `cli`.
The default set enables all three, as required for the `afui` executable.
The executable registers the question template for `afui show ask`.
The library's default template catalog stays unchanged.

## Validate AFUI documents

Run `afui validate FILE` to check a config, theme, frontend or template
manifest, script launch configuration, show request, View message array, or
tool manifest. It accepts JSON, TOML, YAML, and `-` for stdin. For example,
`inspector ui describe | afui validate -` checks the provider's published
surface declaration offline.

A root `$schema` selects an exact [published schema](spec/). AFUI can also
identify files by their conventional path or required keys. A minimal
`config.json` belongs under `.afui/` or `afui/`, or can declare its schema
URI explicitly. Use `frontend check` and `template check` to check the
surrounding pack and its trust requirements.

A Rust tool can extend the registry with its own settings. With the AFUI
`template` and AFDATA `schemars` features enabled, register a
`WorkspaceConfig` derived from `schemars::JsonSchema`:

```rust,ignore
let registry = agent_first_ui::schema_registry()?.with(
    agent_first_data::Schema::of::<WorkspaceConfig>(
        "https://example.com/spec/workspace-config-v1.schema.json",
    )?.path(".example/config.json")?,
)?;
spec = spec.command(agent_first_data::validate_cli_command(&output));
// In the handler for the "validate" action:
let status = agent_first_data::run_validate_cli(&registry, &invocation, &mut emitter);
```

## Bring your own frontend

The interface a Provider ships is a default, not a decision. `afui frontend`
lets you replace it with your own — scaffold one, check it, and enable it when
it is ready. Run `afui frontend --help` for the full set.

A frontend is one kind of *trusted directory pack*; a view template that
`afui show` renders is the other. Both are a directory in the workspace
(`.afui/frontends/…`, `.afui/templates/…`) or in the global AFUI configuration,
and one implementation — `agent_first_ui::pack` — decides everything about
either: where it is found, whether it is trusted, what is captured, how its
files overlay the built-in ones, and what safe mode does. `afui frontend` and
`afui template` are the same verbs over that one implementation (`list`,
`init`, `check`, `enable`, `disable`, `diff`), told apart by the noun because
each kind is named its own way: a Provider and a UI kind, or a template name.

Workspace trust is content-addressed: a workspace pack does nothing until you
enable its exact fingerprint, and any later edit revokes that trust until you
look again. The files that were trusted are read once, when the fingerprint is
checked, and a running session serves exactly those bytes — an edit made
afterwards reaches nothing until the next start, where it faces the gate again.
A pack supplies files one by one: each stands in for the built-in file of the
same name, and the rest stay the built-in's. `--safe-mode` ignores packs
entirely.

Global packs are trusted user configuration: installing or editing their files
affects the next session without a workspace enable step. `enable` and
`disable` control workspace trust only; safe mode suppresses both scopes.

**A replacement starts from a floor, not from nothing.** Every session serves
one AFUI-owned stylesheet that a page links and an override cannot remove: the
palette in both themes, the focus ring, a `hidden` that actually hides, what a
control looks like while a call is in flight, and an inset that clears the
edges of the phone a session was opened on. It is a floor and not a design
system — no components, no layout, no grid — so a replacement can be one
template and no CSS at all and still open as a page that belongs here, and
retuning it is one declaration rather than a fork.

A Provider reaches all of that through `UiFrontend`, which is the delivery half
and only that: it resolves whether a trusted override exists for a
`provider_slug` + `ui_kind_slug`, hands back a named file when the override supplies
one, serves the override's `assets/`, and turns "unloadable" or "wrong
`ui_api_version`" into an error that names safe mode rather than a quiet
built-in page. `UiFrontend` resolves files without rendering them. The optional
`UiPage` builder renders the Provider's typed document and checks its markup and
binding contract; the Provider still defines what the data means and how the
page presents it.

```rust,no_run
# fn example() -> agent_first_ui::Result<()> {
use agent_first_ui::UiFrontend;

let frontend = UiFrontend::resolve(
    std::path::Path::new("."),
    "inspector",
    "table_inspect",
    agent_first_ui::UiVersion::new(1, 0),
)?;
// `None` means "this override did not supply that file", not "there is no
// override": the overlay is per file, so replacing one page keeps every other
// file the Provider ships — including its language packs.
let page = frontend.text("templates/page.html.j2")?;
let assets = frontend.assets_router();
// Every Provider supplies its own built-in SVG. An override may replace only
// `assets/app-icon.svg`; the resolved icon then follows the frontend into its
// browser favicon and desktop window rather than being chosen by AFUI.
let app_icon = frontend.app_icon(include_str!("examples/app-icon.svg"))?;
# let _ = (page, assets, app_icon);
# Ok(())
# }
```

AFUI enforces these rules rather than describing them, because a Provider that
binds its own behaviour under a nonce depends on them: an override may not supply a file
whose name says it is a script, and `reject_frontend_script` refuses one hiding
inside a template it does supply.

## Live values in both directions

Completion and live I/O are separate. `Outcome<T>` still says how the session
ended exactly once. `UiSession::with_runtime` adds everything that happens
before then without asking each Provider to design transport semantics:

- `publish_value` replaces the retained latest value of a key without waiting
  for a browser, for everyone, for the participants watching it, or for one participant;
  every initial connection and reconnect receives it before becoming live;
- requests carry actions in and return progress, result, or caller-safe error
  through `UiRequest`; request identity never enters a Provider payload;
- one request primitive serves every destination: a participant's to the Provider,
  the Provider's to a participant, and anyone's to the host by a named host method
  (`focus`, `open_external`), each with the same cancellation and lifecycle;
- `send_message` delivers, in order, facts where every occurrence matters;
- reconnect resends unacknowledged requests under the same identity, so the
  Provider sees one request rather than a retry protocol of its own; when an
  end starts over instead, what was open toward it ends as interrupted and is
  never sent again, so nothing is done twice;
- byte offers let the Provider hand over bounded bytes while AFUI owns
  unguessable URLs, media allowlists, response headers, release and cleanup.

The wire is the explicit, versioned [`afui-session-v2`](spec/afui-session-v2/session.md)
binary protocol, implemented by AFUI on both sides. Like every contract AFUI defines — the
View catalog, the script protocol, a frontend's API, the tool manifest — it is versioned
`major.minor` with named extensions, and one rule decides whether one side satisfies the
other (`UiContract`). Provider types contain only domain data. The page calls
`afui.connect()`; it never names a WebSocket path or injects a request id.

```rust,no_run
use agent_first_ui::{UiAudience, UiIncoming, UiSession};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum SurfaceAction {
    Inspect { target: String },
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum SurfaceReply {
    Inspection { target: String, details: String },
}

#[derive(Serialize)]
struct SurfaceState {
    load_percent: u8,
}

# async fn example() -> agent_first_ui::Result<()> {
let (session, runtime) = UiSession::<()>::new("inspector", "live_status")?
    .with_runtime()?;
runtime.publish_value(UiAudience::All, "state", &SurfaceState { load_percent: 42 })?;

tokio::spawn(async move {
    while let Some(incoming) = runtime.recv().await? {
        let UiIncoming::Request(request) = incoming else { continue };
        match request.payload::<SurfaceAction>() {
            Ok(SurfaceAction::Inspect { target }) => {
                request.finish(&SurfaceReply::Inspection {
                    details: format!("inspected {target}"),
                    target,
                })?;
            }
            Err(error) => request.fail(error)?,
        }
    }
    Ok::<(), agent_first_ui::Error>(())
});

// Deliver the session with the Provider's Router in the ordinary way.
# let _ = session;
# Ok(())
# }
```

Build the page policy with `.allow_runtime()` on `UiPagePolicy`; the switches
are in [What your page may load](docs/providers.md#what-your-page-may-load).
The runtime receives the same credential, exact-host/origin checks,
revocation, proxying, and session shutdown as every AFUI-owned route. A
hand-written CSP is an escape hatch, but AFUI cannot prove that such a string
permits the runtime.

## From Rust

This read-only surface stays open until the person closes its window. Opening
or loading the page does not complete a decision.

```rust,no_run
use agent_first_ui::{Outcome, UiAppIcon, UiSession, UiWindowConfig};
use axum::{Router, response::Html, routing::get};

# async fn example() -> agent_first_ui::Result<()> {
let app_icon = UiAppIcon::from_svg(include_str!("examples/app-icon.svg"))?;
let session = UiSession::<()>::new("inspector", "status")?
    .with_app_icon(app_icon);
let router = Router::new().route(
    "/",
    get(|| async {
        Html(r#"<!doctype html>
<html lang="en">
<head>
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Status</title>
  <link rel="stylesheet" href="__afui/base.css">
</head>
<body><main>
  <h1>Inspection ready</h1>
  <p>Close this window when finished.</p>
</main></body>
</html>"#)
    }),
);

let outcome = session.window(router, &UiWindowConfig::default()).await?;
assert!(matches!(outcome, Outcome::Closed));
# Ok(())
# }
```

For decisions, declare the page's controls with `UiDecisions` and answer the
request the page kernel sends for the one pressed; see
[decision controls](docs/providers.md#decision-controls-declaration-is-theirs-binding-is-yours).
Keep `Closed` and `Expired` as no decision, and never complete an approval from
a GET handler.

### What protects a decide page

A person may replace a decide page entirely and still cannot make a control
declared `approve` do something else. These guarantees give that, and each
covers what the others do not:

- **A pack cannot carry script.** A frontend file whose name says it is a
  script is refused, and `reject_frontend_script` refuses script hiding in
  markup. This protects the page's behaviour: the only code on it is what the
  Provider put there under the session's nonce.
- **The mapping from declaration to answer is the Provider's.** The Provider
  declares it server-side (`UiDecisions`); AFUI's page kernel, inside the
  Provider's nonce'd script, binds `[data-…="<declared>"]` controls to the
  session's request channel with the Provider's payload. This protects what a
  control means: a page chooses which declarations it carries and where, never
  what one sends.

The kernel holds the rules every decide page needs: an exact match, an
unrecognised declaration bound to nothing, one answer in flight and none after
one is accepted, every control disabled the moment one is pressed, and only the
Provider's own pending words. On the Provider's side `UiDecisions::decision`
accepts only a declared payload, so a request carrying anything else decides
nothing. The answer travels on the same request channel as every other request
from a page, and ends the session with its one typed outcome.

## What AFUI is not

Not a domain UI protocol: View names generic components — a choice, a form, a
table, an action — and never what a case, an invoice or a query is. Not a
conversation store, not a remote-access transport, not a frontend package
format. AFUI carries a Provider's typed values and proxies its own pages without
interpreting either.

## Install

```bash
# prebuilt binary
brew install agentfirstkit/tap/afui   # macOS / Linux
scoop bucket add agentfirstkit https://github.com/agentfirstkit/scoop-bucket && scoop install afui   # Windows

# or from source, after reviewing the repo
cargo install agent-first-ui
```

A source install builds the same feature set as the published packages. A
Provider depending on this crate as a library wants the opposite:
`default-features = false` and only the tier it uses.

Prebuilt archives are also available from
[GitHub Releases](https://github.com/agentfirstkit/agent-first-ui/releases).

## Agent Skill

Then install the embedded [Agent Skill](skills/agent-first-ui/SKILL.md) so the
agent follows AFUI's rules for handing a person an interface — when a step
needs a window at all, which delivery reaches them, and what an override may
and may not change. `skill install` writes the standard skill folders agents
read (`--skills-dir` names one folder instead); `skill status` reports whether
each install is present, valid and current:

```bash
afui skill install --scope workspace
afui skill status --scope workspace
```

## Docs

In the order a reader usually needs them:

- [Show a person a page](docs/show.md) — `afui show`: the `ask` question page,
  the `view` template, and templates of your own, with no Provider code
- [Building a Provider UI](docs/providers.md) — is your UI a session, the live
  runtime, delivery and the registry, what an override may do to it, and how a
  decision control stays safe when its template is replaced
- [Remote access](docs/remote.md) — the attention clock and its
  configuration, a host's own client, what the proxy forwards and holds, and
  per-session origins
- [Native host clients](docs/host-client.md) — validating mount addresses,
  per-session data stores, and what a native viewer tells and answers
- [Theming](docs/theme.md) — theme parameters, density, and how a theme resolves
  to a page or a native renderer
- [Catalog exclusions](docs/catalog-exclusions.md) — what the View catalog leaves
  out, and why
- [View components](docs/components/README.md) — where the published component
  reference lives
- [JSON reference](docs/json/README.md) — where the published JSON schemas live
- [View renderer contract](spec/afui-view-v1/renderer-contract.md) — what a renderer
  that draws view sessions owes AFUI, rule by rule, with shared fixtures
- [Session protocol](spec/afui-session-v2/session.md) — the frames between a session's
  runtime and its participants and hosts, with a sample of each
- [Control protocol](spec/afui-control-v1/control.md) — what a session server tells
  the hosts connected to it, and what they ask of it
- [CLI](docs/cli.md) — generated command and flag reference

## License

MIT
