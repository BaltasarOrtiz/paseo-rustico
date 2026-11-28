//! Session-level latency pings.
//!
//! The app's host runtime measures latency right after connecting: it sends a session `ping` and
//! waits for a session `pong` carrying timings. That is not the envelope liveness pair
//! `{"type":"ping"}` / `{"type":"pong"}`, which must keep working without a payload.

mod common;

use serde_json::json;

use common::{handshake, Harness};

#[tokio::test]
async fn session_ping_is_answered_with_latency_timings() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": {
            "type": "ping",
            "requestId": "lat-1",
            "clientSentAt": 1_730_000_000_000_i64
        }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["type"], "session");
    assert_eq!(frame["message"]["type"], "pong");
    let payload = &frame["message"]["payload"];
    assert_eq!(payload["requestId"], "lat-1");
    assert_eq!(payload["clientSentAt"], json!(1_730_000_000_000_i64));

    let received = payload["serverReceivedAt"]
        .as_i64()
        .unwrap_or_else(|| panic!("serverReceivedAt must be an integer, got {payload:?}"));
    let sent = payload["serverSentAt"]
        .as_i64()
        .unwrap_or_else(|| panic!("serverSentAt must be an integer, got {payload:?}"));
    assert!(
        received > 1_600_000_000_000,
        "serverReceivedAt is not epoch milliseconds: {received}"
    );
    assert!(
        sent > 1_600_000_000_000,
        "serverSentAt is not epoch milliseconds: {sent}"
    );
    assert!(
        sent >= received,
        "serverSentAt {sent} predates serverReceivedAt {received}"
    );
}

#[tokio::test]
async fn session_ping_without_client_sent_at_omits_it() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": { "type": "ping", "requestId": "lat-2" }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "pong");
    let payload = &frame["message"]["payload"];
    assert_eq!(payload["requestId"], "lat-2");
    assert!(
        payload.get("clientSentAt").is_none(),
        "clientSentAt must be absent, got {payload:?}"
    );
    assert!(payload["serverReceivedAt"].is_i64());
    assert!(payload["serverSentAt"].is_i64());
}

#[tokio::test]
async fn envelope_ping_still_answers_a_bare_pong() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({ "type": "ping" })).await;

    let frame = ws.next_json().await;
    assert_eq!(frame, json!({ "type": "pong" }));
    assert!(frame.get("message").is_none());
    assert!(frame.get("payload").is_none());
}
