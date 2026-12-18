#![allow(clippy::unwrap_used)]

use agent_first_data::{CliOutcome, CliSpec, assert_strict_event};
use tokio::sync::oneshot;

use super::*;
use crate::{
    UiApiInfo,
    api::UiApi,
    operations::{UiOperationReply, UiOperations},
};

const TOKEN: &str = "inspector-bearer-credential-123456";

fn invocation(args: &[&str]) -> ResolvedInvocation {
    let mut spec = CliSpec::new("inspector", "1").command(CommandSpec::root());
    for command in api_commands(8080) {
        spec = spec.command(command);
    }
    let outcome = spec
        .build()
        .unwrap()
        .resolve_from(
            ["inspector", "api", "serve"]
                .into_iter()
                .chain(args.iter().copied()),
        )
        .unwrap();
    let CliOutcome::Run(invocation) = outcome else {
        unreachable!("expected api serve invocation");
    };
    invocation
}

/// The domain refusal a read produced; anything else is a failed test.
fn refusal<T: std::fmt::Debug>(result: Result<T, Refusal>) -> (&'static str, String) {
    match result.unwrap_err() {
        Refusal::Domain(code, message) => (code, message),
        Refusal::Stop(stop) => panic!("not a domain refusal: {stop:?}"),
    }
}

fn options(args: &[&str]) -> ServeOptions {
    ServeOptions::from_invocation(&invocation(args), TOKEN.into()).unwrap()
}

