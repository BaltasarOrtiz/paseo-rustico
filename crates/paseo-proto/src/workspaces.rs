//! Workspace directory RPCs.
//!
//! `fetch_workspaces_request` is the directory the app's sidebar waits on. Entries come from the
//! persisted workspace registry; `emptyProjects` lists the projects that have no active
//! workspace.

use paseo_model::workspace::{
    Workspace as PersistedWorkspace, WorkspaceBucket, WorkspaceKind as PersistedWorkspaceKind,
};
use serde::{Deserialize, Serialize};

use crate::agents::Subscribe;
use crate::directory::{DirectorySyncMetadata, DirectorySyncRequest};
use crate::page::PageInfo;
use crate::project::{ProjectDescriptor, WireProjectKind};

/// `fetch_workspaces_request`.
///
/// `requestId`, `subscribe` and the `sync` cursor are modelled. `includeBackground`, `filter`,
/// `sort` and `page` are tolerated and ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchWorkspacesRequest {
    /// Correlates the response.
    pub request_id: String,
    /// Whether background workspaces should be listed. Accepted and defaulted to off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_background: Option<bool>,
    /// Subscription request, when the client asks for one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscribe: Option<Subscribe>,
    /// The replica cursor of a directory sync request, when the client sends one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync: Option<DirectorySyncRequest>,
}

/// The kind of a workspace entry on the wire.
///
/// `checkout` is a legacy value this daemon never emits; `directory` comes from a directory
/// kind in the registry, never from a persisted project's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WireWorkspaceKind {
    /// A plain directory.
    #[serde(rename = "directory")]
    Directory,
    /// A plain checkout of the project repository.
    #[serde(rename = "local_checkout")]
    LocalCheckout,
    /// Legacy checkout kind.
    #[serde(rename = "checkout")]
    Checkout,
    /// A linked git worktree.
    #[serde(rename = "worktree")]
    Worktree,
}

impl From<PersistedWorkspaceKind> for WireWorkspaceKind {
    fn from(kind: PersistedWorkspaceKind) -> Self {
        match kind {
            PersistedWorkspaceKind::LocalCheckout => Self::LocalCheckout,
            PersistedWorkspaceKind::Worktree => Self::Worktree,
            PersistedWorkspaceKind::Directory => Self::Directory,
        }
    }
}

/// One entry of `fetch_workspaces_response.payload.entries`.
///
/// Mirrors upstream `WorkspaceDescriptorPayloadSchema` with the required keys plus the ones the
/// registry provides. Optional placement and runtime blocks the daemon does not have are omitted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceDescriptor {
    /// The workspace id.
    pub id: String,
    /// Owning project id.
    pub project_id: String,
    /// Resolved project name: the custom name when set, otherwise the derived name.
    pub project_display_name: String,
    /// Raw custom project name, or `null` when the derived name is in use.
    #[serde(default)]
    pub project_custom_name: Option<String>,
    /// Identifies the project's stored custom icon; `null` means automatic.
    #[serde(default)]
    pub project_custom_icon_revision: Option<String>,
    /// Absolute project root.
    pub project_root_path: String,
    /// Whether the project root is a git checkout.
    pub project_kind: WireProjectKind,
    /// The workspace's own directory. The client defaults a missing value to the project root,
    /// so a worktree must always carry it.
    pub workspace_directory: String,
    /// Whether this workspace is a checkout, a worktree or a directory.
    pub workspace_kind: WireWorkspaceKind,
    /// Resolved workspace name: the title when set, otherwise the derived name.
    pub name: String,
    /// Raw user-set title, or `null` when the name is derived.
    #[serde(default)]
    pub title: Option<String>,
    /// When the workspace was pinned, or `null`.
    #[serde(default)]
    pub pinned_at: Option<String>,
    /// Labels, omitted when there are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    /// Creation timestamp.
    pub created_at: String,
    /// Last activity timestamp, or `null`.
    pub activity_at: Option<String>,
    /// Status bucket.
    pub status: WorkspaceBucket,
    /// When the status bucket was entered, or `null`.
    #[serde(default)]
    pub status_entered_at: Option<String>,
    /// Workspace scripts. Empty until scripts exist.
    #[serde(default)]
    pub scripts: Vec<serde_json::Value>,
}

impl WorkspaceDescriptor {
    /// Builds one entry from a persisted record and its already-resolved project descriptor.
    #[must_use]
    pub fn from_record(record: &PersistedWorkspace, project: &ProjectDescriptor) -> Self {
        Self {
            id: record.workspace_id.clone(),
            project_id: record.project_id.clone(),
            project_display_name: project.project_display_name.clone(),
            project_custom_name: project.project_custom_name.clone(),
            project_custom_icon_revision: project.project_custom_icon_revision.clone(),
            project_root_path: project.project_root_path.clone(),
            project_kind: project.project_kind,
            workspace_directory: record.cwd.clone(),
            workspace_kind: record.kind.into(),
            name: record
                .title
                .clone()
                .unwrap_or_else(|| record.display_name.clone()),
            title: record.title.clone(),
            pinned_at: record.pinned_at.clone(),
            labels: record.labels.clone().unwrap_or_default(),
            created_at: record.created_at.clone(),
            // The current upstream build hardcodes this; agent-derived activity is not served.
            activity_at: None,
            status: WorkspaceBucket::Done,
            status_entered_at: None,
            scripts: Vec::new(),
        }
    }
}

