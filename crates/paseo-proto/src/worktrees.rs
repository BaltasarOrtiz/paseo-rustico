//! The Paseo worktree family: the worktrees this daemon creates, and the records behind them.
//!
//! A Paseo worktree is a git worktree cut under `<repoRoot>/.worktrees/<slug>`, backed by a workspace record of
//! kind `worktree`. The family reads that set, creates one, and archives it. Failures travel in the payload's own
//! `error` (the checkout enum for list and archive, a plain string for create), never as an `rpc_error`.

use serde::{Deserialize, Serialize};

use crate::checkout::CheckoutError;
use crate::workspaces::WorkspaceDescriptor;

/// `paseo_worktree_list_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaseoWorktreeListRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The directory to resolve the repository from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The repository root, when the caller already knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_root: Option<String>,
}

/// One Paseo worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaseoWorktree {
    /// Where it lives.
    pub worktree_path: String,
    /// When its directory was created, RFC-3339.
    pub created_at: String,
    /// Its branch, `None` when detached.
    pub branch_name: Option<String>,
    /// The commit it has checked out.
    pub head: Option<String>,
}

/// `paseo_worktree_list_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaseoWorktreeListResponse {
    /// The response body.
    pub payload: PaseoWorktreeListPayload,
}

/// The body of a `paseo_worktree_list_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaseoWorktreeListPayload {
    /// The worktrees this daemon created under the repository's `.worktrees` directory.
    pub worktrees: Vec<PaseoWorktree>,
    /// Why the list could not be produced.
    pub error: Option<CheckoutError>,
    /// Echo of the request id.
    pub request_id: String,
}

/// `paseo_worktree_archive_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaseoWorktreeArchiveRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The worktree directory to archive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    /// The repository root, when the target is named by branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_root: Option<String>,
    /// The branch whose worktree to archive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    /// The exact workspace record to archive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Which records to archive: one, or every one at the directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<ArchiveScope>,
    /// Accepted and ignored, as upstream does since v0.1.97.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete_worktree_from_disk: Option<bool>,
}

/// What an archive covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArchiveScope {
    /// One workspace record.
    Workspace,
    /// Every workspace record at the directory, then the directory itself.
    Worktree,
}

/// `paseo_worktree_archive_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaseoWorktreeArchiveResponse {
    /// The response body.
    pub payload: PaseoWorktreeArchivePayload,
}

/// The body of a `paseo_worktree_archive_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaseoWorktreeArchivePayload {
    /// Whether the archive happened.
    pub success: bool,
    /// The agents archived with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed_agents: Option<Vec<String>>,
    /// Why it did not happen.
    pub error: Option<CheckoutError>,
    /// Echo of the request id.
    pub request_id: String,
}

/// `create_paseo_worktree_request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatePaseoWorktreeRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The workspace or checkout the worktree is cut from.
    pub cwd: String,
    /// The project to attach the new workspace to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// The name to use for the directory and the branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_slug: Option<String>,
    /// Free text the app uses for naming; accepted and not acted on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_context: Option<String>,
    /// Attachments for the first agent; accepted and not acted on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachments: Option<Vec<serde_json::Value>>,
    /// The first agent to start; accepted and not acted on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_agent_context: Option<serde_json::Value>,
    /// The base ref to cut from; `HEAD` when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_name: Option<String>,
    /// `branch-off` is the only action served; `checkout` is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// A change request to check out; refused with the same action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_source: Option<serde_json::Value>,
    /// The legacy change request input; refused with the same action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_pr_number: Option<u64>,
}

/// `create_paseo_worktree_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreatePaseoWorktreeResponse {
    /// The response body.
    pub payload: CreatePaseoWorktreePayload,
}

/// The body of a `create_paseo_worktree_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatePaseoWorktreePayload {
    /// The workspace record the new worktree backs, or none.
    pub workspace: Option<WorkspaceDescriptor>,
    /// Why the worktree was not created.
    pub error: Option<String>,
    /// A stable code for the failure: `UNSUPPORTED`, `INVALID_NAME`, `NOT_ALLOWED`, `UNKNOWN`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    /// The setup terminal, which this daemon never starts.
    pub setup_terminal_id: Option<String>,
    /// Why setup was skipped, when it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_skipped_reason: Option<String>,
    /// Echo of the request id.
    pub request_id: String,
}
