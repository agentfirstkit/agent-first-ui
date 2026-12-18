#![cfg(feature = "web")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/launch.rs"]
mod launch;

use std::time::Duration;

#[path = "support/control.rs"]
mod control;
#[path = "support/ws.rs"]
mod ws;

use agent_first_ui::operations::{UiCallerKind, UiOperationReply, UiOperationStep, UiOperations};
use agent_first_ui::runtime_client::{
    ClientEvent, ClientValues, ConnectionState, HostRequest, UiRuntimeClient, json_value,
};
use agent_first_ui::wire;
use agent_first_ui::{
    SessionServer, UiAudience, UiBytesOffer, UiBytesPolicy, UiBytesSource, UiExpiry,
    UiFocusDisposition, UiFocusDispositions, UiFocusValues, UiHost, UiHostOffer, UiIncoming,
    UiPayload, UiRequest, UiRuntimeOptions, UiSession, UiSessionIsolation, UiSessionRuntime,
    UiSurfaceDeclaration, session_mount_url,
};
use axum::Router;
use serde_json::{Value, json};
use tokio::sync::watch;

#[tokio::test]
async fn control_connection_keeps_the_upgrade_status_across_retries() {
    use agent_first_ui::runtime_client::UiControlClient;
    use axum::http::{StatusCode, header};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let app = Router::new().fallback(|| async {
            (
                StatusCode::TEMPORARY_REDIRECT,
                [(header::LOCATION, "/a-private-session-address")],
            )
        });
        axum::serve(listener, app).await.unwrap();
    });

    let client = UiControlClient::connect(&format!("http://{address}/"), "diagnostics").unwrap();
    until(&mut client.subscribe_connection(), |state| {
        *state == ConnectionState::Reconnecting
    })
    .await;
    let failure = client.last_connection_failure().expect("upgrade failure");
    assert_eq!(failure.code(), "ui_websocket_upgrade_failed");
    assert!(failure.message().contains("HTTP 307"), "{failure:?}");
    assert!(!failure.message().contains("a-private-session-address"));
    client.close();
    server.abort();
}

/// A runtime that answers every hello with `answer` and hangs up, counting
/// the connections it was asked for.
async fn runtime_answering(
    answer: Vec<u8>,
) -> (
    std::net::SocketAddr,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    use futures_util::{SinkExt, StreamExt};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let connections = std::sync::Arc::new(AtomicUsize::new(0));
    let counted = std::sync::Arc::clone(&connections);
    let server = tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            counted.fetch_add(1, Ordering::SeqCst);
            let answer = answer.clone();
            tokio::spawn(async move {
                let mut socket = ws::accept_async(stream).await;
                let _hello = socket.next().await;
                let _ = socket.send(ws::Message::Binary(answer)).await;
                let _ = socket.close().await;
            });
        }
    });
    (address, connections, server)
}

/// What a runtime of the session protocol before 2.0 answered a 2.0 hello
/// with, as captured from one: its refusal frame was field 13 of `Frame`,
/// the field that is `restart` in 2.0, holding `{code, message}`.
fn earlier_protocol_refusal() -> Vec<u8> {
    let field = |tag: u8, body: &[u8]| {
        let mut bytes = vec![tag, u8::try_from(body.len()).unwrap()];
        bytes.extend_from_slice(body);
        bytes
    };
    let error = [
        field(0x0a, b"ui_protocol_invalid"),
        field(0x12, b"the first frame must be a hello"),
    ]
    .concat();
    // Batch.frames (field 1) holding one Frame whose field 13 is the error.
    field(0x0a, &field(0x6a, &error))
}

/// A runtime that does not speak this session protocol is reported as such,
/// once, instead of being retried as if it had only dropped the connection.
#[tokio::test]
async fn a_runtime_of_another_session_protocol_ends_the_client_with_that_reason() {
    use std::sync::atomic::Ordering;

    for (case, answer) in [
        ("an earlier protocol's refusal", earlier_protocol_refusal()),
        ("bytes that are no batch of frames", vec![0xff; 8]),
    ] {
        let (address, connections, server) = runtime_answering(answer).await;
        let client = UiRuntimeClient::connect(
            &format!("http://{address}/"),
            "0193b8a0-4c1e-7cc1-9f2a-1c6a1c4c9d01",
            agent_first_ui::UiParticipantRole::viewer(),
        )
        .unwrap();
        let state = until(&mut client.subscribe_connection(), |state| {
            matches!(state, ConnectionState::Closed(_))
        })
        .await;
        let ConnectionState::Closed(error) = state else {
            unreachable!()
        };
        assert_eq!(
            error.code(),
            "ui_protocol_unrecognized",
            "{case}: {error:?}"
        );
        assert!(
            error.message().contains("session protocol 2.0"),
            "{case}: {error:?}"
        );
        assert!(!error.is_retryable(), "{case}");
        assert_eq!(client.last_connection_failure(), Some(error), "{case}");
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(
            connections.load(Ordering::SeqCst),
            1,
            "{case}: no reconnect"
        );
        server.abort();
    }
}

async fn until<T: Clone>(receiver: &mut watch::Receiver<T>, check: impl Fn(&T) -> bool) -> T {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let value = receiver.borrow_and_update().clone();
            if check(&value) {
                return value;
            }
            receiver.changed().await.unwrap();
        }
    })
    .await
    .expect("runtime update arrives")
}

/// A host that answers focus requests.
fn focus_host() -> agent_first_ui::UiParticipantRole {
    agent_first_ui::UiParticipantRole::Host(UiHostOffer::default().with_focus(Default::default()))
}

/// A focus request a host holds: its values, as JSON, and the disposition the
/// runtime admitted.
fn focus_of(request: &HostRequest) -> (UiFocusValues, UiFocusDisposition) {
    let wire::host_method::Method::Focus(focus) = &request.method else {
        panic!("a focus request");
    };
    (focus.focus_values().unwrap(), focus.disposition().into())
}

/// A value the Provider published, as JSON.
fn held(values: &ClientValues, key: &str) -> Option<Value> {
    values
        .get(key)
        .map(|value| serde_json::from_slice(&value.payload.data).unwrap())
}

/// The next request the Provider receives; a viewer that starts from nothing
/// is reported first and is not what these steps look at.
async fn next_request(runtime: &UiSessionRuntime) -> UiRequest {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let UiIncoming::Request(request) = runtime.recv().await.unwrap().unwrap() {
                return request;
            }
        }
    })
    .await
    .expect("a request arrives")
}

async fn state_is(client: &UiRuntimeClient, value: u64) {
    until(&mut client.subscribe_values(), |values| {
        held(values, "state").is_some_and(|state| state["value"] == value)
    })
    .await;
}

// The launch file is process-wide. Keep it alive and restore the inherited
// value before releasing the lock, including when a test fails.
struct TestLaunch {
    previous: Option<std::ffi::OsString>,
    _directory: tempfile::TempDir,
    _env: tokio::sync::MutexGuard<'static, ()>,
}

impl TestLaunch {
    async fn new() -> Self {
        static ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let guard = ENV.lock().await;
        let directory = tempfile::tempdir().unwrap();
        let previous = std::env::var_os("AFUI_LAUNCH_FILE");
        unsafe {
            std::env::set_var("AFUI_LAUNCH_FILE", launch::configuration(directory.path()));
        }
        Self {
            previous,
            _directory: directory,
            _env: guard,
        }
    }
}

impl Drop for TestLaunch {
    fn drop(&mut self) {
        unsafe {
            match &self.previous {
                Some(value) => std::env::set_var("AFUI_LAUNCH_FILE", value),
                None => std::env::remove_var("AFUI_LAUNCH_FILE"),
            }
        }
    }
}

#[tokio::test]
async fn native_operation_calls_use_the_exposed_table_in_send_order() {
    use std::future::{Future, poll_fn};
    use std::sync::Mutex;
    use std::task::Poll;

    #[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
    struct Input {
        sequence: u32,
    }

    #[derive(Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
    struct Output {
        sequence: u32,
        program: bool,
    }

    let _launch = TestLaunch::new().await;
    tokio::time::timeout(Duration::from_secs(30), async {
        let host = UiHost::bind_local().await.unwrap();
        let (session, runtime) = UiSession::<()>::new("inspector", "operations")
            .unwrap()
            .with_runtime()
            .unwrap();
        let active = host
            .attach(session, Router::new(), UiExpiry::Never)
            .unwrap();
        let program = UiRuntimeClient::connect_with_options(
            active.access_url(),
            "console",
            agent_first_ui::UiParticipantRole::viewer(),
            agent_first_ui::runtime_client::UiRuntimeConnectOptions {
                hello: agent_first_ui::runtime_client::ClientHello {
                    caller: UiCallerKind::Program,
                    content: None,
                },
            },
        )
        .unwrap();
        let person = UiRuntimeClient::connect(
            active.access_url(),
            "reviewer",
            agent_first_ui::UiParticipantRole::viewer(),
        )
        .unwrap();
        let mut viewers = runtime.subscribe_participants();
        let viewers = until(&mut viewers, |viewers| {
            viewers.contains_key("console") && viewers.contains_key("reviewer")
        })
        .await;

        let mut operations = UiOperations::<Mutex<Vec<u32>>>::new();
        operations
            .register(
                "echo_sequence",
                "Echo the input sequence.",
                |seen, caller, input: Input| {
                    seen.lock().unwrap().push(input.sequence);
                    let output = Output {
                        sequence: input.sequence,
                        program: caller.kind == UiCallerKind::Program,
                    };
                    UiOperationReply::Pending(Box::pin(async move { Ok(output) }))
                },
            )
            .unwrap();
        operations
            .register(
                "add_numbers",
                "Add the supplied numbers.",
                |_, _, _: Input| -> UiOperationReply<u32> {
                    panic!("the unexposed handler must not run");
                },
            )
            .unwrap();
        operations
            .register_idempotent(
                "remember_sequence",
                "Remember the input sequence.",
                |seen, caller, input: Input| {
                    seen.lock().unwrap().push(input.sequence);
                    UiOperationReply::Ready(Ok(caller.idempotency_key.clone()))
                },
            )
            .unwrap();
        let exposed = operations
            .expose(&["echo_sequence", "remember_sequence"])
            .unwrap();
        let seen = Mutex::new(Vec::new());

        let input = Input { sequence: 10 };
        let (result, ()) = tokio::join!(
            person.call_operation_with_key::<_, String>(
                "remember_sequence",
                &input,
                Some("review-key")
            ),
            async {
                let request = next_request(&runtime).await;
                let UiOperationStep::Done(answer) =
                    exposed.handle(&seen, &runtime, &viewers, request)
                else {
                    panic!("the operation answers immediately");
                };
                assert!(answer.succeeded());
                answer.send().unwrap();
            }
        );
        assert_eq!(result.unwrap(), "review-key");
        assert_eq!(*seen.lock().unwrap(), [10]);
        seen.lock().unwrap().clear();

        let input = Input { sequence: 20 };
        let (result, ()) = tokio::join!(
            person.call_operation::<_, Output>("echo_sequence", &input),
            async {
                let request = next_request(&runtime).await;
                let UiOperationStep::Pending(answer) =
                    exposed.handle(&seen, &runtime, &viewers, request)
                else {
                    panic!("the exposed handler returns a pending answer");
                };
                let answer = answer.await;
                assert_eq!(answer.operation(), Some("echo_sequence"));
                assert!(answer.succeeded());
                answer.send().unwrap();
            }
        );
        assert_eq!(
            result.unwrap(),
            Output {
                sequence: 20,
                program: false,
            }
        );

        let (result, ()) = tokio::join!(
            program.call_operation::<_, Output>("add_numbers", &input),
            async {
                let request = next_request(&runtime).await;
                let UiOperationStep::Done(answer) =
                    exposed.handle(&seen, &runtime, &viewers, request)
                else {
                    panic!("an unexposed operation fails immediately");
                };
                assert_eq!(answer.operation(), None);
                assert!(!answer.succeeded());
                answer.send().unwrap();
            }
        );
        assert_eq!(result.unwrap_err().code(), "operation_unknown");

        let inputs = (0..20)
            .map(|sequence| Input { sequence })
            .collect::<Vec<_>>();
        let (results, ()) = tokio::join!(
            async {
                let mut calls = inputs
                    .iter()
                    .map(|input| {
                        Box::pin(program.call_operation::<_, Output>("echo_sequence", input))
                    })
                    .collect::<Vec<_>>();
                // The first poll queues each request. Poll in send order before
                // waiting for any answer.
                poll_fn(|cx| {
                    for call in &mut calls {
                        assert!(call.as_mut().poll(cx).is_pending());
                    }
                    Poll::Ready(())
                })
                .await;
                futures_util::future::join_all(calls).await
            },
            async {
                for _ in &inputs {
                    let request = next_request(&runtime).await;
                    let UiOperationStep::Pending(answer) =
                        exposed.handle(&seen, &runtime, &viewers, request)
                    else {
                        panic!("the exposed handler returns a pending answer");
                    };
                    answer.await.send().unwrap();
                }
            }
        );
        for (result, input) in results.into_iter().zip(inputs) {
            assert_eq!(
                result.unwrap(),
                Output {
                    sequence: input.sequence,
                    program: true,
                }
            );
        }
        let expected = std::iter::once(20).chain(0..20).collect::<Vec<_>>();
        assert_eq!(*seen.lock().unwrap(), expected);
    })
    .await
    .expect("operation requests complete");
}

