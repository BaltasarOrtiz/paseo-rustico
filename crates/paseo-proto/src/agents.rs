//! Agent directory RPCs.
//!
//! `fetch_agents_request` is the directory snapshot the app waits on after connecting. Entries
//! come from the persisted per-agent records; the provider is never contacted.

use std::collections::BTreeMap;

use paseo_model::agent::{AgentStatus, AttentionReason};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::directory::{DirectorySyncMetadata, DirectorySyncRequest};
use crate::page::PageInfo;

/// The `subscribe` object of a `fetch_agents_request`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Subscribe {
    /// Client-assigned subscription id, echoed back when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
}

/// The `page` object of a `fetch_agents_request`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageRequest {
    /// Requested page size. Defaults to and is capped at 200.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// `fetch_agents_request`.
///
/// `requestId`, `subscribe`, `includeBackground`, `page.limit` and the `sync` cursor are
/// modelled. `scope`, `includeBackground` inside `filter` and `sort` are tolerated and ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchAgentsRequest {
    /// Correlates the response.
    pub request_id: String,
    /// Whether background agents should be listed. Accepted and defaulted to off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_background: Option<bool>,
    /// Page request, when the client sends one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<PageRequest>,
    /// Subscription request, when the client asks for one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscribe: Option<Subscribe>,
    /// The replica cursor of a directory sync request, when the client sends one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync: Option<DirectorySyncRequest>,
}

/// The capability flags a stored agent reports.
///
/// The flags mirror the upstream capability block one-to-one; grouping them would break the wire
/// shape rather than simplify it.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCapabilities {
    /// Whether the provider streams turns.
    pub supports_streaming: bool,
    /// Whether provider sessions persist and resume.
    pub supports_session_persistence: bool,
    /// Whether the provider supports dynamic modes.
    pub supports_dynamic_modes: bool,
    /// Whether the provider consumes MCP servers.
    pub supports_mcp_servers: bool,
    /// Whether reasoning is streamed separately.
    pub supports_reasoning_stream: bool,
    /// Whether the provider invokes tools.
    pub supports_tool_invocations: bool,
    /// Whether conversations can be rewound.
    pub supports_rewind_conversation: bool,
    /// Whether files can be rewound.
    pub supports_rewind_files: bool,
    /// Whether both can be rewound together.
    pub supports_rewind_both: bool,
}

impl AgentCapabilities {
    /// The hardcoded block a stored, unobserved agent reports.
    #[must_use]
    pub const fn stored() -> Self {
        Self {
            supports_streaming: false,
            supports_session_persistence: true,
            supports_dynamic_modes: false,
            supports_mcp_servers: false,
            supports_reasoning_stream: false,
            supports_tool_invocations: true,
            supports_rewind_conversation: false,
            supports_rewind_files: false,
            supports_rewind_both: false,
        }
    }
}

/// The provider session behind an agent, projected for the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPersistenceHandle {
    /// Which provider owns the session.
    pub provider: String,
    /// The provider session id.
    pub session_id: String,
}

/// A turn in progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveTurn {
    /// The turn's id, which its stream events carry.
    pub turn_id: String,
    /// When it started, ISO-8601.
    pub started_at: String,
}

/// One agent in a directory entry.
///
/// Mirrors upstream `AgentSnapshotPayloadSchema` with the required keys plus the ones the stored
/// record provides. Live-only blocks are omitted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSnapshot {
    /// Daemon-assigned identifier.
    pub id: String,
    /// Which provider drives it.
    pub provider: String,
    /// Working directory.
    pub cwd: String,
    /// Owning workspace, omitted when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Configured model, or `null`.
    #[serde(default)]
    pub model: Option<String>,
    /// Configured thinking option, or `null`.
    #[serde(default)]
    pub thinking_option_id: Option<String>,
    /// Creation timestamp.
    pub created_at: String,
    /// Last update timestamp; the later of the record's update and activity times.
    pub updated_at: String,
    /// Last time the user sent a message, or `null`.
    #[serde(default)]
    pub last_user_message_at: Option<String>,
    /// Last known lifecycle state.
    pub status: AgentStatus,
    /// The turn in progress, `null` when the agent is not running. Always written: an absent
    /// value makes the client fall back to `status`.
    #[serde(default)]
    pub active_turn: Option<ActiveTurn>,
    /// Provider capabilities.
    pub capabilities: AgentCapabilities,
    /// Last selected mode, or `null`.
    #[serde(default)]
    pub current_mode_id: Option<String>,
    /// The modes this agent can be switched to. Empty for a provider this daemon cannot drive.
    #[serde(default)]
    pub available_modes: Vec<crate::providers::ProviderMode>,
    /// Pending permission requests. Empty until permissions are served.
    #[serde(default)]
    pub pending_permissions: Vec<Value>,
    /// The provider session, or `null`.
    #[serde(default)]
    pub persistence: Option<AgentPersistenceHandle>,
    /// User-set title, or `null`.
    #[serde(default)]
    pub title: Option<String>,
    /// Whether the user should look at it.
    #[serde(default)]
    pub requires_attention: bool,
    /// Why, when they should, or `null`.
    #[serde(default)]
    pub attention_reason: Option<AttentionReason>,
    /// When the attention state was entered, or `null`.
    #[serde(default)]
    pub attention_timestamp: Option<String>,
    /// When the agent was archived, or `null`.
    #[serde(default)]
    pub archived_at: Option<String>,
    /// Internal agents are never listed.
    #[serde(default)]
    pub internal: bool,
    /// Background agents stay opt-in.
    #[serde(default)]
    pub background: bool,
    /// Labels attached to this agent.
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    /// Plugin-owned data.
    #[serde(default)]
    pub metadata: serde_json::Map<String, Value>,
}

