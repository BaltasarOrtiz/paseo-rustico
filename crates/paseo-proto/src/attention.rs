//! `agent_attention_required`: an agent needs the human while nobody is looking.
//!
//! The daemon sends this on the feed every connected socket receives, so a client learns the agent
//! stopped, failed or asks for permission without holding a subscription. Whether that becomes an
//! operating-system notification is the client's decision: `shouldNotify` says the server found the
//! transition worth one, and `notification` carries the text when the server knows enough to write
//! it.

use paseo_model::agent::AttentionReason;
use serde::{Deserialize, Serialize};
use serde_json::Value;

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

/// The agents a `clear_agent_attention` names: one id or several.
///
/// Upstream accepts either shape, so the enum stays untagged and the daemon writes exactly what
/// the app sent back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AgentIds {
    /// One agent.
    One(String),
    /// Several agents.
    Many(Vec<String>),
}

/// `clear_agent_attention`: forget the attention state of one agent or several.
///
/// The daemon answers only when `requestId` is present. Upstream's client tolerates the silence,
/// but a payload nobody asked for cannot be correlated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearAgentAttentionRequest {
    /// The agent or agents to clear.
    pub agent_id: AgentIds,
    /// Correlates the answer, when the client wants one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

/// `clear_agent_attention_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClearAgentAttentionResponse {
    /// The response body.
    pub payload: ClearAgentAttentionPayload,
}

/// The body of a `clear_agent_attention_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearAgentAttentionPayload {
    /// Echo of the request id.
    pub request_id: String,
    /// Echo of the agents that were named.
    pub agent_id: AgentIds,
    /// The refreshed agents upstream sends. This daemon does not model the snapshot here and
    /// answers an empty list, which the app discards.
    #[serde(default)]
    pub agents: Vec<Value>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_clear_request_round_trips_with_one_agent_and_no_request_id() {
        let raw = json!({ "agentId": "agt_1" });
        let request: ClearAgentAttentionRequest = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(request.agent_id, AgentIds::One("agt_1".to_string()));
        assert_eq!(request.request_id, None);
        assert_eq!(serde_json::to_value(&request).unwrap(), raw);
    }

    #[test]
    fn a_clear_request_round_trips_with_several_agents() {
        let raw = json!({ "agentId": ["agt_1", "agt_2"], "requestId": "clear-1" });
        let request: ClearAgentAttentionRequest = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(
            request.agent_id,
            AgentIds::Many(vec!["agt_1".to_string(), "agt_2".to_string()])
        );
        assert_eq!(request.request_id.as_deref(), Some("clear-1"));
        assert_eq!(serde_json::to_value(&request).unwrap(), raw);
    }

    #[test]
    fn a_clear_response_echoes_the_agents_and_writes_an_empty_list() {
        let raw = json!({
            "payload": {
                "requestId": "clear-1",
                "agentId": ["agt_1", "agt_2"],
                "agents": []
            }
        });
        let response: ClearAgentAttentionResponse = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(response.payload.agents.len(), 0);
        assert_eq!(serde_json::to_value(&response).unwrap(), raw);
    }
}
