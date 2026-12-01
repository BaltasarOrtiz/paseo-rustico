//! The provider-subagent RPCs.
//!
//! `agent.provider_subagents.list.request` answers the provider-owned children of one agent, and the
//! `update` stream reaches only a socket that advertised `provider_subagents`.

mod common;

use std::time::Duration;

use common::{handshake, handshake_with, Harness, Ws};
use serde_json::{json, Value};

/// Sends one request and returns the session message it earned.
async fn request(ws: &mut Ws, message: Value, wanted: &str) -> Value {
    ws.send(json!({ "type": "session", "message": message }))
        .await;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        assert!(std::time::Instant::now() < deadline, "no {wanted} arrived");
        let message = ws.next_json().await["message"].clone();
        if message["type"] == wanted {
            return message;
        }
    }
}

#[tokio::test]
async fn a_list_request_answers_the_children_of_that_agent() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let answer = request(
        &mut ws,
        json!({
            "type": "agent.provider_subagents.list.request",
            "requestId": "list-1",
            "parentAgentId": "agt_nobody"
        }),
        "agent.provider_subagents.list.response",
    )
    .await;
    assert_eq!(answer["payload"]["requestId"], json!("list-1"));
    assert_eq!(answer["payload"]["parentAgentId"], json!("agt_nobody"));
    assert_eq!(answer["payload"]["subagents"], json!([]));
    assert_eq!(answer["payload"]["error"], json!(null));
}

#[tokio::test]
async fn a_capable_socket_still_gets_the_plain_answer() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake_with(&mut ws, json!({ "provider_subagents": true })).await;

    let answer = request(
        &mut ws,
        json!({
            "type": "agent.provider_subagents.list.request",
            "requestId": "list-2",
            "parentAgentId": "agt_nobody"
        }),
        "agent.provider_subagents.list.response",
    )
    .await;
    assert_eq!(answer["payload"]["subagents"], json!([]));
}
