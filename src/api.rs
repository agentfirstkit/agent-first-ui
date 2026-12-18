//! An authenticated HTTP carrier for a Provider's exposed operations.

use std::{sync::Arc, time::Instant};

use axum::{
    Extension, Json, Router,
    body::{Body, Bytes},
    extract::{
        DefaultBodyLimit, Path, Request, State,
        rejection::{BytesRejection, PathRejection},
    },
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;

use crate::{
    UiFailure, UiFailureClass, UiFileResult,
    operations::{OperationOutput, UiCaller, UiCallerKind, UiExposedOperations, UiOperationReply},
};

#[cfg(feature = "cli")]
mod commands;
#[cfg(feature = "cli")]
pub use commands::{
    API_EXPORT_ACTION, API_SERVE_ACTION, UiApiServing, api_commands, run_api_export, run_api_serve,
    run_api_serve_with_listener,
};

pub struct UiApi<S> {
    openapi: Value,
    operations: UiExposedOperations<S>,
    state: Arc<S>,
    access_token_digest: Option<blake3::Hash>,
    max_body_bytes: usize,
    protected_routes: Router,
    health_result: Value,
}

impl<S: Send + Sync + 'static> UiApi<S> {
    /// Serve the finalized OpenAPI document and the supplied exposed operations.
    pub fn new(
        openapi: Value,
        operations: UiExposedOperations<S>,
        state: Arc<S>,
        access_token_secret: String,
    ) -> Self {
        Self {
            openapi,
            operations,
            state,
            access_token_digest: (!access_token_secret.is_empty())
                .then(|| blake3::hash(access_token_secret.as_bytes())),
            max_body_bytes: 1024 * 1024,
            protected_routes: Router::new(),
            health_result: json!({"status": "ok"}),
        }
    }

    /// Set the largest operation request body accepted. The default is 1 MiB.
    pub fn max_body_bytes(mut self, bytes: usize) -> Self {
        self.max_body_bytes = bytes;
        self
    }

    /// Merge Provider routes behind the same bearer check.
    pub fn protected_routes(mut self, routes: Router) -> Self {
        self.protected_routes = routes;
        self
    }

    /// Set the public health payload described by the supplied OpenAPI document.
    pub fn health_result(mut self, result: Value) -> Self {
        self.health_result = result;
        self
    }

    pub fn router(self) -> Router {
        let openapi = Bytes::from(self.openapi.to_string());
        let protected = Router::new()
            .route("/operations/{name}", post(call_operation::<S>))
            .layer(DefaultBodyLimit::max(self.max_body_bytes))
            .with_state((self.operations, self.state))
            .merge(self.protected_routes.reset_fallback())
            .method_not_allowed_fallback(method_not_allowed)
            .route_layer(middleware::from_fn_with_state(
                self.access_token_digest,
                require_bearer,
            ));

        let health = self.health_result;
        Router::new()
            .route(
                "/health",
                get(move |Extension(started): Extension<Instant>| async move {
                    result_response(started, health)
                })
                .head(method_not_allowed),
            )
            .route(
                "/openapi.json",
                get(move || async move { ([(header::CONTENT_TYPE, "application/json")], openapi) })
                    .head(method_not_allowed),
            )
            .method_not_allowed_fallback(method_not_allowed)
            .merge(protected)
            .fallback(not_found)
            .layer(middleware::from_fn(response_policy))
    }
}

