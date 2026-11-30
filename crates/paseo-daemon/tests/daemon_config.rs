//! `get_daemon_config`: the effective daemon configuration.
//!
//! Reads only. This daemon does not implement config writes or reloads, so a block it does not
//! own is reported as its real, disabled value.

mod common;

use std::collections::BTreeMap;

use paseo_store::{DaemonConfig, McpConfig, ProviderConfig, ProviderPaseoToolsPolicy};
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

#[tokio::test]
async fn daemon_config_reports_the_configured_mcp_flags() {
    let config = DaemonConfig {
        mcp: McpConfig {
            enabled: true,
            inject_into_agents: true,
        },
        ..Default::default()
    };
    let harness = Harness::start_with_config(config).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": { "type": "get_daemon_config_request", "requestId": "cfg-mcp" }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "get_daemon_config_response");
    let payload = &frame["message"]["payload"];
    assert_eq!(payload["requestId"], "cfg-mcp");

    let config = &payload["config"];
    assert_eq!(config["mcp"]["enabled"], json!(true));
    assert_eq!(config["mcp"]["injectIntoAgents"], json!(true));
}

#[tokio::test]
async fn daemon_config_reports_the_configured_provider_policies() {
    let mut providers = BTreeMap::new();
    providers.insert(
        "claude".to_string(),
        ProviderConfig {
            paseo_tools: Some(ProviderPaseoToolsPolicy {
                enabled: Some(true),
                disabled_tools: Some(vec![
                    "archive_workspace".to_string(),
                    "cancel_agent".to_string(),
                ]),
            }),
        },
    );
    let config = DaemonConfig {
        providers,
        ..Default::default()
    };
    let harness = Harness::start_with_config(config).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": { "type": "get_daemon_config_request", "requestId": "cfg-providers" }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "get_daemon_config_response");
    let payload = &frame["message"]["payload"];
    assert_eq!(payload["requestId"], "cfg-providers");

    let config = &payload["config"];
    assert_eq!(
        config["providers"]["claude"]["paseoTools"],
        json!({
            "enabled": true,
            "disabledTools": ["archive_workspace", "cancel_agent"]
        })
    );
}
