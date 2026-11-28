//! Tool permission prompts: what Claude Code asks and what the app answers.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// A question about one tool call. The app shows it and answers with a [`PermissionResponse`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRequest {
    /// `permission-<uuid>`: the id the answer carries back.
    pub id: String,
    /// The provider that asks.
    pub provider: String,
    /// The tool's name.
    pub name: String,
    /// What is asked: `tool` here; `plan`, `question`, `mode` and `other` need other screens.
    pub kind: String,
    /// A short line about the call, when Claude Code gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The arguments of the call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Map<String, Value>>,
    /// The same detail the timeline shows for this tool (`shell`, `write`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
    /// Rules Claude Code offers to remember, handed back untouched when the app accepts one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestions: Option<Vec<Value>>,
    /// Provider data, here the id of the tool call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Map<String, Value>>,
}

/// The answer to a [`PermissionRequest`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "behavior", rename_all = "snake_case")]
pub enum PermissionResponse {
    /// Run the tool.
    #[serde(rename_all = "camelCase")]
    Allow {
        /// The action button the user pressed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected_action_id: Option<String>,
        /// Arguments to run with instead of the original ones.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        updated_input: Option<Map<String, Value>>,
        /// Rules to remember.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        updated_permissions: Option<Vec<Value>>,
    },
    /// Refuse the tool.
    #[serde(rename_all = "camelCase")]
    Deny {
        /// The action button the user pressed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected_action_id: Option<String>,
        /// What to tell the model.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        /// Whether to stop the turn.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interrupt: Option<bool>,
    },
}

/// `agent_permission_response`, sent by the app. Its `requestId` is the permission's id, not a
/// correlation id, so it is answered with `agent_permission_resolved`, not with a response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPermissionResponseMessage {
    /// The agent the question belongs to.
    pub agent_id: String,
    /// The permission's id.
    pub request_id: String,
    /// The answer.
    pub response: PermissionResponse,
}

/// `agent_permission_request`: a question for the app.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentPermissionRequestMessage {
    /// The body.
    pub payload: AgentPermissionRequestPayload,
}

/// The body of `agent_permission_request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPermissionRequestPayload {
    /// The agent that asks.
    pub agent_id: String,
    /// The question.
    pub request: PermissionRequest,
}

/// `agent_permission_resolved`: the question was answered, by the app or by cleanup.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentPermissionResolvedMessage {
    /// The body.
    pub payload: AgentPermissionResolvedPayload,
}

/// The body of `agent_permission_resolved`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPermissionResolvedPayload {
    /// The agent that asked.
    pub agent_id: String,
    /// The permission's id.
    pub request_id: String,
    /// How it was answered.
    pub resolution: PermissionResponse,
}
