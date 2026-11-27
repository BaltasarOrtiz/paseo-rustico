//! Workspaces.
//!
//! A workspace is a working context inside a project. Two workspaces may share one directory,
//! which is why `workspaceId` is opaque and is never parsed back into a path.

use serde::{Deserialize, Serialize};

/// Whether a workspace is live or archived.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkspaceState {
    /// Open and usable.
    #[default]
    Active,
    /// Archived. Reversible.
    Archived,
}

/// The bucket a workspace falls into for sorting and badges.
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

/// A workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    /// Opaque identifier. Never derived from, or parsed into, a path.
    pub id: String,
    /// Owning project.
    pub project_id: String,
    /// The daemon this workspace lives on.
    pub server_id: String,
    /// Absolute working directory. Shared with other workspaces is legal.
    pub cwd: String,
    /// Display title.
    pub title: String,
    /// Pinned to the top of the list.
    #[serde(default)]
    pub pinned: bool,
    /// Explicitly marked unread.
    #[serde(default)]
    pub unread: bool,
    /// Active or archived.
    #[serde(default)]
    pub state: WorkspaceState,
    /// Branch this workspace compares against, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    /// Labels attached to this workspace.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    /// Creation timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    /// Last change timestamp.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

impl Workspace {
    /// Creates an active workspace.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        project_id: impl Into<String>,
        server_id: impl Into<String>,
        cwd: impl Into<String>,
        title: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            project_id: project_id.into(),
            server_id: server_id.into(),
            cwd: cwd.into(),
            title: title.into(),
            pinned: false,
            unread: false,
            state: WorkspaceState::Active,
            base_branch: None,
            labels: Vec::new(),
            created_at: None,
            updated_at: None,
        }
    }
}