#[tokio::test]
async fn three_surfaces_native_requests_focus_bytes_and_reconnect_direct_and_proxied() {
    tokio::time::timeout(Duration::from_secs(60), exercise_surfaces())
        .await
        .expect("surface runtime scenario completes");
}

async fn exercise_surfaces() {
    let _launch = TestLaunch::new().await;
    for proxied in [false, true] {
        let host = UiHost::bind_local().await.unwrap();
        let mut surfaces = Vec::new();
        let mut runtimes = Vec::new();
        for index in 0..3 {
            let declaration = UiSurfaceDeclaration {
                contract: format!("inspector.panel-{index}"),
                requires: agent_first_ui::UiContract::new(agent_first_ui::UiVersion::new(1, 0)),
                cardinality: agent_first_ui::UiSurfaceCardinality::Multiple,
                schemas: [("state".to_owned(), "schemas/state.json".to_owned())].into(),
                default_panel: "console".into(),
                panels: vec![agent_first_ui::UiPanelDeclaration {
                    id: "console".into(),
                    title: "Console".into(),
                    reads_focus: if index == 2 {
                        vec!["inspector:other".into()]
                    } else {
                        vec!["inspector:item".into()]
                    },
                    requests_focus: vec!["inspector:item".into()],
                }],
            };
            let (session, runtime) = UiSession::<()>::new("inspector", format!("panel-{index}"))
                .unwrap()
                .with_context("native-client-fixture")
                .unwrap()
                .with_declaration(declaration)
                .unwrap()
                .with_runtime_options(UiRuntimeOptions {
                    bytes_policy: Some(UiBytesPolicy::new(1024, ["image/png"])),
                    ..UiRuntimeOptions::default()
                })
                .unwrap();
            for revision in 1..=1000 {
                runtime
                    .publish_value(UiAudience::All, "state", &json!({"value": revision}))
                    .unwrap();
            }
            surfaces.push(
                host.attach(session, Router::new(), UiExpiry::Never)
                    .unwrap(),
            );
            runtimes.push(runtime);
        }
        let mut addresses: Vec<String> = surfaces
            .iter()
            .map(|surface| surface.access_url().to_owned())
            .collect();
        let mut proxy_stop = None;
        let mut proxy_task = None;
        if proxied {
            let server = SessionServer::new("127.0.0.1:0".parse().unwrap())
                .with_resolver(
                    agent_first_ui::SessionResolver::default()
                        .with_external(std::sync::Arc::new(agent_first_ui::transport::TcpDialer)),
                )
                .with_context_filter("native-client-fixture")
                .with_session_origin_ports()
                .bind()
                .await
                .unwrap();
            let access = server.access_url().to_owned();
            let (stop, stopped) = tokio::sync::oneshot::channel();
            proxy_task = Some(tokio::spawn(server.run(async {
                let _stop = stopped.await;
            })));
            proxy_stop = Some(stop);
            let host = control::connect(&access, "01890cf1-7c38-7e32-af6f-93bfb3990001").await;
            let (sessions, _) = control::fresh(&host).await;
            for (index, surface) in surfaces.iter().enumerate() {
                let mount = sessions
                    .iter()
                    .find(|entry| entry.session_id == surface.metadata().session_id.as_str())
                    .unwrap()
                    .mount
                    .clone()
                    .unwrap();
                addresses[index] = session_mount_url(
                    &url::Url::parse(&access).unwrap(),
                    UiSessionIsolation::Port,
                    &mount.mount_secret,
                    mount.mount_port,
                )
                .unwrap()
                .to_string();
            }
        }
        let clients: Vec<_> = addresses
            .iter()
            .enumerate()
            .map(|(index, address)| {
                let id = format!("fixture-{proxied}-{index}");
                // The first host is the one that opens page requests, and says how.
                if index == 0 {
                    UiRuntimeClient::connect(
                        address,
                        &id,
                        agent_first_ui::UiParticipantRole::Host(UiHostOffer::default().with_focus(
                            UiFocusDispositions::default().with(
                                "inspector:item",
                                [UiFocusDisposition::New, UiFocusDisposition::Background],
                            ),
                        )),
                    )
                    .unwrap()
                } else {
                    UiRuntimeClient::connect(address, &id, focus_host()).unwrap()
                }
            })
            .collect();
        for client in &clients {
            until(&mut client.subscribe_connection(), |state| {
                *state == ConnectionState::Live
            })
            .await;
            state_is(client, 1000).await;
            let metadata = client.subscribe_metadata().borrow().clone().unwrap();
            assert_eq!(metadata.context.as_deref(), Some("native-client-fixture"));
            assert_eq!(
                metadata.declaration.as_ref().unwrap().schemas["state"],
                "schemas/state.json"
            );
        }
        // A slow renderer borrows the newest value, not a queue of every one.
        for revision in 1001..=2000 {
            runtimes[0]
                .publish_value(UiAudience::All, "state", &json!({"value": revision}))
                .unwrap();
        }
        state_is(&clients[0], 2000).await;

        // Reconnecting an in-flight request keeps its identity and runs it once.
        let request = clients[0]
            .request_value(&json!({"operation": "one"}))
            .await
            .unwrap();
        let provider_request = next_request(&runtimes[0]).await;
        let mut connection = clients[0].subscribe_connection();
        clients[0].reconnect().unwrap();
        until(&mut connection, |state| {
            *state == ConnectionState::Reconnecting
        })
        .await;
        until(&mut connection, |state| *state == ConnectionState::Live).await;
        provider_request.finish(&json!({"done": true})).unwrap();
        assert_eq!(
            request.json::<Value>().await.unwrap(),
            json!({"done": true})
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(100), runtimes[0].recv())
                .await
                .is_err()
        );

        let cancelled = clients[0]
            .request_value(&json!({"operation": "cancel"}))
            .await
            .unwrap();
        let mut provider_request = next_request(&runtimes[0]).await;
        cancelled.cancel();
        provider_request.cancelled().await;
        assert!(provider_request.is_cancelled());
        assert_eq!(
            cancelled.json::<Value>().await.unwrap_err().code(),
            "ui_request_cancelled"
        );
        drop(provider_request);

        // A focus request is routed to the host and answered there.
        let selection: UiFocusValues = [("inspector:item".into(), json!("item-42"))].into();
        let requested = clients[0].request_focus(&selection).await.unwrap();
        let request = until(&mut clients[0].subscribe_host_requests(), |requests| {
            !requests.is_empty()
        })
        .await
        .remove(0);
        let (values, _) = focus_of(&request);
        assert_eq!(values, selection);
        for client in &clients[..2] {
            client.push_focus(values.clone()).unwrap();
        }
        clients[0]
            .answer_host_request(&request.request_id, Ok(wire::HostResult::focus(true)))
            .unwrap();
        assert!(requested.focus_accepted().await.unwrap());
        until(&mut clients[1].subscribe_focus(), |focus| {
            focus == &selection
        })
        .await;
        until(&mut runtimes[1].subscribe_focus(), |focus| {
            focus == &selection
        })
        .await;
        assert!(clients[2].subscribe_focus().borrow().is_empty());
        let invalid = clients[0]
            .request_focus(&[("inspector:undeclared".into(), json!("x"))].into())
            .await
            .unwrap();
        assert_eq!(
            invalid.focus_accepted().await.unwrap_err().code(),
            "ui_focus_invalid"
        );

        // Messages sent while a client is away reach it in order after it
        // comes back, each once.
        let mut events = clients[0].subscribe_events();
        runtimes[0]
            .send_message(UiAudience::All, &json!({"number": 1}))
            .unwrap();
        loop {
            if let ClientEvent::Message(payload) = events.recv().await.unwrap() {
                assert_eq!(
                    serde_json::from_slice::<Value>(&payload.data).unwrap()["number"],
                    1
                );
                break;
            }
        }
        let mut connection = clients[0].subscribe_connection();
        clients[0].reconnect().unwrap();
        until(&mut connection, |state| {
            *state == ConnectionState::Reconnecting
        })
        .await;
        for number in 2..=5 {
            runtimes[0]
                .send_message(UiAudience::All, &json!({"number": number}))
                .unwrap();
        }
        for expected in 2..=5 {
            loop {
                match events.recv().await.unwrap() {
                    ClientEvent::Message(payload) => {
                        let payload: Value = serde_json::from_slice(&payload.data).unwrap();
                        assert_eq!(payload["number"], expected);
                        break;
                    }
                    ClientEvent::Restart => {
                        panic!("a client that came back within the window must not restart")
                    }
                    _ => {}
                }
            }
        }
        until(&mut connection, |state| *state == ConnectionState::Live).await;

        // An empty focus is meaningful: clearing it while a renderer is
        // disconnected must clear its retained selection on the next welcome.
        let helper =
            UiRuntimeClient::connect(&addresses[0], &format!("helper-{proxied}"), focus_host())
                .unwrap();
        until(&mut helper.subscribe_connection(), |state| {
            *state == ConnectionState::Live
        })
        .await;
        let mut connection = clients[0].subscribe_connection();
        clients[0].reconnect().unwrap();
        until(&mut connection, |state| {
            *state == ConnectionState::Reconnecting
        })
        .await;
        helper.push_focus(UiFocusValues::new()).unwrap();
        until(&mut runtimes[0].subscribe_focus(), |focus| focus.is_empty()).await;
        until(&mut connection, |state| *state == ConnectionState::Live).await;
        assert!(clients[0].subscribe_focus().borrow().is_empty());
        helper.close();

        // An unanswered focus request survives the host reconnecting under the
        // same identity; withdrawing it removes the host's pending request.
        let mut requests = clients[0].subscribe_host_requests();
        let cancelled_focus = clients[0].request_focus(&selection).await.unwrap();
        let outstanding = until(&mut requests, |requests| !requests.is_empty())
            .await
            .remove(0);
        let mut connection = clients[0].subscribe_connection();
        clients[0].reconnect().unwrap();
        until(&mut connection, |state| {
            *state == ConnectionState::Reconnecting
        })
        .await;
        until(&mut connection, |state| *state == ConnectionState::Live).await;
        let replayed = until(&mut requests, |requests| !requests.is_empty())
            .await
            .remove(0);
        assert_eq!(outstanding, replayed);
        cancelled_focus.cancel();
        assert_eq!(
            cancelled_focus.focus_accepted().await.unwrap_err().code(),
            "ui_request_cancelled"
        );
        until(&mut requests, |requests| requests.is_empty()).await;

        // Native reads use the same session or proxy address as the runtime.
        let offer = runtimes[0]
            .offer_bytes(UiBytesSource::Memory(vec![1, 2, 3, 4].into()), "image/png")
            .unwrap();
        let reference = offer.reference();
        assert_eq!(
            clients[0].read_all(&reference, 4).await.unwrap().to_vec(),
            vec![1, 2, 3, 4]
        );
        assert_eq!(
            clients[0].read_all(&reference, 3).await.unwrap_err().code(),
            "ui_limit_exceeded"
        );
        let released = runtimes[0]
            .offer_bytes(UiBytesSource::Memory(vec![5, 6].into()), "image/png")
            .unwrap()
            .revoke_on_release();
        let released_reference = released.reference();
        assert_eq!(
            clients[0]
                .read_all(&released_reference, 4)
                .await
                .unwrap()
                .to_vec(),
            vec![5, 6]
        );
        clients[0].release(&released_reference);
        tokio::time::timeout(Duration::from_secs(5), async {
            while clients[0].read_all(&released_reference, 4).await.is_ok() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("a released reference stops being readable");
        drop(offer);

        // Run the page implementation over real sockets against these same
        // surfaces, with the Rust client acting only as the host focus router.
        let mut page = tokio::process::Command::new("node")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/runtime_page.mjs"
            ))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        {
            use tokio::io::AsyncWriteExt;
            let mut input = page.stdin.take().unwrap();
            input
                .write_all(&serde_json::to_vec(&addresses).unwrap())
                .await
                .unwrap();
        }
        let output = page.wait_with_output();
        tokio::pin!(output);
        let mut focus_requests = clients[0].subscribe_host_requests();
        let mut page_requests = 0;
        let mut page_offers: Vec<UiBytesOffer> = Vec::new();
        let mut page_dispositions = Vec::new();
        loop {
            tokio::select! {
                finished = &mut output => {
                    let finished = finished.unwrap();
                    assert!(finished.status.success(), "page runtime fixture: {}", String::from_utf8_lossy(&finished.stderr));
                    break;
                }
                incoming = runtimes[0].recv() => {
                    let UiIncoming::Request(mut incoming) = incoming.unwrap().unwrap() else { continue };
                    page_requests += 1;
                    let operation = incoming.payload::<Value>().unwrap()["operation"].as_str().unwrap().to_owned();
                    match operation.as_str() {
                        "page-one" => {
                            tokio::time::sleep(Duration::from_millis(250)).await;
                            incoming.finish(&json!({"done":true})).unwrap();
                        }
                        "page-high-frequency" => {
                            for value in 2001..=12000 { runtimes[0].publish_value(UiAudience::All, "state", &json!({"value":value})).unwrap(); }
                            incoming.finish(&Value::Null).unwrap();
                        }
                        "page-cancel" => {
                            incoming.progress(&json!({"cancel_now":true})).unwrap();
                            incoming.cancelled().await;
                            assert!(incoming.is_cancelled());
                        }
                        "page-bytes" => {
                            let offer = runtimes[0]
                                .offer_bytes(UiBytesSource::Memory(vec![9, 8, 7].into()), "image/png")
                                .unwrap()
                                .revoke_on_release();
                            incoming.finish(&offer.reference()).unwrap();
                            page_offers.push(offer);
                        }
                        operation => panic!("unexpected page action: {operation}"),
                    }
                }
                changed = focus_requests.changed() => {
                    changed.unwrap();
                    let requests = focus_requests.borrow_and_update().clone();
                    for request in requests {
                        let (values, disposition) = focus_of(&request);
                        assert_eq!(values.get("inspector:item"), Some(&json!("page-item")));
                        page_dispositions.push(disposition);
                        for client in &clients[..2] { client.push_focus(values.clone()).unwrap(); }
                        clients[0].answer_host_request(&request.request_id, Ok(wire::HostResult::focus(true))).unwrap();
                    }
                }
            }
        }
        assert_eq!(
            page_requests, 4,
            "a reconnect must not execute a page request twice"
        );
        assert_eq!(
            page_dispositions,
            [
                UiFocusDisposition::Default,
                UiFocusDisposition::New,
                UiFocusDisposition::Background,
                UiFocusDisposition::Default,
            ],
            "the page opened with default, new, background and an unknown value"
        );

        for client in &clients {
            client.close();
        }
        if let Some(stop) = proxy_stop {
            stop.send(()).unwrap();
        }
        if let Some(task) = proxy_task {
            task.await.unwrap().unwrap();
        }
        drop(surfaces);
        drop(runtimes);
    }
    exercise_live_channels().await;
}

