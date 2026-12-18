use crate as agent_first_ui;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io;
use std::process::ExitCode;

use agent_first_data::skill::{
    SKILL_CLI_ACTIONS, SkillAsset, SkillCliRequest, SkillSpec, skill_cli_commands,
};
use agent_first_data::{
    ArgSpec, BuiltCliSpec, CliMain, CliSpec, CliSpecError, CliStop, Combination, CommandSpec,
    OutputSpec, ProcessEmitter, ResolvedInvocation, SourceChannel, SourcedArg, build_afdata_cli,
    cli_invocation_invalid_event, cli_version_event,
};
use agent_first_ui::{ResolveSession, SessionResolver, UiDeliveryMode, UiWindow, UiWindowConfig};
use serde_json::{Value, json};

mod frontend;
mod pack;
mod serve_script;
pub(crate) use serve_script::check_launch_schema;
mod show;

use frontend::FrontendNoun;
use template::TemplateNoun;

pub use crate::cli::content::prepare_show;
use crate::cli::content::{domain_stop, domain_stop_at};

mod template;
mod theme;
mod view;

fn output() -> OutputSpec {
    OutputSpec::protocol_finite(
        ["json", "yaml", "plain"],
        ["split", "stdout", "stderr"],
        "json",
        "split",
    )
}

/// For the one verb that keeps running: it says where to go, then serves.
fn stream_output() -> OutputSpec {
    OutputSpec::protocol_stream(
        ["json", "yaml", "plain"],
        ["stdout", "stderr"],
        "json",
        "stdout",
    )
}

/// Loopback, because reaching this from another device is a decision.
const DEFAULT_LISTEN: &str = "127.0.0.1:8787";

/// The skill's task-specific references travel with the binary so an installed
/// skill can route to them without a checkout or network access. Exact flags
/// still come from the CLI registry's help.
const SKILL_SPEC: SkillSpec = SkillSpec {
    name: "agent-first-ui",
    source: include_str!("../../skills/agent-first-ui/SKILL.md"),
    title: "Agent-First UI",
    marker_slug: "afui",
    assets: &[
        SkillAsset {
            path: "references/questions.md",
            contents: include_str!("../../skills/agent-first-ui/references/questions.md"),
        },
        SkillAsset {
            path: "references/show.md",
            contents: include_str!("../../skills/agent-first-ui/references/show.md"),
        },
        SkillAsset {
            path: "references/providers.md",
            contents: include_str!("../../skills/agent-first-ui/references/providers.md"),
        },
        SkillAsset {
            path: "references/sessions.md",
            contents: include_str!("../../skills/agent-first-ui/references/sessions.md"),
        },
        SkillAsset {
            path: "references/surfaces.md",
            contents: include_str!("../../skills/agent-first-ui/references/surfaces.md"),
        },
        SkillAsset {
            path: "references/frontends.md",
            contents: include_str!("../../skills/agent-first-ui/references/frontends.md"),
        },
        SkillAsset {
            path: "references/view-catalog.md",
            contents: include_str!("../../skills/agent-first-ui/references/view-catalog.md"),
        },
    ],
};