async fn call_operation<S: Send + Sync + 'static>(
    State((operations, state)): State<(UiExposedOperations<S>, Arc<S>)>,
    Extension(started): Extension<Instant>,
    name: Result<Path<String>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Response {
    let body = match body {
        Ok(body) => body,
        Err(error) if error.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return api_error(
                started,
                StatusCode::PAYLOAD_TOO_LARGE,
                "api_request_too_large",
                "the operation request body is too large",
            );
        }
        Err(_) => return invalid_input(started),
    };
    let Ok(Path(name)) = name else {
        return invalid_input(started);
    };
    let input = if body.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice::<Value>(&body) {
            Ok(input) => input,
            Err(_) => return invalid_input(started),
        }
    };

    let mut keys = headers.get_all("idempotency-key").iter();
    let idempotency_key = match keys.next() {
        None => None,
        Some(key) => match key.to_str() {
            Ok(key) if keys.next().is_none() => Some(key.to_owned()),
            _ => return invalid_input(started),
        },
    };
    let caller = UiCaller {
        kind: UiCallerKind::Program,
        id: "http".into(),
        idempotency_key,
    };
    // Axum decoded the URL segment. Undo the dot-segment escape from OpenAPI.
    let name = match name.strip_prefix('~') {
        Some(key) if matches!(key, "." | "..") || key.starts_with('~') => key,
        _ => &name,
    };
    let payload = json!({"operation": name, "input": input});
    let result = match operations.dispatch(&state, &caller, &payload) {
        Ok((_, UiOperationReply::Ready(result))) => result,
        Ok((_, UiOperationReply::Pending(future))) => future.await,
        Err(error) => Err(error),
    };
    match result {
        Ok(OperationOutput::Json(value)) => result_response(started, value),
        Ok(OperationOutput::File(file)) => file_response(started, file, &headers).await,
        Err(error) => error_response(started, status_for(error.class()), &error),
    }
}

async fn file_response(started: Instant, file: UiFileResult, request: &HeaderMap) -> Response {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};

    let unavailable = || {
        api_error(
            started,
            StatusCode::INTERNAL_SERVER_ERROR,
            "api_file_unavailable",
            "the operation file could not be served",
        )
    };
    let Ok(media_type) = HeaderValue::from_str(&file.media_type) else {
        return unavailable();
    };
    let mut file = tokio::fs::File::from_std(file.file);
    let Ok(metadata) = file.metadata().await else {
        return unavailable();
    };
    let len = metadata.len();
    let mut ranges = request.get_all(header::RANGE).iter();
    let range = ranges
        .next()
        .filter(|range| ranges.next().is_none() && !range.as_bytes().contains(&b','));
    let (status, start, end) = match range {
        Some(range) => match range
            .to_str()
            .ok()
            .and_then(|range| crate::byte_range::parse_range(range, len))
        {
            Some((start, end)) => (StatusCode::PARTIAL_CONTENT, start, end),
            None => {
                let mut response = api_error(
                    started,
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    "api_range_not_satisfiable",
                    "the requested byte range is not satisfiable",
                );
                if let Ok(value) = HeaderValue::from_str(&format!("bytes */{len}")) {
                    response.headers_mut().insert(header::CONTENT_RANGE, value);
                }
                return response;
            }
        },
        None => (StatusCode::OK, 0, len),
    };
    if file.seek(std::io::SeekFrom::Start(start)).await.is_err() {
        return unavailable();
    }
    let stream = tokio_util::io::ReaderStream::new(file.take(end - start));
    let mut response = (status, Body::from_stream(stream)).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, media_type);
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(end - start));
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment"),
    );
    if status == StatusCode::PARTIAL_CONTENT
        && let Ok(value) = HeaderValue::from_str(&format!("bytes {start}-{}/{len}", end - 1))
    {
        headers.insert(header::CONTENT_RANGE, value);
    }
    response
}

fn status_for(class: UiFailureClass) -> StatusCode {
    match class {
        UiFailureClass::Invalid => StatusCode::BAD_REQUEST,
        UiFailureClass::Denied => StatusCode::FORBIDDEN,
        UiFailureClass::NotFound => StatusCode::NOT_FOUND,
        UiFailureClass::Conflict => StatusCode::CONFLICT,
        UiFailureClass::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        UiFailureClass::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        UiFailureClass::Unprocessable => StatusCode::UNPROCESSABLE_ENTITY,
        UiFailureClass::Unsupported => StatusCode::NOT_IMPLEMENTED,
        UiFailureClass::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
    }
}