/// Watches, values of a key and values of a viewer through real native
/// clients and a real runtime.
async fn exercise_live_channels() {
    let host = UiHost::bind_local().await.unwrap();
    let (session, runtime) = UiSession::<()>::new("inspector", "live-channels")
        .unwrap()
        .with_runtime()
        .unwrap();
    let active = host
        .attach(session, Router::new(), UiExpiry::Never)
        .unwrap();
    let connect = |id: &str| {
        UiRuntimeClient::connect(
            active.access_url(),
            id,
            agent_first_ui::UiParticipantRole::viewer(),
        )
        .unwrap()
    };
    let (a, b) = (connect("live-a"), connect("live-b"));
    for client in [&a, &b] {
        until(&mut client.subscribe_connection(), |state| {
            *state == ConnectionState::Live
        })
        .await;
    }
    let keys = |items: &[&str]| -> std::collections::BTreeSet<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    };
    let watching = |key: &str| UiAudience::Watching(key.to_owned());

    // Each client sees only the keys it watches.
    let watch_a = a.watch_key("item-1").unwrap();
    let _watch_b = b.watch_key("item-2").unwrap();
    until(&mut runtime.subscribe_watched(), |union| {
        **union == keys(&["item-1", "item-2"])
    })
    .await;
    runtime
        .publish_value(watching("item-1"), "item-1", &json!({"v": 1}))
        .unwrap();
    runtime
        .publish_value(watching("item-2"), "item-2", &json!({"v": 2}))
        .unwrap();
    let seen_a = until(&mut a.subscribe_watched_values(), |values| {
        !values.is_empty()
    })
    .await;
    let seen_b = until(&mut b.subscribe_watched_values(), |values| {
        !values.is_empty()
    })
    .await;
    assert_eq!(seen_a.keys().collect::<Vec<_>>(), ["item-1"]);
    assert_eq!(held(&seen_a, "item-1"), Some(json!({"v": 1})));
    assert_eq!(seen_b.keys().collect::<Vec<_>>(), ["item-2"]);
    assert!(
        a.subscribe_values().borrow().is_empty(),
        "a watched value is not a shared value"
    );

    // A watched "state" and the shared "state" are two values: each reaches
    // its own receiver, and only the watcher sees the watched one.
    let watch_state = a.watch_key("state").unwrap();
    until(&mut runtime.subscribe_watched(), |union| {
        **union == keys(&["item-1", "item-2", "state"])
    })
    .await;
    runtime
        .publish_value(UiAudience::All, "state", &json!({"whole": true}))
        .unwrap();
    runtime
        .publish_value(watching("state"), "state", &json!({"item": true}))
        .unwrap();
    until(&mut a.subscribe_values(), |values| {
        held(values, "state") == Some(json!({"whole": true}))
    })
    .await;
    until(&mut a.subscribe_watched_values(), |values| {
        held(values, "state") == Some(json!({"item": true}))
    })
    .await;
    until(&mut b.subscribe_values(), |values| {
        held(values, "state") == Some(json!({"whole": true}))
    })
    .await;
    assert_eq!(held(&b.subscribe_watched_values().borrow(), "state"), None);
    assert_eq!(
        held(&a.subscribe_values().borrow(), "state"),
        Some(json!({"whole": true})),
        "the watched value did not overwrite the shared one"
    );
    drop(watch_state);
    until(&mut runtime.subscribe_watched(), |union| {
        **union == keys(&["item-1", "item-2"])
    })
    .await;
    until(&mut a.subscribe_watched_values(), |values| {
        !values.contains_key("state")
    })
    .await;
    assert_eq!(
        held(&a.subscribe_values().borrow(), "state"),
        Some(json!({"whole": true})),
        "unwatching leaves the shared value"
    );

    // A thousand values neither block nor fail, and the Provider ends on the
    // last.
    let started = std::time::Instant::now();
    for index in 0..1000 {
        a.set_value("viewport", json_value(&json!({"n": index})).unwrap())
            .unwrap();
    }
    assert!(started.elapsed() < Duration::from_secs(5));
    let viewport_is = |last: u64| {
        move |values: &agent_first_ui::UiParticipantValues| {
            values.get("viewport").is_some_and(|list| {
                list.len() == 1
                    && list[0].payload == UiPayload::Json(json!({"n": last}))
                    && list[0].participant_id == "live-a"
            })
        }
    };
    until(
        &mut runtime.subscribe_participant_values(),
        viewport_is(999),
    )
    .await;

    // A reconnect restores both the watches and the values.
    let mut connection = a.subscribe_connection();
    a.reconnect().unwrap();
    until(&mut connection, |state| {
        *state == ConnectionState::Reconnecting
    })
    .await;
    until(&mut connection, |state| *state == ConnectionState::Live).await;
    until(
        &mut runtime.subscribe_participant_values(),
        viewport_is(999),
    )
    .await;
    runtime
        .publish_value(watching("item-1"), "item-1", &json!({"v": 3}))
        .unwrap();
    until(&mut a.subscribe_watched_values(), |values| {
        held(values, "item-1") == Some(json!({"v": 3}))
    })
    .await;

    // Two registrations of one key: dropping one leaves the key watched, and
    // dropping the last takes it out of the union.
    let twin = a.watch_key("item-1").unwrap();
    drop(watch_a);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        **runtime.subscribe_watched().borrow(),
        keys(&["item-1", "item-2"])
    );
    drop(twin);
    until(&mut runtime.subscribe_watched(), |union| {
        **union == keys(&["item-2"])
    })
    .await;

    a.close();
    b.close();
}

