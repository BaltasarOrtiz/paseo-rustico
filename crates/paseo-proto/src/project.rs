//! Project RPCs.
//!
//! `project.list` is the first RPC a client calls after the handshake: it is what turns a bare
//! connection into a usable host.
//!
//! Requests carry `requestId` at the top level of the message. Responses carry it inside
//! `payload`, which is where a client looks to correlate them.

use paseo_model::project::Project;
use serde::{Deserialize, Serialize};

/// `project.list.request`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectListRequest {
    /// Correlates the response. Echoed back inside the response payload.
    pub request_id: String,
    /// Whether archived projects should be included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_archived: Option<bool>,
    /// Whether to include per-project workspace counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_counts: Option<bool>,
}

/// `project.list.response`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectListResponse {
    /// The response body.
    pub payload: ProjectListPayload,
}

/// The body of a `project.list.response`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectListPayload {
    /// Echo of the request id.
    pub request_id: String,
    /// The projects, sorted by name.
    #[serde(default)]
    pub projects: Vec<Project>,
}

impl ProjectListResponse {
    /// Builds the answer to a request.
    #[must_use]
    pub fn new(request_id: impl Into<String>, projects: Vec<Project>) -> Self {
        Self {
            payload: ProjectListPayload {
                request_id: request_id.into(),
                projects,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_correlates_through_payload() {
        let response = ProjectListResponse::new("r1", Vec::new());
        let json = serde_json::to_value(&response).unwrap();
        assert_eq!(json["payload"]["requestId"], "r1");
        assert!(json.get("requestId").is_none());
    }
}
