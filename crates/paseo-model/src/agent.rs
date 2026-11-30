//! Agents and their lifecycle.
//!
//! The daemon, not the provider, delimits turns. A provider may emit a terminal event for a
//! turn the daemon already settled, and that event is dropped rather than believed.
//!
//! [`StoredAgent`] is the persisted record: upstream writes one JSON file per agent under
//! `<home>/agents`, not an array. It mirrors `RAW_STORED_AGENT_SCHEMA` so a `PASEO_HOME` can move
//! between the two implementations.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The lifecycle state of one agent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentStatus {
    /// The provider session is being created.
    #[default]
    Initializing,
    /// A live session, waiting for the next prompt.
    Idle,
    /// The provider is producing a turn.
    Running,
    /// The last attempt failed; the session is still attached.
    Error,
    /// Terminal. No live session.
    Closed,
}

impl AgentStatus {
    /// Whether the agent is doing work.
    #[must_use]
    pub const fn is_busy(self) -> bool {
        matches!(self, Self::Initializing | Self::Running)
    }

    /// Whether a prompt may be sent right now.
    #[must_use]
    pub const fn accepts_prompt(self) -> bool {
        matches!(self, Self::Idle | Self::Error)
    }
}

/// Why an agent wants attention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttentionReason {
    /// The run finished.
    Finished,
    /// The run failed.
    Error,
    /// The agent is blocked on a permission request.
    Permission,
}

/// A provider identifier, e.g. `claude`, `codex`, `opencode`.
pub type ProviderId = String;

/// The kind of a preapproved tool reference.
///
/// Mirrors upstream `packages/protocol/src/agent-types.ts:548-552`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpToolKind {
    /// An MCP tool exposed by a server.
    Mcp,
}

/// Reference to a single MCP tool on a specific server.
///
/// Mirrors upstream `packages/protocol/src/agent-types.ts:548-552` and
/// `packages/protocol/src/messages.ts:546-552`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McpToolRef {
    /// Always `"mcp"`.
    pub kind: McpToolKind,
    /// MCP server name (e.g. `"paseo"`).
    pub server: String,
    /// Tool name exposed by that server.
    pub tool: String,
}

/// Per-agent tool policy persisted with the agent configuration.
///
/// Mirrors upstream `packages/protocol/src/agent-types.ts:554-556`,
/// `packages/protocol/src/messages.ts:554-558`, and
/// `packages/server/src/server/agent/agent-storage.ts:29-37`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolPolicy {
    /// MCP tools preapproved for this agent.
    pub preapproved: Vec<McpToolRef>,
}

/// The serializable subset of an agent's session configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentConfig {
    /// Selected mode, when one is recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_id: Option<String>,
    /// Selected model, when one is recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Selected thinking option, when one is recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_option_id: Option<String>,
    /// Per-agent tool policy, when one is recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_policy: Option<ToolPolicy>,
}

/// The provider session a stored agent resumes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistenceHandle {
    /// Which provider owns the session.
    pub provider: String,
    /// The provider session id.
    pub session_id: String,
    /// Provider-native handle, when the provider has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_handle: Option<Value>,
    /// Provider-owned data. Paseo stores it and never reads a key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Map<String, Value>>,
}

fn default_last_status() -> AgentStatus {
    AgentStatus::Closed
}

/// A turn in progress. Runtime state: it is never written to the record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveTurn {
    /// The turn's id.
    pub turn_id: String,
    /// When it started, ISO-8601.
    pub started_at: String,
}

