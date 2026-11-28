//! The agent directory snapshot.
//!
//! `fetch_agents_request` is what the app's directory sync waits on after connecting. The daemon
//! serves an empty, valid snapshot until a real agent store exists.

mod common;

use serde_json::json;

use common::{handshake, Harness, Ws};

const CLIENT_SUBSCRIPTION: &str = "legacy:11111111-1111-1111-1111-111111111111";

#[tokio::test]
async fn fetch_agents_request_answers_an_empty_snapshot() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": {
            "type": "fetch_agents_request",
            "requestId": "agents-1",
            "sort": [{ "key": "updated_at", "direction": "desc" }],
            "page": { "limit": 200 },
            "subscribe": { "subscriptionId": CLIENT_SUBSCRIPTION }
        }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "fetch_agents_response");
    let payload = &frame["message"]["payload"];
    assert_eq!(payload["requestId"], "agents-1");
    assert_eq!(payload["subscriptionId"], CLIENT_SUBSCRIPTION);
    assert_eq!(payload["entries"], json!([]));
    assert_eq!(
        payload["pageInfo"],
        json!({ "nextCursor": null, "prevCursor": null, "hasMore": false })
    );
}

#[tokio::test]
async fn subscribe_requests_without_an_id_reuse_one_socket_scoped_id() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let first = request_subscription_id(&mut ws, "agents-2").await;
    assert!(
        first.starts_with("legacy:"),
        "unexpected subscription id: {first}"
    );

    let second = request_subscription_id(&mut ws, "agents-3").await;
    assert_eq!(second, first);
}

#[tokio::test]
async fn a_request_without_subscribe_gets_no_subscription_id() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": { "type": "fetch_agents_request", "requestId": "agents-4" }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "fetch_agents_response");
    assert!(
        frame["message"]["payload"].get("subscriptionId").is_none(),
        "a request without subscribe must not receive a subscription id: {frame}"
    );
}

async fn request_subscription_id(ws: &mut Ws, request_id: &str) -> String {
    ws.send(json!({
        "type": "session",
        "message": {
            "type": "fetch_agents_request",
            "requestId": request_id,
            "subscribe": {}
        }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "fetch_agents_response");
    assert_eq!(frame["message"]["payload"]["requestId"], request_id);
    frame["message"]["payload"]["subscriptionId"]
        .as_str()
        .expect("subscriptionId must be a string")
        .to_string()
}
