//! The Paseo worktree family.
//!
//! A Paseo worktree is a git worktree cut under `<repoRoot>/.worktrees/<slug>` and backed by a workspace record
//! of kind `worktree`. The family reads that set, creates one from the current branch, and archives it. Only
//! those two git verbs exist here: `worktree add` and `worktree remove`, and both are confined to the
//! repository's own `.worktrees` directory.

use std::path::{Path, PathBuf};

use paseo_model::workspace::Workspace;
use paseo_proto::checkout::{CheckoutError, CheckoutErrorCode};
use paseo_proto::session::{KnownMessage, SessionMessage};
use paseo_proto::worktrees::{
    PaseoWorktree, PaseoWorktreeListPayload, PaseoWorktreeListRequest, PaseoWorktreeListResponse,
};

use crate::checkout_history::{created_at, git_error};
use crate::git::{anchor, Git};
use crate::state::DaemonState;

/// The directory under a repository root that this daemon's worktrees live in.
const WORKTREES_DIR: &str = ".worktrees";

/// Answers one `paseo_worktree_list_request`, or `None` when the message is not one.
pub async fn serve(state: &DaemonState, message: &SessionMessage) -> Option<SessionMessage> {
    let SessionMessage::Known(KnownMessage::PaseoWorktreeListRequest(request)) = message else {
        return None;
    };
    let workspaces = state.workspaces.read().await.clone();
    let answer = list(&workspaces, request).await;
    Some(SessionMessage::Known(
        KnownMessage::PaseoWorktreeListResponse(Box::new(answer)),
    ))
}

/// The answer, with the worktrees this daemon created under the repository's directory.
async fn list(
    workspaces: &[Workspace],
    request: &PaseoWorktreeListRequest,
) -> PaseoWorktreeListResponse {
    let request_id = request.request_id.clone();
    let payload = match collect(workspaces, request).await {
        Ok(worktrees) => PaseoWorktreeListPayload {
            worktrees,
            error: None,
            request_id,
        },
        Err(error) => PaseoWorktreeListPayload {
            worktrees: Vec::new(),
            error: Some(error),
            request_id,
        },
    };
    PaseoWorktreeListResponse { payload }
}

/// Lists the repo's worktrees and keeps the ones under its `.worktrees` directory.
async fn collect(
    workspaces: &[Workspace],
    request: &PaseoWorktreeListRequest,
) -> Result<Vec<PaseoWorktree>, CheckoutError> {
    let Some(requested) = request.repo_root.as_deref().or(request.cwd.as_deref()) else {
        return Err(CheckoutError {
            code: CheckoutErrorCode::Unknown,
            message: "cwd or repoRoot is required".to_string(),
        });
    };
    let anchored = anchor(workspaces, requested).map_err(|error| CheckoutError {
        code: CheckoutErrorCode::NotAllowed,
        message: error.to_string(),
    })?;
    let git = Git::new();
    let root = match git.rev_parse_toplevel(&anchored.cwd).await {
        Ok(root) => main_root(Path::new(&root)),
        Err(error) => return Err(git_error(&git, &anchored.cwd, error).await),
    };
    let listed = match git.worktrees(&root).await {
        Ok(listed) => listed,
        Err(error) => return Err(git_error(&git, &root, error).await),
    };
    let base = root.join(WORKTREES_DIR);
    Ok(listed
        .into_iter()
        .filter(|entry| Path::new(&entry.path).starts_with(&base))
        .map(|entry| PaseoWorktree {
            created_at: created_at(Path::new(&entry.path)),
            worktree_path: entry.path,
            branch_name: entry.branch,
            head: entry.head,
        })
        .collect())
}

/// The repository a worktree belongs to: a linked worktree's own root is inside its main repository's
/// `.worktrees` directory.
fn main_root(root: &Path) -> PathBuf {
    let Some(parent) = root.parent() else {
        return root.to_path_buf();
    };
    if parent.file_name().is_some_and(|name| name == WORKTREES_DIR) {
        if let Some(main) = parent.parent() {
            return main.to_path_buf();
        }
    }
    root.to_path_buf()
}
