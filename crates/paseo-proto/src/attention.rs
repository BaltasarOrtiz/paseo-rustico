//! `agent_attention_required`: an agent needs the human while nobody is looking.
//!
//! The daemon sends this on the feed every connected socket receives, so a client learns the agent
//! stopped, failed or asks for permission without holding a subscription. Whether that becomes an
//! operating-system notification is the client's decision: `shouldNotify` says the server found the
//! transition worth one, and `notification` carries the text when the server knows enough to write
//! it.

use paseo_model::agent::AttentionReason;
use serde::{Deserialize, Serialize};

/// `agent_attention_required`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentAttentionRequiredMessage {
    /// The body.
    pub payload: AgentAttentionRequiredPayload,
}

/// The body of [`AgentAttentionRequiredMessage`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentAttentionRequiredPayload {
    /// The subscription the message belongs to. This daemon owns no subscriptions, so it is
    /// omitted rather than invented.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// The agent that needs the human.
    pub agent_id: String,
    /// Why it does.
    pub reason: AttentionReason,
    /// When the attention state was entered, the same value the agent snapshot carries.
    pub timestamp: String,
    /// Whether the server considers the transition worth a notification.
    pub should_notify: bool,
    /// The notification to show, omitted when the daemon does not know the agent's workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notification: Option<AgentAttentionNotification>,
}

/// What a client may show when it decides to notify.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentAttentionNotification {
    /// The notification title.
    pub title: String,
    /// The notification body.
    pub body: String,
    /// What the click on the notification opens.
    pub data: AgentAttentionNotificationData,
}

/// The routing data a notification carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentAttentionNotificationData {
    /// The daemon that knows the agent.
    pub server_id: String,
    /// The workspace the agent belongs to, omitted when it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// The agent to open.
    pub agent_id: String,
    /// Why it needs the human.
    pub reason: AttentionReason,
}
