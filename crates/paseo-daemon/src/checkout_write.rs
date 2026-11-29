//! The git writes that change the checked-out tree: commit, switch branch, discard changes.
//!
//! Each request is anchored to a registered workspace first ([`crate::git::anchor`]), then its git
//! command runs under [`DaemonState::git_write`], so two tree writes never race on one work tree.
//! Worktree creation and archiving keep their own lock. A refusal or a failed git travels in the
//! payload's own `error`, never as an `rpc_error`.

use std::path::{Component, Path};
use std::sync::Arc;

use paseo_model::workspace::Workspace;
use paseo_proto::checkout::{CheckoutError, CheckoutErrorCode};
use paseo_proto::checkout_write::{
    BranchSource, CheckoutCommitRequest, CheckoutCommitResponse, CheckoutCommitResponsePayload,
    CheckoutDiscardChangesRequest, CheckoutDiscardChangesResponse,
    CheckoutDiscardChangesResponsePayload, CheckoutSwitchBranchRequest,
    CheckoutSwitchBranchResponse, CheckoutSwitchBranchResponsePayload,
};
use paseo_proto::project::ProjectDescriptor;
use paseo_proto::session::{KnownMessage, SessionMessage};
use paseo_proto::workspaces::{WorkspaceDescriptor, WorkspaceUpdate, WorkspaceUpdatePayload};

use crate::checkout::{failed, unknown};
use crate::checkout_history::safe_ref;
use crate::git::{anchor, Anchor, Git, GitError};
use crate::state::DaemonState;

/// The message a commit gets when the request names none.
const FALLBACK_MESSAGE: &str = "Update files";
/// What a working-tree path outside the workspace is told.
const OUTSIDE_WORKSPACE: &str = "The path is outside the workspace";
/// Why a switch is refused while the tree holds changes.
const DIRTY_TREE: &str =
    "Working directory has uncommitted changes. Commit or stash before switching branches.";
/// The directory git keeps its own state in, which no discarded path may name.
const GIT_DIR: &str = ".git";

/// What a git write answered, and the notices it earned.
pub struct Outcome {
    /// The correlated answer.
    pub answer: SessionMessage,
    /// Messages to send right after the answer, in the order they must arrive.
    pub notices: Vec<SessionMessage>,
}

/// Answers the three tree writes this module serves, or `None` when the message is not one.
pub async fn serve(state: &Arc<DaemonState>, message: &SessionMessage) -> Option<Outcome> {
    match message {
        SessionMessage::Known(KnownMessage::CheckoutCommitRequest(request)) => {
            Some(commit(state, request).await)
        }
        SessionMessage::Known(KnownMessage::CheckoutSwitchBranchRequest(request)) => {
            Some(switch(state, request).await)
        }
        SessionMessage::Known(KnownMessage::CheckoutDiscardChangesRequest(request)) => {
            Some(discard(state, request).await)
        }
        _ => None,
    }
}

/// The requested `cwd`, proven to be inside a registered workspace.
async fn anchored(state: &DaemonState, cwd: &str) -> Result<Anchor, CheckoutError> {
    // The clone is what the anchoring reads, so the guard is gone before anything writes.
    let workspaces = state.workspaces.read().await.clone();
    anchor(&workspaces, cwd).map_err(|error| CheckoutError {
        code: CheckoutErrorCode::NotAllowed,
        message: error.to_string(),
    })
}

/// A git failure as the payload's error, saying `NOT_GIT_REPO` when there is no repository.
async fn tried<T, F>(
    git: &Git,
    root: &Path,
    call: std::pin::Pin<Box<F>>,
) -> Result<T, CheckoutError>
where
    F: std::future::Future<Output = Result<T, GitError>>,
{
    match call.await {
        Ok(value) => Ok(value),
        Err(error) => Err(failed(git, root, error).await),
    }
}

/// The paths a discard may touch: relative, inside the workspace, never git's own directory.
fn guarded_paths(paths: &[String]) -> Result<Vec<&str>, CheckoutError> {
    let mut guarded = Vec::with_capacity(paths.len());
    for path in paths {
        let refused = path.is_empty()
            || Path::new(path).is_absolute()
            || Path::new(path)
                .components()
                .any(|component| match component {
                    Component::Normal(name) => name.to_string_lossy().eq_ignore_ascii_case(GIT_DIR),
                    Component::CurDir => false,
                    _ => true,
                });
        if refused {
            return Err(CheckoutError {
                code: CheckoutErrorCode::NotAllowed,
                message: OUTSIDE_WORKSPACE.to_string(),
            });
        }
        guarded.push(path.as_str());
    }
    Ok(guarded)
}

// ------------------------------------------------------------------ commit

