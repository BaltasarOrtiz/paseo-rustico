//! Daemon status RPCs.
//!
//! `daemon.get_status` describes the running process: identity, pid, executable, listen target and
//! provider availability. Providers are not modelled yet, so the list is empty.

use serde::{Deserialize, Serialize};

/// `daemon.get_status.request`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonGetStatusRequest {
    /// Correlates the response.
    pub request_id: String,
    /// Whether provider availability should be included. Accepted and ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_providers: Option<bool>,
}

/// `daemon.get_status.response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonGetStatusResponse {
    /// The response body.
    pub payload: DaemonGetStatusPayload,
}

/// The body of a `daemon.get_status.response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonGetStatusPayload {
    /// Echo of the request id.
    pub request_id: String,
    /// The daemon's stable identity.
    pub server_id: String,
    /// The daemon version, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The daemon process id.
    pub pid: u32,
    /// Path to the executable that backs the process.
    pub node_path: String,
    /// When the daemon started, RFC-3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    /// The advertised listen target. Upstream requires the key, so `None` is written as `null`.
    #[serde(default)]
    pub listen: Option<String>,
    /// Provider availability. Empty until providers exist.
    #[serde(default)]
    pub providers: Vec<serde_json::Value>,
}

/// `get_daemon_config_request`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetDaemonConfigRequest {
    /// Correlates the response.
    pub request_id: String,
}

/// `get_daemon_config_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GetDaemonConfigResponse {
    /// The response body.
    pub payload: GetDaemonConfigPayload,
}

/// The body of a `get_daemon_config_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetDaemonConfigPayload {
    /// Echo of the request id.
    pub request_id: String,
    /// The effective configuration.
    pub config: DaemonConfigPayload,
}

/// `set_daemon_config_request`.
///
/// The patch stays an untyped JSON object because the crate boundary forbids depending on
/// `paseo-store`: the daemon deserializes it into its own patch type. Unknown keys parse and are
/// dropped by that type, exactly like upstream's non-strict envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetDaemonConfigRequest {
    /// Correlates the response.
    pub request_id: String,
    /// The patch to merge into the effective configuration.
    pub config: serde_json::Value,
}

/// `set_daemon_config_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SetDaemonConfigResponse {
    /// The response body.
    pub payload: SetDaemonConfigPayload,
}

/// The body of a `set_daemon_config_response`.
///
/// It carries the complete effective configuration, never the patch that was sent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetDaemonConfigPayload {
    /// Echo of the request id.
    pub request_id: String,
    /// The complete effective configuration after the patch.
    pub config: DaemonConfigPayload,
}

/// The effective daemon configuration, shaped like upstream `MutableDaemonConfigSchema`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonConfigPayload {
    /// Relay transport settings.
    pub relay: RelayPayload,
    /// MCP integration settings.
    pub mcp: McpPayload,
    /// Provider configuration, keyed by provider id.
    #[serde(default)]
    pub providers: serde_json::Map<String, serde_json::Value>,
    /// Browser tool settings.
    pub browser_tools: BrowserToolsPayload,
    /// Metadata generation settings.
    pub metadata_generation: MetadataGenerationPayload,
    /// Whether workspaces are archived after a merge.
    pub auto_archive_after_merge: bool,
    /// Whether terminal agent hooks are enabled.
    pub enable_terminal_agent_hooks: bool,
    /// Prompt appended to every agent system prompt.
    pub append_system_prompt: String,
    /// Accepted hostnames, omitted when the configured list is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostnames: Option<Vec<String>>,
    /// CORS settings, omitted when the configured origin list is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cors: Option<CorsPayload>,
}

/// The `relay` block.
///
/// The flags mirror the config file and the wire shape one-to-one; grouping them into a state
/// enum would break the contract rather than simplify it.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayPayload {
    /// Whether an outbound relay connection should exist.
    pub enabled: bool,
    /// Whether replay-unprotected clients are refused.
    pub require_protected_security: bool,
    /// The relay endpoint, or `null` when unset.
    #[serde(default)]
    pub endpoint: Option<String>,
    /// The client-facing endpoint, or `null` when unset.
    #[serde(default)]
    pub public_endpoint: Option<String>,
    /// Whether the daemon half uses TLS.
    pub use_tls: bool,
    /// Whether the client-facing half uses TLS.
    pub public_use_tls: bool,
}

/// The `mcp` block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpPayload {
    /// Whether the MCP server is enabled.
    pub enabled: bool,
    /// Whether MCP is injected into agents.
    pub inject_into_agents: bool,
}

/// The `browserTools` block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserToolsPayload {
    /// Whether browser tools are enabled.
    pub enabled: bool,
}

/// The `metadataGeneration` block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetadataGenerationPayload {
    /// Structured generation providers. Empty until one is configured.
    #[serde(default)]
    pub providers: Vec<serde_json::Value>,
}