/// A stored agent, as upstream persists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredAgent {
    /// Daemon-assigned identifier.
    pub id: String,
    /// Which provider drives it.
    pub provider: ProviderId,
    /// Working directory.
    pub cwd: String,
    /// Owning workspace, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Creation timestamp, ISO-8601 with an offset.
    pub created_at: String,
    /// Last update timestamp, ISO-8601 with an offset.
    pub updated_at: String,
    /// Last time the agent did anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_activity_at: Option<String>,
    /// Last time the user sent it a message.
    #[serde(default)]
    pub last_user_message_at: Option<String>,
    /// User-set title, or `null` when it has none.
    #[serde(default)]
    pub title: Option<String>,
    /// Labels attached to this agent.
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    /// Plugin-owned data. Paseo stores it and never reads a key.
    #[serde(default)]
    pub metadata: Map<String, Value>,
    /// Last known lifecycle state.
    #[serde(default = "default_last_status")]
    pub last_status: AgentStatus,
    /// Whether the agent resumes on daemon startup, when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_on_startup: Option<bool>,
    /// Last selected mode, or `null`.
    #[serde(default)]
    pub last_mode_id: Option<String>,
    /// Serializable session configuration.
    #[serde(default)]
    pub config: AgentConfig,
    /// Environment the agent was launched with, when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_env: Option<BTreeMap<String, String>>,
    /// Provider runtime snapshot, preserved verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_info: Option<Value>,
    /// Provider option controls, preserved verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controls: Option<Value>,
    /// Legacy feature values, preserved verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub features: Option<Value>,
    /// The provider session this agent resumes from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persistence: Option<PersistenceHandle>,
    /// Session metrics, preserved verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_metrics: Option<Value>,
    /// The last error, when the last attempt failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// Whether the user should look at it.
    #[serde(default)]
    pub requires_attention: bool,
    /// Why, when they should.
    #[serde(default)]
    pub attention_reason: Option<AttentionReason>,
    /// When the attention state was entered.
    #[serde(default)]
    pub attention_timestamp: Option<String>,
    /// Internal agents are never listed.
    #[serde(default)]
    pub internal: bool,
    /// Background agents stay opt-in in directory listings.
    #[serde(default)]
    pub background: bool,
    /// When the agent was archived.
    #[serde(default)]
    pub archived_at: Option<String>,
    /// Owner record, preserved verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<Value>,
    /// The turn in progress, kept in memory only.
    #[serde(skip)]
    pub active_turn: Option<ActiveTurn>,
    /// Permission questions waiting for an answer, kept in memory only.
    #[serde(skip)]
    pub pending_permissions: Vec<Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_states_do_not_accept_prompts() {
        assert!(AgentStatus::Running.is_busy());
        assert!(!AgentStatus::Running.accepts_prompt());
        assert!(AgentStatus::Idle.accepts_prompt());
    }

    #[test]
    fn status_serializes_lowercase() {
        assert_eq!(
            serde_json::to_string(&AgentStatus::Idle).unwrap(),
            "\"idle\""
        );
    }

    #[test]
    fn attention_reasons_match_the_stored_enum() {
        assert_eq!(
            serde_json::to_string(&AttentionReason::Permission).unwrap(),
            "\"permission\""
        );
        assert_eq!(
            serde_json::to_string(&AttentionReason::Finished).unwrap(),
            "\"finished\""
        );
    }
}

#[cfg(test)]
mod stored_tests {
    use super::*;