#[tokio::test]
async fn announces_a_live_port_and_serves_until_stopped() {
    let (ready_tx, ready_rx) = oneshot::channel();
    let (stop_tx, stop_rx) = oneshot::channel();
    let mut operations = UiOperations::new();
    operations
        .register(
            "inspect",
            "Inspect a value.",
            |_: &(), _, input: std::collections::BTreeMap<String, u16>| {
                UiOperationReply::Ready(Ok(input))
            },
        )
        .unwrap();
    let exposed = operations.expose_all();
    let info = UiApiInfo {
        title: "Inspector".into(),
        version: "1".into(),
        description: String::new(),
    };
    let expected = exposed.openapi(&info);
    let task = tokio::spawn(serve(
        options(&["--port", "0"]),
        &TcpListenerFactory,
        move |serving| {
            assert_eq!(serving.access_token_secret, TOKEN);
            Ok(UiApi::new(
                exposed.openapi(&info),
                exposed,
                std::sync::Arc::new(()),
                serving.access_token_secret.clone(),
            )
            .router())
        },
        |event| {
            assert!(ready_tx.send(event).is_ok());
            Ok(())
        },
        async { stop_rx.await.unwrap() },
    ));
    let event = ready_rx.await.unwrap();
    let value = event.as_value();
    assert_strict_event(value).unwrap();
    assert_eq!(value["kind"], "progress");
    assert!(!value.to_string().contains(TOKEN));
    assert!(value["trace"]["duration_ms"].is_u64());
    let progress = &value["progress"];
    assert_eq!(progress["phase"], "api_ready");
    assert_eq!(progress["listen"], "127.0.0.1");
    let port = progress["port"].as_u64().unwrap();
    assert_ne!(port, 0);
    let api_url = format!("http://127.0.0.1:{port}");
    let openapi_url = format!("{api_url}/openapi.json");
    assert_eq!(progress["api_url"], api_url);
    assert_eq!(progress["openapi_url"], openapi_url);
    let client = reqwest::Client::new();
    let health: serde_json::Value = client
        .get(format!("{api_url}/health"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["result"], json!({"status": "ok"}));
    let document: serde_json::Value = client
        .get(openapi_url)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(document, expected);
    stop_tx.send(()).unwrap();
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn build_failure_prevents_readiness_and_redacts_credentials() {
    for (detail, expected) in [
        (format!("failed with {TOKEN}"), "failed with ***"),
        (String::new(), "could not build the operation API router"),
    ] {
        let mut announced = false;
        let message = serve(
            options(&["--port", "0"]),
            &TcpListenerFactory,
            |_| Err(detail),
            |_| {
                announced = true;
                Ok(())
            },
            std::future::pending(),
        )
        .await
        .unwrap_err();
        assert!(!announced);
        assert_eq!(message, expected);
        assert!(json_error("api_serve_failed", &message).build().is_ok());
    }
}

#[test]
fn uses_advertised_host_and_optional_port() {
    let bound = "127.0.0.1:37205".parse().unwrap();
    for (host, url) in [
        ("inspect.example:9210", "http://inspect.example:9210"),
        ("inspect.example", "http://inspect.example:37205"),
        ("[fd00::2]:9210", "http://[fd00::2]:9210"),
        ("fd00::2", "http://[fd00::2]:37205"),
    ] {
        assert_eq!(options(&["--advertise", host]).api_url(bound).unwrap(), url);
    }
}

#[test]
fn rejects_missing_and_invalid_credentials_without_echoing_them() {
    let (code, _) = refusal(access_token(&invocation(&[])));
    assert_eq!(code, "api_access_token_invalid");
    for token in ["inspector-short", "inspector-credential-with-illegal-!"] {
        let (code, message) = refusal(access_token(&invocation(&["--access-token-secret", token])));
        assert_eq!(code, "api_access_token_invalid");
        assert!(!message.contains(token));
    }
    assert_eq!(
        access_token(&invocation(&["--access-token-secret", TOKEN])).unwrap(),
        TOKEN
    );
}

/// The port is a fixed-range integer, so the registry refuses anything outside
/// `0..=65535` as a usage error before the handler runs; both bounds pass.
#[test]
fn the_port_range_is_declared_in_the_registry() {
    let mut spec = CliSpec::new("inspector", "1").command(CommandSpec::root());
    for command in api_commands(8080) {
        spec = spec.command(command);
    }
    let cli = spec.build().unwrap();
    for port in ["-1", "65536"] {
        let error = cli
            .resolve_from(["inspector", "api", "serve", "--port", port])
            .err()
            .unwrap_or_else(|| panic!("--port {port} was accepted"));
        assert_eq!(error.exit_code(), 2, "--port {port}");
    }
    for port in ["0", "65535"] {
        assert_eq!(options(&["--port", port]).address.port().to_string(), port);
    }
}

#[tokio::test]
async fn an_injected_listener_serves_api_requests_with_connection_metadata() {
    use crate::transport::{AcceptedStream, ConnectionInfo, IpListener, Listener, TransportFuture};
    use axum::extract::Extension;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

    struct Factory(Mutex<Option<DuplexStream>>);
    struct Bound(Option<DuplexStream>);

    impl ListenerFactory for Factory {
        fn bind(&self, _: SocketAddr) -> std::io::Result<Box<dyn IpListener>> {
            Ok(Box::new(Bound(self.0.lock().unwrap().take())))
        }
    }

    impl IpListener for Bound {
        fn local_addr(&self) -> std::io::Result<SocketAddr> {
            Ok(SocketAddr::from(([127, 0, 0, 1], 1024)))
        }
    }

    impl Listener for Bound {
        fn accept(&mut self) -> TransportFuture<'_, AcceptedStream> {
            Box::pin(async {
                if let Some(stream) = self.0.take() {
                    AcceptedStream {
                        stream: Box::new(stream),
                        info: ConnectionInfo {
                            peer_addr: None,
                            metadata: Some(Arc::new("inspector")),
                        },
                    }
                } else {
                    std::future::pending().await
                }
            })
        }
    }

    let (mut client, server) = tokio::io::duplex(4096);
    let (stop, stopped) = oneshot::channel();
    let task = tokio::spawn(async move {
        serve(
            options(&[]),
            &Factory(Mutex::new(Some(server))),
            |_| {
                Ok(Router::new().fallback(
                    |Extension(info): Extension<ConnectionInfo>| async move {
                        *info.metadata.unwrap().downcast::<&str>().unwrap()
                    },
                ))
            },
            |_| Ok(()),
            async { stopped.await.unwrap() },
        )
        .await
        .unwrap();
    });
    client
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut response = String::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        client.read_to_string(&mut response),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(response.starts_with("HTTP/1.1 200"));
    assert!(response.ends_with("inspector"));
    stop.send(()).unwrap();
    task.await.unwrap();
}
