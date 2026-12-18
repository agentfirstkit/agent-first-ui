# Frontend overrides

## Workspace trust and global configuration

`afui frontend` manages interface replacements for Provider pages and for
AFUI's built-in `afui show` renderer. An override is markup and CSS only, and
the trust gate is the whole guardrail. A frontend and a view template are two
kinds of one trusted directory pack: `afui frontend` and `afui template` take
the same verbs (`list`, `init`, `check`, `enable`, `disable`, `diff`) and
everything below about trust, capture, symlinks, scopes and safe mode holds for
both.

Enable only when the person has explicitly authorized that change; editing or
checking a replacement does not authorize enabling it. Trust is pinned to an
exact content fingerprint for workspace overrides: workspace code stays ignored
until someone enables that fingerprint, and any later edit revokes it until it
is enabled again. That revocation is the guardrail, not an obstacle: after you
edit an override, do not re-enable it merely to make a check pass. Show the
changed content and enable it only within the person's authorization.

Trust belongs to that workspace's own directory: another checkout of the same
frontend, or this one moved elsewhere, is untrusted until it is enabled there.
A session that is already running keeps serving the bytes that were trusted
when it started — editing a file does not change what is on screen, and it does
not sneak past the gate either. Workspace resolution verifies the retained
snapshot's fingerprint, including its manifest, after capture. `check` and
`enable` refuse a pack that contains a symlink: a fingerprint covers files,
not the places they point at, so replace the link with the file itself.

Global frontends (`--scope global`) are trusted user configuration and load
without a workspace trust record. Installing or editing one affects the next
session directly; do not use the global scope to bypass workspace approval.
`enable` and `disable` accept only workspace scope. To remove a global
replacement, remove its files within the person's requested scope.

`--safe-mode` ignores workspace and global overrides alike and is the right
setting when you only need the Provider's default. `check` validates a pack and
reports its trust; it renders nothing and starts nothing — if you expected a
running app, you wanted the Provider's binary.

## What an override may contain

An override is a page, never behaviour. AFUI refuses a frontend file whose name
says it is a script and refuses a script hidden inside a template, so the only
code a page runs is the Provider's own, admitted by its page policy (normally a
per-session nonce). A Provider may also serve its own script files under
`UiPageScript::SameOrigin`; an override still cannot supply them. Write
what a control is *for* using the Provider's declared hook and let the Provider
bind what it does; a control the Provider does not recognise binds to nothing,
and a page missing a control the Provider requires is reported as a broken
override rather than opened. A decide page's controls answer through the
session itself, bound by AFUI's own page code to what the Provider declared, so
no markup in an override can change what a control sends.

The same guard refuses markup that runs no script but still sends the person,
a request or the page's address somewhere: `<meta http-equiv>`,
`<meta name=referrer>`, `referrerpolicy`, the form attributes `action`,
`formaction`, `method` and `formmethod`, and `<base>`, `<frame>`,
`<frameset>` and `<applet>`. When a check reports one, remove it rather than
looking for a spelling the guard misses: a form in an override is read by the
Provider's runtime and never posts by itself. In a template you supply,
`javascript:`, `vbscript:` and `data:` are refused anywhere in the file, even in
a `title`, because a template can move text into an attribute; only the page a
template renders is read attribute by attribute.

Files are overlaid one at a time. Supply only the ones you are changing: a
directory is not replaced, so a Provider's remaining templates, partials and
language packs keep serving. Replacing a whole tree instead is how a one-page
customisation silently deletes localisation.

`assets/app-icon.svg` is part of that same overlay. It identifies the Provider
frontend being shown, so it follows the page into its browser favicon and window
icon. Do not replace it with an AFUI-wide icon. If you customise the asset, its
bytes participate in the same trusted fingerprint as every other frontend file.

If a Provider says a frontend will not load, it did not fall back — nothing you
are looking at is the override, and nothing is the Provider's page either. Fix
the frontend, or pass `--safe-mode` to get the Provider's own interface
back. A frontend that is merely untrusted is silent by design; read the
Provider's readiness event for a frontend id to tell "mine is running" from
"mine is inert".

## Built-in message surface

The built-in message renderer resolves `afui` / `show` (UI API version `1.0`), so
`afui frontend init afui show --frontend-id ID` starts a replacement for it. The
same presentation is used for standard questions and view pages. A workspace
override can supply `templates/page.html.j2` and `style.css`; unspecified files
fall back to the built-in files. Keep `id="app"` and exactly one
`<!-- afui:trusted-runtime -->` marker, and keep the baseline link
(`{{ afui.base_style_path }}`) before `style.css`. For a different palette,
generate the roles with `afui theme css` and put its `result.css` in
`style.css`. The trusted runtime owns behavior; overrides cannot provide
JavaScript. An edited workspace override stays inert until its new fingerprint
is enabled within the person's authorization.
