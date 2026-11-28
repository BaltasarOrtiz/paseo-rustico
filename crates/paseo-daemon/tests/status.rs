//! The `status.server_info` payload shape.
//!
//! The `status` tag belongs to the payload, not to the fields inside it. Upstream has a single
//! `status: z.literal("server_info")` (`messages.ts:4005-4008`), so the key must appear exactly
//! once. `serde_json::Value` silently keeps the last duplicate, so the raw text is the evidence.

use serde_json::Value;
use tokio_tungstenite::tungstenite::Message;

mod common;

use common::{hello, Harness};

/// The tag, as it appears in a compact JSON body.
const TAG: &str = r#""status":"server_info""#;

fn occurrences(haystack: &str) -> usize {
    haystack.matches(TAG).count()
}

/// Reads frames until a text frame arrives.
async fn next_text(ws: &mut common::Ws) -> String {
    loop {
        match ws.next_raw().await {
            Message::Text(text) => return text.to_string(),
            Message::Ping(_) | Message::Pong(_) => {}
            other => panic!("unexpected frame: {other:?}"),
        }
    }
}

/// One raw HTTP/1.1 GET, response head and body included.
async fn http_get(addr: &str, path: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let request = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.expect("write");
    let mut response = String::new();
    stream.read_to_string(&mut response).await.expect("read");
    response
}

/// The body of a raw HTTP response, head discarded.
fn body(response: &str) -> &str {
    response.split_once("\r\n\r\n").map_or("", |(_, body)| body)
}

#[tokio::test]
async fn server_info_status_tag_appears_once() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;

    ws.send(hello(1)).await;
    let frame = next_text(&mut ws).await;
    assert_eq!(
        occurrences(&frame),
        1,
        "the status session frame writes the tag more than once: {frame}"
    );

    let value: Value = serde_json::from_str(&frame).expect("json frame");
    assert_eq!(value["message"]["type"], "status");
    assert_eq!(value["message"]["payload"]["status"], "server_info");
    assert_eq!(
        value["message"]["payload"]["serverId"],
        harness.server_id.as_str()
    );

    let response = http_get(&harness.addr, "/api/status").await;
    assert!(
        response.starts_with("HTTP/1.1 200"),
        "unexpected /api/status response: {response}"
    );
    let body = body(&response);
    assert_eq!(
        occurrences(body),
        1,
        "the /api/status body writes the tag more than once: {body}"
    );

    let value: Value = serde_json::from_str(body).expect("json body");
    assert_eq!(value["status"], "server_info");
    assert_eq!(value["serverId"], harness.server_id.as_str());

    drop(ws);
    drop(harness);
}