/// `workspace_update`: a workspace appeared, changed, or went away.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceUpdate {
    /// The update body.
    pub payload: WorkspaceUpdatePayload,
}

/// What happened to a workspace.
///
/// The tag is `kind`; an owned socket may also carry the subscription it belongs to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum WorkspaceUpdatePayload {
    /// A workspace was created or changed.
    Upsert {
        /// The workspace as it stands now.
        workspace: Box<WorkspaceDescriptor>,
        /// The subscription the push belongs to, on an owned socket.
        #[serde(
            rename = "subscriptionId",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        subscription_id: Option<String>,
    },
    /// A workspace was archived or removed.
    Remove {
        /// The workspace id.
        id: String,
        /// The subscription the push belongs to, on an owned socket.
        #[serde(
            rename = "subscriptionId",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        subscription_id: Option<String>,
    },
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
    /// Workspace entries.
    #[serde(default)]
    pub entries: Vec<WorkspaceDescriptor>,
    /// Projects with zero active workspaces. Always written, even when empty.
    #[serde(default)]
    pub empty_projects: Vec<ProjectDescriptor>,
    /// Cursor state for the page.
    pub page_info: PageInfo,
    /// Directory sync metadata, when the request carried a cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync: Option<DirectorySyncMetadata>,
}

impl FetchWorkspacesResponse {
    /// Builds the directory snapshot for one request.
    #[must_use]
    pub fn new(
        request_id: impl Into<String>,
        subscription_id: Option<String>,
        entries: Vec<WorkspaceDescriptor>,
        empty_projects: Vec<ProjectDescriptor>,
    ) -> Self {
        Self {
            payload: FetchWorkspacesPayload {
                request_id: request_id.into(),
                subscription_id,
                entries,
                empty_projects,
                page_info: PageInfo::empty(),
                sync: None,
            },
        }
    }

    /// Builds a snapshot with no workspace entries.
    #[must_use]
    pub fn empty(
        request_id: impl Into<String>,
        subscription_id: Option<String>,
        empty_projects: Vec<ProjectDescriptor>,
    ) -> Self {
        Self::new(request_id, subscription_id, Vec::new(), empty_projects)
    }
}

/// `archive_workspace_request`: archive one workspace by id, whatever its kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveWorkspaceRequest {
    /// The workspace to archive.
    pub workspace_id: String,
    /// Correlates the answer.
    pub request_id: String,
}

/// `archive_workspace_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveWorkspaceResponse {
    /// The response body.
    pub payload: ArchiveWorkspacePayload,
}

