//! Workspaces.
//!
//! A workspace is a working context inside a project. Two workspaces may share one directory,
//! which is why the id is opaque and is never parsed back into a path.
//!
//! [`Workspace`] is the persisted domain record: it mirrors upstream `PersistedWorkspaceRecord`
//! so a `PASEO_HOME` can move between the two implementations without rewriting
//! `<home>/projects/workspaces.json`.
//!
//! `title` is the user-set override; `display_name` is the derived name. `branch` and
//! `worktree_root` are placement metadata, not identity.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The bucket a workspace falls into for sorting and badges.
///
/// Wire-level status; not part of the persisted record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceBucket {
    /// An agent is waiting for the user.
    NeedsInput,
    /// The last run failed.
    Failed,
    /// An agent is working.
    Running,
    /// Something needs attention but is not blocking.
    Attention,
    /// Everything finished.
    Done,
}

/// The kind of checkout backing a workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspaceKind {
    /// A plain checkout of the project repository.
    #[serde(rename = "local_checkout")]
    LocalCheckout,
    /// A linked git worktree.
    #[serde(rename = "worktree")]
    Worktree,
    /// A plain directory, not a git checkout.
    #[serde(rename = "directory")]
    Directory,
}

/// Where an untrusted workspace came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UntrustedWorkspaceSource {
    /// Always a change request today.
    pub kind: UntrustedWorkspaceSourceKind,
    /// The forge hosting the change request.
    pub forge: String,
    /// The change request number.
    pub number: u32,
    /// The repository the change request head comes from.
    pub head_repository: String,
}

/// The kind of untrusted source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UntrustedWorkspaceSourceKind {
    /// A pull or merge request.
    #[serde(rename = "change_request")]
    ChangeRequest,
}

