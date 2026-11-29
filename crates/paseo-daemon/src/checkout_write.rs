//! The git writes that change the checked-out tree: commit, switch branch, discard changes, pull,
//! push and the two merges.
//!
//! Each request is anchored to a registered workspace first ([`crate::git::anchor`]), then its git
//! command runs under [`DaemonState::git_write`], so two tree writes never race on one work tree.
//! Worktree creation and archiving keep their own lock. A refusal or a failed git travels in the
//! payload's own `error`, never as an `rpc_error`.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use paseo_model::workspace::Workspace;
use paseo_proto::checkout::{CheckoutError, CheckoutErrorCode};
use paseo_proto::checkout_write::{
    BranchSource, CheckoutCommitRequest, CheckoutCommitResponse, CheckoutCommitResponsePayload,
    CheckoutDiscardChangesRequest, CheckoutDiscardChangesResponse,
    CheckoutDiscardChangesResponsePayload, CheckoutMergeFromBaseRequest,
    CheckoutMergeFromBaseResponse, CheckoutMergeFromBaseResponsePayload, CheckoutMergeRequest,
    CheckoutMergeResponse, CheckoutMergeResponsePayload, CheckoutPullRequest, CheckoutPullResponse,
    CheckoutPullResponsePayload, CheckoutPushRequest, CheckoutPushResponse,
    CheckoutPushResponsePayload, CheckoutSwitchBranchRequest, CheckoutSwitchBranchResponse,
    CheckoutSwitchBranchResponsePayload, MergeStrategy,
};
use paseo_proto::project::ProjectDescriptor;
use paseo_proto::session::{KnownMessage, SessionMessage};
use paseo_proto::workspaces::{WorkspaceDescriptor, WorkspaceUpdate, WorkspaceUpdatePayload};

use crate::checkout::{failed, unknown};
use crate::checkout_history::safe_ref;
use crate::git::{anchor, Anchor, Git, GitError, Tracking};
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
/// Why a pull cannot name the branch it would fast-forward.
const PULL_NO_BRANCH: &str = "Unable to determine current branch for pull";
/// Why a push cannot name the branch it would publish.
const PUSH_NO_BRANCH: &str = "Unable to determine current branch for push";
/// Why a push has nowhere to go.
const NO_ORIGIN: &str = "Remote 'origin' is not configured.";
/// Why a merge cannot name the branch it acts on.
const MERGE_NO_BRANCH: &str = "Unable to determine current branch for merge";
/// Why a merge has no base to aim at.
const MERGE_NO_BASE: &str = "Base branch is required for merge";
/// Why a branch cannot be merged into itself.
const MERGE_SELF: &str = "Cannot merge a branch into itself";
/// Why a merge is refused before it starts.
const MERGE_DIRTY: &str = "Working directory has uncommitted changes.";
/// Why a merge into a checkout outside the registry is refused.
const MERGE_OUTSIDE: &str = "The base branch is checked out outside every registered workspace";

/// What a git write answered, and the notices it earned.
pub struct Outcome {
    /// The correlated answer.
    pub answer: SessionMessage,
    /// Messages to send right after the answer, in the order they must arrive.
    pub notices: Vec<SessionMessage>,
}

