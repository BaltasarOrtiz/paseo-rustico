//! `get_daemon_config`: the effective daemon configuration.
//!
//! Reads only. This daemon does not implement config writes or reloads, so the response reports
//! the blocks it does not own as their real, disabled values.

mod common;

use serde_json::json;

use common::{handshake, Harness};

#[tokio::test]
async fn daemon_config_reports_the_effective_defaults() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": { "type": "get_daemon_config_request", "requestId": "cfg-1" }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "get_daemon_config_response");
    let payload = &frame["message"]["payload"];
    assert_eq!(payload["requestId"], "cfg-1");

    let config = &payload["config"];
    assert_eq!(config["relay"]["enabled"], json!(false));
    assert_eq!(config["relay"]["requireProtectedSecurity"], json!(false));
    assert_eq!(config["relay"]["endpoint"], json!(null));
    assert_eq!(config["relay"]["publicEndpoint"], json!(null));
    assert_eq!(config["mcp"]["injectIntoAgents"], json!(false));
    assert_eq!(config["mcp"]["enabled"], json!(false));
    assert_eq!(config["providers"], json!({}));
    assert_eq!(config["browserTools"]["enabled"], json!(false));
    assert_eq!(config["metadataGeneration"]["providers"], json!([]));
    assert_eq!(config["autoArchiveAfterMerge"], json!(false));
    assert_eq!(config["enableTerminalAgentHooks"], json!(false));
    assert_eq!(config["appendSystemPrompt"], "");

    // Empty configured lists are omitted, not written as empty arrays.
    assert!(config.get("hostnames").is_none(), "config = {config}");
    assert!(config.get("cors").is_none(), "config = {config}");
}