/// Answers one `checkout_commit_request`.
async fn commit(state: &DaemonState, request: &CheckoutCommitRequest) -> Outcome {
    let message = request
        .message
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .unwrap_or(FALLBACK_MESSAGE);
    let add_all = request.add_all.unwrap_or(true);
    let outcome = match anchored(state, &request.cwd).await {
        Ok(anchor) => {
            let serial = state.git_write.lock().await;
            let outcome = run_commit(&Git::new(), &anchor.cwd, add_all, message).await;
            drop(serial);
            outcome
        }
        Err(error) => Err(error),
    };
    let payload = CheckoutCommitResponsePayload {
        cwd: request.cwd.clone(),
        success: outcome.is_ok(),
        error: outcome.err(),
        request_id: request.request_id.clone(),
    };
    Outcome {
        answer: SessionMessage::Known(KnownMessage::CheckoutCommitResponse(
            CheckoutCommitResponse { payload },
        )),
        notices: Vec::new(),
    }
}

/// Stages everything when asked to, then commits the staged tree.
async fn run_commit(
    git: &Git,
    root: &Path,
    add_all: bool,
    message: &str,
) -> Result<(), CheckoutError> {
    if add_all {
        tried(git, root, Box::pin(git.add_all(root))).await?;
    }
    tried(git, root, Box::pin(git.commit(root, message))).await
}

// ------------------------------------------------------------------ switch

/// Where the branch a switch names comes from.
enum Origin {
    /// A branch this checkout already has.
    Local,
    /// A remote-tracking branch, named by its remote.
    Remote(String),
}

/// Answers one `checkout_switch_branch_request`.
async fn switch(state: &DaemonState, request: &CheckoutSwitchBranchRequest) -> Outcome {
    let outcome = switch_branch(state, request).await;
    let success = outcome.is_ok();
    let payload = CheckoutSwitchBranchResponsePayload {
        cwd: request.cwd.clone(),
        success,
        branch: request.branch.clone(),
        source: outcome.as_ref().ok().copied(),
        error: outcome.err(),
        request_id: request.request_id.clone(),
    };
    let notices = if success {
        switch_notice(state, &request.cwd)
            .await
            .into_iter()
            .collect()
    } else {
        Vec::new()
    };
    Outcome {
        answer: SessionMessage::Known(KnownMessage::CheckoutSwitchBranchResponse(
            CheckoutSwitchBranchResponse { payload },
        )),
        notices,
    }
}

/// Validates the branch, anchors the request, and runs the one checkout it needs.
async fn switch_branch(
    state: &DaemonState,
    request: &CheckoutSwitchBranchRequest,
) -> Result<BranchSource, CheckoutError> {
    if let Err(message) = safe_ref(&request.branch, "branch") {
        return Err(unknown(message));
    }
    let anchor = anchored(state, &request.cwd).await?;
    let serial = state.git_write.lock().await;
    let outcome = run_switch(&Git::new(), &anchor.cwd, &request.branch).await;
    drop(serial);
    outcome
}

/// Refuses a branch that exists nowhere or a dirty tree, and checks out what it found.
async fn run_switch(git: &Git, root: &Path, branch: &str) -> Result<BranchSource, CheckoutError> {
    let local = tried(
        git,
        root,
        Box::pin(git.ref_resolves(root, &format!("refs/heads/{branch}"))),
    )
    .await?;
    let origin = if local {
        Origin::Local
    } else {
        match remote_tracking(git, root, branch).await? {
            Some(remote) => Origin::Remote(remote),
            None => return Err(unknown(format!("Branch not found: {branch}"))),
        }
    };
    let status = tried(git, root, Box::pin(git.status_porcelain(root))).await?;
    if !status.trim().is_empty() {
        return Err(unknown(DIRTY_TREE));
    }
    let current = tried(git, root, Box::pin(git.current_branch(root))).await?;
    match origin {
        // Nothing to run: the branch is already the one this tree is on.
        Origin::Local if current.as_deref() == Some(branch) => Ok(BranchSource::Local),
        Origin::Local => {
            tried(git, root, Box::pin(git.checkout(root, branch))).await?;
            Ok(BranchSource::Local)
        }
        Origin::Remote(remote) => {
            let tracked = format!("{remote}/{branch}");
            tried(
                git,
                root,
                Box::pin(git.checkout_new_tracking(root, branch, &tracked)),
            )
            .await?;
            Ok(BranchSource::Remote)
        }
    }
}

/// The remote with a remote-tracking branch of this name, `origin` first.
async fn remote_tracking(
    git: &Git,
    root: &Path,
    branch: &str,
) -> Result<Option<String>, CheckoutError> {
    let origin = format!("refs/remotes/origin/{branch}");
    if tried(git, root, Box::pin(git.ref_resolves(root, &origin))).await? {
        return Ok(Some("origin".to_string()));
    }
    let refs = tried(git, root, Box::pin(git.branch_refs(root))).await?;
    Ok(refs.into_iter().find_map(|found| {
        let rest = found.refname.strip_prefix("refs/remotes/")?;
        let (remote, named) = rest.split_once('/')?;
        (named == branch).then(|| remote.to_string())
    }))
}