    /// One stored record with every field from `RAW_STORED_AGENT_SCHEMA`.
    const STORED_RECORD: &str = r#"{
  "id": "agt_1",
  "provider": "claude",
  "cwd": "H:/GitHub Projects/paseo-rustico",
  "workspaceId": "wks_1",
  "createdAt": "2026-11-28T00:00:00Z",
  "updatedAt": "2026-11-28T01:00:00Z",
  "lastActivityAt": "2026-11-28T01:30:00Z",
  "lastUserMessageAt": "2026-11-28T01:20:00Z",
  "title": null,
  "labels": { "paseo.important": "1" },
  "metadata": { "plugin": { "k": 1 } },
  "lastStatus": "idle",
  "resumeOnStartup": true,
  "lastModeId": "mode-1",
  "config": {
    "modeId": "mode-1",
    "model": "claude-sonnet",
    "thinkingOptionId": "high",
    "providerOptions": { "temperature": 0.2 }
  },
  "launchEnv": { "FOO": "bar" },
  "runtimeInfo": { "provider": "claude", "sessionId": "s1" },
  "controls": [{ "id": "c1" }],
  "features": [{ "id": "f1" }],
  "persistence": {
    "provider": "claude",
    "sessionId": "s1",
    "nativeHandle": { "pid": 1 },
    "metadata": { "k": "v" }
  },
  "sessionMetrics": [{ "k": 1 }],
  "lastError": null,
  "requiresAttention": true,
  "attentionReason": "permission",
  "attentionTimestamp": "2026-11-28T01:40:00Z",
  "internal": false,
  "background": true,
  "archivedAt": null,
  "owner": { "kind": "user", "id": "u1" }
}"#;

    #[test]
    fn reads_a_full_stored_agent_record() {
        let agent: StoredAgent = serde_json::from_str(STORED_RECORD).unwrap();

        assert_eq!(agent.id, "agt_1");
        assert_eq!(agent.provider, "claude");
        assert_eq!(agent.cwd, "H:/GitHub Projects/paseo-rustico");
        assert_eq!(agent.workspace_id.as_deref(), Some("wks_1"));
        assert_eq!(agent.created_at, "2026-11-28T00:00:00Z");
        assert_eq!(agent.updated_at, "2026-11-28T01:00:00Z");
        assert_eq!(
            agent.last_activity_at.as_deref(),
            Some("2026-11-28T01:30:00Z")
        );
        assert_eq!(
            agent.last_user_message_at.as_deref(),
            Some("2026-11-28T01:20:00Z")
        );
        assert_eq!(agent.title, None);
        assert_eq!(agent.labels.get("paseo.important"), Some(&"1".to_string()));
        assert!(agent.metadata.contains_key("plugin"));
        assert_eq!(agent.last_status, AgentStatus::Idle);
        assert_eq!(agent.resume_on_startup, Some(true));
        assert_eq!(agent.last_mode_id.as_deref(), Some("mode-1"));
        assert_eq!(agent.config.model.as_deref(), Some("claude-sonnet"));
        assert_eq!(agent.config.mode_id.as_deref(), Some("mode-1"));
        assert_eq!(agent.config.thinking_option_id.as_deref(), Some("high"));
        assert!(agent.launch_env.is_some());
        assert!(agent.runtime_info.is_some());
        assert!(agent.controls.is_some());
        assert!(agent.features.is_some());

        let persistence = agent.persistence.as_ref().expect("persistence must parse");
        assert_eq!(persistence.provider, "claude");
        assert_eq!(persistence.session_id, "s1");
        assert!(persistence.native_handle.is_some());
        assert!(persistence.metadata.is_some());

        assert!(agent.session_metrics.is_some());
        assert_eq!(agent.last_error, None);
        assert!(agent.requires_attention);
        assert_eq!(agent.attention_reason, Some(AttentionReason::Permission));
        assert_eq!(
            agent.attention_timestamp.as_deref(),
            Some("2026-11-28T01:40:00Z")
        );
        assert!(!agent.internal);
        assert!(agent.background);
        assert_eq!(agent.archived_at, None);
        assert!(agent.owner.is_some());
    }

    #[test]
    fn a_minimal_record_defaults_every_optional_field() {
        let raw = r#"{
  "id": "agt_2",
  "provider": "codex",
  "cwd": "/tmp/project",
  "createdAt": "2026-11-28T00:00:00Z",
  "updatedAt": "2026-11-28T00:00:00Z"
}"#;
        let agent: StoredAgent = serde_json::from_str(raw).unwrap();

        assert_eq!(agent.last_status, AgentStatus::Closed);
        assert_eq!(agent.config, AgentConfig::default());
        assert!(agent.labels.is_empty());
        assert!(agent.metadata.is_empty());
        assert!(!agent.requires_attention);
        assert_eq!(agent.attention_reason, None);
        assert!(!agent.internal);
        assert!(!agent.background);
        assert_eq!(agent.archived_at, None);
        assert!(agent.workspace_id.is_none());
    }

    #[test]
    fn round_trips_stored_agent_with_tool_policy() {
        let raw = r#"{
  "id": "agt_policy",
  "provider": "claude",
  "cwd": "/tmp/project",
  "createdAt": "2026-11-28T00:00:00Z",
  "updatedAt": "2026-11-28T00:00:00Z",
  "config": {
    "toolPolicy": {
      "preapproved": [
        { "kind": "mcp", "server": "paseo", "tool": "list_workspaces" }
      ]
    }
  }
}"#;
        let agent: StoredAgent = serde_json::from_str(raw).unwrap();
        let expected = ToolPolicy {
            preapproved: vec![McpToolRef {
                kind: McpToolKind::Mcp,
                server: "paseo".to_string(),
                tool: "list_workspaces".to_string(),
            }],
        };
        assert_eq!(agent.config.tool_policy, Some(expected.clone()));

        let serialized = serde_json::to_value(&agent).unwrap();
        assert_eq!(
            serialized["config"]["toolPolicy"],
            serde_json::json!({
                "preapproved": [
                    { "kind": "mcp", "server": "paseo", "tool": "list_workspaces" }
                ]
            })
        );

        let reparsed: StoredAgent = serde_json::from_value(serialized).unwrap();
        assert_eq!(reparsed.config.tool_policy, Some(expected));
    }

    #[test]
    fn stored_agent_without_tool_policy_defaults_to_none_and_omits_on_serialize() {
        let agent: StoredAgent = serde_json::from_str(STORED_RECORD).unwrap();
        assert_eq!(agent.config.tool_policy, None);

        let serialized = serde_json::to_value(&agent).unwrap();
        assert!(
            serialized["config"].get("toolPolicy").is_none(),
            "config = {}",
            serialized["config"]
        );

        let raw_null = r#"{
  "id": "agt_null_policy",
  "provider": "claude",
  "cwd": "/tmp/project",
  "createdAt": "2026-11-28T00:00:00Z",
  "updatedAt": "2026-11-28T00:00:00Z",
  "config": { "toolPolicy": null }
}"#;
        let null_agent: StoredAgent = serde_json::from_str(raw_null).unwrap();
        assert_eq!(null_agent.config.tool_policy, None);
    }

    #[test]
    fn tool_policy_rejects_wrong_kind_and_unknown_fields() {
        let wrong_kind = r#"{
  "preapproved": [
    { "kind": "http", "server": "paseo", "tool": "list_workspaces" }
  ]
}"#;
        assert!(serde_json::from_str::<ToolPolicy>(wrong_kind).is_err());

        let unknown_on_policy = r#"{
  "preapproved": [],
  "extra": true
}"#;
        assert!(serde_json::from_str::<ToolPolicy>(unknown_on_policy).is_err());

        let unknown_on_ref = r#"{
  "preapproved": [
    { "kind": "mcp", "server": "paseo", "tool": "list_workspaces", "extra": 1 }
  ]
}"#;
        assert!(serde_json::from_str::<ToolPolicy>(unknown_on_ref).is_err());
    }
}