/// A workspace, as upstream persists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    /// Parent workspace, when this one was created from another.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_workspace_id: Option<String>,
    /// Opaque identifier. Never derived from, or parsed into, a path.
    pub workspace_id: String,
    /// Owning project.
    pub project_id: String,
    /// Absolute working directory. Shared with other workspaces is legal.
    pub cwd: String,
    /// Whether this is a checkout, a worktree or a plain directory.
    pub kind: WorkspaceKind,
    /// Derived display name.
    pub display_name: String,
    /// User-set title overriding [`Workspace::display_name`]; `None` means "use the derived name".
    #[serde(default)]
    pub title: Option<String>,
    /// The worktree's git branch; `None` for directories and plain checkouts.
    #[serde(default)]
    pub branch: Option<String>,
    /// The checkout head, when recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// Exact checkout or worktree root backing `cwd`.
    #[serde(default)]
    pub worktree_root: Option<String>,
    /// The base branch preserved across worktree deletion and restore.
    #[serde(default)]
    pub base_branch: Option<String>,
    /// Whether Paseo owns the worktree.
    #[serde(default)]
    pub is_paseo_owned_worktree: bool,
    /// The main repository root for a linked worktree.
    #[serde(default)]
    pub main_repo_root: Option<String>,
    /// The plugin that manages this worktree, when one does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_manager_plugin_id: Option<String>,
    /// Creation timestamp, ISO-8601 with an offset.
    pub created_at: String,
    /// Last change timestamp, ISO-8601 with an offset.
    pub updated_at: String,
    /// When the workspace was archived; archived workspaces stay in the registry.
    pub archived_at: Option<String>,
    /// The merged change request whose automatic archive was consumed.
    #[serde(default)]
    pub auto_archived_change_request_url: Option<String>,
    /// When the workspace was pinned.
    #[serde(default)]
    pub pinned_at: Option<String>,
    /// Labels attached to this workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    /// Plugin-owned data. Paseo stores it and never reads a key.
    #[serde(default)]
    pub metadata: Map<String, Value>,
    /// The untrusted source this workspace was created from, when it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub untrusted_source: Option<UntrustedWorkspaceSource>,
    /// Public discovery visibility.
    #[serde(default)]
    pub background: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One upstream record with every field from `PersistedWorkspaceRecordSchema`.
    const UPSTREAM_RECORD: &str = r#"{
  "parentWorkspaceId": "wks_parent",
  "workspaceId": "wks_1",
  "projectId": "prj_1",
  "cwd": "H:/GitHub Projects/paseo-rustico/.worktrees/feature",
  "kind": "worktree",
  "displayName": "feature",
  "title": null,
  "branch": "feature/login",
  "head": "abc123",
  "worktreeRoot": null,
  "baseBranch": null,
  "isPaseoOwnedWorktree": false,
  "mainRepoRoot": null,
  "worktreeManagerPluginId": "plugin.worktrees",
  "createdAt": "2026-11-28T00:00:00Z",
  "updatedAt": "2026-11-28T01:00:00Z",
  "archivedAt": null,
  "autoArchivedChangeRequestUrl": null,
  "pinnedAt": null,
  "labels": ["paseo.important"],
  "metadata": {},
  "untrustedSource": {
    "kind": "change_request",
    "forge": "github",
    "number": 42,
    "headRepository": "owner/repo"
  },
  "background": false
}"#;

    #[test]
    fn reads_an_upstream_workspace_record() {
        let workspace: Workspace = serde_json::from_str(UPSTREAM_RECORD).unwrap();

        assert_eq!(workspace.parent_workspace_id.as_deref(), Some("wks_parent"));
        assert_eq!(workspace.workspace_id, "wks_1");
        assert_eq!(workspace.project_id, "prj_1");
        assert_eq!(
            workspace.cwd,
            "H:/GitHub Projects/paseo-rustico/.worktrees/feature"
        );
        assert_eq!(workspace.kind, WorkspaceKind::Worktree);
        assert_eq!(workspace.display_name, "feature");
        assert_eq!(workspace.title, None);
        assert_eq!(workspace.branch.as_deref(), Some("feature/login"));
        assert_eq!(workspace.head.as_deref(), Some("abc123"));
        assert_eq!(workspace.worktree_root, None);
        assert_eq!(workspace.base_branch, None);
        assert!(!workspace.is_paseo_owned_worktree);
        assert_eq!(workspace.main_repo_root, None);
        assert_eq!(
            workspace.worktree_manager_plugin_id.as_deref(),
            Some("plugin.worktrees")
        );
        assert_eq!(workspace.created_at, "2026-11-28T00:00:00Z");
        assert_eq!(workspace.updated_at, "2026-11-28T01:00:00Z");
        assert_eq!(workspace.archived_at, None);
        assert_eq!(workspace.auto_archived_change_request_url, None);
        assert_eq!(workspace.pinned_at, None);
        assert_eq!(workspace.labels, Some(vec!["paseo.important".to_string()]));
        assert!(workspace.metadata.is_empty());

        let untrusted = workspace
            .untrusted_source
            .as_ref()
            .expect("untrustedSource must parse");
        assert_eq!(untrusted.kind, UntrustedWorkspaceSourceKind::ChangeRequest);
        assert_eq!(untrusted.forge, "github");
        assert_eq!(untrusted.number, 42);
        assert_eq!(untrusted.head_repository, "owner/repo");

        assert!(!workspace.background);
    }

    #[test]
    fn writes_nullable_fields_as_null_and_skips_absent_optionals() {
        let minimal = r#"{
  "workspaceId": "wks_2",
  "projectId": "prj_1",
  "cwd": "/tmp/project",
  "kind": "directory",
  "displayName": "project",
  "createdAt": "2026-11-28T00:00:00Z",
  "updatedAt": "2026-11-28T00:00:00Z",
  "archivedAt": null
}"#;
        let workspace: Workspace = serde_json::from_str(minimal).unwrap();
        let value = serde_json::to_value(&workspace).unwrap();

        // Nullable fields are present as null.
        for nullable in [
            "title",
            "branch",
            "worktreeRoot",
            "baseBranch",
            "mainRepoRoot",
            "archivedAt",
            "autoArchivedChangeRequestUrl",
            "pinnedAt",
        ] {
            assert_eq!(value[nullable], serde_json::json!(null), "{nullable}");
        }
        // Optional fields are absent.
        for optional in [
            "parentWorkspaceId",
            "head",
            "worktreeManagerPluginId",
            "labels",
            "untrustedSource",
        ] {
            assert!(value.get(optional).is_none(), "{optional}");
        }
        // Defaulted fields are always written.
        assert_eq!(value["metadata"], serde_json::json!({}));
        assert_eq!(value["background"], serde_json::json!(false));
        assert_eq!(value["isPaseoOwnedWorktree"], serde_json::json!(false));
        assert_eq!(value["kind"], serde_json::json!("directory"));
    }
}
