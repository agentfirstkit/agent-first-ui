use std::{process::ExitCode, sync::Arc};

use agent_first_data::{
    CliHandler, CliMain, CliSpec, CliStop, CommandSpec, ProcessEmitter, ResolvedInvocation,
    build_afdata_cli, cli_invocation_invalid_event, json_error,
};
use agent_first_ui::{
    UiApiInfo,
    api::{
        API_EXPORT_ACTION, API_SERVE_ACTION, UiApi, api_commands, run_api_export, run_api_serve,
    },
    operations::{UiExposedOperations, UiOperationReply, UiOperations},
};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Deserialize, JsonSchema)]
struct EchoInput {
    text: String,
}

fn operations() -> agent_first_ui::Result<UiExposedOperations<()>> {
    let mut operations = UiOperations::new();
    operations.register(
        "echo_text",
        "Echo the supplied text.",
        |_: &(), _, input: EchoInput| UiOperationReply::Ready(Ok(input.text)),
    )?;
    Ok(operations.expose_all())
}

fn api_info() -> UiApiInfo {
    UiApiInfo {
        title: "Inspector".into(),
        version: "1".into(),
        description: "Inspect recorded values.".into(),
    }
}

type Run = fn(&ResolvedInvocation, &mut ProcessEmitter) -> Result<u8, CliStop>;

fn serve(invocation: &ResolvedInvocation, emitter: &mut ProcessEmitter) -> Result<u8, CliStop> {
    run_api_serve(invocation, emitter, |serving| {
        let operations = operations().map_err(|error| error.to_string())?;
        Ok(UiApi::new(
            operations.openapi(&api_info()),
            operations,
            Arc::new(()),
            serving.access_token_secret.clone(),
        )
        .router())
    })
}

fn export(invocation: &ResolvedInvocation, emitter: &mut ProcessEmitter) -> Result<u8, CliStop> {
    let operations = operations().map_err(|error| {
        let event = json_error("operation_registration_failed", &error.to_string())
            .build()
            .unwrap_or_else(|error| cli_invocation_invalid_event(&error.to_string()));
        CliStop::new(event, 1)
    })?;
    run_api_export(invocation, emitter, &operations.openapi(&api_info()))
}

fn main() -> ExitCode {
    let mut spec = CliSpec::new("inspector", env!("CARGO_PKG_VERSION"))
        .about("Inspect recorded values.")
        .command(CommandSpec::root());
    for command in api_commands(8080) {
        spec = spec.command(command);
    }
    CliMain::new(build_afdata_cli(spec), |_| {
        [
            (API_SERVE_ACTION, (|_| Ok(serve as Run)) as CliHandler<Run>),
            (API_EXPORT_ACTION, |_| Ok(export as Run)),
        ]
    })
    .run(std::env::args_os(), |run, invocation, emitter| {
        run(invocation, emitter)
    })
}