/// The workspace update that tells the asker where its workspace stands now.
async fn switch_notice(state: &DaemonState, cwd: &str) -> Option<SessionMessage> {
    let canonical = std::fs::canonicalize(cwd).ok()?;
    let workspaces = state.workspaces.read().await.clone();
    let record = covering(&workspaces, &canonical)?;
    let projects = state.projects.read().await.clone();
    let project = projects
        .iter()
        .find(|project| project.project_id == record.project_id)?;
    let descriptor = WorkspaceDescriptor::from_record(record, &ProjectDescriptor::from(project));
    Some(SessionMessage::Known(KnownMessage::WorkspaceUpdate(
        Box::new(WorkspaceUpdate {
            payload: WorkspaceUpdatePayload::Upsert {
                workspace: Box::new(descriptor),
                subscription_id: None,
            },
        }),
    )))
}

/// The registered workspace whose directory holds `cwd`, the most specific one.
fn covering<'a>(workspaces: &'a [Workspace], cwd: &Path) -> Option<&'a Workspace> {
    workspaces
        .iter()
        .filter_map(|workspace| {
            let roots =
                std::iter::once(workspace.cwd.as_str()).chain(workspace.worktree_root.as_deref());
            let depth = roots
                .filter_map(|root| std::fs::canonicalize(root).ok())
                .filter(|root| cwd.starts_with(root))
                .map(|root| root.components().count())
                .max()?;
            Some((depth, workspace))
        })
        .max_by_key(|(depth, _)| *depth)
        .map(|(_, workspace)| workspace)
}

// ------------------------------------------------------------------ discard

/// Answers one `checkout.discard_changes_request`.
async fn discard(state: &DaemonState, request: &CheckoutDiscardChangesRequest) -> Outcome {
    let outcome = discard_paths(state, request).await;
    let payload = CheckoutDiscardChangesResponsePayload {
        cwd: request.cwd.clone(),
        success: outcome.is_ok(),
        error: outcome.err(),
        request_id: request.request_id.clone(),
    };
    Outcome {
        answer: SessionMessage::Known(KnownMessage::CheckoutDiscardChangesResponse(
            CheckoutDiscardChangesResponse { payload },
        )),
        notices: Vec::new(),
    }
}

/// Restores the named paths in the anchored root; an empty list touches nothing.
async fn discard_paths(
    state: &DaemonState,
    request: &CheckoutDiscardChangesRequest,
) -> Result<(), CheckoutError> {
    let anchor = anchored(state, &request.cwd).await?;
    let paths = guarded_paths(&request.paths)?;
    if paths.is_empty() {
        return Ok(());
    }
    let git = Git::new();
    let root = anchor.cwd.as_path();
    let serial = state.git_write.lock().await;
    let outcome = run_discard(&git, root, &paths).await;
    drop(serial);
    outcome
}

/// The upstream sequence: unstage, classify what is left, then restore and clean.
async fn run_discard(git: &Git, root: &Path, paths: &[&str]) -> Result<(), CheckoutError> {
    match git.reset_paths(root, paths).await {
        Ok(()) => {}
        // An unborn head has no commit to reset to, so the index is rewritten instead.
        Err(GitError::Failed { .. }) => {
            tried(git, root, Box::pin(git.rm_cached(root, paths))).await?;
        }
        Err(error) => return Err(failed(git, root, error).await),
    }
    let status = tried(git, root, Box::pin(git.status_paths(root, paths))).await?;
    let (tracked, untracked) = classified(&status);
    if !tracked.is_empty() {
        tried(git, root, Box::pin(git.checkout_paths(root, &tracked))).await?;
    }
    if !untracked.is_empty() {
        tried(git, root, Box::pin(git.clean_paths(root, &untracked))).await?;
    }
    Ok(())
}

/// Splits porcelain status records into tracked paths and untracked ones.
fn classified(status: &str) -> (Vec<&str>, Vec<&str>) {
    let mut tokens = status.split('\0');
    let mut tracked = Vec::new();
    let mut untracked = Vec::new();
    while let Some(record) = tokens.next() {
        if record.len() < 3 {
            continue;
        }
        let (state, rest) = record.split_at(2);
        let Some(path) = rest.strip_prefix(' ') else {
            continue;
        };
        if state.starts_with('R') || state.starts_with('C') {
            // A rename or copy record carries the source path as the next token.
            tokens.next();
        }
        if state == "??" {
            untracked.push(path);
        } else {
            tracked.push(path);
        }
    }
    (tracked, untracked)
}
