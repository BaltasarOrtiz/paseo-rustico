//! Terminal shell RPCs.
//!
//! `list_terminals_request` is a listing, not a terminal worker: this daemon has no PTY support,
//! so an empty list is the honest answer. `TerminalInfoSchema` is not modelled yet.

use serde::{Deserialize, Serialize};

/// `list_terminals_request`.
///
/// Only `requestId` and `cwd` are used; `workspaceId` and any other field are tolerated.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListTerminalsRequest {
    /// Correlates the response.
    pub request_id: String,
    /// Directory whose terminals are requested; echoed back when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Workspace whose terminals are requested. Accepted and not used yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
}

/// `list_terminals_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ListTerminalsResponse {
    /// The response body.
    pub payload: ListTerminalsPayload,
}

/// The body of a `list_terminals_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListTerminalsPayload {
    /// Echo of the request id.
    pub request_id: String,
    /// Echo of the requested directory, omitted when the request did not carry one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Terminal entries. Empty until a terminal worker exists.
    #[serde(default)]
    pub terminals: Vec<serde_json::Value>,
}

impl ListTerminalsResponse {
    /// Builds an empty terminal list for one request, echoing `cwd` when present.
    #[must_use]
    pub fn empty(request_id: impl Into<String>, cwd: Option<String>) -> Self {
        Self {
            payload: ListTerminalsPayload {
                request_id: request_id.into(),
                cwd,
                terminals: Vec::new(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn request_tolerates_unknown_fields() {
        let raw = json!({
            "type": "list_terminals_request",
            "cwd": "H:/project",
            "workspaceId": "wks_1",
            "requestId": "term-1",
            "someFutureField": true
        });
        let request: ListTerminalsRequest = serde_json::from_value(raw).unwrap();
        assert_eq!(request.request_id, "term-1");
        assert_eq!(request.cwd.as_deref(), Some("H:/project"));
        assert_eq!(request.workspace_id.as_deref(), Some("wks_1"));
    }

    #[test]
    fn response_echoes_cwd_only_when_present() {
        let with_cwd = ListTerminalsResponse::empty("term-1", Some("H:/project".to_string()));
        assert_eq!(
            serde_json::to_value(&with_cwd).unwrap(),
            json!({
                "payload": {
                    "requestId": "term-1",
                    "cwd": "H:/project",
                    "terminals": []
                }
            })
        );

        let without_cwd = ListTerminalsResponse::empty("term-2", None);
        assert_eq!(
            serde_json::to_value(&without_cwd).unwrap(),
            json!({
                "payload": { "requestId": "term-2", "terminals": [] }
            })
        );
    }
}
