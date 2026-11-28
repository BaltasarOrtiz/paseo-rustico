//! The checkout read path: what a workspace changed.
//!
//! Both checkout requests are answered in the same three steps: the requested `cwd` is anchored to a
//! registered workspace ([`crate::git::anchor`]), git is run as a reader ([`crate::git::Git`]), and
//! the answer is built from what git actually said.
//!
//! Nothing here is an `rpc_error`. A refused `cwd` or a git that could not answer travels in the
//! payload's own `error` field, so the panel stays on screen with a reason instead of losing the
//! request, and a workspace that is not a repository is a report rather than a failure.

use paseo_model::workspace::Workspace;
use paseo_proto::checkout::{
    CheckoutError, CheckoutErrorCode, CheckoutStatusGit, CheckoutStatusNotGit,
    CheckoutStatusPayload, CheckoutStatusRequest, CheckoutStatusResponse,
};
use paseo_proto::session::{KnownMessage, SessionMessage};

use crate::git::{anchor, Git};
use crate::state::DaemonState;

/// Answers one `checkout_status_request`.
pub async fn status(state: &DaemonState, request: &CheckoutStatusRequest) -> SessionMessage {
    let git = Git::default();
    let workspaces = state.workspaces.read().await.clone();
    let payload = match status_payload(&git, &workspaces, request).await {
        Ok(payload) => payload,
        // A refused directory or a git that failed is reported, not thrown.
        Err(error) => CheckoutStatusPayload::NotGit(CheckoutStatusNotGit::new(
            request.cwd.clone(),
            request.request_id.clone(),
            Some(error),
        )),
    };
    SessionMessage::Known(KnownMessage::CheckoutStatusResponse(Box::new(
        CheckoutStatusResponse { payload },
    )))
}

/// Builds the status report, or the error that replaces it.
async fn status_payload(
    git: &Git,
    workspaces: &[Workspace],
    request: &CheckoutStatusRequest,
) -> Result<CheckoutStatusPayload, CheckoutError> {
    let anchor = anchor(workspaces, &request.cwd).map_err(unknown)?;

    let repo_root = match git.rev_parse_toplevel(&anchor.cwd).await {
        Ok(repo_root) => repo_root,
        // Git could not name a top level, so this workspace is not inside a work tree.
        Err(crate::git::GitError::Failed { .. }) => return Ok(not_git(request)),
        Err(error) => return Err(unknown(error)),
    };

    // `isDirty` is required by the schema, so a status read that fails leaves nothing to say.
    let status = git.status_porcelain(&anchor.cwd).await.map_err(unknown)?;
    // The rest are nullable on the wire: a question git cannot answer is null, never a guess.
    let current_branch = git.current_branch(&anchor.cwd).await.ok().flatten();
    let remote_url = git.remote_url(&anchor.cwd, "origin").await.ok().flatten();
    let ahead_behind = git.ahead_behind(&anchor.cwd).await.ok().flatten();

    Ok(CheckoutStatusPayload::Git(CheckoutStatusGit {
        cwd: request.cwd.clone(),
        request_id: request.request_id.clone(),
        error: None,
        is_git: true,
        // This daemon never creates a worktree, so it never reports one as Paseo's.
        is_paseo_owned_worktree: false,
        repo_root,
        current_branch,
        is_dirty: !status.trim().is_empty(),
        base_ref: anchor.base_branch,
        ahead_behind,
        ahead_of_origin: ahead_behind.map(|counts| counts.ahead),
        behind_of_origin: ahead_behind.map(|counts| counts.behind),
        has_remote: remote_url.is_some(),
        remote_url,
    }))
}

/// The report for a workspace that is not inside a git repository.
fn not_git(request: &CheckoutStatusRequest) -> CheckoutStatusPayload {
    CheckoutStatusPayload::NotGit(CheckoutStatusNotGit::new(
        request.cwd.clone(),
        request.request_id.clone(),
        None,
    ))
}

/// The payload error for anything that is not one of the named codes.
fn unknown(reason: impl std::fmt::Display) -> CheckoutError {
    CheckoutError {
        code: CheckoutErrorCode::Unknown,
        message: reason.to_string(),
    }
}