fn full_spec(delivery: Option<UiDeliveryMode>) -> CliSpec {
    let mut spec = CliSpec::new("afui", env!("CARGO_PKG_VERSION"))
        .display_name(env!("DISPLAY_NAME"))
        .about("Ask a person questions, deliver UI sessions, and manage Provider-owned frontends.")
        .lifecycle_output(output())
        .command(CommandSpec::root())
        .command(show::command(delivery.is_some()))
        .command(serve_script::command())
        .command(agent_first_data::validate_cli_command(&output()))
        .command(CommandSpec::new(["runtime"]).about("Inspect the session runtime wire."))
        .command(runtime_decode_command())
        .command(CommandSpec::new(["theme"]).about("Generate and resolve AFUI themes."));
    for command in theme::commands()
        .into_iter()
        .chain(frontend::commands())
        .chain(template::commands())
        .chain(view::commands())
    {
        spec = spec.command(command);
    }
    spec = spec
        .command(
            CommandSpec::new(["session"])
                .about("Wait for, close, or provide a UI session."),
        )
        .command(
            CommandSpec::new(["host"])
                .about("Find, open, and serve the UI sessions registered on this machine."),
        )
        .command(
            CommandSpec::new(["host", "list"])
                .about("List every UI session running on this machine.")
                .arg(ArgSpec::flag("--follow").about("Watch announcements, subject or decision updates, and endings"))
                .arg(ArgSpec::option_i64("--interval-ms", "MILLISECONDS").range(1, i64::MAX).about("Polling interval for --follow; defaults to 500 ms"))
                .arg(ArgSpec::option("--context", "VALUE").about("Only sessions with this exact launcher label"))
                .combination(
                    Combination::new("host-list")
                        .about("One snapshot of the live registry")
                        .action("host_list")
                        .optional(["context"])
                        .output(output()),
                )
                .combination(
                    Combination::new("host-list-follow")
                        .about("An ordered stream of registry changes until interrupted")
                        .action("host_list_follow")
                        .required(["follow"])
                        .optional(["context", "interval_ms"])
                        .output(stream_output()),
                ),
        )
        .command(
            CommandSpec::new(["host", "open"])
                .about("Open a window onto one running session.")
                .arg(
                    ArgSpec::positional("session_id", 0, "SESSION_ID")
                        .about("Session identifier from `afui host list`"),
                )
                .combination(
                    Combination::new("host-open")
                        .action("host_open")
                        .required(["session_id"])
                        .output(output()),
                ),
        )
        .command(
            CommandSpec::new(["session", "close"])
                .about(
                    "End a running UI session from outside the process that created it. \
                     Whoever created it gets `Outcome::Closed`, the same as if a person had \
                     closed its window.",
                )
                .arg(
                    ArgSpec::positional("session_id", 0, "SESSION_ID")
                        .about("Session identifier from `afui host list`"),
                )
                .combination(
                    Combination::new("session-close")
                        .action("session_close")
                        .required(["session_id"])
                        .output(output()),
                ),
        )
        .command(show::wait_command())
        .command(
            CommandSpec::new(["host", "serve"])
                .about(
                    "Expose session discovery, attention and reverse proxies to a host; no dashboard. \
                     Binds a port and stops there: getting to that port is an SSH tunnel, \
                     WireGuard, Tailscale, or a TLS reverse proxy, none of which this is.",
                )
                .reference_note(
                    "When neither override is supplied, AFUI reads `attention.idle_timeout_s` \
                     (default `0`, no expiry) and `attention.grace_period_s` (default `300`) from the \
                     global AFUI `config.json`: `~/Library/Application Support/afui/config.json` \
                     on macOS, `$XDG_CONFIG_HOME/afui/config.json` on Linux (or \
                     `~/.config/afui/config.json` when `XDG_CONFIG_HOME` is unset), or \
                     `%APPDATA%\\afui\\config.json` on Windows. The launch file’s `config_directory_path` replaces that \
                     file's parent directory. The same policy controls direct `link` delivery.\n\n\
                     The serving progress event reports the resolved values as `idle_timeout_s` \
                     and `grace_period_s`; `idle_timeout_s` is `null` when expiry is disabled.\n\n\
                     The shared entry URL stays valid until this process exits. Unattended \
                     revokes all mounts and streams while the current session list remains \
                     available. Heartbeat resumes attendance; lapsed mounts need explicit reopening. \
                     Direct links redirect to their provider page and retain terminal Expired delivery.",
                )
                .arg(
                    ArgSpec::option("--listen", "ADDRESS")
                        .default(DEFAULT_LISTEN)
                        .about(
                            "Address to bind. Loopback by default; widen it only behind a \
                             tunnel or VPN you trust",
                        ),
                )
                .arg(ArgSpec::option("--context", "VALUE").about("Only expose sessions with this exact launcher label"))
                .arg(ArgSpec::option("--advertise-host", "HOST").about(
                    "Authority to put in the URL when the bound address is not one \
                         anybody can open",
                ))
                .arg(
                    ArgSpec::option_i64("--idle-minutes", "MINUTES")
                        .range(0, i64::MAX)
                        .about(
                            "Start the warning this long after nobody is attending the page: no \
                             visible tab, no traffic through a session. Overrides AFUI's global \
                             `attention.idle_timeout_s`; `0` disables attention expiry",
                        ),
                )
                .arg(
                    ArgSpec::option_i64("--grace-minutes", "MINUTES")
                        .range(0, i64::MAX)
                        .about(
                            "How long the page warns first, still fully working, with a button \
                             that renews it. Overrides AFUI's global `attention.grace_period_s`; \
                             `0` lapses without warning",
                        ),
                )
                .arg(ArgSpec::flag("--session-origin-ports").about(
                    "Use a dedicated OS-assigned port per mount; only for native hosts with a separate non-persistent data store per session. Browser pages and shared profiles are unsupported",
                ))
                .arg(ArgSpec::option("--session-origin-host", "HOST").about(
                    "Give every session an origin of its own, `s-<credential>.<HOST>`, so a \
                     framed UI keeps browser storage. Needs `*.<HOST>` to resolve here, and a \
                     wildcard certificate behind TLS; `localhost` needs neither, because \
                     browsers resolve `*.localhost` to this machine. Also the host the control \
                     entry is served on",
                ))
                .combination(
                    Combination::new("host-serve")
                        .about("Mount sessions on paths or wildcard session hostnames")
                        .action("host_serve")
                        .optional([
                            "listen",
                            "context",
                            "advertise_host",
                            "session_origin_host",
                            "idle_minutes",
                            "grace_minutes",
                        ])
                        .output(stream_output()),
                )
                .combination(
                    Combination::new("host-serve-ports")
                        .about("Serve native hosts with a separate non-persistent store per session on dedicated ports")
                        .action("host_serve")
                        .required(["session_origin_ports"])
                        .optional(["listen", "context", "advertise_host", "idle_minutes", "grace_minutes"])
                        .output(stream_output()),
                ),
        );
    for command in skill_cli_commands(&SKILL_SPEC, &output()) {
        spec = spec.command(command);
    }
    // Absent from a source tarball with no reachable .git, and the version
    // payload omits it rather than reporting the literal "unknown".
    if let Some(build) = Some(env!("GIT_SHA")).filter(|sha| *sha != "unknown") {
        spec = spec.build_id(build);
    }
    spec
}