#[tokio::test]
async fn an_explicit_watch_and_a_counted_watch_key_do_not_cancel_each_other() {
    let _launch = TestLaunch::new().await;
    tokio::time::timeout(Duration::from_secs(30), async {
        let host = UiHost::bind_local().await.unwrap();
        let (session, runtime) = UiSession::<()>::new("inspector", "watch-union")
            .unwrap()
            .with_runtime()
            .unwrap();
        let active = host
            .attach(session, Router::new(), UiExpiry::Never)
            .unwrap();
        let client = UiRuntimeClient::connect(
            active.access_url(),
            "watcher",
            agent_first_ui::UiParticipantRole::viewer(),
        )
        .unwrap();
        until(&mut client.subscribe_connection(), |state| {
            *state == ConnectionState::Live
        })
        .await;
        let keys = |items: &[&str]| -> std::collections::BTreeSet<String> {
            items.iter().map(|item| (*item).to_owned()).collect()
        };

        // A counted key, then an explicit set: both stay watched.
        let handle = client.watch_key("counted").unwrap();
        client.watch(["explicit"]).await.unwrap();
        until(&mut runtime.subscribe_watched(), |union| {
            **union == keys(&["counted", "explicit"])
        })
        .await;

        // Another counted key does not drop the explicit one.
        let second = client.watch_key("second").unwrap();
        until(&mut runtime.subscribe_watched(), |union| {
            **union == keys(&["counted", "explicit", "second"])
        })
        .await;

        // Replacing the explicit set does not drop what a handle holds.
        client.watch(["other"]).await.unwrap();
        until(&mut runtime.subscribe_watched(), |union| {
            **union == keys(&["counted", "other", "second"])
        })
        .await;

        // Dropping a handle withdraws only its own key.
        drop(handle);
        until(&mut runtime.subscribe_watched(), |union| {
            **union == keys(&["other", "second"])
        })
        .await;
        drop(second);
        until(&mut runtime.subscribe_watched(), |union| {
            **union == keys(&["other"])
        })
        .await;
        client.close();
    })
    .await
    .expect("watch union scenario completes");
}

#[tokio::test]
async fn a_native_client_answers_a_request_from_the_provider() {
    let _launch = TestLaunch::new().await;
    tokio::time::timeout(Duration::from_secs(30), async {
        let host = UiHost::bind_local().await.unwrap();
        let (session, runtime) = UiSession::<()>::new("inspector", "requests")
            .unwrap()
            .with_runtime()
            .unwrap();
        let active = host
            .attach(session, Router::new(), UiExpiry::Never)
            .unwrap();
        let client = UiRuntimeClient::connect_with_options(
            active.access_url(),
            "native-requests",
            agent_first_ui::UiParticipantRole::viewer(),
            agent_first_ui::runtime_client::UiRuntimeConnectOptions {
                hello: agent_first_ui::runtime_client::ClientHello {
                    content: Some(json_value(&json!({"role": "reviewer"})).unwrap()),
                    ..Default::default()
                },
            },
        )
        .unwrap();
        let mut events = client.subscribe_events();
        let mut viewers = runtime.subscribe_participants();
        let listed = until(&mut viewers, |list| list.contains_key("native-requests")).await;
        assert_eq!(
            listed["native-requests"].content,
            json!({"role": "reviewer"})
        );

        let asked = runtime
            .request(
                "native-requests",
                &json!({"ask": "name"}),
                Duration::from_secs(10),
            )
            .unwrap();
        let (request_id, payload) = next_client_request(&mut events).await;
        assert_eq!(payload, json!({"ask": "name"}));
        client
            .finish_request(
                &request_id,
                Ok(json_value(&json!({"name": "console"})).unwrap()),
            )
            .unwrap();
        assert_eq!(asked.result().await.unwrap(), json!({"name": "console"}));

        let refused = runtime
            .request("native-requests", &json!("again"), Duration::from_secs(10))
            .unwrap();
        let (request_id, _payload) = next_client_request(&mut events).await;
        client
            .finish_request(
                &request_id,
                Err(agent_first_ui::UiFailure::new("ui_custom_refusal", "no")),
            )
            .unwrap();
        assert_eq!(
            refused.result().await.unwrap_err().code(),
            "ui_custom_refusal"
        );

        let asked = runtime
            .request(
                "native-requests",
                &json!("bounded"),
                Duration::from_secs(10),
            )
            .unwrap();
        let (request_id, _) = next_client_request(&mut events).await;
        let oversized = wire::Payload {
            data: vec![0; agent_first_ui::SessionLimits::default().max_frame_bytes - 1],
            ..Default::default()
        };
        let error = client
            .finish_request(&request_id, Ok(oversized))
            .unwrap_err();
        assert_eq!(error.code(), "ui_frame_too_large");
        client
            .finish_request(&request_id, Ok(json_value(&true).unwrap()))
            .unwrap();
        assert_eq!(asked.result().await.unwrap(), true);

        // A request and its answer larger than one WebSocket message travel in pieces, each
        // way, and arrive whole.
        let long = "q".repeat(agent_first_ui::SessionLimits::default().max_message_bytes * 5 / 2);
        let large = runtime
            .request(
                "native-requests",
                &json!({"ask": long}),
                Duration::from_secs(10),
            )
            .unwrap();
        let (request_id, payload) = next_client_request(&mut events).await;
        assert_eq!(payload, json!({"ask": long}));
        client
            .finish_request(&request_id, Ok(json_value(&json!({"echo": long})).unwrap()))
            .unwrap();
        assert_eq!(large.result().await.unwrap(), json!({"echo": long}));

        // A structured failure of the same size travels in pieces in both directions.
        let details = json!({"echo": long});
        let rejected = runtime
            .request(
                "native-requests",
                &json!("large failure"),
                Duration::from_secs(10),
            )
            .unwrap();
        let (request_id, _) = next_client_request(&mut events).await;
        client
            .finish_request(
                &request_id,
                Err(
                    agent_first_ui::UiFailure::new("inspector_refused", "refused")
                        .with_details(details.clone()),
                ),
            )
            .unwrap();
        assert_eq!(
            rejected.result().await.unwrap_err().details(),
            Some(&details)
        );

        let rejected = client.request_value(&"large failure").await.unwrap();
        let request = loop {
            if let Ok(Some(UiIncoming::Request(request))) = runtime.recv().await {
                break request;
            }
        };
        request
            .fail(
                agent_first_ui::UiFailure::new("inspector_refused", "refused")
                    .with_details(details.clone()),
            )
            .unwrap();
        assert_eq!(
            rejected.result().await.unwrap_err().details(),
            Some(&details)
        );
        client
            .send_message(json_value(&json!({"told": long})).unwrap())
            .await
            .unwrap();
        let told = loop {
            if let Ok(Some(UiIncoming::Message(message))) = runtime.recv().await {
                break message;
            }
        };
        assert_eq!(told.payload::<Value>().unwrap(), json!({"told": long}));
    })
    .await
    .expect("request scenario completes");
}

async fn next_client_request(
    events: &mut tokio::sync::broadcast::Receiver<ClientEvent>,
) -> (String, Value) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let ClientEvent::Request {
                request_id,
                payload,
            } = events.recv().await.unwrap()
            {
                return (request_id, serde_json::from_slice(&payload.data).unwrap());
            }
        }
    })
    .await
    .expect("a request from the Provider arrives")
}

/// What a raw upgrade to a session's runtime endpoint negotiates, read off the
/// wire. The address is a session's access URL, direct or through the proxy.
async fn runtime_extensions(access_url: &str, offer_compression: bool) -> Option<String> {
    let url = reqwest::Url::parse(access_url).unwrap();
    let host = url.host_str().unwrap();
    let port = url.port_or_known_default().unwrap();
    let path = url.join("__afui/runtime").unwrap();
    let authority = format!("{host}:{port}");
    ws::negotiated_extensions(&authority, &authority, path.path(), &[], offer_compression).await
}

async fn attached_session(
    host: &UiHost,
    name: &str,
    options: UiRuntimeOptions,
) -> (agent_first_ui::ActiveUiSession<()>, UiSessionRuntime) {
    let (session, runtime) = UiSession::<()>::new("inspector", name)
        .unwrap()
        .with_context("native-client-fixture")
        .unwrap()
        .with_runtime_options(options)
        .unwrap();
    let surface = host
        .attach(session, Router::new(), UiExpiry::Never)
        .unwrap();
    (surface, runtime)
}

#[tokio::test]
async fn a_default_session_negotiates_compression() {
    let _launch = TestLaunch::new().await;
    let host = UiHost::bind_local().await.unwrap();
    let (surface, _runtime) =
        attached_session(&host, "compressed", UiRuntimeOptions::default()).await;
    let extensions = runtime_extensions(surface.access_url(), true).await;
    assert!(
        extensions
            .as_deref()
            .is_some_and(|value| value.contains("permessage-deflate")),
        "{extensions:?}"
    );
    // The native client offers compression itself and still connects.
    let client = UiRuntimeClient::connect(
        surface.access_url(),
        "compressed-client",
        agent_first_ui::UiParticipantRole::viewer(),
    )
    .unwrap();
    until(&mut client.subscribe_connection(), |state| {
        *state == ConnectionState::Live
    })
    .await;
}

/// The address a window or a link is given carries the navigation's own query and fragment (a
/// launch id, a panel, the window key). The client resolves the runtime as the page does, from the
/// path alone, so that address connects as it stands.
#[tokio::test]
async fn a_client_given_a_navigation_address_connects_to_its_session() {
    let _launch = TestLaunch::new().await;
    let host = UiHost::bind_local().await.unwrap();
    let (surface, _runtime) =
        attached_session(&host, "navigated", UiRuntimeOptions::default()).await;
    let access = surface.access_url();
    let window = format!(
        "{access}?afui_launch_id=one-shot&panel=main#afui-window={}",
        "0".repeat(64)
    );
    let without_slash = format!("{}?panel=main", access.trim_end_matches('/'));
    for (index, address) in [window, without_slash].iter().enumerate() {
        let client = UiRuntimeClient::connect(
            address,
            &format!("navigated-{index}"),
            agent_first_ui::UiParticipantRole::viewer(),
        )
        .unwrap();
        until(&mut client.subscribe_connection(), |state| {
            *state == ConnectionState::Live
        })
        .await;
        client.close();
    }
    assert_eq!(
        UiRuntimeClient::connect(
            "file:///s/?panel=main",
            "navigated-x",
            agent_first_ui::UiParticipantRole::viewer()
        )
        .err()
        .map(|error| error.code().to_owned()),
        Some("ui_runtime_url_invalid".to_owned())
    );
}

