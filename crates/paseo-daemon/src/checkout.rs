//! The checkout read path: what a workspace changed.
//!
//! Both checkout requests are answered in the same three steps: the requested `cwd` is anchored to a
//! registered workspace ([`crate::git::anchor`]), git is run as a reader ([`crate::git::Git`]), and
//! the answer is built from what git actually said.
//!
//! Nothing here is an `rpc_error`. A refused `cwd` or a git that could not answer travels in the
//! payload's own `error` field, so the panel stays on screen with a reason instead of losing the
//! request, and a workspace that is not a repository is a report rather than a failure.

use std::path::Path;

use paseo_model::workspace::Workspace;
use paseo_proto::checkout::{
    CheckoutDiffCompare, CheckoutDiffGetPayload, CheckoutDiffGetRequest, CheckoutDiffGetResponse,
    CheckoutDiffMode, CheckoutError, CheckoutErrorCode, CheckoutStatusGit, CheckoutStatusNotGit,
    CheckoutStatusPayload, CheckoutStatusRequest, CheckoutStatusResponse, ParsedDiffFile,
};
use paseo_proto::session::{KnownMessage, SessionMessage};

use crate::forge;
use crate::git::{anchor, Anchor, Git, GitError};
use crate::patch;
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
        Err(GitError::Failed { .. }) => return Ok(not_git(request)),
        Err(error) => return Err(unknown(error)),
    };

    // `isDirty` is required by the schema, so a status read that fails leaves nothing to say.
    let status = git.status_porcelain(&anchor.cwd).await.map_err(unknown)?;
    // The rest are nullable on the wire: a question git cannot answer is null, never a guess.
    let current_branch = git.current_branch(&anchor.cwd).await.ok().flatten();
    let remote_url = git.remote_url(&anchor.cwd, "origin").await.ok().flatten();
    let forge_web = remote_url.as_deref().and_then(forge::forge_web);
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
        // Present only when origin parses to a web host.
        forge_web,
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

/// Answers one `checkout.diff.get.request`.
pub async fn diff(state: &DaemonState, request: &CheckoutDiffGetRequest) -> SessionMessage {
    let (files, error, too_large) = comparison(state, &request.cwd, &request.compare).await;
    let payload = diff_payload(request, files, error, too_large);
    SessionMessage::Known(KnownMessage::CheckoutDiffGetResponse(Box::new(
        CheckoutDiffGetResponse { payload },
    )))
}

/// Walks the comparison and returns its files, plus whether a cap cut the answer short.
pub async fn comparison(
    state: &DaemonState,
    cwd: &str,
    compare: &CheckoutDiffCompare,
) -> (Vec<ParsedDiffFile>, Option<CheckoutError>, Option<bool>) {
    // The runner keeps the whole patch at the total cap, so a generated directory cannot make the
    // daemon buffer whatever it holds.
    let git = Git::default().with_stdout_limit(patch::TOTAL_CAP);
    let workspaces = state.workspaces.read().await.clone();
    match diff_files(&git, &workspaces, cwd, compare).await {
        Ok((files, too_large)) => (files, None, too_large),
        // Every failure is the payload's own field, never an `rpc_error`.
        Err(error) => (Vec::new(), Some(error), None),
    }
}

async fn diff_files(
    git: &Git,
    workspaces: &[Workspace],
    cwd: &str,
    compare: &CheckoutDiffCompare,
) -> Result<(Vec<ParsedDiffFile>, Option<bool>), CheckoutError> {
    let anchor = anchor(workspaces, cwd).map_err(unknown)?;
    let ignore_whitespace = compare.ignore_whitespace.unwrap_or(false);
    let target = comparison_target(git, &anchor, compare).await?;
    let patch = match git
        .diff(&anchor.cwd, target.as_deref(), ignore_whitespace)
        .await
    {
        Ok(patch) => patch,
        Err(error) => return Err(failed(git, &anchor.cwd, error).await),
    };
    let parsed = patch::parse(&patch.text, patch.truncated);
    Ok((parsed.files, parsed.too_large.then_some(true)))
}

/// What the requested comparison compares against, or why it cannot be asked for.
async fn comparison_target(
    git: &Git,
    anchor: &Anchor,
    compare: &CheckoutDiffCompare,
) -> Result<Option<String>, CheckoutError> {
    match compare.mode {
        // The panel's default view: index and working tree against the last commit.
        CheckoutDiffMode::Uncommitted => Ok(Some("HEAD".to_string())),
        CheckoutDiffMode::Base => {
            let base = compare
                .base_ref
                .clone()
                .or_else(|| anchor.base_branch.clone());
            let Some(base) = base else {
                return Err(CheckoutError {
                    code: CheckoutErrorCode::Unknown,
                    message: "the request named no base ref and the workspace has no base branch"
                        .to_string(),
                });
            };
            // A ref is never an option, and git would read a leading dash as one.
            if base.trim().is_empty() || base.starts_with('-') {
                return Err(ref_not_found(&base));
            }
            if !git
                .ref_resolves(&anchor.cwd, &base)
                .await
                .map_err(unknown)?
            {
                return Err(ref_not_found(&base));
            }
            Ok(Some(base))
        }
        // Its meaning upstream is not established by the schemas, and this daemon does not guess.
        CheckoutDiffMode::All => Err(CheckoutError {
            // The payload's four codes have no better word for "not answered here".
            code: CheckoutErrorCode::NotAllowed,
            message: "the all comparison is not implemented yet".to_string(),
        }),
    }
}

/// The body of one diff response.
fn diff_payload(
    request: &CheckoutDiffGetRequest,
    files: Vec<ParsedDiffFile>,
    error: Option<CheckoutError>,
    too_large: Option<bool>,
) -> CheckoutDiffGetPayload {
    CheckoutDiffGetPayload {
        cwd: request.cwd.clone(),
        files,
        error,
        diff_too_large: too_large,
        request_id: request.request_id.clone(),
    }
}

/// The payload error for a base ref that does not resolve.
fn ref_not_found(base: &str) -> CheckoutError {
    CheckoutError {
        code: CheckoutErrorCode::Unknown,
        message: format!("{base} does not resolve to a commit"),
    }
}

/// The payload error for a git that failed.
///
/// Only one of its answers has a name of its own, and it is asked for rather than read out of the
/// message: whether there is a repository at all is a question git answers with an exit code.
pub(crate) async fn failed(git: &Git, cwd: &Path, error: GitError) -> CheckoutError {
    if let GitError::Failed { stderr, .. } = &error {
        if matches!(
            git.rev_parse_toplevel(cwd).await,
            Err(GitError::Failed { .. })
        ) {
            return CheckoutError {
                code: CheckoutErrorCode::NotGitRepo,
                message: stderr.clone(),
            };
        }
    }
    unknown(error)
}

/// The payload error for anything that is not one of the named codes.
pub(crate) fn unknown(reason: impl std::fmt::Display) -> CheckoutError {
    CheckoutError {
        code: CheckoutErrorCode::Unknown,
        message: reason.to_string(),
    }
}