async fn require_bearer(
    State(digest): State<Option<blake3::Hash>>,
    Extension(started): Extension<Instant>,
    mut request: Request,
    next: Next,
) -> Response {
    let authorized = digest.is_some_and(|expected| {
        request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|value| value.as_bytes().split_at_checked(7))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case(b"Bearer "))
            .map(|(_, supplied)| blake3::hash(supplied))
            .is_some_and(|supplied| bool::from(supplied.as_bytes().ct_eq(expected.as_bytes())))
    });
    if authorized {
        if request
            .uri()
            .query()
            .is_some_and(query_may_contain_credential)
        {
            return api_error(
                started,
                StatusCode::BAD_REQUEST,
                "credential_location_invalid",
                "credentials are accepted only in the Authorization header",
            );
        }
        request.headers_mut().remove(header::AUTHORIZATION);
        return next.run(request).await;
    }
    let mut response = api_error(
        started,
        StatusCode::UNAUTHORIZED,
        "authentication_required",
        "a valid bearer credential is required",
    );
    response
        .headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    response
}

fn query_may_contain_credential(query: &str) -> bool {
    query.split('&').any(|pair| {
        let key = pair.split_once('=').map_or(pair, |(key, _)| key);
        let key = key.to_ascii_lowercase();
        matches!(key.as_str(), "token" | "authorization" | "api_key")
            || key.ends_with("_token")
            || key.ends_with("_secret")
    })
}

async fn response_policy(mut request: Request, next: Next) -> Response {
    request.extensions_mut().insert(Instant::now());
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    for name in [
        header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        header::ACCESS_CONTROL_ALLOW_METHODS,
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        header::ACCESS_CONTROL_MAX_AGE,
    ] {
        headers.remove(name);
    }
    response
}

async fn not_found(Extension(started): Extension<Instant>) -> Response {
    api_error(
        started,
        StatusCode::NOT_FOUND,
        "api_route_not_found",
        "API route not found",
    )
}

async fn method_not_allowed(Extension(started): Extension<Instant>) -> Response {
    api_error(
        started,
        StatusCode::METHOD_NOT_ALLOWED,
        "api_method_not_allowed",
        "HTTP method is not allowed for this route",
    )
}

fn invalid_input(started: Instant) -> Response {
    api_error(
        started,
        StatusCode::BAD_REQUEST,
        "operation_input_invalid",
        "the operation input is invalid",
    )
}

fn result_response(started: Instant, value: Value) -> Response {
    let event = agent_first_data::json_result(value)
        .trace(trace(started))
        .build();
    json_response(StatusCode::OK, event.into())
}

fn api_error(started: Instant, status: StatusCode, code: &str, message: &str) -> Response {
    error_response(started, status, &UiFailure::new(code, message))
}

fn error_response(started: Instant, status: StatusCode, error: &UiFailure) -> Response {
    let event = agent_first_data::json_error(error.code(), error.message())
        .retryable_if(error.is_retryable())
        .hint_if_some(error.hint())
        .trace(trace(started))
        .build();
    match event {
        Ok(event) => {
            let mut value: Value = event.into();
            if error.hint() == Some("") {
                value["error"]["hint"] = json!("");
            }
            if let Some(details) = error.details() {
                value["error"]["details"] = details.clone();
            }
            if let Some(retry_after_ms) = error.retry_after_ms() {
                value["error"]["retry_after_ms"] = json!(retry_after_ms);
            }
            json_response(status, value)
        }
        Err(_) => json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({
                "kind": "error",
                "error": {
                    "code": "api_error_envelope_failed",
                    "message": "the API could not describe its own failure",
                    "retryable": false,
                },
                "trace": trace(started),
            }),
        ),
    }
}

fn trace(started: Instant) -> Value {
    json!({"duration_ms": started.elapsed().as_millis() as u64})
}

fn json_response(status: StatusCode, value: Value) -> Response {
    (status, Json(agent_first_data::redacted_value(&value))).into_response()
}