/// The version event, and beside it the View version this build renders: what a template must be
/// written for.
fn version_event(version: &agent_first_data::ResolvedVersion) -> agent_first_data::Event {
    let mut payload = cli_version_event(version)
        .into_value()
        .get("result")
        .cloned()
        .unwrap_or(Value::Null);
    payload["view"] = json!(agent_first_ui::template::supported_view_version().to_string());
    agent_first_data::json_result(payload).build()
}

fn runtime_decode_command() -> CommandSpec {
    let input = SourcedArg::new(
        "--input",
        [
            SourceChannel::Argv,
            SourceChannel::Env,
            SourceChannel::File,
            SourceChannel::Fd,
        ],
    )
    .value_name("TEXT")
    .about("The batch as hexadecimal or base64 text");
    CommandSpec::new(["runtime", "decode"])
        .about("Print one runtime wire batch as readable frames, one per line. JSON payloads are shown as they are; binary payloads as their length. Without an --input option the batch is read from standard input.")
        .sourced(&input)
        .combination(
            Combination::new("runtime-decode")
                .action("runtime_decode")
                .group(input.group())
                .output(output()),
        )
}

/// The bytes of a hexadecimal or base64 text, whichever it is.
fn batch_bytes(text: &str) -> Option<Vec<u8>> {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return None;
    }
    if compact.chars().all(|c| c.is_ascii_hexdigit()) && compact.len().is_multiple_of(2) {
        return hex::decode(&compact).ok();
    }
    let mut bits = 0_u32;
    let mut held = 0_u8;
    let mut out = Vec::new();
    for c in compact.trim_end_matches('=').chars() {
        let value = match c {
            'A'..='Z' => c as u32 - 'A' as u32,
            'a'..='z' => c as u32 - 'a' as u32 + 26,
            '0'..='9' => c as u32 - '0' as u32 + 52,
            '+' | '-' => 62,
            '/' | '_' => 63,
            _ => return None,
        };
        bits = (bits << 6) | value;
        held += 6;
        if held >= 8 {
            held -= 8;
            out.push(((bits >> held) & 0xff) as u8);
        }
    }
    Some(out)
}

fn run_runtime_decode(
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    let input = invocation.optional_source("input")?;
    run_coded(emitter, "runtime_decode_failed", || {
        let text = match input {
            Some(source) => source
                .read()
                .map_err(|_| Failure::from("the input could not be read".to_owned()))?,
            None => {
                io::read_to_string(io::stdin()).map_err(|error| Failure::from(error.to_string()))?
            }
        };
        let bytes = batch_bytes(&text).ok_or_else(|| {
            Failure::from("the input is neither hexadecimal nor base64".to_owned())
        })?;
        let frames = agent_first_ui::wire::decode_batch(&bytes)
            .map_err(|error| Failure::from(error.to_string()))?;
        let described = agent_first_ui::wire::describe(&bytes);
        Ok(serde_json::json!({
            "code": "runtime_batch_decoded",
            "frame_count": frames.len(),
            "frames": described.lines().collect::<Vec<_>>(),
        }))
    })
}

/// One verb's body: what it reads from the invocation, and what it writes
/// through the emitter the entry hands it.
type Action = fn(&ResolvedInvocation, &mut ProcessEmitter) -> Result<u8, CliStop>;

/// What an action id selects. `show` alone needs the invoking program's prefix
/// and delivery policy, so it is dispatched with the [`Commands`] value.
enum Run {
    Show,
    Skill(SkillCliRequest),
    Action(Action),
}

fn run_validate(
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    let registry = crate::schema::cached_registry()
        .map_err(|error| domain_stop(&error.code, &error.message))?;
    Ok(agent_first_data::run_validate_cli(
        registry, invocation, emitter,
    ))
}

const ACTIONS: &[(&str, Action)] = &[
    ("validate", run_validate),
    ("theme_css", theme::run_css),
    ("theme_resolve", theme::run_resolve),
    ("view_catalog", view::run),
    ("frontend_init", frontend::run_init),
    ("frontend_list", pack::run_list::<FrontendNoun>),
    ("frontend_check", pack::run_check::<FrontendNoun>),
    ("frontend_enable", pack::run_enable::<FrontendNoun>),
    ("frontend_disable", pack::run_disable::<FrontendNoun>),
    ("frontend_diff", pack::run_diff::<FrontendNoun>),
    ("host_list", run_session_list),
    ("host_list_follow", run_session_list_follow),
    ("host_open", run_session_open),
    ("session_close", run_session_close),
    ("host_serve", run_session_serve),
    ("session_serve_script", serve_script::run),
    ("runtime_decode", run_runtime_decode),
    ("session_wait", show::run_wait),
    ("template_init", template::run_init),
    ("template_list", pack::run_list::<TemplateNoun>),
    ("template_check", pack::run_check::<TemplateNoun>),
    ("template_enable", pack::run_enable::<TemplateNoun>),
    ("template_disable", pack::run_disable::<TemplateNoun>),
    ("template_diff", pack::run_diff::<TemplateNoun>),
];