/// The body of an `archive_workspace_response`.
///
/// `archivedAt` and `error` are always present on the wire: one of them is `null`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveWorkspacePayload {
    /// Echo of the request id.
    pub request_id: String,
    /// Echo of the workspace.
    pub workspace_id: String,
    /// When it was archived, or `null` on failure.
    pub archived_at: Option<String>,
    /// Why it failed, or `null`.
    pub error: Option<String>,
    /// Present and `true` only when an undo stopped the archive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canceled: Option<bool>,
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

    fn project(custom_name: Option<&str>) -> ProjectDescriptor {
        ProjectDescriptor {
            project_id: "prj_1".to_string(),
            project_key: None,
            project_display_name: custom_name.unwrap_or("derived-project").to_string(),
            project_custom_name: custom_name.map(ToOwned::to_owned),
            project_custom_icon_revision: None,
            project_icon_revision: None,
            project_root_path: "/tmp/project".to_string(),
            project_kind: WireProjectKind::Git,
            sync_seq: None,
        }
    }

    fn record(title: Option<&str>) -> PersistedWorkspace {
        PersistedWorkspace {
            parent_workspace_id: None,
            workspace_id: "wks_1".to_string(),
            project_id: "prj_1".to_string(),
            cwd: "/tmp/workspace".to_string(),
            kind: PersistedWorkspaceKind::Worktree,
            display_name: "derived-workspace".to_string(),
            title: title.map(ToOwned::to_owned),
            branch: Some("feature/x".to_string()),
            head: None,
            worktree_root: None,
            base_branch: None,
            is_paseo_owned_worktree: false,
            main_repo_root: None,
            worktree_manager_plugin_id: None,
            created_at: "2026-11-27T09:00:00Z".to_string(),
            updated_at: "2026-11-27T10:00:00Z".to_string(),
            archived_at: None,
            auto_archived_change_request_url: None,
            pinned_at: None,
            labels: None,
            metadata: serde_json::Map::new(),
            untrusted_source: None,
            background: false,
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
        assert_eq!(request.include_background, Some(true));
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

    #[test]
    fn workspace_descriptor_resolves_names_and_splits_nulls_from_absent_keys() {
        let descriptor = WorkspaceDescriptor::from_record(
            &record(Some("Custom")),
            &project(Some("Project Name")),
        );
        assert_eq!(descriptor.id, "wks_1");
        assert_eq!(descriptor.name, "Custom");
        assert_eq!(descriptor.title.as_deref(), Some("Custom"));
        assert_eq!(descriptor.project_display_name, "Project Name");
        assert_eq!(
            descriptor.project_custom_name.as_deref(),
            Some("Project Name")
        );
        assert_eq!(descriptor.workspace_kind, WireWorkspaceKind::Worktree);
        assert_eq!(descriptor.workspace_directory, "/tmp/workspace");
        assert_eq!(descriptor.activity_at, None);
        assert_eq!(descriptor.status, WorkspaceBucket::Done);

        let value = serde_json::to_value(&descriptor).unwrap();
        assert_eq!(value["workspaceDirectory"], "/tmp/workspace");
        assert_eq!(value["activityAt"], json!(null));
        assert_eq!(value["statusEnteredAt"], json!(null));
        assert_eq!(value["title"], "Custom");
        assert_eq!(value["scripts"], json!([]));
        // Empty labels and every optional block this daemon does not have are absent.
        for absent in [
            "parentWorkspaceId",
            "setupStatus",
            "worktreeSlug",
            "metadata",
            "internal",
            "background",
            "archivingAt",
            "lastUserMessageAt",
            "diffStat",
            "gitRuntime",
            "githubRuntime",
            "forge",
            "forgeWeb",
            "project",
            "syncSeq",
            "labels",
        ] {
            assert!(
                value.get(absent).is_none(),
                "{absent} must be absent: {value}"
            );
        }

        let derived = WorkspaceDescriptor::from_record(&record(None), &project(None));
        assert_eq!(derived.name, "derived-workspace");
        assert_eq!(derived.title, None);
        let value = serde_json::to_value(&derived).unwrap();
        assert_eq!(value["title"], json!(null));
        assert_eq!(value["projectCustomName"], json!(null));
    }

    #[test]
    fn the_directory_sync_cursor_round_trips_on_the_workspaces_rpcs() {
        let bare = FetchWorkspacesRequest {
            request_id: "ws-3".to_string(),
            ..FetchWorkspacesRequest::default()
        };
        let json = serde_json::to_value(&bare).unwrap();
        assert!(
            json.get("sync").is_none(),
            "sync must be absent, got {json}"
        );

        let raw = json!({
            "requestId": "ws-4",
            "sync": { "generation": "gen-1", "afterSeq": 3 }
        });
        let request: FetchWorkspacesRequest = serde_json::from_value(raw.clone()).unwrap();
        let sync = request.sync.as_ref().expect("sync");
        assert_eq!(sync.generation.as_deref(), Some("gen-1"));
        assert_eq!(sync.after_seq, Some(3));
        assert_eq!(serde_json::to_value(&request).unwrap(), raw);
    }

    #[test]
    fn a_workspaces_response_carries_sync_metadata_only_when_present() {
        let plain = FetchWorkspacesResponse::empty("ws-5", None, Vec::new());
        let json = serde_json::to_value(&plain).unwrap();
        assert!(json["payload"].get("sync").is_none());

        let raw = json!({
            "payload": {
                "requestId": "ws-5",
                "entries": [],
                "emptyProjects": [],
                "pageInfo": { "nextCursor": null, "prevCursor": null, "hasMore": false },
                "sync": { "generation": "gen-1", "headSeq": 0, "mode": "snapshot", "removals": [] }
            }
        });
        let response: FetchWorkspacesResponse = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(
            response.payload.sync.as_ref().map(|sync| sync.head_seq),
            Some(0)
        );
        assert_eq!(serde_json::to_value(&response).unwrap(), raw);
    }

    #[test]
    fn an_archive_request_round_trips() {
        let raw = json!({
            "type": "archive_workspace_request",
            "workspaceId": "wks_1",
            "requestId": "archive-1"
        });
        let request: ArchiveWorkspaceRequest = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(request.workspace_id, "wks_1");
        assert_eq!(request.request_id, "archive-1");
        assert_eq!(
            serde_json::to_value(&request).unwrap()["workspaceId"],
            raw["workspaceId"]
        );
    }

    #[test]
    fn an_archive_response_keeps_both_nullable_fields_on_the_wire() {
        let raw = json!({
            "payload": {
                "requestId": "archive-1",
                "workspaceId": "wks_1",
                "archivedAt": null,
                "error": "Workspace not found: wks_1"
            }
        });
        let response: ArchiveWorkspaceResponse = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(response.payload.archived_at, None);
        assert_eq!(response.payload.canceled, None);
        assert_eq!(serde_json::to_value(&response).unwrap(), raw);
    }

    #[test]
    fn an_archive_response_carries_the_canceled_flag_when_an_undo_won() {
        let raw = json!({
            "payload": {
                "requestId": "archive-1",
                "workspaceId": "wks_1",
                "archivedAt": null,
                "error": "Workspace archive was undone",
                "canceled": true
            }
        });
        let response: ArchiveWorkspaceResponse = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(response.payload.canceled, Some(true));
        assert_eq!(serde_json::to_value(&response).unwrap(), raw);
    }
}
