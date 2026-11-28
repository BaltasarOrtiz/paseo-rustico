//! Workspace directory RPCs.
//!
//! `fetch_workspaces_request` is the directory the app's sidebar waits on. There is no workspace
//! store yet, so every loaded project is reported as a project parent with zero active
//! workspaces.

use serde::{Deserialize, Serialize};

use crate::agents::Subscribe;
use crate::page::PageInfo;
use crate::project::ProjectDescriptor;

/// `fetch_workspaces_request`.
///
/// Only `requestId` and `subscribe` are used. `includeBackground`, `filter`, `sort`, `page`
/// and `sync` are tolerated and ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchWorkspacesRequest {
    /// Correlates the response.
    pub request_id: String,
    /// Subscription request, when the client asks for one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscribe: Option<Subscribe>,
}

/// `fetch_workspaces_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FetchWorkspacesResponse {
    /// The response body.
    pub payload: FetchWorkspacesPayload,
}

/// The body of a `fetch_workspaces_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchWorkspacesPayload {
    /// Echo of the request id.
    pub request_id: String,
    /// Subscription id, omitted when the request did not ask to subscribe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// Workspace entries. Empty until a workspace store exists.
    #[serde(default)]
    pub entries: Vec<serde_json::Value>,
    /// Projects with zero active workspaces. Always written, even when empty.
    #[serde(default)]
    pub empty_projects: Vec<ProjectDescriptor>,
    /// Cursor state for the page.
    pub page_info: PageInfo,
}

impl FetchWorkspacesResponse {
    /// Builds the empty directory snapshot for one request.
    #[must_use]
    pub fn empty(
        request_id: impl Into<String>,
        subscription_id: Option<String>,
        empty_projects: Vec<ProjectDescriptor>,
    ) -> Self {
        Self {
            payload: FetchWorkspacesPayload {
                request_id: request_id.into(),
                subscription_id,
                entries: Vec::new(),
                empty_projects,
                page_info: PageInfo::empty(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::WireProjectKind;
    use serde_json::json;

    fn descriptor(project_id: &str) -> ProjectDescriptor {
        ProjectDescriptor {
            project_id: project_id.to_string(),
            project_key: None,
            project_display_name: "name".to_string(),
            project_custom_name: None,
            project_custom_icon_revision: None,
            project_icon_revision: None,
            project_root_path: "/tmp/name".to_string(),
            project_kind: WireProjectKind::Git,
            sync_seq: None,
        }
    }

    #[test]
    fn request_tolerates_every_other_field() {
        let raw = json!({
            "type": "fetch_workspaces_request",
            "requestId": "ws-1",
            "includeBackground": true,
            "filter": { "query": "x" },
            "sort": [{ "key": "name", "direction": "asc" }],
            "page": { "limit": 200 },
            "subscribe": { "subscriptionId": "legacy:1" },
            "sync": { "cursor": "c1" }
        });
        let request: FetchWorkspacesRequest = serde_json::from_value(raw).unwrap();
        assert_eq!(request.request_id, "ws-1");
        assert_eq!(
            request
                .subscribe
                .and_then(|subscribe| subscribe.subscription_id),
            Some("legacy:1".to_string())
        );
    }

    #[test]
    fn an_empty_directory_writes_empty_projects_and_explicit_null_cursors() {
        let response = FetchWorkspacesResponse::empty("ws-1", None, Vec::new());
        assert_eq!(
            serde_json::to_value(&response).unwrap(),
            json!({
                "payload": {
                    "requestId": "ws-1",
                    "entries": [],
                    "emptyProjects": [],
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
    fn empty_projects_carry_wire_descriptors() {
        let response = FetchWorkspacesResponse::empty("ws-2", None, vec![descriptor("prj_1")]);
        let json = serde_json::to_value(&response).unwrap();
        assert_eq!(json["payload"]["emptyProjects"][0]["projectId"], "prj_1");
        assert_eq!(json["payload"]["emptyProjects"][0]["projectKind"], "git");
    }
}
