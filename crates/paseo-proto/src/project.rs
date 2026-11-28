//! Project RPCs.
//!
//! `project.list` is the first RPC a client calls after the handshake: it is what turns a bare
//! connection into a usable host.
//!
//! Requests carry `requestId` at the top level of the message. Responses carry it inside
//! `payload`, which is where a client looks to correlate them.
//!
//! The response entries are wire descriptors, not the persisted registry records: upstream
//! validates them against `WorkspaceProjectDescriptorPayload`.

use paseo_model::project::{PersistedProjectKind, Project};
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

/// The kind of a project entry on the wire.
///
/// `Directory` belongs to directory-backed workspace entries. A persisted project is only ever
/// `Git` or `NonGit`, so this daemon never invents it, but the enum stays faithful to upstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WireProjectKind {
    /// A git checkout.
    #[serde(rename = "git")]
    Git,
    /// A plain directory, not a git checkout.
    #[serde(rename = "non_git")]
    NonGit,
    /// A directory-backed workspace entry, not a persisted project.
    #[serde(rename = "directory")]
    Directory,
}

impl From<PersistedProjectKind> for WireProjectKind {
    fn from(kind: PersistedProjectKind) -> Self {
        match kind {
            PersistedProjectKind::Git => Self::Git,
            PersistedProjectKind::NonGit => Self::NonGit,
        }
    }
}

/// One entry of `project.list.response.payload.projects`.
///
/// Mirrors upstream `WorkspaceProjectDescriptorPayload`. `projectCustomName` and
/// `projectCustomIconRevision` stay nullable on the wire, so `None` is written as `null`; the
/// compatibility fields are omitted when absent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectDescriptor {
    /// Daemon-global project identifier.
    pub project_id: String,
    /// Legacy compatibility key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_key: Option<String>,
    /// Name shown to the user: the custom name when set, otherwise the derived name.
    pub project_display_name: String,
    /// User-set name, or `null` when the derived name is in use.
    #[serde(default)]
    pub project_custom_name: Option<String>,
    /// Identifies the stored custom icon; `null` means automatic.
    #[serde(default)]
    pub project_custom_icon_revision: Option<String>,
    /// Fingerprint of the effective icon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_icon_revision: Option<String>,
    /// Absolute path to the project root on the daemon's machine.
    pub project_root_path: String,
    /// Whether the project root is a git checkout.
    pub project_kind: WireProjectKind,
    /// Directory projection sequence, only with directory sync.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_seq: Option<i64>,
}

impl From<&Project> for ProjectDescriptor {
    fn from(project: &Project) -> Self {
        Self {
            project_id: project.project_id.clone(),
            project_key: None,
            project_display_name: project
                .custom_name
                .as_deref()
                .unwrap_or(&project.display_name)
                .to_string(),
            project_custom_name: project.custom_name.clone(),
            project_custom_icon_revision: project.custom_icon_revision.clone(),
            project_icon_revision: None,
            project_root_path: project.root_path.clone(),
            project_kind: project.kind.into(),
            sync_seq: None,
        }
    }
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
    pub projects: Vec<ProjectDescriptor>,
}

impl ProjectListResponse {
    /// Builds the answer to a request, mapping the persisted records to wire descriptors.
    #[must_use]
    pub fn new(request_id: impl Into<String>, projects: &[Project]) -> Self {
        Self {
            payload: ProjectListPayload {
                request_id: request_id.into(),
                projects: projects.iter().map(ProjectDescriptor::from).collect(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn persisted(custom_name: Option<&str>) -> Project {
        Project {
            project_id: "prj_1".to_string(),
            root_path: "/tmp/project".to_string(),
            kind: PersistedProjectKind::NonGit,
            display_name: "derived-name".to_string(),
            project_key: Some("legacy-key".to_string()),
            custom_name: custom_name.map(ToOwned::to_owned),
            custom_icon_revision: Some("icon-rev-1".to_string()),
            created_at: "2026-11-27T00:00:00Z".to_string(),
            updated_at: "2026-11-27T00:00:00Z".to_string(),
            archived_at: None,
        }
    }

    #[test]
    fn response_correlates_through_payload() {
        let response = ProjectListResponse::new("r1", &[]);
        let json = serde_json::to_value(&response).unwrap();
        assert_eq!(json["payload"]["requestId"], "r1");
        assert!(json.get("requestId").is_none());
        assert_eq!(json["payload"]["projects"], serde_json::json!([]));
    }

    #[test]
    fn maps_a_persisted_record_to_the_wire_descriptor() {
        let response = ProjectListResponse::new("r2", &[persisted(Some("custom-name"))]);
        let json = serde_json::to_value(&response).unwrap();
        let entry = &json["payload"]["projects"][0];

        assert_eq!(entry["projectId"], "prj_1");
        assert_eq!(entry["projectDisplayName"], "custom-name");
        assert_eq!(entry["projectCustomName"], "custom-name");
        assert_eq!(entry["projectCustomIconRevision"], "icon-rev-1");
        assert_eq!(entry["projectRootPath"], "/tmp/project");
        assert_eq!(entry["projectKind"], "non_git");
        for absent in ["projectKey", "projectIconRevision", "syncSeq"] {
            assert!(
                entry.get(absent).is_none(),
                "{absent} must be absent, got {entry:?}"
            );
        }
    }

    #[test]
    fn a_project_without_a_custom_name_uses_its_display_name_and_writes_null() {
        let response = ProjectListResponse::new("r3", &[persisted(None)]);
        let json = serde_json::to_value(&response).unwrap();
        let entry = &json["payload"]["projects"][0];

        assert_eq!(entry["projectDisplayName"], "derived-name");
        assert_eq!(entry["projectCustomName"], serde_json::json!(null));
    }
}
