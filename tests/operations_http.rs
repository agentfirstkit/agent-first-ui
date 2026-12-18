#![cfg(feature = "web")]
#![allow(clippy::unwrap_used)]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use agent_first_ui::{
    UiApiInfo, UiFailure, UiFailureClass,
    api::UiApi,
    operations::{UiCaller, UiCallerKind, UiExposedOperations, UiOperationReply, UiOperations},
};
use axum::{Router, http::StatusCode, routing::get};
use reqwest::{Client, Method, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{net::TcpListener, task::JoinHandle};

const TOKEN: &str = "inspector-test-token";

const FAILURES: [(&str, UiFailureClass, u16); 8] = {
    use UiFailureClass::*;
    [
        ("invalid", Invalid, 400),
        ("denied", Denied, 403),
        ("not_found", NotFound, 404),
        ("conflict", Conflict, 409),
        ("too_large", TooLarge, 413),
        ("internal", Internal, 500),
        ("unsupported", Unsupported, 501),
        ("unavailable", Unavailable, 503),
    ]
};

#[derive(Deserialize, schemars::JsonSchema)]
struct EchoInput {
    text: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct EmptyInput {}

struct Fixture {
    base_url: String,
    client: Client,
    calls: Arc<AtomicUsize>,
    operations: UiExposedOperations<AtomicUsize>,
    openapi: Value,
    server: JoinHandle<()>,
}

fn api_info() -> UiApiInfo {
    UiApiInfo {
        title: "Inspector".into(),
        version: "1".into(),
        description: "Inspect recorded values.".into(),
    }
}

impl Fixture {
    async fn new(token: &str) -> Self {
        let mut table = UiOperations::new();
        table
            .register(
                "echo_text",
                "Echo the supplied text.",
                |calls: &AtomicUsize, caller, input: EchoInput| {
                    calls.fetch_add(1, Ordering::Relaxed);
                    UiOperationReply::Ready(Ok(json!({
                        "text": input.text,
                        "program": caller.kind == UiCallerKind::Program,
                        "id": caller.id,
                    })))
                },
            )
            .unwrap();
        table
            .register_idempotent(
                "remember",
                "Record an inspection.",
                |calls: &AtomicUsize, caller, _: EmptyInput| {
                    calls.fetch_add(1, Ordering::Relaxed);
                    UiOperationReply::Ready(Ok(caller.idempotency_key.clone()))
                },
            )
            .unwrap();
        table
            .register(
                "pending",
                "Return a pending reply.",
                |_: &AtomicUsize, _, _: EmptyInput| {
                    UiOperationReply::Pending(Box::pin(async {
                        tokio::task::yield_now().await;
                        Ok("completed")
                    }))
                },
            )
            .unwrap();
        table
            .register(
                "secret",
                "Return a redaction canary.",
                |_: &AtomicUsize, _, _: EmptyInput| {
                    UiOperationReply::Ready(Ok(json!({"nested": {"value_secret": "canary"}})))
                },
            )
            .unwrap();
        table
            .register(
                "hidden",
                "Invoke an operation outside the exposed set.",
                |_: &AtomicUsize, _, _: EmptyInput| UiOperationReply::Ready(Ok(())),
            )
            .unwrap();
        for name in ["9/审阅:Task@A?", ".", "..", "~.", "%2F"] {
            table
                .register(
                    name,
                    "Return the opaque operation key.",
                    move |_: &AtomicUsize, _, _: EmptyInput| UiOperationReply::Ready(Ok(name)),
                )
                .unwrap();
        }
        for (name, class, _) in FAILURES {
            table
                .register(
                    name,
                    "Return a classified error.",
                    move |_: &AtomicUsize, _, _: EmptyInput| {
                        UiOperationReply::<()>::Ready(Err(UiFailure::new(name, "handler error")
                            .with_class(class)
                            .with_hint("handler hint")
                            .with_retryable(class == UiFailureClass::Unavailable)))
                    },
                )
                .unwrap();
        }
        let names = table
            .names()
            .into_iter()
            .filter(|name| *name != "hidden")
            .collect::<Vec<_>>();
        let operations = table.expose(&names).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let mut openapi = operations.openapi(&api_info());
        openapi["paths"]["/inspector"] = json!({
            "get": {"responses": {"200": {"description": "Protected response"}}}
        });
        let router = UiApi::new(
            openapi.clone(),
            operations.clone(),
            Arc::clone(&calls),
            token.into(),
        )
        .max_body_bytes(64)
        .protected_routes(Router::new().route("/inspector", get(|| async { "protected response" })))
        .router();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            base_url,
            client: Client::new(),
            calls,
            operations,
            openapi,
            server,
        }
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: &str,
    ) -> Response {
        let mut request = self
            .client
            .request(method, format!("{}{path}", self.base_url))
            .body(body.to_owned());
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        request.send().await.unwrap()
    }

    async fn post(&self, name: &str, body: &str) -> Response {
        self.request(
            Method::POST,
            &format!("/operations/{name}"),
            Some(TOKEN),
            body,
        )
        .await
    }
}

#[tokio::test]
async fn a_required_idempotency_key_comes_from_one_header() {
    let fixture = Fixture::new(TOKEN).await;
    let request = || {
        fixture
            .client
            .post(format!("{}/operations/remember", fixture.base_url))
            .bearer_auth(TOKEN)
            .body(r#"{"idempotency_key":"body-key"}"#)
    };
    let missing = request().send().await.unwrap();
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
    let missing: Value = missing.json().await.unwrap();
    assert_eq!(missing["error"]["code"], "idempotency_key_required");
    let duplicate = request()
        .header("Idempotency-Key", "first-key")
        .header("Idempotency-Key", "second-key")
        .send()
        .await
        .unwrap();
    assert_eq!(duplicate.status(), StatusCode::BAD_REQUEST);
    assert_eq!(fixture.calls.load(Ordering::Relaxed), 0);

    let accepted: Value = request()
        .header("Idempotency-Key", "header-key")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(accepted["result"], "header-key");
    assert_eq!(fixture.calls.load(Ordering::Relaxed), 1);
    let parameter = &fixture.openapi["paths"]["/operations/remember"]["post"]["parameters"][0];
    assert_eq!(parameter["name"], "Idempotency-Key");
    assert_eq!(parameter["required"], true);
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn assert_headers(response: &Response) {
    let headers = response.headers();
    assert_eq!(headers["cache-control"], "no-store");
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert!(!headers.contains_key("access-control-allow-origin"));
}

async fn envelope(response: Response, status: u16, kind: &str) -> Value {
    assert_eq!(response.status(), status);
    let value: Value = response.json().await.unwrap();
    assert_eq!(value["kind"], kind);
    assert!(value["trace"]["duration_ms"].is_u64());
    value
}

async fn error(response: Response, status: u16, code: &str) -> Value {
    let value = envelope(response, status, "error").await;
    assert_eq!(value["error"]["code"], code);
    value
}

#[tokio::test]
async fn publishes_the_exact_operation_contract() {
    let fixture = Fixture::new(TOKEN).await;
    let expected = &fixture.openapi;
    let response = fixture
        .request(Method::GET, "/openapi.json", None, "")
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "application/json");
    assert_headers(&response);
    assert_eq!(
        response.bytes().await.unwrap().as_ref(),
        serde_json::to_vec(expected).unwrap()
    );

    let response = fixture
        .request(Method::POST, "/openapi.json", None, "")
        .await;
    assert_headers(&response);
    error(response, 405, "api_method_not_allowed").await;

    for path in expected["paths"].as_object().unwrap().keys() {
        let Some(name) = path.strip_prefix("/operations/") else {
            continue;
        };
        let body = if name == "echo_text" {
            r#"{"text":"hello"}"#
        } else {
            "{}"
        };
        let response =
            if expected["paths"][path]["post"]["parameters"][0]["name"] == "Idempotency-Key" {
                fixture
                    .client
                    .post(format!("{}{path}", fixture.base_url))
                    .bearer_auth(TOKEN)
                    .header("Idempotency-Key", "contract-key")
                    .body(body)
                    .send()
                    .await
                    .unwrap()
            } else {
                fixture.post(name, body).await
            };
        if let Some((_, _, status)) = FAILURES.iter().find(|(code, _, _)| *code == name) {
            error(response, *status, name).await;
        } else {
            let value = envelope(response, 200, "result").await;
            if ["9/审阅:Task@A?", ".", "..", "~.", "%2F"]
                .iter()
                .any(|key| expected["paths"][path]["post"]["operationId"] == *key)
            {
                assert_eq!(
                    value["result"],
                    expected["paths"][path]["post"]["operationId"]
                );
            }
        }
    }
}

#[tokio::test]
async fn dispatches_ready_and_pending_operations() {
    let fixture = Fixture::new(TOKEN).await;
    let body = r#"{"text":"hello","future_field":true}"#;
    let response = fixture.post("echo_text", body).await;
    assert_headers(&response);
    let value = envelope(response, 200, "result").await;
    assert_eq!(
        value["result"],
        json!({"text":"hello","program":true,"id":"http"})
    );

    let direct = fixture.operations.call(
        &fixture.calls,
        &UiCaller {
            kind: UiCallerKind::Program,
            id: "http".into(),
            idempotency_key: None,
        },
        &json!({"operation":"echo_text","input":serde_json::from_str::<Value>(body).unwrap()}),
    );
    let UiOperationReply::Ready(direct) = direct else {
        unreachable!("echo completes synchronously");
    };
    assert_eq!(value["result"], direct.unwrap());

    let pending = envelope(fixture.post("pending", "").await, 200, "result").await;
    assert_eq!(pending["result"], "completed");
}

#[tokio::test]
async fn authorizes_before_dispatch_and_hides_unexposed_operations() {
    let fixture = Fixture::new(TOKEN).await;
    for (path, token) in [
        ("/operations/echo_text", None),
        ("/operations/echo_text", Some("invalid-credential")),
        (
            "/operations/echo_text?access_token=inspector-test-token",
            None,
        ),
        ("/operations/missing", None),
    ] {
        let response = fixture
            .request(Method::POST, path, token, r#"{"text":"hello"}"#)
            .await;
        assert_headers(&response);
        assert_eq!(response.headers()["www-authenticate"], "Bearer");
        let value = error(response, 401, "authentication_required").await;
        assert!(!value.to_string().contains(TOKEN));
        assert!(!value.to_string().contains("invalid-credential"));
    }
    assert_eq!(fixture.calls.load(Ordering::Relaxed), 0);

    let mut absent = error(
        fixture.post("missing", "{}").await,
        404,
        "operation_unknown",
    )
    .await;
    let mut hidden = error(fixture.post("hidden", "{}").await, 404, "operation_unknown").await;
    absent.as_object_mut().unwrap().remove("trace");
    hidden.as_object_mut().unwrap().remove("trace");
    assert_eq!(absent.to_string(), hidden.to_string());

    let empty_secret = Fixture::new("").await;
    error(
        empty_secret.post("echo_text", r#"{"text":"hello"}"#).await,
        401,
        "authentication_required",
    )
    .await;
    assert_eq!(empty_secret.calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn rejects_invalid_or_excessive_input() {
    let fixture = Fixture::new(TOKEN).await;
    for body in ["{", "{}", "null"] {
        error(
            fixture.post("echo_text", body).await,
            400,
            "operation_input_invalid",
        )
        .await;
    }
    error(
        fixture.post("echo_text", &" ".repeat(65)).await,
        413,
        "api_request_too_large",
    )
    .await;
    assert_eq!(fixture.calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn maps_handler_errors_and_redacts_result_fields() {
    let fixture = Fixture::new(TOKEN).await;
    for (name, class, status) in FAILURES {
        let value = error(fixture.post(name, "{}").await, status, name).await;
        assert_eq!(
            value["error"],
            json!({
                "code": name,
                "message": "handler error",
                "hint": "handler hint",
                "retryable": class == UiFailureClass::Unavailable,
            })
        );
    }
    let value = envelope(fixture.post("secret", "{}").await, 200, "result").await;
    assert_eq!(value["result"]["nested"]["value_secret"], "***");
}

#[tokio::test]
async fn applies_route_and_method_policy() {
    let fixture = Fixture::new(TOKEN).await;
    let health = fixture.request(Method::GET, "/health", None, "").await;
    assert_eq!(
        envelope(health, 200, "result").await["result"],
        json!({"status":"ok"})
    );
    let missing = fixture.request(Method::GET, "/missing", None, "").await;
    error(missing, 404, "api_route_not_found").await;

    for (method, path) in [
        (Method::GET, "/operations/echo_text"),
        (Method::POST, "/inspector"),
    ] {
        let unauthorized = fixture.request(method.clone(), path, None, "").await;
        error(unauthorized, 401, "authentication_required").await;
        let unsupported = fixture.request(method, path, Some(TOKEN), "").await;
        error(unsupported, 405, "api_method_not_allowed").await;
    }

    let unauthorized = fixture.request(Method::GET, "/inspector", None, "").await;
    error(unauthorized, 401, "authentication_required").await;
    let protected = fixture
        .request(Method::GET, "/inspector", Some(TOKEN), "")
        .await;
    assert_headers(&protected);
    assert_eq!(protected.status(), StatusCode::OK);
    assert_eq!(protected.text().await.unwrap(), "protected response");
}

#[tokio::test]
async fn file_operations_stream_attachments_and_ranges() {
    use agent_first_ui::UiFileResult;

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("report");
    let data: Vec<u8> = (0..251).cycle().take(16 * 1024 * 1024).collect();
    std::fs::write(&path, &data).unwrap();
    let mut table = UiOperations::new();
    table
        .register_file(
            "open_report",
            "Open the report.",
            move |calls: &AtomicUsize, _, _: EmptyInput| {
                calls.fetch_add(1, Ordering::Relaxed);
                UiOperationReply::Ready(Ok(UiFileResult {
                    file: std::fs::File::open(&path).unwrap(),
                    media_type: "application/octet-stream".into(),
                }))
            },
        )
        .unwrap();
    for (name, class, _) in FAILURES {
        table
            .register_file(
                name,
                "Return a classified file error.",
                move |_: &AtomicUsize, _, _: EmptyInput| {
                    UiOperationReply::Ready(Err(
                        UiFailure::new(name, "handler error").with_class(class)
                    ))
                },
            )
            .unwrap();
    }
    let operations = table.expose_all();
    let caller = UiCaller {
        kind: UiCallerKind::Program,
        id: "inspector".into(),
        idempotency_key: None,
    };
    let (name, output) = operations
        .dispatch(
            &AtomicUsize::new(0),
            &caller,
            &json!({"operation":"open_report","input":{}}),
        )
        .unwrap();
    assert_eq!(name, "open_report");
    assert!(matches!(
        output,
        UiOperationReply::Ready(Ok(agent_first_ui::operations::OperationOutput::File(result)))
            if result.file.metadata().unwrap().len() == data.len() as u64
    ));
    let document = operations.openapi(&api_info());
    let operation = &document["paths"]["/operations/open_report"]["post"];
    assert!(operation["description"].as_str().unwrap().contains("Range"));
    for status in ["200", "206"] {
        assert_eq!(
            operation["responses"][status]["content"],
            json!({"*/*": {"schema": {"type":"string","format":"binary"}}})
        );
    }
    assert_eq!(
        serde_json::to_vec(&document).unwrap(),
        serde_json::to_vec(&operations.openapi(&api_info())).unwrap()
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let router = UiApi::new(document, operations, Arc::clone(&calls), TOKEN.into()).router();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = Client::new();
    let post = |name| client.post(format!("{base}/operations/{name}")).body("{}");
    error(
        post("open_report").send().await.unwrap(),
        401,
        "authentication_required",
    )
    .await;
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    for (name, _, status) in FAILURES {
        let response = post(name).bearer_auth(TOKEN).send().await.unwrap();
        assert_eq!(
            error(response, status, name).await["error"]["message"],
            "handler error"
        );
    }
    for range in ["bytes=999999999-", "bytes=bad", "bytes=-0"] {
        let response = post("open_report")
            .bearer_auth(TOKEN)
            .header("range", range)
            .send()
            .await
            .unwrap();
        error(response, 416, "api_range_not_satisfiable").await;
    }
    let len = data.len();
    for (range, start, end, partial) in [
        (None, 0, len, false),
        (Some("bytes=10-19"), 10, 20, true),
        (Some("bytes=10-"), 10, len, true),
        (Some("bytes=-10"), len - 10, len, true),
        (Some("bytes=0-1,9-10"), 0, len, false),
    ] {
        let mut request = post("open_report").bearer_auth(TOKEN);
        if let Some(range) = range {
            request = request.header("range", range);
        }
        let response = request.send().await.unwrap();
        assert_headers(&response);
        assert_eq!(response.status(), if partial { 206 } else { 200 });
        assert_eq!(
            response.headers()["content-type"],
            "application/octet-stream"
        );
        assert_eq!(response.headers()["content-disposition"], "attachment");
        assert_eq!(response.headers()["accept-ranges"], "bytes");
        assert_eq!(response.content_length(), Some((end - start) as u64));
        if partial {
            assert_eq!(
                response.headers()["content-range"],
                format!("bytes {start}-{}/{len}", end - 1)
            );
        }
        assert_eq!(response.bytes().await.unwrap(), &data[start..end]);
    }
    server.abort();
}
