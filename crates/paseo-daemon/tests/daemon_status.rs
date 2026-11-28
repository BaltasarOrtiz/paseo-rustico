//! `daemon.get_status`: the pairing and diagnostics surface.

mod common;

use serde_json::json;

use common::{handshake, hello, Harness};

#[tokio::test]
async fn daemon_status_reports_this_process() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    ws.send(hello(1)).await;

    let info = ws.next_json().await;
    assert_eq!(
        info["message"]["payload"]["features"]["daemonStatusRpc"],
        json!(true)
    );

    ws.send(json!({
        "type": "session",
        "message": { "type": "daemon.get_status.request", "requestId": "status-1" }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "daemon.get_status.response");
    let payload = &frame["message"]["payload"];
    assert_eq!(payload["requestId"], "status-1");
    assert_eq!(payload["serverId"], harness.server_id.as_str());
    assert_eq!(payload["pid"], json!(std::process::id()));
    assert_eq!(payload["listen"], harness.addr.as_str());
    assert_eq!(payload["providers"], json!([]));
    assert_eq!(payload["version"], "0.1.0");
    assert!(
        !payload["startedAt"].as_str().unwrap_or_default().is_empty(),
        "startedAt must be a non-empty string: {payload:?}"
    );
    assert!(
        !payload["nodePath"].as_str().unwrap_or_default().is_empty(),
        "nodePath must be a non-empty string: {payload:?}"
    );
}

#[tokio::test]
async fn daemon_status_ignores_include_providers() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": {
            "type": "daemon.get_status.request",
            "requestId": "status-2",
            "includeProviders": false
        }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "daemon.get_status.response");
    let payload = &frame["message"]["payload"];
    assert_eq!(payload["requestId"], "status-2");
    assert_eq!(payload["serverId"], harness.server_id.as_str());
    assert_eq!(payload["providers"], json!([]));
}