#[tokio::test]
async fn a_session_that_opts_out_negotiates_no_compression_and_still_talks() {
    let _launch = TestLaunch::new().await;
    let host = UiHost::bind_local().await.unwrap();
    let (surface, runtime) = attached_session(
        &host,
        "plain",
        UiRuntimeOptions {
            compress: false,
            ..UiRuntimeOptions::default()
        },
    )
    .await;
    assert_eq!(runtime_extensions(surface.access_url(), true).await, None);
    let client = UiRuntimeClient::connect(
        surface.access_url(),
        "plain-client",
        agent_first_ui::UiParticipantRole::viewer(),
    )
    .unwrap();
    until(&mut client.subscribe_connection(), |state| {
        *state == ConnectionState::Live
    })
    .await;
    runtime
        .publish_value(UiAudience::All, "state", &json!({"value": 1}))
        .unwrap();
    state_is(&client, 1).await;
}

#[tokio::test]
async fn compression_is_still_negotiated_through_the_session_server() {
    let _launch = TestLaunch::new().await;
    let host = UiHost::bind_local().await.unwrap();
    let (surface, _runtime) =
        attached_session(&host, "through-proxy", UiRuntimeOptions::default()).await;
    let server = SessionServer::new("127.0.0.1:0".parse().unwrap())
        .with_resolver(
            agent_first_ui::SessionResolver::default()
                .with_external(std::sync::Arc::new(agent_first_ui::transport::TcpDialer)),
        )
        .with_context_filter("native-client-fixture")
        .with_session_origin_ports()
        .bind()
        .await
        .unwrap();
    let access = server.access_url().to_owned();
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(server.run(async {
        let _stop = stopped.await;
    }));
    let host = control::connect(&access, "fixture-host").await;
    let (sessions, _) = control::fresh(&host).await;
    let mount = sessions
        .iter()
        .find(|entry| entry.session_id == surface.metadata().session_id.as_str())
        .unwrap()
        .mount
        .clone()
        .unwrap();
    let proxied = session_mount_url(
        &url::Url::parse(&access).unwrap(),
        UiSessionIsolation::Port,
        &mount.mount_secret,
        mount.mount_port,
    )
    .unwrap()
    .to_string();
    let extensions = runtime_extensions(&proxied, true).await;
    assert!(
        extensions
            .as_deref()
            .is_some_and(|value| value.contains("permessage-deflate")),
        "{extensions:?}"
    );
    let _stopped = stop.send(());
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn file_operations_offer_session_bytes_until_release_or_close() {
    use agent_first_ui::{UiBytesRef, UiFailure, UiFileResult};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(serde::Deserialize, schemars::JsonSchema)]
    struct Input {
        media_type: String,
    }

    let _launch = TestLaunch::new().await;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("report");
    let data: Vec<_> = (0..251).cycle().take(3 * 1024 * 1024).collect();
    std::fs::write(&path, &data).unwrap();
    let host = UiHost::bind_local().await.unwrap();
    let (session, runtime) = UiSession::<()>::new("inspector", "file-operations")
        .unwrap()
        .with_runtime_options(UiRuntimeOptions {
            bytes_policy: Some(UiBytesPolicy::new(4 * 1024 * 1024, ["image/png"])),
            ..UiRuntimeOptions::default()
        })
        .unwrap();
    let active = host
        .attach(session, Router::new(), UiExpiry::Never)
        .unwrap();
    let client = UiRuntimeClient::connect(
        active.access_url(),
        "reviewer",
        agent_first_ui::UiParticipantRole::viewer(),
    )
    .unwrap();
    let viewers = runtime.subscribe_participants();
    let mut table = UiOperations::new();
    table
        .register_file(
            "open_report",
            "Open the report.",
            move |_: &AtomicUsize, _, input: Input| {
                UiOperationReply::Ready(if input.media_type == "failure" {
                    Err(UiFailure::new(
                        "report_unavailable",
                        "the report is unavailable",
                    ))
                } else {
                    Ok(UiFileResult {
                        file: std::fs::File::open(&path).unwrap(),
                        media_type: input.media_type,
                    })
                })
            },
        )
        .unwrap();
    assert!(
        table
            .register(
                "open_report",
                "Duplicate.",
                |_: &AtomicUsize, _, _: Input| { UiOperationReply::Ready(Ok(())) }
            )
            .is_err()
    );
    table
        .register_file(
            "hidden",
            "Hidden report.",
            |calls: &AtomicUsize, _, _: Input| {
                calls.fetch_add(1, Ordering::Relaxed);
                UiOperationReply::Ready(Err(UiFailure::new("unexpected", "unexpected call")))
            },
        )
        .unwrap();
    let exposed = table.expose(&["open_report"]).unwrap();
    let calls = AtomicUsize::new(0);
    let call = |operation, media_type| {
        let input = json!({"media_type": media_type});
        let (runtime, client, viewers, exposed, calls) =
            (&runtime, &client, &viewers, &exposed, &calls);
        async move {
            let answer = async {
                let request = next_request(runtime).await;
                let roster = viewers.borrow().clone();
                match exposed.handle(calls, runtime, &roster, request) {
                    UiOperationStep::Done(answer) => answer.send().unwrap(),
                    UiOperationStep::Pending(future) => future.await.send().unwrap(),
                }
            };
            let (result, ()) = tokio::join!(
                client.call_operation::<_, UiBytesRef>(operation, &input),
                answer
            );
            result
        }
    };
    let reference = call("open_report", "image/png").await.unwrap();
    assert_eq!(client.read_all(&reference, data.len()).await.unwrap(), data);
    let url = reqwest::Url::parse(active.access_url())
        .unwrap()
        .join(reference.url.as_deref().unwrap())
        .unwrap();
    let response = reqwest::Client::new()
        .get(url)
        .header("range", "bytes=10-19")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 206);
    assert_eq!(response.bytes().await.unwrap(), &data[10..20]);
    assert_eq!(
        call("open_report", "text/plain").await.unwrap_err().code(),
        "runtime_blob"
    );
    let error = call("open_report", "failure").await.unwrap_err();
    assert_eq!(error.code(), "report_unavailable");
    assert_eq!(error.message(), "the report is unavailable");
    assert_eq!(
        call("hidden", "image/png").await.unwrap_err().code(),
        "operation_unknown"
    );
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    // A release is delivered in the background and never answered, so what
    // proves it arrived is the reference ceasing to be readable.
    client.release(&reference);
    tokio::time::timeout(Duration::from_secs(5), async {
        while client.read_bytes(&reference, 0, 1).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a released reference stops being readable");
    let reference = call("open_report", "image/png").await.unwrap();
    let url = reqwest::Url::parse(active.access_url())
        .unwrap()
        .join(reference.url.as_deref().unwrap())
        .unwrap();
    drop(runtime);
    assert!(!reqwest::get(url).await.unwrap().status().is_success());
}

/// A runtime endpoint spoken by hand, so a test reads exactly the frames a
/// client wrote rather than what a real runtime made of them.
struct HandEndpoint {
    access_url: String,
    listener: tokio::net::TcpListener,
}

impl HandEndpoint {
    async fn bind() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let access_url = format!("http://{}/s/", listener.local_addr().unwrap());
        Self {
            access_url,
            listener,
        }
    }

    async fn accept(&self) -> HandConnection {
        let (stream, _) = tokio::time::timeout(Duration::from_secs(10), self.listener.accept())
            .await
            .expect("the client connects")
            .unwrap();
        HandConnection {
            socket: ws::accept_async(stream).await,
        }
    }
}

struct HandConnection {
    socket: ws::WebSocketStream<yawc::HttpStream>,
}

impl HandConnection {
    /// The next batch the client wrote, or `None` when nothing came within
    /// `wait` or the connection ended.
    async fn recv_within(&mut self, wait: Duration) -> Option<Vec<wire::Frame>> {
        use futures_util::StreamExt;
        tokio::time::timeout(wait, async {
            loop {
                match self.socket.next().await {
                    Some(Ok(ws::Message::Binary(bytes))) => {
                        return Some(wire::decode_batch(&bytes).unwrap());
                    }
                    Some(Ok(ws::Message::Ping | ws::Message::Pong)) => {}
                    _ => return None,
                }
            }
        })
        .await
        .ok()
        .flatten()
    }

    async fn recv(&mut self) -> Vec<wire::Frame> {
        self.recv_within(Duration::from_secs(10))
            .await
            .expect("the client writes a batch")
    }

    async fn send(&mut self, kinds: Vec<wire::frame::Kind>) {
        let frames: Vec<_> = kinds
            .into_iter()
            .map(|kind| wire::Frame {
                sequence: 0,
                kind: Some(kind),
            })
            .collect();
        self.send_frames(&frames).await;
    }

    async fn send_frames(&mut self, frames: &[wire::Frame]) {
        use futures_util::SinkExt;
        self.socket
            .send(ws::Message::Binary(wire::encode_batch(frames)))
            .await
            .unwrap();
    }

    /// Answer the hello with a welcome carrying `limits`, and read the
    /// client's own sync back.
    async fn welcome(&mut self, limits: wire::Limits) -> Vec<wire::Frame> {
        let hello = self.recv().await;
        assert!(matches!(hello[0].kind, Some(wire::frame::Kind::Hello(_))));
        self.send(vec![
            wire::frame::Kind::Welcome(wire::Welcome {
                limits: Some(limits),
                ..Default::default()
            }),
            wire::frame::Kind::Synced(wire::Synced {}),
        ])
        .await;
        self.recv().await
    }
}

fn hello(frames: &[wire::Frame]) -> wire::Hello {
    match frames.first().and_then(|frame| frame.kind.clone()) {
        Some(wire::frame::Kind::Hello(hello)) => hello,
        other => panic!("expected a hello, got {other:?}"),
    }
}

#[tokio::test]
async fn a_retargeted_client_resumes_at_the_new_address_as_the_same_instance() {
    let first_route = HandEndpoint::bind().await;
    let second_route = HandEndpoint::bind().await;
    let client = UiRuntimeClient::connect(
        &first_route.access_url,
        "console",
        agent_first_ui::UiParticipantRole::viewer(),
    )
    .unwrap();
    let mut events = client.subscribe_events();
    let mut first = first_route.accept().await;
    let first_hello = hello(&first.recv().await);
    first
        .send(vec![
            wire::frame::Kind::Welcome(wire::Welcome {
                limits: Some(wire::Limits::default()),
                ..Default::default()
            }),
            wire::frame::Kind::Synced(wire::Synced {}),
        ])
        .await;
    let mut connection = client.subscribe_connection();
    until(&mut connection, |state| *state == ConnectionState::Live).await;

    // The old route still answers; the client moves anyway and says who it is.
    client.retarget(&second_route.access_url).unwrap();
    let mut second = second_route.accept().await;
    let second_hello = hello(&second.recv().await);
    assert_eq!(second_hello.instance_id, first_hello.instance_id);
    assert_eq!(second_hello.participant_id, first_hello.participant_id);
    second
        .send(vec![
            wire::frame::Kind::Welcome(wire::Welcome {
                limits: Some(wire::Limits::default()),
                ..Default::default()
            }),
            wire::frame::Kind::Synced(wire::Synced {}),
        ])
        .await;
    until(&mut connection, |state| *state == ConnectionState::Live).await;
    // A resumed instance is not told to start over.
    while let Ok(event) = events.try_recv() {
        assert!(
            !matches!(event, ClientEvent::Restart),
            "a retarget is not a restart"
        );
    }
    assert_eq!(
        client.retarget("file:///s/").unwrap_err().code(),
        "ui_runtime_url_invalid"
    );
    client.close();
}

