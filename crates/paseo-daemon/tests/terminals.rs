//! Terminal listing.
//!
//! `list_terminals_request` is a shell surface, not a terminal worker: with no PTY support an
//! empty list is a valid answer. Its `cwd` is echoed so the client can correlate the pane.

mod common;

use serde_json::json;

use common::{handshake, hello, Harness};

const CWD: &str = "H:/GitHub Projects/paseo-rustico";

#[tokio::test]
async fn list_terminals_request_echoes_cwd_and_answers_an_empty_list() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": {
            "type": "list_terminals_request",
            "cwd": CWD,
            "requestId": "term-1"
        }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "list_terminals_response");
    let payload = &frame["message"]["payload"];
    assert_eq!(payload["requestId"], "term-1");
    assert_eq!(payload["cwd"], CWD);
    assert_eq!(payload["terminals"], json!([]));
}

#[tokio::test]
async fn list_terminals_request_without_cwd_omits_it() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": { "type": "list_terminals_request", "requestId": "term-2" }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "list_terminals_response");
    let payload = &frame["message"]["payload"];
    assert_eq!(payload["requestId"], "term-2");
    assert!(
        payload.get("cwd").is_none(),
        "a request without cwd must not receive one: {payload:?}"
    );
    assert_eq!(payload["terminals"], json!([]));
}

#[tokio::test]
async fn terminal_collection_is_not_claimed() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    ws.send(hello(1)).await;

    let frame = ws.next_json().await;
    let features = &frame["message"]["payload"]["features"];
    // `terminalCollection` gates observeTerminals/subscribe_terminals_request, which this daemon
    // does not answer. Claiming it would promise a subscription that never arrives.
    assert!(
        features.get("terminalCollection").is_none(),
        "terminalCollection must stay unclaimed: {features}"
    );
}