/// A checkout projected into a placement.
///
/// A single struct satisfies upstream's union of not-git, git-non-paseo and git-paseo variants:
/// the non-applicable nullable fields are written as `null`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutLite {
    /// Working directory of the workspace.
    pub cwd: String,
    /// Whether the project root is a git checkout.
    pub is_git: bool,
    /// Current branch, or `null` for non-git checkouts.
    #[serde(default)]
    pub current_branch: Option<String>,
    /// Origin remote, or `null` when it is not persisted.
    #[serde(default)]
    pub remote_url: Option<String>,
    /// Whether Paseo owns the worktree.
    pub is_paseo_owned_worktree: bool,
    /// The main repository root, or `null` when Paseo does not own the worktree.
    #[serde(default)]
    pub main_repo_root: Option<String>,
}

/// Where an agent's workspace lives inside a project.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPlacement {
    /// The project id, used as the placement key.
    pub project_key: String,
    /// Resolved project name.
    pub project_name: String,
    /// Resolved workspace name, or `null` when it has none.
    #[serde(default)]
    pub workspace_name: Option<String>,
    /// The checkout backing the workspace.
    pub checkout: CheckoutLite,
}

/// One entry of `fetch_agents_response.payload.entries`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentDirectoryEntry {
    /// The agent itself.
    pub agent: AgentSnapshot,
    /// Where it lives.
    pub project: ProjectPlacement,
}

/// `agent_update`: one live change to the agent directory.
///
/// `generation` and `seq` are optional upstream and are omitted here: this daemon keeps no
/// change log a client could resume from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentUpdateMessage {
    /// The change.
    pub payload: AgentUpdatePayload,
}

/// The body of an `agent_update`, discriminated by `kind`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentUpdatePayload {
    /// An agent appeared or changed.
    #[serde(rename_all = "camelCase")]
    Upsert {
        /// The subscription this event belongs to.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subscription_id: Option<String>,
        /// The agent after the change.
        agent: Box<AgentSnapshot>,
        /// Where it lives.
        project: ProjectPlacement,
    },
    /// An agent left the directory.
    #[serde(rename_all = "camelCase")]
    Remove {
        /// The subscription this event belongs to.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subscription_id: Option<String>,
        /// The agent that left.
        agent_id: String,
    },
}

impl AgentUpdateMessage {
    /// An agent appeared or changed.
    #[must_use]
    pub fn upsert(subscription_id: Option<String>, entry: AgentDirectoryEntry) -> Self {
        Self {
            payload: AgentUpdatePayload::Upsert {
                subscription_id,
                agent: Box::new(entry.agent),
                project: entry.project,
            },
        }
    }

    /// An agent left the directory.
    #[must_use]
    pub fn remove(subscription_id: Option<String>, agent_id: impl Into<String>) -> Self {
        Self {
            payload: AgentUpdatePayload::Remove {
                subscription_id,
                agent_id: agent_id.into(),
            },
        }
    }
}

/// `fetch_agent_request`: one agent by id, unique id prefix or exact title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchAgentRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// A full id, a unique id prefix or an exact full title.
    pub agent_id: String,
}

/// `fetch_agent_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FetchAgentResponse {
    /// The response body.
    pub payload: FetchAgentPayload,
}

/// The body of a `fetch_agent_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchAgentPayload {
    /// Echo of the request id.
    pub request_id: String,
    /// The agent, or `null` when nothing matched.
    pub agent: Option<Box<AgentSnapshot>>,
    /// Where it lives, omitted when it has no resolvable workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<Box<ProjectPlacement>>,
    /// A failure message. `null` for a miss: not found is an answer, not an error.
    pub error: Option<String>,
}

