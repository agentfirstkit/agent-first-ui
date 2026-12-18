//! The HTTP and WebSocket boundary of a provider's session runtime.

use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

use super::{Shared, UiPayload, WINDOW_KEY_FRAGMENT};
use crate::UiSessionMetadata;
use crate::lock;
use crate::socket::Upgrade;

#[derive(Clone)]
pub(crate) struct UiSessionRuntimeEndpoint {
    shared: Arc<Shared>,
}

impl UiSessionRuntimeEndpoint {
    pub(super) fn new(shared: Arc<Shared>) -> Self {
        Self { shared }
    }

    /// URL for AFUI's local window. The fragment keeps its key off the
    /// requests a browser sends to the server or proxy.
    pub(crate) fn window_url(&self, access_url: &str) -> String {
        format!(
            "{access_url}#{WINDOW_KEY_FRAGMENT}={}",
            self.shared.window_key
        )
    }

    pub(crate) fn retained_snapshot(&self) -> serde_json::Value {
        serde_json::Value::Object(
            self.shared
                .endpoint
                .retained()
                .into_iter()
                .filter_map(
                    |(key, payload)| match UiPayload::from_wire(&payload).ok()? {
                        UiPayload::Json(value) => Some((key, value)),
                        UiPayload::Binary(_) => None,
                    },
                )
                .collect(),
        )
    }

    pub(crate) fn set_metadata(&self, metadata: UiSessionMetadata) {
        self.shared.endpoint.set_metadata(metadata.clone());
        *lock(&self.shared.metadata) = Some(metadata);
    }

    pub(crate) fn set_input_recorder(&self, recorder: crate::registry::InputRecorder) {
        *lock(&self.shared.input_recorder) = recorder;
    }

    /// The two upgrade routes of a runtime: the main connection and a bytes
    /// connection.
    pub(crate) fn router(self) -> Router {
        Router::new()
            .route("/", get(upgrade_runtime))
            .route("/bytes", get(upgrade_bytes))
            .with_state(self)
    }

    /// The answer for `__afui/bytes/<id>`.
    pub(crate) async fn bytes_response(&self, id: &str, range: Option<&str>) -> Response {
        self.shared.endpoint.serve_bytes(id, range).await
    }
}

async fn upgrade_runtime(
    State(endpoint): State<UiSessionRuntimeEndpoint>,
    headers: HeaderMap,
    websocket: Upgrade,
) -> Response {
    // A connection that came through AFUI's own proxy is a person on another
    // device. The proxy is the only party that sets this header (see
    // `serve::proxy`). Its absence is not proof of the local window; the
    // window key in the hello is.
    let proxied = headers.contains_key(crate::serve::AFUI_REMOTE_VIEW);
    endpoint.shared.endpoint.accept(websocket, proxied)
}

async fn upgrade_bytes(
    State(endpoint): State<UiSessionRuntimeEndpoint>,
    websocket: Upgrade,
) -> Response {
    if endpoint.shared.is_closed() {
        return StatusCode::GONE.into_response();
    }
    endpoint.shared.endpoint.accept_bytes(websocket)
}

#[cfg(test)]
mod tests {
    use crate::{UiRuntimeOptions, UiSessionRuntime};

    #[tokio::test]
    async fn dropping_the_provider_runtime_closes_its_surface_endpoint() {
        let (runtime, mount) = UiSessionRuntime::new(UiRuntimeOptions::default()).unwrap();
        assert!(!mount.endpoint.shared.is_closed());
        drop(runtime);
        assert!(mount.endpoint.shared.is_closed());
    }
}
