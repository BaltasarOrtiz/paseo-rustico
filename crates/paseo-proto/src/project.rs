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

use crate::directory::{DirectorySyncMetadata, DirectorySyncRequest};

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
    /// The replica cursor of a directory sync request, when the client sends one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync: Option<DirectorySyncRequest>,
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
    /// Directory sync metadata, when the request carried a cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync: Option<DirectorySyncMetadata>,
}

impl ProjectListResponse {
    /// Builds the answer to a request, mapping the persisted records to wire descriptors.
    #[must_use]
    pub fn new(request_id: impl Into<String>, projects: &[Project]) -> Self {
        Self {
            payload: ProjectListPayload {
                request_id: request_id.into(),
                projects: projects.iter().map(ProjectDescriptor::from).collect(),
                sync: None,
            },
        }
    }
}

/// The source of a `project.icon.set.request`.
///
/// `automatic` clears the stored icon; `upload` carries the new file as base64 bytes only, with no
/// data URL prefix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ProjectIconSource {
    /// Drop the custom icon and go back to the derived one.
    Automatic,
    /// Store these base64 bytes as the custom icon.
    Upload {
        /// The image bytes, base64 encoded.
        data: String,
    },
}

/// `project.icon.set.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconSetRequest {
    /// The project the icon belongs to.
    pub project_id: String,
    /// Where the icon comes from.
    pub source: ProjectIconSource,
    /// Correlates the answer.
    pub request_id: String,
}

/// `project.icon.set.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectIconSetResponse {
    /// The response body.
    pub payload: ProjectIconSetPayload,
}

/// The body of a `project.icon.set.response`.
///
/// `error` is always written, `null` on success: the schema wants the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconSetPayload {
    /// Echo of the request id.
    pub request_id: String,
    /// Echo of the project id.
    pub project_id: String,
    /// Whether the icon was stored or cleared.
    pub accepted: bool,
    /// Why it was refused, or `null`.
    #[serde(default)]
    pub error: Option<String>,
}

/// `project.icon.get.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconGetRequest {
    /// The project whose icon is asked for.
    pub project_id: String,
    /// Correlates the answer.
    pub request_id: String,
}

/// `project.icon.get.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectIconGetResponse {
    /// The response body.
    pub payload: ProjectIconGetPayload,
}

/// The body of a `project.icon.get.response`.
///
/// `icon` and `error` are always written, `null` when absent: the app falls back to the legacy
/// `project_icon_request` only for a null icon without an error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconGetPayload {
    /// Echo of the project id.
    pub project_id: String,
    /// The stored custom icon, or `null` when the project has none.
    #[serde(default)]
    pub icon: Option<ProjectIconAsset>,
    /// Why the read failed, or `null`.
    #[serde(default)]
    pub error: Option<String>,
    /// Echo of the request id.
    pub request_id: String,
}