fn welcome_frame(restarted: bool) -> wire::frame::Kind {
    wire::frame::Kind::Welcome(wire::Welcome {
        limits: Some(wire::Limits::default()),
        restarted,
        ..Default::default()
    })
}

/// The request opened in a batch the client wrote: its id and ordered sequence.
fn opened(frames: &[wire::Frame]) -> Option<(String, u64)> {
    frames.iter().find_map(|frame| match &frame.kind {
        Some(wire::frame::Kind::Request(open)) => Some((open.request_id.clone(), frame.sequence)),
        _ => None,
    })
}

#[tokio::test]
async fn a_frame_rejection_leaves_a_request_pending_until_its_replayed_result() {
    let endpoint = HandEndpoint::bind().await;
    let client = UiRuntimeClient::connect(
        &endpoint.access_url,
        "console",
        agent_first_ui::UiParticipantRole::viewer(),
    )
    .unwrap();
    let mut events = client.subscribe_events();
    let mut first = endpoint.accept().await;
    first.welcome(wire::Limits::default()).await;
    until(&mut client.subscribe_connection(), |state| {
        *state == ConnectionState::Live
    })
    .await;
    let request = client.request_value(&json!({"ask": "work"})).await.unwrap();
    let (request_id, sequence) = opened(&first.recv().await).unwrap();
    first
        .send(vec![
            wire::frame::Kind::Ack(wire::Ack { sequence }),
            wire::frame::Kind::Rejected(wire::Rejected {
                sequence,
                error: Some(wire::Error {
                    code: "ui_protocol_invalid".into(),
                    class: wire::error::Class::Invalid as i32,
                    ..Default::default()
                }),
            }),
        ])
        .await;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let ClientEvent::Rejected {
                error,
                sequence: seen,
            } = events.recv().await.unwrap()
            {
                assert_eq!(seen, sequence);
                assert_eq!(error.code(), "ui_protocol_invalid");
                break;
            }
        }
    })
    .await
    .unwrap();
    let answer = request.result();
    tokio::pin!(answer);
    assert!(
        tokio::time::timeout(Duration::from_millis(30), &mut answer)
            .await
            .is_err()
    );
    drop(first);

    let mut resumed = endpoint.accept().await;
    let resumed_hello = hello(&resumed.recv().await);
    assert!(!resumed_hello.instance_id.is_empty());
    resumed
        .send(vec![
            wire::frame::Kind::Welcome(wire::Welcome {
                last_received: sequence,
                ..Default::default()
            }),
            wire::frame::Kind::Synced(wire::Synced {}),
        ])
        .await;
    let result = wire::Frame {
        sequence: 1,
        kind: Some(wire::frame::Kind::RequestResult(wire::RequestResult {
            request_id,
            outcome: Some(wire::request_result::Outcome::Error(wire::Error {
                code: "ui_requests_full".into(),
                class: wire::error::Class::Unavailable as i32,
                retryable: true,
                ..Default::default()
            })),
        })),
    };
    resumed.send_frames(&[result.clone(), result]).await;
    let failure = tokio::time::timeout(Duration::from_secs(10), answer)
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(failure.code(), "ui_requests_full");
    assert!(failure.is_retryable());
    client.close();
}

#[tokio::test]
async fn a_dropped_request_is_cancelled_and_gives_back_its_place() {
    let endpoint = HandEndpoint::bind().await;
    let client = UiRuntimeClient::connect(
        &endpoint.access_url,
        "console",
        agent_first_ui::UiParticipantRole::viewer(),
    )
    .unwrap();
    let mut connection = endpoint.accept().await;
    connection.welcome(wire::Limits::default()).await;
    until(&mut client.subscribe_connection(), |state| {
        *state == ConnectionState::Live
    })
    .await;
    let request = client
        .request(json_value(&json!({"ask": "abandoned"})).unwrap())
        .await
        .unwrap();
    let (request_id, _) = opened(&connection.recv().await).expect("the request is opened");
    drop(request);
    let cancelled = connection.recv().await;
    assert!(
        cancelled.iter().any(|frame| matches!(&frame.kind,
            Some(wire::frame::Kind::RequestCancel(cancel)) if cancel.request_id == request_id)),
        "{cancelled:?}"
    );
    // Stop polling after the command is queued. Even a successfully
    // delivered acknowledgement may never be observed by the caller.
    let mut opening = Box::pin(client.request(json_value(&json!({"ask":"opening"})).unwrap()));
    tokio::select! {
        biased;
        _ = &mut opening => panic!("the actor has not run yet"),
        () = std::future::ready(()) => {}
    }
    let (id, _) = opened(&connection.recv().await).expect("the second request is opened");
    drop(opening);
    let cancelled = connection.recv().await;
    assert!(cancelled.iter().any(|frame| matches!(&frame.kind,
        Some(wire::frame::Kind::RequestCancel(cancel)) if cancel.request_id == id)));
    client.close();
}

/// The endpoint lost what it held for this client (it restarted): every
/// request open at this end ends with `ui_request_interrupted`, whether the
/// endpoint had acknowledged it or not, and none is sent again, so nothing the
/// old endpoint may have acted on is asked twice.
#[tokio::test]
async fn a_restarted_endpoint_interrupts_every_open_request_and_resends_none() {
    let endpoint = HandEndpoint::bind().await;
    let client = UiRuntimeClient::connect(
        &endpoint.access_url,
        "console",
        agent_first_ui::UiParticipantRole::viewer(),
    )
    .unwrap();
    let mut connection = client.subscribe_connection();
    let mut first = endpoint.accept().await;
    first.welcome(wire::Limits::default()).await;
    until(&mut connection, |state| *state == ConnectionState::Live).await;
    // The endpoint received this request and said so.
    let acknowledged = client
        .request(json_value(&json!({"ask": "before"})).unwrap())
        .await
        .unwrap();
    let (_, sequence) = opened(&first.recv().await).expect("the request is opened");
    first
        .send(vec![wire::frame::Kind::Ack(wire::Ack { sequence })])
        .await;
    drop(first);
    until(&mut connection, |state| {
        *state == ConnectionState::Reconnecting
    })
    .await;
    // Opened while the connection was down: it waits for the next welcome.
    let unsent = client
        .request(json_value(&json!({"ask": "while down"})).unwrap())
        .await
        .unwrap();
    // An attempt made before this accept may have given up waiting; take the one that says hello.
    let mut second = loop {
        let mut candidate = endpoint.accept().await;
        if let Some(hello) = candidate.recv_within(Duration::from_secs(2)).await {
            assert!(matches!(hello[0].kind, Some(wire::frame::Kind::Hello(_))));
            break candidate;
        }
    };
    second
        .send(vec![
            welcome_frame(true),
            wire::frame::Kind::Synced(wire::Synced {}),
        ])
        .await;
    for request in [acknowledged, unsent] {
        let error = tokio::time::timeout(Duration::from_secs(10), request.result())
            .await
            .expect("the request ends")
            .unwrap_err();
        assert_eq!(error.code(), "ui_request_interrupted");
    }
    let after = second.recv().await;
    assert!(
        after
            .iter()
            .all(|frame| !matches!(frame.kind, Some(wire::frame::Kind::Request(_)))),
        "{after:?}"
    );
    client.close();
}