/// The pure projection from a resolved invocation to what will run. It opens
/// nothing, so an invocation that selects no action is refused before any
/// output file exists.
fn project(invocation: &ResolvedInvocation) -> Result<Run, CliStop> {
    if invocation.action_id() == "show" {
        return Ok(Run::Show);
    }
    if SKILL_CLI_ACTIONS.contains(&invocation.action_id()) {
        return SkillCliRequest::from_invocation(invocation).map(Run::Skill);
    }
    ACTIONS
        .iter()
        .find(|(id, _)| *id == invocation.action_id())
        .map(|(_, action)| Run::Action(*action))
        .ok_or_else(|| {
            CliStop::new(
                cli_invocation_invalid_event("the command has no action handler"),
                1,
            )
        })
}

/// A top-level AFUI command group that a host can include in its own CLI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandGroup {
    Frontend,
    Host,
    Runtime,
    Session,
    Show,
    Skill,
    Template,
}

impl CommandGroup {
    fn name(self) -> &'static str {
        match self {
            Self::Frontend => "frontend",
            Self::Host => "host",
            Self::Runtime => "runtime",
            Self::Session => "session",
            Self::Show => "show",
            Self::Skill => "skill",
            Self::Template => "template",
        }
    }
}

/// Commands a host can embed when it owns delivery and configuration.
pub const EMBEDDED_GROUPS: &[CommandGroup] = &[
    CommandGroup::Frontend,
    CommandGroup::Runtime,
    CommandGroup::Session,
    CommandGroup::Show,
    CommandGroup::Template,
];

/// AFUI's command executor, with the invoking program's prefix and delivery policy.
pub struct Commands {
    prefix: Vec<OsString>,
    delivery: Option<UiDeliveryMode>,
    detached_worker: bool,
}

impl Commands {
    /// The prefix starts with the executable and includes any parent commands.
    /// A fixed delivery removes `--mode` from page commands.
    pub fn new(prefix: Vec<OsString>, delivery: Option<UiDeliveryMode>) -> Self {
        Self {
            prefix,
            delivery,
            detached_worker: false,
        }
    }

    /// Consume the private worker argument before the host resolves the public CLI.
    pub fn prepare_args(&mut self, args: &mut Vec<OsString>) {
        let command_index = self.prefix.len().max(1);
        let marker_index = command_index + 1;
        if args.get(command_index).is_some_and(|arg| arg == "show")
            && args
                .get(marker_index)
                .is_some_and(|arg| arg == show::DETACHED_ARG)
        {
            args.remove(marker_index);
            self.detached_worker = true;
        }
    }

    /// Declare the selected command groups under the given parent command path.
    pub fn specs(&self, parent: &[String], groups: &[CommandGroup]) -> Vec<CommandSpec> {
        full_spec(self.delivery)
            .commands
            .into_iter()
            .filter_map(|mut command| {
                let group = command.command_path.first()?;
                if !groups.iter().any(|choice| choice.name() == group) {
                    return None;
                }
                command.command_path.splice(0..0, parent.iter().cloned());
                Some(command)
            })
            .collect()
    }

    /// Execute an invocation resolved from this command tree, writing through
    /// the emitter the host's own entry built for it.
    ///
    /// A refusal comes back as a [`CliStop`] for the entry to report; a write
    /// failure is settled by the entry against the emitter, not here.
    pub fn execute(
        &self,
        invocation: &ResolvedInvocation,
        emitter: &mut ProcessEmitter,
    ) -> Result<u8, CliStop> {
        self.dispatch(project(invocation)?, invocation, emitter)
    }

    fn dispatch(
        &self,
        run: Run,
        invocation: &ResolvedInvocation,
        emitter: &mut ProcessEmitter,
    ) -> Result<u8, CliStop> {
        match run {
            Run::Show => show::run(invocation, self, emitter),
            Run::Skill(request) => Ok(request.run(&SKILL_SPEC, emitter)),
            Run::Action(action) => action(invocation, emitter),
        }
    }
}

fn cli_spec() -> Result<BuiltCliSpec, CliSpecError> {
    build_afdata_cli(full_spec(None))
}

/// Run the standalone AFUI CLI.
pub fn main(args: impl IntoIterator<Item = OsString>) -> ExitCode {
    let mut commands = Commands::new(
        std::env::current_exe()
            .ok()
            .map_or_default(|path| vec![path.into_os_string()]),
        None,
    );
    let mut args: Vec<_> = args.into_iter().collect();
    commands.prepare_args(&mut args);
    // The version result carries one field the registry does not know: the
    // View version this build renders.
    CliMain::new(cli_spec(), |_| handlers())
        .version(version_event)
        .run(args, |run, invocation, emitter| {
            commands.dispatch(run, invocation, emitter)
        })
}

/// Every action the registry declares selects itself through [`project`].
fn handlers() -> Vec<(&'static str, agent_first_data::CliHandler<Run>)> {
    ACTIONS
        .iter()
        .map(|(id, _)| *id)
        .chain(SKILL_CLI_ACTIONS.iter().copied())
        .chain(std::iter::once("show"))
        .map(|id| (id, project as agent_first_data::CliHandler<Run>))
        .collect()
}

