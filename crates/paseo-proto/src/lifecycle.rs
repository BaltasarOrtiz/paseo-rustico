//! Creating an agent, sending it a message, cancelling its turn and taking it out of the
//! directory: archiving it, or deleting it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::agents::AgentSnapshot;

/// The part of an agent's configuration the new-agent screen sends. Fields this daemon does not
/// act on (`providerOptions`, `systemPrompt`, `mcpServers`, ...) are tolerated and ignored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateAgentConfig {
    /// The provider to drive. Only `claude` is served.
    pub provider: String,
    /// The working directory the agent runs in.
    pub cwd: String,
    /// The permission mode, or the provider's default when absent.
    #[serde(default)]
    pub mode_id: Option<String>,
    /// The model, or the provider's default when absent.
    #[serde(default)]
    pub model: Option<String>,
    /// The thinking level, or the model's default when absent.
    #[serde(default)]
    pub thinking_option_id: Option<String>,
    /// A title, or one made from the first prompt when absent.
    #[serde(default)]
    pub title: Option<String>,
}

/// `create_agent_request`, the legacy creation path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateAgentRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// What to create.
    pub config: CreateAgentConfig,
    /// The workspace the agent belongs to.
    #[serde(default)]
    pub workspace_id: Option<String>,
    /// The first prompt, which starts the first turn.
    #[serde(default)]
    pub initial_prompt: Option<String>,
    /// The client's id for that prompt, which the timeline shows back.
    #[serde(default)]
    pub client_message_id: Option<String>,
    /// Labels to attach.
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    /// Whether the agent stays out of directory listings unless asked for.
    #[serde(default)]
    pub background: Option<bool>,
}

/// `send_agent_message_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendAgentMessageRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The agent to message.
    pub agent_id: String,
    /// The message.
    pub text: String,
    /// The client's id for the message; one id is accepted once.
    #[serde(default)]
    pub message_id: Option<String>,
    /// What to do when the agent is already running: `interrupt`, `steer` or `queue`.
    #[serde(default)]
    pub active_turn_behavior: Option<String>,
}

/// `send_agent_message_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendAgentMessageResponse {
    /// The response body.
    pub payload: SendAgentMessagePayload,
}

/// The body of a send answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendAgentMessagePayload {
    /// Echo of the request id.
    pub request_id: String,
    /// Echo of the agent id.
    pub agent_id: String,
    /// Whether the message started a turn.
    pub accepted: bool,
    /// Why not, when it did not.
    pub error: Option<String>,
}

/// `cancel_agent_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelAgentRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The agent whose turn to cancel.
    pub agent_id: String,
}

/// `cancel_agent_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CancelAgentResponse {
    /// The response body.
    pub payload: CancelAgentPayload,
}

/// The body of a cancel answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelAgentPayload {
    /// Echo of the request id.
    pub request_id: String,
    /// Echo of the agent id.
    pub agent_id: String,
    /// The agent after the cancel, `null` when it is unknown.
    pub agent: Option<Box<AgentSnapshot>>,
    /// Why it failed, omitted on success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `archive_agent_request`: keep the agent's record but take it out of the directory.
///
/// Its answer is [`AgentArchivedMessage`], not a `*_response` and not an event: the reply reaches
/// the requesting socket only, and other clients learn from the directory stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveAgentRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The agent to archive.
    pub agent_id: String,
}

/// `agent_archived`: the answer to an [`ArchiveAgentRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentArchivedMessage {
    /// The response body.
    pub payload: AgentArchivedPayload,
}

/// The body of an `agent_archived`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentArchivedPayload {
    /// Echo of the agent id.
    pub agent_id: String,
    /// The instant the record kept as `archivedAt`, which is the one the client should show.
    pub archived_at: String,
    /// Echo of the request id.
    pub request_id: String,
}

/// `delete_agent_request`: remove the agent's record and its place in the directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteAgentRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The agent to delete.
    pub agent_id: String,
}

/// `agent_deleted`: the answer to a [`DeleteAgentRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDeletedMessage {
    /// The response body.
    pub payload: AgentDeletedPayload,
}

/// The body of an `agent_deleted`.
///
/// The notice carries nothing but these two ids: upstream has no other field and this daemon adds
/// none, because a failure is an `rpc_error` and not a body of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentDeletedPayload {
    /// Echo of the agent id.
    pub agent_id: String,
    /// Echo of the request id.
    pub request_id: String,
}