/// A custom project icon on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconAsset {
    /// The image bytes, base64 encoded.
    pub data: String,
    /// The image's media type.
    pub mime_type: String,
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

    #[test]
    fn an_icon_set_request_pins_both_sources() {
        let automatic = ProjectIconSetRequest {
            project_id: "prj_1".to_string(),
            source: ProjectIconSource::Automatic,
            request_id: "icon-1".to_string(),
        };
        assert_eq!(
            serde_json::to_value(&automatic).unwrap(),
            serde_json::json!({
                "projectId": "prj_1",
                "source": { "type": "automatic" },
                "requestId": "icon-1"
            })
        );

        let upload = ProjectIconSetRequest {
            project_id: "prj_1".to_string(),
            source: ProjectIconSource::Upload {
                data: "aGVsbG8=".to_string(),
            },
            request_id: "icon-2".to_string(),
        };
        assert_eq!(
            serde_json::to_value(&upload).unwrap(),
            serde_json::json!({
                "projectId": "prj_1",
                "source": { "type": "upload", "data": "aGVsbG8=" },
                "requestId": "icon-2"
            })
        );
    }

    #[test]
    fn a_set_response_writes_its_error_even_when_null() {
        let accepted = ProjectIconSetResponse {
            payload: ProjectIconSetPayload {
                request_id: "icon-1".to_string(),
                project_id: "prj_1".to_string(),
                accepted: true,
                error: None,
            },
        };
        assert_eq!(
            serde_json::to_value(&accepted).unwrap(),
            serde_json::json!({
                "payload": {
                    "requestId": "icon-1",
                    "projectId": "prj_1",
                    "accepted": true,
                    "error": null
                }
            })
        );

        let refused = serde_json::json!({
            "payload": {
                "requestId": "icon-2",
                "projectId": "prj_1",
                "accepted": false,
                "error": "Project not found"
            }
        });
        let parsed: ProjectIconSetResponse = serde_json::from_value(refused.clone()).unwrap();
        assert_eq!(parsed.payload.error.as_deref(), Some("Project not found"));
        assert_eq!(serde_json::to_value(&parsed).unwrap(), refused);
    }

    #[test]
    fn an_icon_get_request_round_trips() {
        let raw = serde_json::json!({ "projectId": "prj_1", "requestId": "icon-3" });
        let request: ProjectIconGetRequest = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(request.project_id, "prj_1");
        assert_eq!(serde_json::to_value(&request).unwrap(), raw);
    }

    #[test]
    fn a_get_response_writes_an_icon_or_an_explicit_null() {
        let stored = serde_json::json!({
            "payload": {
                "projectId": "prj_1",
                "icon": { "data": "aGVsbG8=", "mimeType": "image/png" },
                "error": null,
                "requestId": "icon-3"
            }
        });
        let parsed: ProjectIconGetResponse = serde_json::from_value(stored.clone()).unwrap();
        assert_eq!(
            parsed
                .payload
                .icon
                .as_ref()
                .map(|icon| icon.mime_type.as_str()),
            Some("image/png")
        );
        assert_eq!(serde_json::to_value(&parsed).unwrap(), stored);

        let absent = ProjectIconGetResponse {
            payload: ProjectIconGetPayload {
                project_id: "prj_1".to_string(),
                icon: None,
                error: None,
                request_id: "icon-4".to_string(),
            },
        };
        let json = serde_json::to_value(&absent).unwrap();
        assert_eq!(json["payload"]["icon"], serde_json::json!(null));
        assert_eq!(json["payload"]["error"], serde_json::json!(null));
        assert_eq!(
            json,
            serde_json::json!({
                "payload": {
                    "projectId": "prj_1",
                    "icon": null,
                    "error": null,
                    "requestId": "icon-4"
                }
            })
        );
    }

    #[test]
    fn the_list_request_carries_sync_only_when_asked() {
        let bare = ProjectListRequest {
            request_id: "r8".to_string(),
            ..ProjectListRequest::default()
        };
        let json = serde_json::to_value(&bare).unwrap();
        assert!(
            json.get("sync").is_none(),
            "sync must be absent, got {json}"
        );

        let raw = serde_json::json!({
            "requestId": "r9",
            "sync": { "generation": "gen-1", "afterSeq": 12 }
        });
        let request: ProjectListRequest = serde_json::from_value(raw.clone()).unwrap();
        let sync = request.sync.as_ref().expect("sync");
        assert_eq!(sync.generation.as_deref(), Some("gen-1"));
        assert_eq!(sync.after_seq, Some(12));
        assert_eq!(serde_json::to_value(&request).unwrap(), raw);
    }

    #[test]
    fn the_list_response_carries_sync_metadata_only_when_present() {
        let plain = ProjectListResponse::new("r9", &[]);
        let json = serde_json::to_value(&plain).unwrap();
        assert!(json["payload"].get("sync").is_none());

        let synced = ProjectListResponse {
            payload: ProjectListPayload {
                request_id: "r9".to_string(),
                projects: Vec::new(),
                sync: Some(DirectorySyncMetadata {
                    generation: "gen-1".to_string(),
                    head_seq: 0,
                    mode: crate::directory::DirectorySyncMode::Snapshot,
                    reason: Some(crate::directory::DirectorySyncReason::NoCursor),
                    removals: Vec::new(),
                }),
            },
        };
        assert_eq!(
            serde_json::to_value(&synced).unwrap()["payload"]["sync"],
            serde_json::json!({
                "generation": "gen-1",
                "headSeq": 0,
                "mode": "snapshot",
                "reason": "no_cursor",
                "removals": []
            })
        );
    }
}
