//! The status surface.
//!
//! `status.server_info` is the whole capability contract. A client detects a feature once, at
//! the connection boundary, and never re-checks per message.

use serde::{Deserialize, Serialize};

use crate::daemon::DaemonConfigPayload;

/// Wrapper so a status payload can sit inside a `type: "status"` session message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatusMessage {
    /// Which status this is.
    pub payload: StatusPayload,
}

/// The status kinds a daemon pushes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum StatusPayload {
    /// The answer to a successful handshake.
    ServerInfo(Box<ServerInfo>),
    /// The daemon configuration changed in a way that is live-reloadable.
    DaemonConfigChanged(DaemonConfigChanged),
    /// The plugin catalog changed.
    PluginCatalogChanged(EmptyPayload),
    /// A plugin's settings changed.
    PluginSettingsChanged(PluginSettingsChanged),
    /// The answer to a successful `create_agent_request`.
    #[serde(rename_all = "camelCase")]
    AgentCreated {
        /// The new agent's id.
        agent_id: String,
        /// Echo of the request id.
        request_id: String,
        /// The agent as it stands once created, running when a first prompt was sent.
        agent: Box<crate::agents::AgentSnapshot>,
    },
    /// The answer to a failed `create_agent_request`.
    #[serde(rename_all = "camelCase")]
    AgentCreateFailed {
        /// Echo of the request id.
        request_id: String,
        /// What went wrong.
        error: String,
    },
}

/// A status payload with no fields.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EmptyPayload {}

/// Emitted when the daemon configuration changed.
///
/// It carries the complete effective configuration, not a change summary, so a client can adopt
/// it without a follow-up read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonConfigChanged {
    /// The complete effective configuration.
    pub config: DaemonConfigPayload,
    /// The owned subscription this copy was tagged for; absent on a legacy socket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
}

/// Emitted when one plugin's settings changed.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSettingsChanged {
    /// Which plugin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
}

/// Feature flags a client gates on.
///
/// All optional, all boolean, all whole-feature. Absent means unsupported.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Features(pub serde_json::Map<String, serde_json::Value>);

impl Features {
    /// Creates an empty set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Claims a feature.
    pub fn claim(&mut self, name: &str) {
        self.0
            .insert(name.to_string(), serde_json::Value::Bool(true));
    }

    /// Claims a feature only when the condition holds.
    pub fn claim_if(&mut self, name: &str, condition: bool) {
        if condition {
            self.claim(name);
        }
    }

    /// Whether a feature is claimed.
    #[must_use]
    pub fn has(&self, name: &str) -> bool {
        self.0
            .get(name)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    }
}

/// The capabilities block.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerCapabilities {
    /// Voice and dictation availability.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<VoiceCapabilities>,
}

/// Voice feature availability.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VoiceCapabilities {
    /// Whether dictation is available.
    pub dictation: bool,
    /// Whether voice conversation mode is available.
    pub voice: VoiceFeature,
}

/// A single voice feature with a reason when unavailable.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VoiceFeature {
    /// Whether it is on.
    pub enabled: bool,
    /// Why it is off, when it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// The handshake answer.
///
/// It carries no status field: the tag is owned by [`StatusPayload`] and written once.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerInfo {
    /// The negotiated protocol version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<u32>,
    /// The daemon's stable identity.
    pub server_id: String,
    /// The machine's hostname.
    #[serde(default)]
    pub hostname: Option<String>,
    /// The daemon's version string.
    #[serde(default)]
    pub version: Option<String>,
    /// A coarse machine kind, for choosing defaults.
    #[serde(default)]
    pub machine_kind: Option<String>,
    /// The endpoint the daemon is listening on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listen: Option<String>,
    /// Whether this daemon is supervised by the desktop app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_managed: Option<bool>,
    /// Capability blocks that are not feature flags.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ServerCapabilities>,
    /// Feature flags.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub features: Option<Features>,
}

impl ServerInfo {
    /// A minimal answer for a daemon with no optional surfaces enabled.
    #[must_use]
    pub fn base(server_id: impl Into<String>) -> Self {
        Self {
            protocol_version: Some(crate::WS_PROTOCOL_VERSION),
            server_id: server_id.into(),
            hostname: None,
            version: None,
            machine_kind: None,
            listen: None,
            desktop_managed: None,
            capabilities: None,
            features: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{KnownMessage, SessionMessage};
    use serde_json::json;

    #[test]
    fn daemon_config_changed_carries_the_full_effective_config() {
        let config_json = json!({
            "relay": {
                "enabled": false,
                "requireProtectedSecurity": false,
                "endpoint": null,
                "publicEndpoint": null,
                "useTls": false,
                "publicUseTls": false
            },
            "mcp": { "enabled": true, "injectIntoAgents": false },
            "providers": { "claude": { "paseoTools": { "enabled": false } } },
            "browserTools": { "enabled": false },
            "metadataGeneration": { "providers": [] },
            "autoArchiveAfterMerge": false,
            "enableTerminalAgentHooks": false,
            "appendSystemPrompt": ""
        });
        let config: DaemonConfigPayload = serde_json::from_value(config_json.clone()).unwrap();
        let message = SessionMessage::Known(KnownMessage::Status(StatusMessage {
            payload: StatusPayload::DaemonConfigChanged(DaemonConfigChanged {
                config,
                subscription_id: None,
            }),
        }));
        let value = serde_json::to_value(&message).unwrap();
        assert_eq!(value["type"], json!("status"));
        assert_eq!(value["payload"]["status"], json!("daemon_config_changed"));
        assert_eq!(value["payload"]["config"], config_json);
        assert!(value["payload"].get("sections").is_none());
    }
}