/// How long the page outlives the person looking at it.
///
/// Both flags refuse a negative value at parse time. `0` means what the policy
/// makes of it: no idle expiry for `--idle-minutes`, no warning before the
/// lapse for `--grace-minutes`.
fn attention_policy_override(
    invocation: &ResolvedInvocation,
) -> Result<Result<Option<agent_first_ui::UiAttentionPolicy>, String>, CliStop> {
    let idle = invocation
        .optional_integer::<u64>("idle_minutes")?
        .map(minutes_as_duration);
    let grace = invocation
        .optional_integer::<u64>("grace_minutes")?
        .map(minutes_as_duration);
    if idle.is_none() && grace.is_none() {
        return Ok(Ok(None));
    }
    let mut policy = match agent_first_ui::UiAttentionPolicy::load_global() {
        Ok(policy) => policy,
        Err(error) => return Ok(Err(error.to_string())),
    };
    if let Some(idle) = idle {
        policy = policy.with_idle_timeout(idle);
    }
    if let Some(grace) = grace {
        policy = policy.with_grace_period(grace);
    }
    Ok(Ok(Some(policy)))
}

/// A minute count as a duration; a count too large to express in seconds
/// saturates rather than wrapping to a short interval.
fn minutes_as_duration(minutes: u64) -> std::time::Duration {
    std::time::Duration::from_secs(minutes.saturating_mul(60))
}

/// List the sessions Providers currently have open.
///
/// The credential never appears here. A session URL carries one, and this is
/// stdout — where an agent reads. `host open` is how a session is reached,
/// and it hands the URL straight to a window without printing it.
fn run_session_list(
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    let context = invocation.optional_text("context")?;
    run_domain(emitter, "session_list_failed", || {
        let sessions = agent_first_ui::list_sessions().map_err(|error| error.to_string())?;
        let listed: Vec<Value> = sessions
            .iter()
            .filter(|entry| context.is_none_or(|context| entry.context.as_deref() == Some(context)))
            .map(listed_session)
            .collect();
        Ok(serde_json::json!({
            "code": "session_list",
            "sessions": listed,
            "session_count": listed.len(),
        }))
    })
}

/// Safe public listing fields, shared by finite and streaming listings.
fn listed_session(entry: &agent_first_ui::UiSessionEntry) -> Value {
    let mut value = serde_json::json!({
        "session_id": entry.session_id,
        "registration_id": entry.registration_id,
        "provider_slug": entry.provider_slug,
        "ui_kind_slug": entry.ui_kind_slug,
        "declaration": entry.declaration,
        "owner_pid": entry.owner_pid,
        // Whether a person is being waited on, not merely
        // watched, and how long they have been waiting — the two
        // facts a person or an agent needs to tell "a stopped
        // agent" from "an open monitor" before assuming nothing
        // is blocked. How to draw that is the caller's; this only
        // reports what afui already knows.
        "waits_for_decision": entry.waits_for_decision,
        "announced_at_epoch_ms": entry.announced_at_epoch_ms,
    });
    if let Some(last_input_epoch_ms) = entry.last_input_epoch_ms {
        value["last_input_epoch_ms"] = serde_json::json!(last_input_epoch_ms);
    }
    if let Some(context) = &entry.context {
        value["context"] = Value::String(context.clone());
    }
    if let Some(subject) = &entry.subject {
        value["subject"] = Value::String(subject.clone());
    }
    value
}

fn run_session_list_follow(
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    use agent_first_ui::SessionChange;
    use futures_util::StreamExt;
    use std::time::Duration;

    let interval_ms = invocation
        .optional_integer::<u64>("interval_ms")?
        .unwrap_or(500);
    let context = invocation.optional_text("context")?.map(str::to_owned);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| {
            domain_stop(
                "session_list_failed",
                "could not start the session watcher runtime",
            )
        })?;
    let outcome = runtime.block_on(async {
        let changes = agent_first_ui::watch_sessions(Duration::from_millis(interval_ms));
        tokio::pin!(changes);
        let shutdown = tokio::signal::ctrl_c();
        tokio::pin!(shutdown);
        let mut selected = BTreeSet::new();
        loop {
            let change = tokio::select! {
                change = changes.next() => change,
                _ = &mut shutdown => break,
            };
            let Some(change) = change else {
                break;
            };
            let progress = match change {
                SessionChange::Announced(entry) | SessionChange::Updated(entry)
                    if context
                        .as_ref()
                        .is_some_and(|context| entry.context.as_ref() != Some(context)) =>
                {
                    continue;
                }
                SessionChange::Announced(entry) => {
                    selected.insert(entry.session_id.clone());
                    json!({"event": "session_announced", "session": listed_session(&entry)})
                }
                SessionChange::Updated(entry) => {
                    json!({"event": "session_updated", "session": listed_session(&entry)})
                }
                SessionChange::Ended { session_id, registration_id, ending } => {
                    if !selected.remove(&session_id) {
                        continue;
                    }
                    json!({"event": "session_ended", "session_id": session_id, "registration_id": registration_id, "ending": ending})
                }
            };
            emitter.emit(agent_first_data::json_progress(progress).build())?;
        }
        emitter.emit_result(json!({"code": "session_list_stopped"}))
    });
    // A write that failed is settled by the entry against the emitter.
    let _written = outcome;
    Ok(0)
}

