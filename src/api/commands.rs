//! Provider CLI commands for the operation API.

use std::{
    future::Future,
    net::{IpAddr, Ipv6Addr, SocketAddr},
    time::Instant,
};

use crate::transport::{ListenerFactory, TcpListenerFactory, http_service};
use agent_first_data::{
    ArgSpec, CliStop, Combination, CommandSpec, Event, InvocationReadError, OutputSpec,
    ProcessEmitter, ResolvedInvocation, SourceChannel, SourcedArg, cli_invocation_invalid_event,
    json_error, json_progress,
};
use axum::{Router, http::uri::Authority};
use serde_json::json;

use super::trace;

mod export;
pub use export::run_api_export;

pub const API_SERVE_ACTION: &str = "api_serve";
pub const API_EXPORT_ACTION: &str = "api_export";

/// The `api`, `api serve` and `api export` commands, ready to add to a CliSpec.
pub fn api_commands(default_port: u16) -> Vec<CommandSpec> {
    let access_token = SourcedArg::new(
        "--access-token-secret",
        [SourceChannel::Argv, SourceChannel::Env, SourceChannel::File],
    )
    .about("Required bearer credential")
    .sensitive();
    vec![
        CommandSpec::new(["api"]).about("Serve or export the OpenAPI contract."),
        CommandSpec::new(["api", "serve"])
            .sourced(&access_token)
            .about("Serve the bearer-protected operation API.")
            .arg(
                ArgSpec::option_i64("--port", "PORT")
                    .range(0, i64::from(u16::MAX))
                    .default_i64(i64::from(default_port))
                    .about("TCP port. Use 0 to let the operating system choose."),
            )
            .arg(
                ArgSpec::option("--listen", "IP")
                    .default("127.0.0.1")
                    .about("IP address to bind. Use 0.0.0.0 to listen on all IPv4 addresses."),
            )
            .arg(ArgSpec::option("--advertise", "HOST[:PORT]").about(
                "Published address. Defaults to the listen address or the LAN address for 0.0.0.0.",
            ))
            .combination(
                Combination::new("api-serve")
                    .action(API_SERVE_ACTION)
                    .optional(["port", "listen", "advertise"])
                    .group(access_token.group())
                    .output(OutputSpec::protocol_stream(
                        ["json", "yaml", "plain"],
                        ["stdout", "stderr"],
                        "json",
                        "stdout",
                    )),
            ),
        CommandSpec::new(["api", "export"])
            .about("Write the generated OpenAPI document.")
            .arg(
                ArgSpec::option("--directory", "PATH")
                    .default("openapi")
                    .about("Destination directory."),
            )
            .arg(ArgSpec::flag("--force").about("Replace an existing generated document."))
            .combination(
                Combination::new("api-export")
                    .action(API_EXPORT_ACTION)
                    .optional(["directory", "force"])
                    .output(OutputSpec::protocol_finite(
                        ["json", "yaml", "plain"],
                        ["split", "stdout", "stderr"],
                        "json",
                        "split",
                    )),
            ),
    ]
}

pub struct UiApiServing {
    /// The URL written into the ready event.
    pub api_url: String,
    pub access_token_secret: String,
}

/// Runs `api serve` to completion: reads the flags, binds, asks the Provider
/// for its router, announces readiness, serves until SIGINT or SIGTERM.
///
/// Output goes through the emitter the program's entry built from the
/// invocation's plan; a refusal comes back as the [`CliStop`] to report.
pub fn run_api_serve(
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
    build: impl FnOnce(&UiApiServing) -> Result<Router, String>,
) -> Result<u8, CliStop> {
    run_api_serve_with_listener(invocation, emitter, &TcpListenerFactory, build)
}

/// Run the API command using the application's listener factory.
pub fn run_api_serve_with_listener(
    invocation: &ResolvedInvocation,
    emitter: &mut ProcessEmitter,
    factory: &dyn ListenerFactory,
    build: impl FnOnce(&UiApiServing) -> Result<Router, String>,
) -> Result<u8, CliStop> {
    let access_token_secret = access_token(invocation).map_err(Refusal::into_stop)?;
    let options = ServeOptions::from_invocation(invocation, access_token_secret)
        .map_err(Refusal::into_stop)?;
    let result = (|| {
        let runtime = tokio::runtime::Runtime::new()
            .map_err(|error| format!("create API runtime: {error}"))?;
        runtime.block_on(async {
            let shutdown =
                register_shutdown().map_err(|error| format!("watch shutdown signals: {error}"))?;
            serve(
                options,
                factory,
                build,
                |event| {
                    emitter
                        .emit(event)
                        .map_err(|_| "write API readiness event".into())
                },
                shutdown,
            )
            .await
        })
    })();
    match result {
        Ok(()) => Ok(emitter.finish_result(json!({"code": "api_stopped"}))),
        Err(message) => Err(domain_stop("api_serve_failed", &message)),
    }
}

