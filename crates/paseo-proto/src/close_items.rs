//! `close_items_request`: archive agents and close terminals in one call.
//!
//! The app closes several sidebar entries at once. Each item answers on its own: a failure or an
//! unknown id is omitted from the payload instead of failing the whole request, so one bad entry
//! never hides the items that did close.

use serde::{Deserialize, Serialize};

/// `close_items_request`.
///
/// Both lists default to empty: a client may send only one family.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloseItemsRequest {
    /// The agents to archive.
    #[serde(default)]
    pub agent_ids: Vec<String>,
    /// The terminals to close.
    #[serde(default)]
    pub terminal_ids: Vec<String>,
    /// Correlates the answer.
    pub request_id: String,
}

/// `close_items_response`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseItemsResponse {
    /// The response body.
    pub payload: CloseItemsPayload,
}

/// The body of a `close_items_response`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloseItemsPayload {
    /// The agents that were archived, in request order.
    #[serde(default)]
    pub agents: Vec<ClosedAgent>,
    /// The terminal outcomes, in request order.
    #[serde(default)]
    pub terminals: Vec<ClosedTerminal>,
    /// Echo of the request id.
    pub request_id: String,
}

/// One archived agent of a `close_items_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosedAgent {
    /// The archived agent.
    pub agent_id: String,
    /// When it was archived.
    pub archived_at: String,
}

/// One terminal outcome of a `close_items_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosedTerminal {
    /// The terminal the outcome belongs to.
    pub terminal_id: String,
    /// Whether it closed. This daemon owns no PTY, so every answer is `false`.
    pub success: bool,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_request_without_ids_defaults_both_lists_to_empty() {
        let raw = json!({ "requestId": "close-1" });
        let request: CloseItemsRequest = serde_json::from_value(raw).unwrap();
        assert_eq!(request.agent_ids, Vec::<String>::new());
        assert_eq!(request.terminal_ids, Vec::<String>::new());
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({ "agentIds": [], "terminalIds": [], "requestId": "close-1" })
        );
    }

    #[test]
    fn a_request_round_trips_with_both_families() {
        let raw = json!({
            "agentIds": ["agt_1", "agt_2"],
            "terminalIds": ["term_1"],
            "requestId": "close-2"
        });
        let request: CloseItemsRequest = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(request.agent_ids, vec!["agt_1", "agt_2"]);
        assert_eq!(request.terminal_ids, vec!["term_1"]);
        assert_eq!(serde_json::to_value(&request).unwrap(), raw);
    }

    #[test]
    fn a_response_round_trips_with_one_of_each_outcome() {
        let raw = json!({
            "payload": {
                "agents": [{ "agentId": "agt_1", "archivedAt": "2026-11-29T00:00:00Z" }],
                "terminals": [{ "terminalId": "term_1", "success": false }],
                "requestId": "close-2"
            }
        });
        let response: CloseItemsResponse = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(response.payload.agents.len(), 1);
        assert_eq!(
            response.payload.agents[0].archived_at,
            "2026-11-29T00:00:00Z"
        );
        assert!(!response.payload.terminals[0].success);
        assert_eq!(serde_json::to_value(&response).unwrap(), raw);
    }

    #[test]
    fn an_empty_response_writes_both_lists() {
        let response = CloseItemsResponse {
            payload: CloseItemsPayload {
                request_id: "close-3".to_string(),
                ..CloseItemsPayload::default()
            },
        };
        assert_eq!(
            serde_json::to_value(&response).unwrap(),
            json!({
                "payload": { "agents": [], "terminals": [], "requestId": "close-3" }
            })
        );
    }
}
