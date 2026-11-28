//! Per-agent configuration the app changes from the composer: permission mode, model, thinking
//! level and a whole bundle.
//!
//! Upstream models one family of these requests per setting, each answered with the same
//! envelope (`AgentActionResponsePayloadSchema`): the correlation id and agent id echoed back,
//! whether the change was accepted, the error when it was not, and an optional provider notice
//! saying something about when the change lands.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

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

/// `set_agent_thinking_request`: choose the thinking level of a running or idle agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetAgentThinkingRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The agent to change.
    pub agent_id: String,
    /// The thinking option id, or `null` to go back to the provider's default.
    #[serde(default)]
    pub thinking_option_id: Option<String>,
}

/// `set_agent_thinking_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetAgentThinkingResponse {
    /// The response body.
    pub payload: AgentActionPayload,
}

/// `set_agent_feature_request`: toggle one named provider feature.
///
/// `value` is unconstrained on the wire: upstream reads a feature as a one-key options patch, so
/// its type is the provider's business.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetAgentFeatureRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The agent to change.
    pub agent_id: String,
    /// The feature to set.
    pub feature_id: String,
    /// The value to set it to.
    pub value: Value,
}

/// `set_agent_feature_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetAgentFeatureResponse {
    /// The response body.
    pub payload: AgentActionPayload,
}

/// `agent.config.apply.request`: several settings of one agent in a single request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentConfigApplyRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The agent to change.
    pub agent_id: String,
    /// The settings to apply.
    pub config: AgentConfigApply,
}

/// `agent.config.apply.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentConfigApplyResponse {
    /// The response body.
    pub payload: AgentActionPayload,
}

/// The bundle of settings one `agent.config.apply.request` carries.
///
/// An omitted field is left alone; `null` on the model and the thinking option clears it, which is
/// why those two are read as a present flag holding an option rather than as a plain option.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
// The wire tells `"modelId": null` from an omitted `modelId`, and only a nested option can carry
// that difference across serde without inventing a second type for one field.
#[allow(clippy::option_option)]
pub struct AgentConfigApply {
    /// The model, `null` to clear it.
    #[serde(
        default,
        deserialize_with = "double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub model_id: Option<Option<String>>,
    /// The permission mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode_id: Option<String>,
    /// The thinking option, `null` to clear it.
    #[serde(
        default,
        deserialize_with = "double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub thinking_option_id: Option<Option<String>>,
    /// Legacy feature values, read as an options patch. This daemon refuses any value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feature_values: Option<BTreeMap<String, Value>>,
    /// A patch of the agent's own provider options. This daemon refuses any entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<BTreeMap<String, Value>>,
}

/// Tells an absent field from one sent as `null`.
///
/// A plain `Option<Option<T>>` cannot: serde reports `null` as `None` and the field's default as
/// `None` too. With this reader the field's default covers the absent case and everything that is
/// present, `null` included, arrives as `Some`.
#[allow(clippy::option_option)]
fn double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// A note the provider attaches to an accepted change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum AgentProviderNotice {
    /// Something worth knowing.
    Info {
        /// What it says.
        message: String,
    },
    /// Something the user should read before relying on the change.
    Warning {
        /// What it says.
        message: String,
    },
    /// Something went wrong without failing the request.
    Error {
        /// What it says.
        message: String,
    },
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
    /// What the provider says about the change, omitted when it has nothing to say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<AgentProviderNotice>,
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
                notice: None,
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
                notice: None,
            },
        };
        let json = serde_json::to_value(&response).unwrap();
        assert_eq!(json["payload"]["accepted"], false);
        assert_eq!(json["payload"]["error"], "Agent not found: agt_1");
        assert!(json["payload"].get("notice").is_none(), "json = {json}");
    }

    #[test]
    fn a_notice_is_written_with_its_discriminator() {
        let response = SetAgentThinkingResponse {
            payload: AgentActionPayload {
                request_id: "think-1".to_string(),
                agent_id: "agt_1".to_string(),
                accepted: true,
                error: None,
                notice: Some(AgentProviderNotice::Warning {
                    message: "Thinking level applies next turn".to_string(),
                }),
            },
        };
        assert_eq!(
            serde_json::to_value(&response).unwrap()["payload"]["notice"],
            serde_json::json!({ "type": "warning", "message": "Thinking level applies next turn" })
        );
    }
}