/// The values in a batch, as key and JSON content (`None` when cleared).
fn sent_values(frames: &[wire::Frame]) -> Vec<(String, Option<Value>)> {
    frames
        .iter()
        .filter_map(|frame| match &frame.kind {
            Some(wire::frame::Kind::Value(value)) => Some((
                value.key.clone(),
                value
                    .payload
                    .as_ref()
                    .map(|payload| serde_json::from_slice(&payload.data).unwrap()),
            )),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn values_written_within_one_interval_go_out_once_with_the_last_of_each_key() {
    let endpoint = HandEndpoint::bind().await;
    let client = UiRuntimeClient::connect(
        &endpoint.access_url,
        "console",
        agent_first_ui::UiParticipantRole::viewer(),
    )
    .unwrap();
    let mut connection = endpoint.accept().await;
    let interval = wire::Limits {
        coalesce_interval_ms: 150,
        ..Default::default()
    };
    connection.welcome(interval).await;
    until(&mut client.subscribe_connection(), |state| {
        *state == ConnectionState::Live
    })
    .await;

    for n in 0..5 {
        client
            .set_value("viewport", json_value(&json!({"n": n})).unwrap())
            .unwrap();
    }
    client
        .set_value("zoom", json_value(&json!(2)).unwrap())
        .unwrap();
    let mut written = Vec::new();
    while let Some(batch) = connection.recv_within(Duration::from_millis(500)).await {
        let values = sent_values(&batch);
        if !values.is_empty() {
            written.push(values);
        }
    }
    assert_eq!(
        written,
        [vec![
            ("viewport".to_owned(), Some(json!({"n": 4}))),
            ("zoom".to_owned(), Some(json!(2))),
        ]],
        "one batch, the last value of each key"
    );

    // A new connection's welcome resends the whole table, and nothing that
    // was already dirty goes out again after it.
    client
        .set_value("viewport", json_value(&json!({"n": 5})).unwrap())
        .unwrap();
    client.reconnect().unwrap();
    let mut connection = endpoint.accept().await;
    let resent = connection.welcome(interval).await;
    assert_eq!(
        sent_values(&resent),
        [
            ("viewport".to_owned(), Some(json!({"n": 5}))),
            ("zoom".to_owned(), Some(json!(2))),
        ]
    );
    let mut after = Vec::new();
    while let Some(batch) = connection.recv_within(Duration::from_millis(400)).await {
        after.extend(sent_values(&batch));
    }
    assert_eq!(after, [], "the welcome took every dirty value with it");
    client.close();
}

#[tokio::test]
async fn viewer_values_are_checked_against_the_limits_where_they_are_set() {
    let _launch = TestLaunch::new().await;
    let host = UiHost::bind_local().await.unwrap();
    let (session, runtime) = UiSession::<()>::new("inspector", "value-limits")
        .unwrap()
        .with_runtime()
        .unwrap();
    let active = host
        .attach(session, Router::new(), UiExpiry::Never)
        .unwrap();
    let client = UiRuntimeClient::connect(
        active.access_url(),
        "console",
        agent_first_ui::UiParticipantRole::viewer(),
    )
    .unwrap();
    let value = |n: u64| json_value(&json!({"n": n})).unwrap();

    // Before the first welcome the default limits hold: sixteen keys.
    for n in 0..16 {
        client.set_value(&format!("k{n}"), value(n)).unwrap();
    }
    let refused = client.set_value("k16", value(16)).unwrap_err();
    assert_eq!(refused.code(), "ui_limit_exceeded");
    assert_eq!(refused.message(), "this client may hold at most 16 values");
    client
        .set_value("k0", value(100))
        .expect("updating a live key takes no new slot");
    client
        .clear_value("absent")
        .expect("clearing nothing is nothing");
    client.clear_value("k1").unwrap();
    client.clear_value("k1").expect("clearing twice is nothing");
    client
        .set_value("k16", value(16))
        .expect("a cleared key frees its slot");
    let empty = client.set_value("", value(0)).unwrap_err();
    assert_eq!(empty.code(), "ui_value_key_invalid");
    let large = json_value(&"x".repeat(4096)).unwrap();
    let too_large = client.set_value("k2", large).unwrap_err();
    assert_eq!(too_large.code(), "ui_limit_exceeded");
    assert_eq!(too_large.message(), "a value may be at most 4096 bytes");

    // What the Provider ends with is what was accepted, and nothing it
    // would have rejected.
    let mut rejected = client.subscribe_events();
    until(&mut runtime.subscribe_participant_values(), |values| {
        values.contains_key("k16")
            && !values.contains_key("k1")
            && values
                .get("k0")
                .is_some_and(|list| list[0].payload == UiPayload::Json(json!({"n": 100})))
    })
    .await;
    assert_eq!(runtime.subscribe_participant_values().borrow().len(), 16);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        rejected.try_recv().is_err(),
        "the endpoint refused nothing: the client did not send what it would refuse"
    );

    // After connecting, the limits are the ones the session announced.
    until(&mut client.subscribe_connection(), |state| {
        *state == ConnectionState::Live
    })
    .await;
    assert_eq!(
        client.set_value("k17", value(17)).unwrap_err().code(),
        "ui_limit_exceeded"
    );
    client.close();
}

#[tokio::test]
async fn a_saturated_byte_connection_returns_the_complete_failure() {
    let _launch = TestLaunch::new().await;
    let host = UiHost::bind_local().await.unwrap();
    let (session, runtime) = UiSession::<()>::new("inspector", "reads")
        .unwrap()
        .with_runtime_options(UiRuntimeOptions {
            bytes_policy: Some(UiBytesPolicy::new(1024, ["image/png"])),
            ..UiRuntimeOptions::default()
        })
        .unwrap();
    let active = host
        .attach(session, Router::new(), UiExpiry::Never)
        .unwrap();
    let client = UiRuntimeClient::connect(
        active.access_url(),
        "console",
        agent_first_ui::UiParticipantRole::viewer(),
    )
    .unwrap();
    until(&mut client.subscribe_connection(), |state| {
        *state == ConnectionState::Live
    })
    .await;
    let (source, _growth) = UiBytesSource::growing(false);
    let offer = runtime.offer_bytes(source, "image/png").unwrap();
    let reference = offer.reference();
    let concurrent_reads = agent_first_ui::SessionLimits::default().max_concurrent_reads;
    let waiting = futures_util::future::join_all(
        (0..concurrent_reads).map(|_| client.read_bytes(&reference, 0, 8)),
    );
    tokio::pin!(waiting);
    assert!(
        tokio::time::timeout(Duration::from_millis(300), &mut waiting)
            .await
            .is_err()
    );
    let error = tokio::time::timeout(Duration::from_secs(10), client.read_bytes(&reference, 0, 8))
        .await
        .expect("the saturated connection answers")
        .unwrap_err();
    assert_eq!(error.code(), "ui_reads_full");
    assert_eq!(error.class(), agent_first_ui::UiFailureClass::Unavailable);
    assert!(error.is_retryable());
}

#[tokio::test]
async fn a_release_returns_at_once_and_reaches_the_provider_without_a_bytes_connection() {
    let _launch = TestLaunch::new().await;
    let host = UiHost::bind_local().await.unwrap();
    let (session, runtime) = UiSession::<()>::new("inspector", "release")
        .unwrap()
        .with_runtime_options(UiRuntimeOptions {
            bytes_policy: Some(UiBytesPolicy::new(1024, ["image/png"])),
            ..UiRuntimeOptions::default()
        })
        .unwrap();
    let active = host
        .attach(session, Router::new(), UiExpiry::Never)
        .unwrap();
    let client = UiRuntimeClient::connect(
        active.access_url(),
        "console",
        agent_first_ui::UiParticipantRole::viewer(),
    )
    .unwrap();
    until(&mut client.subscribe_connection(), |state| {
        *state == ConnectionState::Live
    })
    .await;
    let offer = runtime
        .offer_bytes(
            UiBytesSource::Memory(bytes::Bytes::from_static(b"png")),
            "image/png",
        )
        .unwrap()
        .revoke_on_release();
    assert!(!offer.is_revoked());
    // Nothing has been read, so this client has no bytes connection yet.
    client.release(&offer.reference());
    tokio::time::timeout(Duration::from_secs(10), offer.revoked())
        .await
        .expect("the release reaches the Provider");
    client.close();
}

/// How a scenario closes the connection, and what the client must report.
/// The page kernel's tests assert the same values for the same scenarios.
/// The reason is also the code of what was in flight.
struct Closing {
    name: &'static str,
    welcome: bool,
    close: fn(&UiRuntimeClient) -> Option<Vec<wire::frame::Kind>>,
    reason: &'static str,
    message: &'static str,
    /// The structured detail of the close: what each side speaks when the
    /// protocol does not match, or what a session's own refusal says.
    details: Option<serde_json::Value>,
}

fn closed_frame(code: &str, message: &str) -> wire::frame::Kind {
    closed_with(code, message, None)
}

fn closed_with(code: &str, message: &str, details: Option<serde_json::Value>) -> wire::frame::Kind {
    wire::frame::Kind::Closed(wire::Closed {
        error: Some(wire::Error {
            code: code.to_owned(),
            message: message.to_owned(),
            details: details.as_ref().map(wire::Payload::json),
            ..Default::default()
        }),
    })
}

#[tokio::test]
async fn a_closed_connection_says_why_and_fails_what_is_in_flight_alike() {
    let scenarios = [
        Closing {
            name: "replaced",
            welcome: true,
            close: |_| {
                Some(vec![closed_frame(
                    "ui_participant_replaced",
                    "this participant was opened somewhere else",
                )])
            },
            reason: "ui_participant_replaced",
            message: "this participant was opened somewhere else",
            details: None,
        },
        Closing {
            name: "session ended",
            welcome: true,
            close: |_| {
                Some(vec![closed_frame(
                    "ui_session_ended",
                    "the UI session ended",
                )])
            },
            reason: "ui_session_ended",
            message: "the UI session ended",
            details: None,
        },
        Closing {
            name: "closed locally",
            welcome: true,
            close: |client| {
                client.close();
                None
            },
            reason: "ui_runtime_closed",
            message: "the UI runtime was closed locally",
            details: None,
        },
        Closing {
            name: "refused",
            // A refusal is never welcomed, and is one frame: the close.
            welcome: false,
            close: |_| Some(vec![closed_frame("ui_limit_exceeded", "too many viewers")]),
            reason: "ui_limit_exceeded",
            message: "too many viewers",
            details: None,
        },
        Closing {
            name: "protocol unsupported",
            // The refusal names both versions, and is never welcomed.
            welcome: false,
            close: |_| {
                Some(vec![closed_with(
                    "ui_protocol_unsupported",
                    "this runtime requires session protocol 9.0; the hello offered 2.0",
                    Some(json!({
                        "requires": {"version": "9.0"},
                        "offered": {"version": "2.0"},
                        "missing": [{"kind": "version", "requires": "9.0", "offered": "2.0"}],
                    })),
                )])
            },
            reason: "ui_protocol_unsupported",
            message: "this runtime requires session protocol 9.0; the hello offered 2.0",
            details: Some(json!({
                "requires": {"version": "9.0"},
                "offered": {"version": "2.0"},
                "missing": [{"kind": "version", "requires": "9.0", "offered": "2.0"}],
            })),
        },
        Closing {
            name: "view refused",
            // The session declined the connection after reading its hello: its own code, and
            // the detail that says what it required and what is missing, never welcomed.
            welcome: false,
            close: |_| {
                Some(vec![closed_with(
                    "ui_contract_unsupported",
                    "this session needs view 1.2; the renderer implements view 1.0",
                    Some(json!({
                        "requires": {"version": "1.2"},
                        "offered": {"version": "1.0"},
                        "missing": [{"kind": "version", "requires": "1.2", "offered": "1.0"}],
                    })),
                )])
            },
            reason: "ui_contract_unsupported",
            message: "this session needs view 1.2; the renderer implements view 1.0",
            details: Some(json!({
                "requires": {"version": "1.2"},
                "offered": {"version": "1.0"},
                "missing": [{"kind": "version", "requires": "1.2", "offered": "1.0"}],
            })),
        },
    ];
    for scenario in scenarios {
        let endpoint = HandEndpoint::bind().await;
        let client = UiRuntimeClient::connect(
            &endpoint.access_url,
            "console",
            agent_first_ui::UiParticipantRole::viewer(),
        )
        .unwrap();
        let mut connection = endpoint.accept().await;
        if scenario.welcome {
            connection.welcome(wire::Limits::default()).await;
            until(&mut client.subscribe_connection(), |state| {
                *state == ConnectionState::Live
            })
            .await;
        } else {
            connection.recv().await;
        }
        let in_flight = client
            .request(json_value(&json!({"ask": scenario.name})).unwrap())
            .await
            .unwrap();
        if let Some(frames) = (scenario.close)(&client) {
            connection.send(frames).await;
        }
        let failure = tokio::time::timeout(Duration::from_secs(10), in_flight.result())
            .await
            .expect("the request ends")
            .unwrap_err();
        assert_eq!(
            (failure.code(), failure.message()),
            (scenario.reason, scenario.message),
            "{}",
            scenario.name
        );
        assert_eq!(
            failure.details(),
            scenario.details.as_ref(),
            "{}",
            scenario.name
        );
        let state = until(&mut client.subscribe_connection(), |state| {
            matches!(state, ConnectionState::Closed(_))
        })
        .await;
        assert_eq!(
            state,
            ConnectionState::Closed(failure.clone()),
            "{}",
            scenario.name
        );
        // Anything asked of a closed client fails with the same code.
        assert_eq!(
            client
                .send_message(json_value(&json!(1)).unwrap())
                .await
                .unwrap_err()
                .code(),
            "ui_runtime_closed",
            "{}",
            scenario.name
        );
        // Sending fails; releasing does nothing.
        assert_eq!(
            client
                .set_value("pending", json_value(&json!(1)).unwrap())
                .unwrap_err()
                .code(),
            "ui_runtime_closed",
            "{}",
            scenario.name
        );
        client.release(&agent_first_ui::UiBytesRef {
            ref_id: "released-after-close".to_owned(),
            media_type: "application/octet-stream".to_owned(),
            size_bytes: None,
            url: None,
        });
    }
}

/// A missed keepalive is the one close that is not final: the client
/// connects again, and what is in flight waits for it. The page kernel's
/// tests assert the same.
#[tokio::test]
async fn a_keepalive_close_reconnects_and_keeps_what_is_in_flight() {
    let endpoint = HandEndpoint::bind().await;
    let client = UiRuntimeClient::connect(
        &endpoint.access_url,
        "console",
        agent_first_ui::UiParticipantRole::viewer(),
    )
    .unwrap();
    let mut first = endpoint.accept().await;
    first.welcome(wire::Limits::default()).await;
    let mut connection = client.subscribe_connection();
    until(&mut connection, |state| *state == ConnectionState::Live).await;
    let in_flight = client
        .request(json_value(&json!({"ask": "across a keepalive"})).unwrap())
        .await
        .unwrap();
    first
        .send(vec![closed_frame(
            "ui_keepalive_timeout",
            "nothing was heard on the connection in time",
        )])
        .await;
    until(&mut connection, |state| {
        *state == ConnectionState::Reconnecting
    })
    .await;
    let mut second = endpoint.accept().await;
    second.welcome(wire::Limits::default()).await;
    until(&mut connection, |state| *state == ConnectionState::Live).await;
    let result = in_flight.result();
    tokio::pin!(result);
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut result)
            .await
            .is_err(),
        "a request in flight outlives a keepalive close"
    );
    client.close();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), result)
            .await
            .expect("the request ends")
            .unwrap_err()
            .code(),
        "ui_runtime_closed"
    );
}