/// Answers the seven tree writes this module serves, or `None` when the message is not one.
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
        SessionMessage::Known(KnownMessage::CheckoutPullRequest(request)) => {
            Some(pull(state, request).await)
        }
        SessionMessage::Known(KnownMessage::CheckoutPushRequest(request)) => {
            Some(push(state, request).await)
        }
        SessionMessage::Known(KnownMessage::CheckoutMergeRequest(request)) => {
            Some(merge(state, request).await)
        }
        SessionMessage::Known(KnownMessage::CheckoutMergeFromBaseRequest(request)) => {
            Some(merge_from_base(state, request).await)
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

// ------------------------------------------------------------------ pull

/// Answers one `checkout_pull_request`.
async fn pull(state: &DaemonState, request: &CheckoutPullRequest) -> Outcome {
    let outcome = pull_upstream(state, request).await;
    let payload = CheckoutPullResponsePayload {
        cwd: request.cwd.clone(),
        success: outcome.is_ok(),
        error: outcome.err(),
        request_id: request.request_id.clone(),
    };
    Outcome {
        answer: SessionMessage::Known(KnownMessage::CheckoutPullResponse(CheckoutPullResponse {
            payload,
        })),
        notices: Vec::new(),
    }
}

/// Anchors the request, then pulls under the tree lock.
async fn pull_upstream(
    state: &DaemonState,
    request: &CheckoutPullRequest,
) -> Result<(), CheckoutError> {
    let anchor = anchored(state, &request.cwd).await?;
    let serial = state.git_write.lock().await;
    let outcome = run_pull(&Git::new(), &anchor.cwd).await;
    drop(serial);
    outcome
}

/// Refuses a detached head, then pulls; a failed pull is put back before it is reported.
async fn run_pull(git: &Git, root: &Path) -> Result<(), CheckoutError> {
    branch_of(git, root, PULL_NO_BRANCH).await?;
    match git.pull(root).await {
        Ok(()) => Ok(()),
        Err(error) => {
            // A conflicted pull is never left half applied, and it is never a merge conflict.
            revert(git, root).await;
            Err(failed(git, root, error).await)
        }
    }
}

/// Puts back whatever a failed pull left half applied: the merge, or the rebase.
///
/// The git directory is asked for rather than assumed: a linked worktree's `.git` is a file that
/// only points at the real one. When that read fails the checkout's own `.git` is used instead, so
/// the abort is never skipped. The abort's own failure is not the answer; the pull's error is.
async fn revert(git: &Git, root: &Path) {
    let git_dir = git
        .rev_parse_git_dir(root)
        .await
        .unwrap_or_else(|_| root.join(GIT_DIR));
    if git_dir.join("MERGE_HEAD").exists() {
        let _ = git.merge_abort(root).await;
    } else if git_dir.join("rebase-merge").exists() || git_dir.join("rebase-apply").exists() {
        let _ = git.rebase_abort(root).await;
    }
}

// ------------------------------------------------------------------ push

/// Answers one `checkout_push_request`.
async fn push(state: &DaemonState, request: &CheckoutPushRequest) -> Outcome {
    let outcome = push_branch(state, request).await;
    let payload = CheckoutPushResponsePayload {
        cwd: request.cwd.clone(),
        success: outcome.is_ok(),
        error: outcome.err(),
        request_id: request.request_id.clone(),
    };
    Outcome {
        answer: SessionMessage::Known(KnownMessage::CheckoutPushResponse(CheckoutPushResponse {
            payload,
        })),
        notices: Vec::new(),
    }
}

/// Anchors the request, then pushes under the tree lock.
async fn push_branch(
    state: &DaemonState,
    request: &CheckoutPushRequest,
) -> Result<(), CheckoutError> {
    let anchor = anchored(state, &request.cwd).await?;
    let serial = state.git_write.lock().await;
    let outcome = run_push(&Git::new(), &anchor.cwd).await;
    drop(serial);
    outcome
}

/// Refuses a detached head, resolves where the branch goes, and sends it there.
async fn run_push(git: &Git, root: &Path) -> Result<(), CheckoutError> {
    let branch = branch_of(git, root, PUSH_NO_BRANCH).await?;
    let args = push_target(git, root, &branch).await?;
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    tried(git, root, Box::pin(git.push(root, &words))).await
}

/// The arguments after `push`, resolved in upstream's order.
///
/// The branch's upstream first, then the first publish to `origin`. A custom
/// `remote.<name>.push` refspec is not honoured: this daemon pushes the branch under its own name
/// to its upstream, which is what the client's push means.
async fn push_target(git: &Git, root: &Path, branch: &str) -> Result<Vec<String>, CheckoutError> {
    let tracking = tried(git, root, Box::pin(git.tracking(root, branch))).await?;
    let origin = tried(git, root, Box::pin(git.remote_url(root, "origin")))
        .await?
        .is_some();
    if let Some(head) = upstream_head(&tracking) {
        if origin || head == branch {
            return refspec(&tracking.upstream_remote, head);
        }
        return Err(unknown(format!(
            "Push did not send '{branch}' to '{}/{}' because the branch names differ. Push it from a terminal instead.",
            tracking.upstream_remote, head
        )));
    }
    if origin {
        return publish(branch);
    }
    Err(unknown(NO_ORIGIN))
}

/// The remote branch the upstream names, `None` when it is on some other remote.
fn upstream_head(tracking: &Tracking) -> Option<&str> {
    let remote = tracking.upstream_remote.as_str();
    if remote.is_empty() {
        return None;
    }
    let rest = tracking.upstream_ref.strip_prefix(remote)?;
    let head = rest.strip_prefix('/')?;
    (!head.is_empty()).then_some(head)
}

/// The push arguments that send `HEAD` to `refs/heads/<head>` on `remote`, tracking it.
fn refspec(remote: &str, head: &str) -> Result<Vec<String>, CheckoutError> {
    let remote = checked(remote, "remote")?;
    let head = checked(head, "branch")?;
    Ok(vec![
        "-u".to_string(),
        remote,
        format!("HEAD:refs/heads/{head}"),
    ])
}

/// The push arguments of a first publish: the branch goes to `origin` and starts tracking it.
fn publish(branch: &str) -> Result<Vec<String>, CheckoutError> {
    let branch = checked(branch, "branch")?;
    Ok(vec!["-u".to_string(), "origin".to_string(), branch])
}

/// A remote or branch name git may read as a name and never as an option.
fn checked(value: &str, what: &str) -> Result<String, CheckoutError> {
    safe_ref(value, what).map_err(unknown)?;
    Ok(value.to_string())
}

/// The branch a pull or push acts on, refusing a detached head the way upstream does.
async fn branch_of(git: &Git, root: &Path, missing: &str) -> Result<String, CheckoutError> {
    match tried(git, root, Box::pin(git.current_branch(root))).await? {
        Some(branch) if branch != "HEAD" => Ok(branch),
        _ => Err(unknown(missing)),
    }
}

// ------------------------------------------------------------------ merge

/// Answers one `checkout_merge_request`.
async fn merge(state: &DaemonState, request: &CheckoutMergeRequest) -> Outcome {
    let outcome = merge_to_base(state, request).await;
    let payload = CheckoutMergeResponsePayload {
        cwd: request.cwd.clone(),
        success: outcome.is_ok(),
        error: outcome.err(),
        request_id: request.request_id.clone(),
    };
    Outcome {
        answer: SessionMessage::Known(KnownMessage::CheckoutMergeResponse(CheckoutMergeResponse {
            payload,
        })),
        notices: Vec::new(),
    }
}

/// Answers one `checkout_merge_from_base_request`.
async fn merge_from_base(state: &DaemonState, request: &CheckoutMergeFromBaseRequest) -> Outcome {
    let outcome = merge_base_into_current(state, request).await;
    let payload = CheckoutMergeFromBaseResponsePayload {
        cwd: request.cwd.clone(),
        success: outcome.is_ok(),
        error: outcome.err(),
        request_id: request.request_id.clone(),
    };
    Outcome {
        answer: SessionMessage::Known(KnownMessage::CheckoutMergeFromBaseResponse(
            CheckoutMergeFromBaseResponse { payload },
        )),
        notices: Vec::new(),
    }
}

/// Merges the request's branch into its base, in whichever checkout holds that base.
async fn merge_to_base(
    state: &DaemonState,
    request: &CheckoutMergeRequest,
) -> Result<(), CheckoutError> {
    let anchor = anchored(state, &request.cwd).await?;
    let git = Git::new();
    let root = anchor.cwd.clone();
    let checkout = checkout_root(&git, &root, &request.cwd).await?;
    let current = branch_of(&git, &root, MERGE_NO_BRANCH).await?;
    let base = local_name(&base_of(request.base_ref.as_deref(), &anchor)?)?;
    if base == current {
        return Err(unknown(MERGE_SELF));
    }
    if request.require_clean_target == Some(true) {
        ensure_clean(&git, &root).await?;
    }
    let operation = merge_worktree(state, &git, &root, &checkout, &base).await?;
    // The branch goes back only when the merge ran in the checkout the request named.
    let restore = same_path(&operation, &root).then_some(current.as_str());
    let serial = state.git_write.lock().await;
    let outcome =
        run_merge_to_base(&git, &operation, &base, &current, request.strategy, restore).await;
    drop(serial);
    outcome
}

/// Merges the base into the request's branch, in the request's own checkout.
async fn merge_base_into_current(
    state: &DaemonState,
    request: &CheckoutMergeFromBaseRequest,
) -> Result<(), CheckoutError> {
    let anchor = anchored(state, &request.cwd).await?;
    let git = Git::new();
    let root = anchor.cwd.clone();
    let current = branch_of(&git, &root, MERGE_NO_BRANCH).await?;
    let base = base_of(request.base_ref.as_deref(), &anchor)?;
    if request.require_clean_target.unwrap_or(true) {
        ensure_clean(&git, &root).await?;
    }
    let best = furthest_ahead(&git, &root, &base).await?;
    if best == current {
        return Ok(());
    }
    let serial = state.git_write.lock().await;
    let outcome = merge_into(&git, &root, &current, &best).await;
    drop(serial);
    outcome
}

/// Checks the base out, merges into it, and puts the original branch back in a same-checkout run.
async fn run_merge_to_base(
    git: &Git,
    root: &Path,
    base: &str,
    current: &str,
    strategy: Option<MergeStrategy>,
    restore: Option<&str>,
) -> Result<(), CheckoutError> {
    let outcome = checkout_and_merge(git, root, base, current, strategy).await;
    if let Some(branch) = restore {
        // The tree goes back to where the request found it; that failure is not the answer.
        let _ = git.checkout(root, branch).await;
    }
    outcome
}

/// Checks the base out and lands the merge or the one squashed commit on it.
async fn checkout_and_merge(
    git: &Git,
    root: &Path,
    base: &str,
    current: &str,
    strategy: Option<MergeStrategy>,
) -> Result<(), CheckoutError> {
    tried(git, root, Box::pin(git.checkout(root, base))).await?;
    let squash = strategy == Some(MergeStrategy::Squash);
    let merged = if squash {
        git.merge_squash(root, current).await
    } else {
        git.merge(root, current).await
    };
    if let Err(error) = merged {
        let message = format!("Merge conflict while merging {current} into {base}");
        return Err(as_conflict(git, root, error, &message).await);
    }
    if !squash {
        return Ok(());
    }
    let message = format!("Squash merge {current} into {base}");
    tried(git, root, Box::pin(git.commit(root, &message))).await
}

/// Merges `best` into `current` in the anchored root; a conflict is aborted and named.
async fn merge_into(
    git: &Git,
    root: &Path,
    current: &str,
    best: &str,
) -> Result<(), CheckoutError> {
    match git.merge(root, best).await {
        Ok(()) => Ok(()),
        Err(error) => {
            let message = format!(
                "Merge conflict while merging {best} into {current}. Please merge manually."
            );
            Err(as_conflict(git, root, error, &message).await)
        }
    }
}

/// The checkout that holds `base`, or the anchored root when no other checkout does.
async fn merge_worktree(
    state: &DaemonState,
    git: &Git,
    root: &Path,
    checkout: &Path,
    base: &str,
) -> Result<PathBuf, CheckoutError> {
    let found = tried(
        git,
        root,
        Box::pin(git.worktree_path_for_branch(root, base)),
    )
    .await?;
    let Some(path) = found.filter(|path| !same_path(path, checkout)) else {
        return Ok(root.to_path_buf());
    };
    // The base's own checkout is only written through when the registry already covers it.
    let workspaces = state.workspaces.read().await.clone();
    match anchor(&workspaces, &path.to_string_lossy()) {
        Ok(found) => Ok(found.cwd),
        Err(_) => Err(CheckoutError {
            code: CheckoutErrorCode::NotAllowed,
            message: MERGE_OUTSIDE.to_string(),
        }),
    }
}

/// The base ref the request names, falling back to the workspace's recorded one.
fn base_of(requested: Option<&str>, anchor: &Anchor) -> Result<String, CheckoutError> {
    let named = requested.map(str::trim).filter(|value| !value.is_empty());
    let recorded = anchor
        .base_branch
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    named
        .or(recorded)
        .map(ToString::to_string)
        .ok_or_else(|| unknown(MERGE_NO_BASE))
}

/// The local branch a base ref names, refusing a remote that is not `origin`.
fn local_name(base: &str) -> Result<String, CheckoutError> {
    if let Some(rest) = base.strip_prefix("refs/remotes/") {
        return rest
            .strip_prefix("origin/")
            .map(ToString::to_string)
            .ok_or_else(|| {
                unknown(format!(
                    "No local merge target is recorded for base ref {base}"
                ))
            });
    }
    Ok(base
        .strip_prefix("refs/heads/")
        .or_else(|| base.strip_prefix("origin/"))
        .unwrap_or(base)
        .to_string())
}

/// The base ref that is furthest ahead: a qualified one as it is, or the best local or origin ref.
async fn furthest_ahead(git: &Git, root: &Path, base: &str) -> Result<String, CheckoutError> {
    if base.starts_with("refs/heads/") || base.starts_with("refs/remotes/") {
        return if tried(git, root, Box::pin(git.ref_resolves(root, base))).await? {
            Ok(base.to_string())
        } else {
            Err(unknown(base_missing(base)))
        };
    }
    let local = format!("refs/heads/{base}");
    let origin = format!("refs/remotes/origin/{base}");
    let has_local = tried(git, root, Box::pin(git.ref_resolves(root, &local))).await?;
    let has_origin = tried(git, root, Box::pin(git.ref_resolves(root, &origin))).await?;
    match (has_local, has_origin) {
        (true, false) => Ok(base.to_string()),
        (false, true) => Ok(format!("origin/{base}")),
        (true, true) => further(git, root, base).await,
        (false, false) => {
            if tried(git, root, Box::pin(git.ref_resolves(root, base))).await? {
                Ok(base.to_string())
            } else {
                Err(unknown(base_missing(base)))
            }
        }
    }
}

/// The local branch, unless `origin/` is the side with more commits.
async fn further(git: &Git, root: &Path, base: &str) -> Result<String, CheckoutError> {
    let origin = format!("origin/{base}");
    let (local, remote) = tried(
        git,
        root,
        Box::pin(git.count_left_right(root, base, &origin)),
    )
    .await?;
    if remote > local {
        Ok(origin)
    } else {
        Ok(base.to_string())
    }
}

/// The message a base name that resolves nowhere is answered with.
fn base_missing(base: &str) -> String {
    format!("Base ref not found: {base}")
}

/// The repository root behind the anchored directory, or the answer for one that has none.
async fn checkout_root(git: &Git, root: &Path, cwd: &str) -> Result<PathBuf, CheckoutError> {
    match git.rev_parse_toplevel(root).await {
        Ok(toplevel) => Ok(PathBuf::from(toplevel)),
        // Upstream's merge answers this case as a plain unknown, not as `NOT_GIT_REPO`.
        Err(GitError::Failed { .. }) => Err(unknown(format!("Not a git repository: {cwd}"))),
        Err(error) => Err(failed(git, root, error).await),
    }
}

/// Refuses a tree with uncommitted changes.
async fn ensure_clean(git: &Git, root: &Path) -> Result<(), CheckoutError> {
    let status = tried(git, root, Box::pin(git.status_porcelain(root))).await?;
    if status.trim().is_empty() {
        Ok(())
    } else {
        Err(unknown(MERGE_DIRTY))
    }
}

/// Whether two paths name the same directory.
fn same_path(left: &Path, right: &Path) -> bool {
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

/// Whether a failed merge left conflicts behind rather than failing for another reason.
async fn conflicted(git: &Git, root: &Path, error: &GitError) -> bool {
    if says_conflict(error) {
        return true;
    }
    if let Ok(unmerged) = git.unmerged(root).await {
        if !unmerged.trim().is_empty() {
            return true;
        }
    }
    match git.status_porcelain(root).await {
        Ok(status) => status.lines().any(unmerged_state),
        Err(_) => false,
    }
}

/// Whether one porcelain record is an unmerged one.
fn unmerged_state(line: &str) -> bool {
    matches!(
        line.get(..3).unwrap_or_default(),
        "UU " | "AA " | "DD " | "AU " | "UA " | "UD " | "DU "
    )
}

/// Whether git's own text already named the conflict.
fn says_conflict(error: &GitError) -> bool {
    let GitError::Failed { stderr, .. } = error else {
        return false;
    };
    let text = stderr.to_lowercase();
    text.contains("conflict") || text.contains("automatic merge failed")
}

/// A failed merge as the answer: abort it when it conflicted, and report it as a conflict.
///
/// A squash merge records no `MERGE_HEAD`, so `merge --abort` refuses it. Upstream only runs that
/// abort and leaves the unmerged index and the checked-out base behind; this daemon also resets the
/// index to `HEAD` so the request's branch can be restored over a clean tree.
async fn as_conflict(git: &Git, root: &Path, error: GitError, message: &str) -> CheckoutError {
    if conflicted(git, root, &error).await {
        // Nothing half applied may survive the answer; neither cleanup's failure is the answer.
        if git.merge_abort(root).await.is_err() {
            let _ = git.reset_merge(root).await;
        }
        return CheckoutError {
            code: CheckoutErrorCode::MergeConflict,
            message: message.to_string(),
        };
    }
    failed(git, root, error).await
}
