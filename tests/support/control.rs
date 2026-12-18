//! A host on a session server's control connection, for tests.
//!
//! Tests include this file with `#[path]`.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use agent_first_ui::runtime_client::{
    ConnectionState, UiControlClient, UiControlServer, UiControlSession,
};

/// Connect a host and wait until it is synchronized.
pub async fn connect(access_url: &str, host_id: &str) -> UiControlClient {
    let client = UiControlClient::connect(access_url, host_id).expect("control client");
    let mut state = client.subscribe_connection();
    tokio::time::timeout(
        Duration::from_secs(5),
        state.wait_for(|state| *state == ConnectionState::Live),
    )
    .await
    .expect("the control connection is established")
    .expect("the connection state is watched");
    client
}

/// What the server shows now, after it has looked at the registry again.
///
/// Any request makes the server reconcile first and publish what it found
/// before answering, so one that is refused is a barrier: the values read
/// after it are never older than the call.
pub async fn fresh(client: &UiControlClient) -> (Vec<UiControlSession>, Option<UiControlServer>) {
    let refused = client.snapshot("a-session-nobody-announced").await;
    assert_eq!(
        refused
            .expect_err("an unknown session has no snapshot")
            .code(),
        "ui_control_session_unknown"
    );
    (client.sessions(), client.server())
}

/// Wait until `ready` holds for the sessions the host sees, however the server
/// gets there.
pub async fn eventually(
    client: &UiControlClient,
    limit: Duration,
    ready: impl Fn(&[UiControlSession]) -> bool,
) -> Vec<UiControlSession> {
    let mut sessions = client.subscribe_sessions();
    let waited = tokio::time::timeout(limit, async {
        loop {
            let current = sessions.borrow_and_update().clone();
            if ready(&current) {
                return current.as_ref().clone();
            }
            sessions
                .changed()
                .await
                .expect("the host is still connected");
        }
    })
    .await;
    waited.unwrap_or_else(|_| {
        panic!(
            "the server never showed what was expected: {:?}",
            client.sessions()
        )
    })
}