/// The page kernel asks a native host through a real session, across both
/// ways a host connection ends. A host that reconnects as the same instance
/// keeps the request it held and its answer reaches the page; a host that
/// starts over (state lost) after acting on a request ends it at the page as
/// `ui_request_interrupted`, and its new instance is never asked again.
#[tokio::test]
async fn a_host_request_survives_a_host_reconnect_and_ends_at_a_host_restart() {
    let host = UiHost::bind_local().await.unwrap();
    let declaration = UiSurfaceDeclaration {
        contract: "inspector.console".into(),
        requires: agent_first_ui::UiContract::new(agent_first_ui::UiVersion::new(1, 0)),
        cardinality: agent_first_ui::UiSurfaceCardinality::Multiple,
        schemas: Default::default(),
        default_panel: "console".into(),
        panels: vec![agent_first_ui::UiPanelDeclaration {
            id: "console".into(),
            title: "Console".into(),
            reads_focus: vec![],
            requests_focus: vec!["inspector:item".into()],
        }],
    };
    let (session, _runtime) = UiSession::<()>::new("inspector", "host-requests")
        .unwrap()
        .with_declaration(declaration)
        .unwrap()
        .with_runtime()
        .unwrap();
    let active = host
        .attach(session, Router::new(), UiExpiry::Never)
        .unwrap();
    let role = || {
        agent_first_ui::UiParticipantRole::Host(
            UiHostOffer::default()
                .with_focus(Default::default())
                .with_open_external(),
        )
    };
    let first = UiRuntimeClient::connect(active.access_url(), "console-host", role()).unwrap();
    until(&mut first.subscribe_connection(), |state| {
        *state == ConnectionState::Live
    })
    .await;

    let mut page = tokio::process::Command::new("node")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/runtime_page_host_requests.mjs"
        ))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    {
        use tokio::io::AsyncWriteExt;
        let mut input = page.stdin.take().unwrap();
        input
            .write_all(&serde_json::to_vec(&active.access_url()).unwrap())
            .await
            .unwrap();
    }

    // The focus request: the host's connection drops and comes back as the
    // same instance before it answers.
    let mut requests = first.subscribe_host_requests();
    let held = until(&mut requests, |held| !held.is_empty())
        .await
        .remove(0);
    assert_eq!(focus_of(&held).0["inspector:item"], json!("resumed"));
    let mut connection = first.subscribe_connection();
    first.reconnect().unwrap();
    until(&mut connection, |state| {
        *state == ConnectionState::Reconnecting
    })
    .await;
    until(&mut connection, |state| *state == ConnectionState::Live).await;
    assert_eq!(
        first.subscribe_host_requests().borrow().clone(),
        vec![held.clone()]
    );
    first
        .answer_host_request(&held.request_id, Ok(wire::HostResult::focus(true)))
        .unwrap();

    // The link: the host opens it, then loses its state before it answers.
    let opened = until(&mut requests, |held| {
        held.iter()
            .any(|request| matches!(request.method, wire::host_method::Method::OpenExternal(_)))
    })
    .await;
    let wire::host_method::Method::OpenExternal(link) = &opened[0].method else {
        panic!("an open_external request");
    };
    assert_eq!(link.url, "https://example.test/once");
    first.close();
    let second = UiRuntimeClient::connect(active.access_url(), "console-host", role()).unwrap();
    until(&mut second.subscribe_connection(), |state| {
        *state == ConnectionState::Live
    })
    .await;

    let finished = tokio::time::timeout(Duration::from_secs(20), page.wait_with_output())
        .await
        .expect("the page finishes")
        .unwrap();
    assert!(
        finished.status.success(),
        "host request fixture: {}",
        String::from_utf8_lossy(&finished.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&finished.stdout), "done\n");
    // The new instance was never asked to open the link again.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(second.subscribe_host_requests().borrow().is_empty());
    second.close();
    drop(active);
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_host_declares_how_it_opens_focus_and_a_native_renderer_asks_that_way() {
    let host = UiHost::bind_local().await.unwrap();
    let declaration = UiSurfaceDeclaration {
        contract: "inspector.console".into(),
        requires: agent_first_ui::UiContract::new(agent_first_ui::UiVersion::new(1, 0)),
        cardinality: agent_first_ui::UiSurfaceCardinality::Multiple,
        schemas: Default::default(),
        default_panel: "console".into(),
        panels: vec![agent_first_ui::UiPanelDeclaration {
            id: "console".into(),
            title: "Console".into(),
            reads_focus: vec![],
            requests_focus: vec!["inspector:item".into(), "inspector:plain".into()],
        }],
    };
    let (session, runtime) = UiSession::<()>::new("inspector", "dispositions")
        .unwrap()
        .with_declaration(declaration)
        .unwrap()
        .with_runtime()
        .unwrap();
    // A host that dropped stays listed, and its offer stands, for the grace
    // period; this one leaves quickly.
    runtime.set_participant_grace(Duration::from_millis(100));
    let active = host
        .attach(session, Router::new(), UiExpiry::Never)
        .unwrap();
    let renderer = UiRuntimeClient::connect(
        active.access_url(),
        "renderer",
        agent_first_ui::UiParticipantRole::viewer(),
    )
    .unwrap();
    let mut offered = renderer.subscribe_hosts();
    until(&mut renderer.subscribe_connection(), |state| {
        *state == ConnectionState::Live
    })
    .await;
    assert!(offered.borrow().iter().all(|offer| offer.focus.is_none()));
    let declared = UiFocusDispositions::default().with(
        "inspector:item",
        [UiFocusDisposition::New, UiFocusDisposition::Background],
    );
    let host_client = UiRuntimeClient::connect(
        active.access_url(),
        "console-host",
        agent_first_ui::UiParticipantRole::Host(
            UiHostOffer::default().with_focus(declared.clone()),
        ),
    )
    .unwrap();
    // The renderer that was already connected hears it; one that connects
    // later has it from its welcome.
    until(&mut offered, |now| {
        now.iter()
            .any(|offer| offer.focus.as_ref() == Some(&declared))
    })
    .await;
    let later = UiRuntimeClient::connect(
        active.access_url(),
        "later",
        agent_first_ui::UiParticipantRole::viewer(),
    )
    .unwrap();
    until(&mut later.subscribe_hosts(), |now| {
        now.iter()
            .any(|offer| offer.focus.as_ref() == Some(&declared))
    })
    .await;
    let hosts = later.subscribe_hosts();
    let offers = hosts.borrow();
    assert!(
        offers
            .iter()
            .any(|offer| offer.opens(UiFocusDisposition::New, ["inspector:item"]))
    );
    assert!(
        offers
            .iter()
            .any(|offer| offer.opens(UiFocusDisposition::Background, ["inspector:item"]))
    );
    assert!(offers.iter().all(|offer| !offer.opens(
        UiFocusDisposition::New,
        ["inspector:item", "inspector:plain"]
    )));
    drop(offers);

    let selection: UiFocusValues = [("inspector:item".into(), json!("item-1"))].into();
    let plain: UiFocusValues = [("inspector:plain".into(), json!("item-1"))].into();
    let mut requests = host_client.subscribe_host_requests();
    let large: UiFocusValues = [(
        "inspector:item".into(),
        json!("x".repeat(agent_first_ui::SessionLimits::default().max_message_bytes + 32)),
    )]
    .into();
    let cases = [
        (
            &selection,
            UiFocusDisposition::Default,
            UiFocusDisposition::Default,
        ),
        (&selection, UiFocusDisposition::New, UiFocusDisposition::New),
        (
            &selection,
            UiFocusDisposition::Background,
            UiFocusDisposition::Background,
        ),
        (&large, UiFocusDisposition::New, UiFocusDisposition::New),
        // A key the host did not declare opens the ordinary way.
        (&plain, UiFocusDisposition::New, UiFocusDisposition::Default),
    ];
    for (values, asked, expected) in cases {
        let ask = renderer
            .request_panel_focus("", values, asked)
            .await
            .unwrap();
        let request = until(&mut requests, |pending| !pending.is_empty())
            .await
            .remove(0);
        let (received, disposition) = focus_of(&request);
        assert_eq!(&received, values);
        assert_eq!(disposition, expected, "asked {asked:?}");
        host_client
            .answer_host_request(&request.request_id, Ok(wire::HostResult::focus(true)))
            .unwrap();
        assert!(ask.focus_accepted().await.unwrap());
    }

    // A host that leaves takes its declaration with it.
    host_client.close();
    until(&mut offered, Vec::is_empty).await;
    drop(active);
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_native_participant_without_the_window_key_is_remote_even_on_loopback() {
    let host = UiHost::bind_local().await.unwrap();
    let (session, runtime) = UiSession::<()>::new("reviewer", "inspect")
        .unwrap()
        .with_runtime()
        .unwrap();
    let active = host
        .attach(session, Router::new(), UiExpiry::Never)
        .unwrap();
    let direct = UiRuntimeClient::connect(
        active.access_url(),
        "direct",
        agent_first_ui::UiParticipantRole::viewer(),
    )
    .unwrap();
    let mut participants = runtime.subscribe_participants();
    let roster = until(&mut participants, |p| p.contains_key("direct")).await;
    assert!(roster["direct"].remote);
    drop(direct);
    drop(active);
    host.shutdown().await.unwrap();
}