/// Why the access token could not be had: a domain refusal the caller can act
/// on, or a program-binding defect reported as such.
#[derive(Debug)]
enum Refusal {
    Domain(&'static str, String),
    Stop(CliStop),
}

impl Refusal {
    fn into_stop(self) -> CliStop {
        match self {
            Self::Domain(code, message) => domain_stop(code, &message),
            Self::Stop(stop) => stop,
        }
    }
}

impl From<InvocationReadError> for Refusal {
    fn from(error: InvocationReadError) -> Self {
        Self::Stop(error.into())
    }
}

fn access_token(invocation: &ResolvedInvocation) -> Result<String, Refusal> {
    const CODE: &str = "api_access_token_invalid";
    let source = invocation
        .optional_source("access_token_secret")?
        .ok_or_else(|| Refusal::Domain(CODE, "pass --access-token-secret, --access-token-secret-env or --access-token-secret-file".into()))?;
    let token = source
        .read_secret()
        .map_err(|_| Refusal::Domain(CODE, "could not read the API access token source".into()))?;
    let secret = token.expose_secret();
    let bearer_safe = secret.bytes().all(|byte| {
        byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'+' | b'/' | b'=')
    });
    if !(32..=512).contains(&secret.len()) || !bearer_safe {
        return Err(Refusal::Domain(
            CODE,
            "the API access token must contain 32–512 bearer-safe ASCII characters".into(),
        ));
    }
    Ok(secret.to_owned())
}

struct ServeOptions {
    address: SocketAddr,
    advertise: Option<Authority>,
    access_token_secret: String,
}

impl ServeOptions {
    fn from_invocation(
        invocation: &ResolvedInvocation,
        access_token_secret: String,
    ) -> Result<Self, Refusal> {
        const CODE: &str = "api_serve_failed";
        let port: u16 = invocation.integer("port")?;
        let listen: IpAddr = invocation
            .text("listen")?
            .parse()
            .map_err(|_| Refusal::Domain(CODE, "--listen requires an IP address".into()))?;
        let advertise = invocation
            .optional_text("advertise")?
            .map(parse_advertise)
            .transpose()
            .map_err(|message| Refusal::Domain(CODE, message.into()))?;
        Ok(Self {
            address: SocketAddr::new(listen, port),
            advertise,
            access_token_secret,
        })
    }

    fn api_url(&self, bound: SocketAddr) -> Result<String, String> {
        if let Some(advertise) = &self.advertise {
            let port = advertise.port_u16().unwrap_or(bound.port());
            return Ok(format!("http://{}:{port}", advertise.host()));
        }
        let address = match bound.ip() {
            IpAddr::V4(ip) if ip.is_unspecified() => {
                let ip = crate::lan::primary_lan_ipv4().map_err(|error| {
                    format!("find a LAN IPv4 address or pass --advertise: {error}")
                })?;
                SocketAddr::new(ip.into(), bound.port())
            }
            _ => bound,
        };
        Ok(format!("http://{address}"))
    }
}

fn parse_advertise(text: &str) -> Result<Authority, &'static str> {
    const INVALID: &str = "--advertise requires HOST or HOST:PORT";
    let authority: Authority = if text.parse::<Ipv6Addr>().is_ok() {
        format!("[{text}]").parse()
    } else {
        text.parse()
    }
    .map_err(|_| INVALID)?;
    let host = authority.host();
    if host.is_empty()
        || text.contains('@')
        || (host != authority.as_str() && authority.port_u16().is_none())
    {
        return Err(INVALID);
    }
    if let Some(literal) = host.strip_prefix('[') {
        literal
            .strip_suffix(']')
            .and_then(|value| value.parse::<Ipv6Addr>().ok())
            .ok_or(INVALID)?;
    }
    Ok(authority)
}

async fn serve(
    options: ServeOptions,
    factory: &dyn ListenerFactory,
    build: impl FnOnce(&UiApiServing) -> Result<Router, String>,
    ready: impl FnOnce(Event) -> Result<(), String>,
    stopped: impl Future<Output = ()> + Send + 'static,
) -> Result<(), String> {
    let started = Instant::now();
    let listener = factory
        .bind(options.address)
        .map_err(|error| format!("bind API listener: {error}"))?;
    let bound = listener
        .local_addr()
        .map_err(|error| format!("read API listener address: {error}"))?;
    let serving = UiApiServing {
        api_url: options.api_url(bound)?,
        access_token_secret: options.access_token_secret,
    };
    let app = build(&serving).map_err(|message| {
        if message.is_empty() {
            "could not build the operation API router".into()
        } else {
            message.replace(&serving.access_token_secret, "***")
        }
    })?;
    ready(
        json_progress(json!({
            "phase": "api_ready",
            "message": "The operation API is ready.",
            "api_url": serving.api_url,
            "openapi_url": format!("{}/openapi.json", serving.api_url),
            "listen": bound.ip().to_string(),
            "port": bound.port(),
        }))
        .trace(trace(started))
        .build(),
    )?;
    let (listener, app) = http_service(listener, app);
    axum::serve(listener, app)
        .with_graceful_shutdown(stopped)
        .await
        .map_err(|error| format!("serve the operation API: {error}"))
}

#[cfg(unix)]
fn register_shutdown() -> std::io::Result<impl Future<Output = ()> + Send + 'static> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => {},
            _ = terminate.recv() => {},
        }
    })
}

#[cfg(windows)]
fn register_shutdown() -> std::io::Result<impl Future<Output = ()> + Send + 'static> {
    let mut interrupt = tokio::signal::windows::ctrl_c()?;
    Ok(async move {
        interrupt.recv().await;
    })
}

/// A domain failure: an error event under `code`, exit 1.
fn domain_stop(code: &str, message: &str) -> CliStop {
    let event = json_error(code, message)
        .build()
        .unwrap_or_else(|error| cli_invocation_invalid_event(&error.to_string()));
    CliStop::new(event, 1)
}

#[cfg(test)]
mod tests;