/// Open a window onto a session another process is running, and wait.
///
/// This does not take the session over. Whoever created it still decides what
/// completing it means; closing this window ends this view of it the same way
/// closing the Provider's own window would.
fn run_session_open(
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    let session_id = invocation.text("session_id")?.to_owned();
    run_coded(emitter, "session_open_failed", || {
        let entry = agent_first_ui::find_session(&session_id)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| session_not_found(&session_id))?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        runtime.block_on(async {
            let resolver = command_resolver()?;
            resolver
                .resolve(&entry)
                .map_err(|error| error.to_string())?;
            let adapter;
            let url = if let Some(window) = entry.endpoint.window_url_secret() {
                window
            } else {
                adapter =
                    agent_first_ui::SessionServer::new((std::net::Ipv4Addr::LOCALHOST, 0).into())
                        .with_resolver(resolver)
                        .with_fixed_sessions(vec![entry.clone()])
                        .bind()
                        .await
                        .map_err(|error| error.to_string())?
                        .start();
                adapter.access_url()
            };
            let mut window = UiWindow::launch(url, &UiWindowConfig::default())
                .map_err(|error| error.to_string())?;
            window
                .wait_closed()
                .await
                .map_err(|error| error.to_string())
        })?;
        Ok(serde_json::json!({
            // Not `session_closed`: closing this window only ends this
            // *view*, exactly as closing the Provider's own window would.
            // The session itself may still be running — `session close` is
            // the verb for actually ending it, and its result carries that
            // name instead.
            "code": "session_window_closed",
            "session_id": entry.session_id,
            "registration_id": entry.registration_id,
            "provider_slug": entry.provider_slug,
            "ui_kind_slug": entry.ui_kind_slug,
        }))
    })
}

/// End a session from outside the process that created it.
///
/// Reaches the same reserved route a host's end control and a
/// closed window both reach: `POST <access_url>` + [`agent_first_ui::SESSION_END_PATH`].
/// The credential bar is the session's own URL, exactly the one `host open`
/// already reads — whoever can list a session can end it, because that URL is
/// already the whole credential: the same threshold as seeing it, not a
/// higher one.
///
/// This reports only that the request was accepted, not that the owning
/// process has exited: the two are usually a heartbeat apart, but this command
/// has no way to wait for the second one.
fn run_session_close(
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    let session_id = invocation.text("session_id")?.to_owned();
    run_coded(emitter, "session_close_failed", || {
        let entry = agent_first_ui::find_session(&session_id)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| session_not_found(&session_id))?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        let dialer = command_resolver()?
            .resolve(&entry)
            .map_err(|error| error.to_string())?;
        let url = entry
            .endpoint
            .logical_url_secret()
            .map_err(|error| error.to_string())?;
        let status = runtime
            .block_on(agent_first_ui::transport::close_session(&url, &*dialer))
            .map_err(|error| error.to_string())?;
        match status {
            204 => Ok(serde_json::json!({
                "code": "session_close_requested",
                "session_id": entry.session_id,
                "registration_id": entry.registration_id,
                "provider_slug": entry.provider_slug,
                "ui_kind_slug": entry.ui_kind_slug,
            })),
            404 => Err(Failure::coded(
                "session_not_found",
                format!("session `{session_id}` is already gone; there is nothing left to close"),
            )),
            other => Err(format!(
                "closing session `{session_id}` failed: the session answered HTTP {other}"
            )
            .into()),
        }
    })
}

fn command_resolver() -> Result<SessionResolver, String> {
    SessionResolver::from_env()
        .map(|resolver| {
            resolver.with_external_unless_hosted(std::sync::Arc::new(
                agent_first_ui::transport::TcpDialer,
            ))
        })
        .map_err(|error| error.to_string())
}

#[cfg(test)]
async fn post_session_end(access_url_secret: &str) -> Result<u16, String> {
    agent_first_ui::transport::close_session(
        access_url_secret,
        &agent_first_ui::transport::TcpDialer,
    )
    .await
    .map_err(|error| error.to_string())
}

