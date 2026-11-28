//! Per-agent configuration the app changes from the composer: permission mode and model.
//!
//! Upstream models one family of these requests per setting, each answered with the same
//! envelope (`AgentActionResponsePayloadSchema`): the correlation id and agent id echoed back,
//! whether the change was accepted, the error when it was not, and an optional provider notice
//! this daemon never has.

use serde::{Deserialize, Serialize};

/// `set_agent_mode_request`: change the permission mode of a running or idle agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetAgentModeRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The agent to change.
    pub agent_id: String,
    /// The mode id the provider takes.
    pub mode_id: String,
}

/// `set_agent_mode_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetAgentModeResponse {
    /// The response body.
    pub payload: AgentActionPayload,
}

/// `set_agent_model_request`: choose the model of a running or idle agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetAgentModelRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The agent to change.
    pub agent_id: String,
    /// The model id, or `null` to go back to the provider's default.
    #[serde(default)]
    pub model_id: Option<String>,
}

/// `set_agent_model_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetAgentModelResponse {
    /// The response body.
    pub payload: AgentActionPayload,
}

/// The body shared by the answers of this family.
///
/// `notice` is omitted on purpose: upstream writes it only when the provider has something to
/// say, and the client reads a missing value as `null`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentActionPayload {
    /// Echo of the request id.
    pub request_id: String,
    /// Echo of the agent id.
    pub agent_id: String,
    /// Whether the change was applied.
    pub accepted: bool,
    /// Why it was not, written as `null` on success.
    #[serde(default)]
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::SessionMessage;

    #[test]
    fn the_mode_request_parses_the_client_frame() {
        let message = SessionMessage::from_value(serde_json::json!({
            "type": "set_agent_mode_request",
            "requestId": "mode-1",
            "agentId": "agt_1",
            "modeId": "acceptEdits"
        }))
        .unwrap();
        assert_eq!(message.message_type(), "set_agent_mode_request");
        assert_eq!(message.request_id(), Some("mode-1"));
        assert!(message.is_request());
        let SessionMessage::Known(crate::session::KnownMessage::SetAgentModeRequest(request)) =
            message
        else {
            panic!("not a set_agent_mode_request");
        };
        assert_eq!(request.agent_id, "agt_1");
        assert_eq!(request.mode_id, "acceptEdits");
    }

    #[test]
    fn the_model_request_accepts_a_null_model_id() {
        let message = SessionMessage::from_value(serde_json::json!({
            "type": "set_agent_model_request",
            "requestId": "model-1",
            "agentId": "agt_1",
            "modelId": null
        }))
        .unwrap();
        assert_eq!(message.message_type(), "set_agent_model_request");
        assert_eq!(message.request_id(), Some("model-1"));
        let SessionMessage::Known(crate::session::KnownMessage::SetAgentModelRequest(request)) =
            message
        else {
            panic!("not a set_agent_model_request");
        };
        assert_eq!(request.model_id, None);
    }

    #[test]
    fn the_answer_writes_null_for_no_error() {
        let response = SetAgentModeResponse {
            payload: AgentActionPayload {
                request_id: "mode-1".to_string(),
                agent_id: "agt_1".to_string(),
                accepted: true,
                error: None,
            },
        };
        assert_eq!(
            serde_json::to_value(&response).unwrap(),
            serde_json::json!({
                "payload": {
                    "requestId": "mode-1",
                    "agentId": "agt_1",
                    "accepted": true,
                    "error": null
                }
            })
        );
    }

    #[test]
    fn the_answer_carries_the_error_when_rejected() {
        let response = SetAgentModelResponse {
            payload: AgentActionPayload {
                request_id: "model-1".to_string(),
                agent_id: "agt_1".to_string(),
                accepted: false,
                error: Some("Agent not found: agt_1".to_string()),
            },
        };
        let json = serde_json::to_value(&response).unwrap();
        assert_eq!(json["payload"]["accepted"], false);
        assert_eq!(json["payload"]["error"], "Agent not found: agt_1");
        assert!(json["payload"].get("notice").is_none(), "json = {json}");
    }
}
