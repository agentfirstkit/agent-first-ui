//! A decide page's answer travels on the session's request channel and ends
//! the session with the Provider's one typed outcome.
//!
//! The page kernel's half — exact match, one answer, every control disabled,
//! the pending words — is driven in `tests/page_kernel.mjs`. This is the
//! Provider's half: the declared payload arrives as a request, only a declared
//! payload decides, and deciding completes the session.
#![cfg(all(feature = "web", feature = "template"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use agent_first_ui::runtime_client::{ConnectionState, UiRuntimeClient};
use agent_first_ui::{Outcome, UiDecisions, UiExpiry, UiHost, UiIncoming, UiSession};
use axum::Router;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Answer {
    Approve,
    Refuse,
}

#[tokio::test]
async fn a_declared_decision_ends_the_session_with_the_typed_outcome() {
    let decisions = UiDecisions::new("data-reviewer-decision")
        .unwrap()
        .with_decision("approve", &json!({"answer": "approve"}))
        .unwrap()
        .with_decision("refuse", &json!({"answer": "refuse"}))
        .unwrap();
    let host = UiHost::bind_local().await.unwrap();
    let (session, runtime) = UiSession::<Answer>::new("reviewer", "decide")
        .unwrap()
        .with_runtime()
        .unwrap();
    let completion = session.completion();
    let active = host
        .attach(session, Router::new(), UiExpiry::Never)
        .unwrap();

    // The Provider's side: a request is an answer only when it carries one of
    // the declared payloads, and that answer is the session's outcome.
    let provider = tokio::spawn(async move {
        while let Some(incoming) = runtime.recv().await.unwrap() {
            let UiIncoming::Request(request) = incoming else {
                continue;
            };
            let answer = match decisions.decision(&request) {
                Ok("approve") => Answer::Approve,
                Ok(_) => Answer::Refuse,
                Err(refusal) => {
                    request.fail(refusal).unwrap();
                    continue;
                }
            };
            completion.complete(answer).await;
            request
                .finish_before_session_end(&json!({"accepted": true}))
                .await
                .unwrap();
            return;
        }
    });

    let client = UiRuntimeClient::connect(
        active.access_url(),
        "decide-page",
        agent_first_ui::UiParticipantRole::viewer(),
    )
    .unwrap();
    let mut connection = client.subscribe_connection();
    tokio::time::timeout(Duration::from_secs(10), async {
        while *connection.borrow_and_update() != ConnectionState::Live {
            connection.changed().await.unwrap();
        }
    })
    .await
    .unwrap();

    let refused = client
        .request_value(&json!({"answer": "approve-all"}))
        .await
        .unwrap()
        .result()
        .await
        .unwrap_err();
    assert_eq!(refused.code(), "ui_decision_undeclared");

    let accepted: serde_json::Value = client
        .request_value(&json!({"answer": "approve"}))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(accepted, json!({"accepted": true}));

    let outcome = tokio::time::timeout(Duration::from_secs(10), active.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(outcome, Outcome::Completed(Answer::Approve)),
        "{outcome:?}"
    );
    provider.await.unwrap();
}