/// Serve the sessions running here to a browser that is not here.
///
/// The registry-backed host controls expose what `host list` shows and
/// reverse-proxy each surface. Window management belongs to the host.
///
/// It is not a transport, and says so. The listener binds a port on this
/// machine; crossing anything to get to that port is WireGuard, Tailscale, an
/// SSH tunnel, or a TLS reverse proxy — mature things that already exist.
fn run_session_serve(
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
) -> Result<u8, CliStop> {
    let listen = invocation.text("listen")?;
    let advertise_host = invocation
        .optional_text("advertise_host")?
        .map(str::to_owned);
    let session_origin_host = invocation
        .optional_text("session_origin_host")?
        .map(str::to_owned);
    let context = invocation.optional_text("context")?.map(str::to_owned);
    let session_origin_ports = invocation.combination_id() == "host-serve-ports";
    let attention_policy = attention_policy_override(invocation)?
        .map_err(|message| domain_stop("session_serve_attention_invalid", &message))?;
    let address = listen.parse::<std::net::SocketAddr>().map_err(|error| {
        domain_stop(
            "session_serve_listen_invalid",
            &format!("`--listen {listen}` is not an ADDRESS:PORT: {error}"),
        )
    })?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| {
            domain_stop(
                "session_serve_failed",
                &format!("could not start the session server runtime: {error}"),
            )
        })?;
    let outcome = runtime.block_on(async {
        let mut server = agent_first_ui::SessionServer::new(address).with_resolver(command_resolver()?);
        if let Some(context) = context {
            server = server.with_context_filter(context);
        }
        if let Some(policy) = attention_policy {
            server = server.with_attention_policy(policy);
        }
        if let Some(host) = advertise_host {
            server = server.with_advertised_host(host);
        }
        if let Some(host) = session_origin_host {
            server = server.with_session_origin_host(host);
        }
        if session_origin_ports {
            server = server.with_session_origin_ports();
        }
        let served = server.bind().await.map_err(|error| error.to_string())?;
        let attention_policy = served.attention_policy();
        let bound = served.local_addr().to_string();
        // The URL carries the credential, and the person it is for is holding a
        // phone rather than sitting at this machine — there is no window to
        // hand it to instead. It is deliberately not `_secret`-suffixed: a
        // value someone has to read cannot be one the emitter redacts.
        emitter
            .emit(
                agent_first_data::json_progress(json!({
                    "phase": "serving",
                    "message": "Give this control URL to the host. It serves discovery, attention and surface proxies. Reachability and TLS must be supplied by a trusted tunnel, VPN or reverse proxy.",
                    "serve_url": served.access_url(),
                    "listen_address": bound,
                    // Said at handoff, because it is the one thing about this
                    // URL a person cannot discover by looking at it: how long
                    // it lasts once they stop looking.
                    "idle_timeout_s": attention_policy
                        .idle_timeout()
                        .map(|idle| idle.as_secs()),
                    "grace_period_s": attention_policy.grace_period().as_secs(),
                }))
                .build(),
            )
            .map_err(|error| error.to_string())?;
        served
            .run(async {
                let _ignored = tokio::signal::ctrl_c().await;
            })
            .await
            .map_err(|error| error.to_string())?;
        Ok::<String, String>(bound)
    });
    match outcome {
        Ok(bound) => Ok(emitter.finish_result(json!({
            "code": "session_serve_stopped",
            "listen_address": bound,
        }))),
        Err(message) => Err(domain_stop("session_serve_failed", &message)),
    }
}

/// Why one verb failed. Most failures take the verb's own code; one that an
/// agent should branch on differently names a code of its own.
struct Failure {
    code: Option<&'static str>,
    message: String,
}

impl Failure {
    fn coded(code: &'static str, message: String) -> Self {
        Self {
            code: Some(code),
            message,
        }
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self {
            code: None,
            message,
        }
    }
}

fn session_not_found(session_id: &str) -> Failure {
    Failure::coded(
        "session_not_found",
        format!("no running session `{session_id}`; run `afui host list` to see what is open"),
    )
}

/// Run one verb and report its failure under `error_code`, which names the
/// verb's own family so an agent branching on it can tell a broken frontend
/// from a session that is gone.
fn run_domain(
    emitter: &mut ProcessEmitter,
    error_code: &'static str,
    action: impl FnOnce() -> Result<Value, String>,
) -> Result<u8, CliStop> {
    run_coded(emitter, error_code, || action().map_err(Failure::from))
}

/// [`run_domain`] for a verb with a failure of its own to name.
fn run_coded(
    emitter: &mut ProcessEmitter,
    error_code: &'static str,
    action: impl FnOnce() -> Result<Value, Failure>,
) -> Result<u8, CliStop> {
    match action() {
        Ok(value) => Ok(emitter.finish_result(value)),
        Err(failure) => Err(domain_stop(
            failure.code.unwrap_or(error_code),
            &failure.message,
        )),
    }
}