/// The `cors` block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CorsPayload {
    /// Origins accepted for CORS and WebSocket upgrades.
    #[serde(default)]
    pub allowed_origins: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn request_tolerates_include_providers_and_unknown_fields() {
        let request: DaemonGetStatusRequest = serde_json::from_value(json!({
            "type": "daemon.get_status.request",
            "requestId": "status-1",
            "includeProviders": false,
            "someFutureField": 1
        }))
        .unwrap();
        assert_eq!(request.request_id, "status-1");
        assert_eq!(request.include_providers, Some(false));
    }

    #[test]
    fn response_writes_every_required_field() {
        let response = DaemonGetStatusResponse {
            payload: DaemonGetStatusPayload {
                request_id: "status-1".to_string(),
                server_id: "srv-1".to_string(),
                version: Some("0.1.0".to_string()),
                pid: 42,
                node_path: "C:/paseo.exe".to_string(),
                started_at: Some("2026-11-28T00:00:00Z".to_string()),
                listen: Some("127.0.0.1:6767".to_string()),
                providers: Vec::new(),
            },
        };
        assert_eq!(
            serde_json::to_value(&response).unwrap(),
            json!({
                "payload": {
                    "requestId": "status-1",
                    "serverId": "srv-1",
                    "version": "0.1.0",
                    "pid": 42,
                    "nodePath": "C:/paseo.exe",
                    "startedAt": "2026-11-28T00:00:00Z",
                    "listen": "127.0.0.1:6767",
                    "providers": []
                }
            })
        );
    }

    fn disabled_config() -> DaemonConfigPayload {
        DaemonConfigPayload {
            relay: RelayPayload {
                enabled: false,
                require_protected_security: false,
                endpoint: None,
                public_endpoint: None,
                use_tls: false,
                public_use_tls: false,
            },
            mcp: McpPayload {
                enabled: false,
                inject_into_agents: false,
            },
            providers: serde_json::Map::new(),
            browser_tools: BrowserToolsPayload { enabled: false },
            metadata_generation: MetadataGenerationPayload {
                providers: Vec::new(),
            },
            auto_archive_after_merge: false,
            enable_terminal_agent_hooks: false,
            append_system_prompt: String::new(),
            hostnames: None,
            cors: None,
        }
    }

    #[test]
    fn daemon_config_request_carries_its_request_id() {
        let request: GetDaemonConfigRequest = serde_json::from_value(
            json!({ "type": "get_daemon_config_request", "requestId": "cfg-1" }),
        )
        .unwrap();
        assert_eq!(request.request_id, "cfg-1");
    }

    #[test]
    fn daemon_config_writes_null_endpoints_and_omits_empty_lists() {
        let response = GetDaemonConfigResponse {
            payload: GetDaemonConfigPayload {
                request_id: "cfg-1".to_string(),
                config: disabled_config(),
            },
        };
        let value = serde_json::to_value(&response).unwrap();
        let config = &value["payload"]["config"];
        assert_eq!(config["relay"]["endpoint"], json!(null));
        assert_eq!(config["relay"]["publicEndpoint"], json!(null));
        assert_eq!(config["providers"], json!({}));
        assert_eq!(config["metadataGeneration"]["providers"], json!([]));
        assert!(config.get("hostnames").is_none());
        assert!(config.get("cors").is_none());
    }

    #[test]
    fn daemon_config_writes_configured_lists() {
        let mut config = disabled_config();
        config.hostnames = Some(vec!["paseo.local".to_string()]);
        config.cors = Some(CorsPayload {
            allowed_origins: vec!["https://paseo.local".to_string()],
        });
        let value = serde_json::to_value(config).unwrap();
        assert_eq!(value["hostnames"], json!(["paseo.local"]));
        assert_eq!(
            value["cors"]["allowedOrigins"],
            json!(["https://paseo.local"])
        );
    }

    #[test]
    fn set_daemon_config_request_round_trips_an_arbitrary_patch() {
        let patch = json!({
            "mcp": { "injectIntoAgents": true },
            "providers": {
                "claude": {
                    "paseoTools": { "enabled": false, "disabledTools": ["bash"] }
                }
            },
            "removeProviders": ["codex"],
            "someFutureKey": 1
        });
        let request: SetDaemonConfigRequest = serde_json::from_value(json!({
            "type": "set_daemon_config_request",
            "requestId": "set-1",
            "config": patch.clone()
        }))
        .unwrap();
        assert_eq!(request.request_id, "set-1");
        assert_eq!(request.config, patch);
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({ "requestId": "set-1", "config": patch })
        );
    }

    #[test]
    fn set_daemon_config_response_carries_the_complete_effective_config() {
        let mut config = disabled_config();
        config.mcp.enabled = true;
        let response = SetDaemonConfigResponse {
            payload: SetDaemonConfigPayload {
                request_id: "set-1".to_string(),
                config: config.clone(),
            },
        };
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(value["payload"]["requestId"], json!("set-1"));
        assert_eq!(
            value["payload"]["config"],
            serde_json::to_value(&config).unwrap()
        );
        for section in [
            "relay",
            "mcp",
            "providers",
            "browserTools",
            "metadataGeneration",
        ] {
            assert!(
                value["payload"]["config"].get(section).is_some(),
                "the response must carry the whole config, {section} is missing"
            );
        }
        assert!(value["payload"].get("patch").is_none());
        let round_trip: SetDaemonConfigResponse = serde_json::from_value(value).unwrap();
        assert_eq!(round_trip, response);
    }

    #[test]
    fn absent_listen_is_null_not_missing() {
        let response = DaemonGetStatusResponse {
            payload: DaemonGetStatusPayload {
                request_id: "status-2".to_string(),
                server_id: "srv-1".to_string(),
                version: None,
                pid: 1,
                node_path: String::new(),
                started_at: None,
                listen: None,
                providers: Vec::new(),
            },
        };
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(value["payload"]["listen"], json!(null));
        assert!(value["payload"].get("version").is_none());
        assert!(value["payload"].get("startedAt").is_none());
    }
}