impl FetchAgentResponse {
    /// Builds the answer to one request.
    #[must_use]
    pub fn new(
        request_id: impl Into<String>,
        agent: Option<Box<AgentSnapshot>>,
        project: Option<Box<ProjectPlacement>>,
    ) -> Self {
        Self {
            payload: FetchAgentPayload {
                request_id: request_id.into(),
                agent,
                project,
                error: None,
            },
        }
    }
}

/// `fetch_agents_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FetchAgentsResponse {
    /// The response body.
    pub payload: FetchAgentsPayload,
}

/// The body of a `fetch_agents_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchAgentsPayload {
    /// Echo of the request id.
    pub request_id: String,
    /// Subscription id, omitted when the request did not ask to subscribe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// Directory entries.
    #[serde(default)]
    pub entries: Vec<AgentDirectoryEntry>,
    /// Cursor state for the page.
    pub page_info: PageInfo,
    /// Directory sync metadata, when the request carried a cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync: Option<DirectorySyncMetadata>,
}

impl FetchAgentsResponse {
    /// Builds the directory snapshot for one request.
    #[must_use]
    pub fn new(
        request_id: impl Into<String>,
        subscription_id: Option<String>,
        entries: Vec<AgentDirectoryEntry>,
        has_more: bool,
    ) -> Self {
        Self {
            payload: FetchAgentsPayload {
                request_id: request_id.into(),
                subscription_id,
                entries,
                page_info: PageInfo {
                    next_cursor: None,
                    prev_cursor: None,
                    has_more,
                },
                sync: None,
            },
        }
    }

    /// Builds a snapshot with no entries.
    #[must_use]
    pub fn empty(request_id: impl Into<String>, subscription_id: Option<String>) -> Self {
        Self::new(request_id, subscription_id, Vec::new(), false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn request_tolerates_every_other_field() {
        let raw = json!({
            "type": "fetch_agents_request",
            "requestId": "agents-1",
            "scope": "active",
            "includeBackground": true,
            "filter": { "x": 1 },
            "sort": [{ "key": "updated_at", "direction": "desc" }],
            "page": { "limit": 200 },
            "subscribe": { "subscriptionId": "legacy:1" },
            "sync": { "cursor": "c1" }
        });
        let request: FetchAgentsRequest = serde_json::from_value(raw).unwrap();
        assert_eq!(request.request_id, "agents-1");
        assert_eq!(request.include_background, Some(true));
        assert_eq!(request.page.and_then(|page| page.limit), Some(200));
        assert_eq!(
            request
                .subscribe
                .and_then(|subscribe| subscribe.subscription_id),
            Some("legacy:1".to_string())
        );
    }

    #[test]
    fn an_empty_snapshot_writes_explicit_null_cursors() {
        let response = FetchAgentsResponse::empty("agents-1", None);
        assert_eq!(
            serde_json::to_value(&response).unwrap(),
            json!({
                "payload": {
                    "requestId": "agents-1",
                    "entries": [],
                    "pageInfo": {
                        "nextCursor": null,
                        "prevCursor": null,
                        "hasMore": false
                    }
                }
            })
        );
    }

    #[test]
    fn the_directory_sync_cursor_round_trips_on_the_agents_rpcs() {
        let bare = FetchAgentsRequest {
            request_id: "agents-2".to_string(),
            ..FetchAgentsRequest::default()
        };
        let json = serde_json::to_value(&bare).unwrap();
        assert!(
            json.get("sync").is_none(),
            "sync must be absent, got {json}"
        );

        let raw = json!({
            "requestId": "agents-3",
            "sync": { "generation": "gen-1", "afterSeq": 7 }
        });
        let request: FetchAgentsRequest = serde_json::from_value(raw.clone()).unwrap();
        let sync = request.sync.as_ref().expect("sync");
        assert_eq!(sync.generation.as_deref(), Some("gen-1"));
        assert_eq!(sync.after_seq, Some(7));
        assert_eq!(serde_json::to_value(&request).unwrap(), raw);
    }

    #[test]
    fn an_agents_response_carries_sync_metadata_only_when_present() {
        let plain = FetchAgentsResponse::empty("agents-4", None);
        let json = serde_json::to_value(&plain).unwrap();
        assert!(json["payload"].get("sync").is_none());

        let raw = json!({
            "payload": {
                "requestId": "agents-4",
                "entries": [],
                "pageInfo": { "nextCursor": null, "prevCursor": null, "hasMore": false },
                "sync": {
                    "generation": "gen-1",
                    "headSeq": 0,
                    "mode": "snapshot",
                    "reason": "no_cursor",
                    "removals": []
                }
            }
        });
        let response: FetchAgentsResponse = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(
            response
                .payload
                .sync
                .as_ref()
                .map(|sync| sync.generation.as_str()),
            Some("gen-1")
        );
        assert_eq!(serde_json::to_value(&response).unwrap(), raw);
    }
}