fn io_error(error: io::Error) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests {
    use agent_first_data::CliOutcome;

    use super::*;

    #[test]
    fn every_combination_round_trips() {
        let cli = cli_spec().unwrap();
        let mut declared = BTreeSet::new();
        for fixture in cli.synthetic_invocations() {
            let CliOutcome::Run(invocation) = cli.resolve_from(fixture.argv).unwrap() else {
                panic!("expected an executable command");
            };
            declared.insert(invocation.action_id().to_owned());
        }
        let handlers = handlers()
            .into_iter()
            .map(|(id, _)| id.to_owned())
            .collect();
        assert_eq!(declared, handlers);
    }

    #[test]
    fn embedded_commands_hide_delivery_and_host_management() {
        let commands = Commands::new(
            vec!["console".into(), "ui".into()],
            Some(UiDeliveryMode::Hosted),
        );
        let specs = commands.specs(&["ui".into()], EMBEDDED_GROUPS);
        let declared: BTreeSet<&str> = specs
            .iter()
            .filter_map(|command| command.command_path.get(1).map(String::as_str))
            .collect();
        assert_eq!(
            declared,
            BTreeSet::from(["frontend", "runtime", "session", "show", "template"])
        );
        let show = specs
            .iter()
            .find(|command| command.command_path == ["ui", "show"])
            .unwrap();
        assert!(
            !show
                .arguments
                .iter()
                .any(|argument| argument.argument_id == "mode")
        );
        let mut spec = CliSpec::new("console", "1.0.0")
            .command(CommandSpec::root())
            .command(CommandSpec::new(["ui"]));
        spec.commands.extend(specs);
        let built = build_afdata_cli(spec).unwrap();
        assert!(
            built
                .resolve_from(["console", "ui", "show", "view", "--data-file", "-"])
                .is_ok()
        );
        assert!(
            built
                .resolve_from([
                    "console",
                    "ui",
                    "show",
                    "view",
                    "--data-file",
                    "-",
                    "--mode",
                    "link"
                ])
                .is_err()
        );
    }

    #[test]
    fn minute_overrides_never_wrap_to_a_shorter_interval() {
        assert_eq!(minutes_as_duration(0), std::time::Duration::ZERO);
        assert_eq!(minutes_as_duration(2), std::time::Duration::from_secs(120));
        assert_eq!(
            minutes_as_duration(u64::MAX),
            std::time::Duration::from_secs(u64::MAX)
        );
    }

    /// `post_session_end` against a real running session — the exact request
    /// `session close` sends, without the registry lookup around it. Making
    /// the session reads the launch file from the environment, which other
    /// tests in this binary change, so that part holds `ENV_LOCK`.
    #[tokio::test]
    async fn post_session_end_reaches_a_real_session_and_reports_its_status() {
        let host = agent_first_ui::UiHost::bind_local().await.unwrap();
        let active = {
            let _guard = crate::ENV_LOCK
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let session = agent_first_ui::UiSession::<()>::new("reviewer", "case_review").unwrap();
            host.attach(
                session,
                axum::Router::new(),
                agent_first_ui::UiExpiry::Never,
            )
            .unwrap()
        };
        let url = active.access_url().to_owned();

        assert_eq!(post_session_end(&url).await.unwrap(), 204);
        assert_eq!(
            active.wait().await.unwrap(),
            agent_first_ui::Outcome::Closed
        );
        // Gone now, the same as any credential that never existed.
        assert_eq!(post_session_end(&url).await.unwrap(), 404);
    }

    #[tokio::test]
    async fn post_session_end_preserves_queries_and_separates_paths() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        for (path, expected) in [
            ("/panel/sub", "/panel/sub/__afui/end"),
            (
                "/panel/sub?handoff_secret=abc",
                "/panel/sub/__afui/end?handoff_secret=abc",
            ),
            (
                "/panel/sub/?handoff_secret=abc",
                "/panel/sub/__afui/end?handoff_secret=abc",
            ),
            // A root path is the empty prefix: one `/`, never two.
            ("/", "/__afui/end"),
            ("/?q=1", "/__afui/end?q=1"),
            // No path at all. The registry never stores this shape — an
            // announced URL is given a `/` first — but the request line is the
            // same if one arrives.
            ("", "/__afui/end"),
            ("?q=1", "/__afui/end?q=1"),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}{path}", listener.local_addr().unwrap());
            let peer = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                assert_eq!(line, format!("POST {expected} HTTP/1.1\r\n"));
                stream.get_mut().write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
            });
            assert_eq!(post_session_end(&url).await.unwrap(), 204);
            peer.await.unwrap();
        }
    }

    #[tokio::test]
    async fn post_session_end_has_a_deadline_when_the_peer_does_not_reply() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/panel", listener.local_addr().unwrap());
        let peer = tokio::spawn(async move {
            let (_stream, _) = listener.accept().await.unwrap();
            std::future::pending::<()>().await;
        });
        let started = std::time::Instant::now();
        let error = post_session_end(&url).await.unwrap_err();
        assert!(error.contains("timed out"));
        assert!(started.elapsed() < std::time::Duration::from_secs(7));
        peer.abort();
    }

    #[tokio::test]
    async fn post_session_end_reports_a_clear_error_for_a_url_it_cannot_use() {
        let error = post_session_end("https://example.com/private-canary/")
            .await
            .unwrap_err();
        assert!(!error.contains("private-canary"));
        assert!(post_session_end("http://127.0.0.1:1/").await.is_err());
    }

    #[tokio::test]
    async fn post_session_end_bounds_and_validates_the_status_without_echoing_the_peer() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        for reply in [
            b"private-canary 204 ignored\r\n".to_vec(),
            b"HTTP/1.1 2040 private-canary\r\n".to_vec(),
            b"HTTP/1.1 099 private-canary\r\n".to_vec(),
            b"HTTP/1.1 204 private-canary".to_vec(),
            b"private-canary".repeat(1024),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/", listener.local_addr().unwrap());
            let peer = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                stream.read_line(&mut String::new()).await.unwrap();
                stream.get_mut().write_all(&reply).await.unwrap();
            });
            let error = post_session_end(&url).await.unwrap_err();
            assert_eq!(
                error,
                agent_first_ui::Error::TransportInterrupted.to_string()
            );
            assert!(!error.contains("private-canary"));
            peer.await.unwrap();
        }
    }

    #[tokio::test]
    async fn post_session_end_does_not_wait_for_a_response_body_or_peer_close() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let peer = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            stream.read_line(&mut String::new()).await.unwrap();
            stream
                .get_mut()
                .write_all(b"HTTP/1.1 204 No Content\r\n\r\n\xff")
                .await
                .unwrap();
            std::future::pending::<()>().await;
        });
        let status =
            tokio::time::timeout(std::time::Duration::from_secs(1), post_session_end(&url))
                .await
                .unwrap()
                .unwrap();
        assert_eq!(status, 204);
        peer.abort();
    }
}
