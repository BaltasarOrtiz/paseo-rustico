//! The read-only git the changes panel still needs: a branch's commits, a repository's worktrees, one
//! file of one commit, whether a branch exists, and branch suggestions.
//!
//! Every request anchors its directory to a registered workspace first, and only the read verbs of
//! [`crate::git::Git`] run. A failure is the payload's own field, never an `rpc_error`.

use std::collections::HashMap;
use std::path::Path;

use paseo_model::workspace::Workspace;
use paseo_proto::checkout::{CheckoutError, CheckoutErrorCode};
use paseo_proto::checkout_history::{
    BranchDetail, BranchSuggestionsPayload, BranchSuggestionsRequest, BranchSuggestionsResponse,
    CheckoutCommitFileDiffPayload, CheckoutCommitFileDiffRequest, CheckoutCommitFileDiffResponse,
    CheckoutCommitsListPayload, CheckoutCommitsListRequest, CheckoutCommitsListResponse,
    CheckoutWorktreesListPayload, CheckoutWorktreesListRequest, CheckoutWorktreesListResponse,
    Commit, CommitFile, ValidateBranchPayload, ValidateBranchRequest, ValidateBranchResponse,
    Worktree,
};
use paseo_proto::session::{KnownMessage, SessionMessage};

use crate::git::{anchor, Anchor, AnchorError, Git, GitError};
use crate::patch;
use crate::state::DaemonState;

/// How many commits of the base's own history follow the branch's commits.
const BASE_COMMITS: usize = 20;
/// Branch suggestions when the request names no limit.
const DEFAULT_SUGGESTIONS: usize = 20;

/// Answers one of the five requests, or `None` when the message is not one.
pub async fn serve(state: &DaemonState, message: &SessionMessage) -> Option<SessionMessage> {
    let SessionMessage::Known(known) = message else {
        return None;
    };
    let git = Git::default().with_stdout_limit(patch::TOTAL_CAP);
    let workspaces = state.workspaces.read().await.clone();
    Some(SessionMessage::Known(match known {
        KnownMessage::CheckoutCommitsListRequest(request) => {
            KnownMessage::CheckoutCommitsListResponse(commits(&git, &workspaces, request).await)
        }
        KnownMessage::CheckoutWorktreesListRequest(request) => {
            KnownMessage::CheckoutWorktreesListResponse(worktrees(&git, &workspaces, request).await)
        }
        KnownMessage::CheckoutCommitFileDiffRequest(request) => {
            KnownMessage::CheckoutCommitFileDiffResponse(Box::new(
                file_diff(&git, &workspaces, request).await,
            ))
        }
        KnownMessage::ValidateBranchRequest(request) => {
            KnownMessage::ValidateBranchResponse(validate(&git, &workspaces, request).await)
        }
        KnownMessage::BranchSuggestionsRequest(request) => {
            KnownMessage::BranchSuggestionsResponse(suggestions(&git, &workspaces, request).await)
        }
        _ => return None,
    }))
}

fn unknown(reason: impl std::fmt::Display) -> CheckoutError {
    CheckoutError {
        code: CheckoutErrorCode::Unknown,
        message: reason.to_string(),
    }
}

fn anchored(workspaces: &[Workspace], cwd: &str) -> Result<Anchor, CheckoutError> {
    anchor(workspaces, cwd).map_err(|error| match error {
        AnchorError::Unregistered { .. } => CheckoutError {
            code: CheckoutErrorCode::NotAllowed,
            message: error.to_string(),
        },
        AnchorError::Unresolved { .. } => unknown(error),
    })
}

/// A git failure as the payload's error: "not a repository" is its own code.
pub(crate) async fn git_error(git: &Git, root: &Path, error: GitError) -> CheckoutError {
    if matches!(error, GitError::Failed { .. }) && git.rev_parse_toplevel(root).await.is_err() {
        return CheckoutError {
            code: CheckoutErrorCode::NotGitRepo,
            message: "the directory is not a git repository".to_string(),
        };
    }
    unknown(error)
}

/// A ref or commit id that may be handed to git as an argument: never an option, never a range, never
/// whitespace. Upstream's `assertSafeGitRef` makes the same refusal.
pub(crate) fn safe_ref(value: &str, what: &str) -> Result<(), String> {
    if value.is_empty()
        || value.starts_with('-')
        || value.contains("..")
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(format!("Invalid {what}: {value}"));
    }
    Ok(())
}

// ------------------------------------------------------------------ commits

async fn commits(
    git: &Git,
    workspaces: &[Workspace],
    request: &CheckoutCommitsListRequest,
) -> CheckoutCommitsListResponse {
    let outcome = list_commits(git, workspaces, &request.cwd).await;
    let (base_ref, commits, error) = match outcome {
        Ok((base_ref, commits)) => (base_ref, commits, None),
        Err(error) => (None, Vec::new(), Some(error)),
    };
    CheckoutCommitsListResponse {
        payload: CheckoutCommitsListPayload {
            cwd: request.cwd.clone(),
            base_ref,
            commits,
            error,
            request_id: request.request_id.clone(),
        },
    }
}

/// The base to compare the branch with: the workspace record's, else the first of `main` and `master`.
async fn comparison_base(git: &Git, anchor: &Anchor) -> Result<Option<String>, GitError> {
    let candidates = anchor
        .base_branch
        .iter()
        .cloned()
        .chain(["main".to_string(), "master".to_string()]);
    for candidate in candidates {
        if safe_ref(&candidate, "branch").is_ok()
            && git.ref_resolves(&anchor.cwd, &candidate).await?
        {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

async fn list_commits(
    git: &Git,
    workspaces: &[Workspace],
    cwd: &str,
) -> Result<(Option<String>, Vec<Commit>), CheckoutError> {
    let anchor = anchored(workspaces, cwd)?;
    let root = anchor.cwd.as_path();
    let read = async {
        let Some(current) = git.current_branch(root).await? else {
            // A detached head has no branch to list commits of.
            return Ok::<_, GitError>((None, Vec::new()));
        };
        let base = comparison_base(git, &anchor).await?;
        // A branch compared with itself has nothing of its own; it still shows its history.
        let compared = base.filter(|base| *base != current);
        let (workspace, history_from) = match &compared {
            Some(base) => {
                let own = git
                    .log_commits(root, &format!("{base}..HEAD"), None)
                    .await?;
                (own, git.merge_base(root, base, "HEAD").await?)
            }
            None => (Vec::new(), Some("HEAD".to_string())),
        };
        let history = match &history_from {
            Some(from) => git.log_commits(root, from, Some(BASE_COMMITS)).await?,
            None => Vec::new(),
        };
        let unpushed = git.unpushed(root).await?;
        let own: std::collections::HashSet<String> =
            workspace.iter().map(|commit| commit.sha.clone()).collect();
        let commits = workspace
            .into_iter()
            .chain(history)
            .map(|commit| Commit {
                is_on_remote: !unpushed.contains(&commit.sha),
                is_on_base: !own.contains(&commit.sha),
                files: commit
                    .files
                    .into_iter()
                    .map(|(path, additions, deletions, status)| CommitFile {
                        path,
                        additions,
                        deletions,
                        status: Some(status.to_string()),
                    })
                    .collect(),
                sha: commit.sha,
                short_sha: commit.short_sha,
                subject: commit.subject,
                author_name: commit.author_name,
                author_date: commit.author_date,
            })
            .collect();
        Ok((compared, commits))
    };
    match read.await {
        Ok(found) => Ok(found),
        Err(error) => Err(git_error(git, root, error).await),
    }
}

// ------------------------------------------------------------------ worktrees

async fn worktrees(
    git: &Git,
    workspaces: &[Workspace],
    request: &CheckoutWorktreesListRequest,
) -> CheckoutWorktreesListResponse {
    let outcome = list_worktrees(git, workspaces, &request.cwd).await;
    let (worktrees, error) = match outcome {
        Ok(found) => (found, None),
        Err(error) => (Vec::new(), Some(error)),
    };
    CheckoutWorktreesListResponse {
        payload: CheckoutWorktreesListPayload {
            cwd: request.cwd.clone(),
            worktrees,
            error,
            request_id: request.request_id.clone(),
        },
    }
}

async fn list_worktrees(
    git: &Git,
    workspaces: &[Workspace],
    cwd: &str,
) -> Result<Vec<Worktree>, CheckoutError> {
    let anchor = anchored(workspaces, cwd)?;
    let listed = match git.worktrees(&anchor.cwd).await {
        Ok(listed) => listed,
        Err(error) => return Err(git_error(git, &anchor.cwd, error).await),
    };
    Ok(listed
        .into_iter()
        .map(|entry| {
            let path = std::path::PathBuf::from(&entry.path);
            let canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            Worktree {
                created_at: created_at(&path),
                contains_cwd: anchor.cwd.starts_with(&canonical),
                branch_name: entry.branch,
                head: entry.head,
                path: entry.path,
            }
        })
        .collect())
}

/// When a directory was created, falling back to when it last changed, as RFC-3339.
pub(crate) fn created_at(path: &Path) -> String {
    use time::format_description::well_known::Rfc3339;
    let stamp = std::fs::metadata(path)
        .ok()
        .and_then(|metadata| metadata.created().or_else(|_| metadata.modified()).ok())
        .unwrap_or(std::time::UNIX_EPOCH);
    time::OffsetDateTime::from(stamp)
        .format(&Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_string())
}

// ------------------------------------------------------------------ one file of a commit

async fn file_diff(
    git: &Git,
    workspaces: &[Workspace],
    request: &CheckoutCommitFileDiffRequest,
) -> CheckoutCommitFileDiffResponse {
    let outcome = read_file_diff(git, workspaces, request).await;
    let (file, error) = match outcome {
        Ok(file) => (file, None),
        Err(error) => (None, Some(error)),
    };
    CheckoutCommitFileDiffResponse {
        payload: CheckoutCommitFileDiffPayload {
            cwd: request.cwd.clone(),
            sha: request.sha.clone(),
            path: request.path.clone(),
            file,
            error,
            request_id: request.request_id.clone(),
        },
    }
}

async fn read_file_diff(
    git: &Git,
    workspaces: &[Workspace],
    request: &CheckoutCommitFileDiffRequest,
) -> Result<Option<paseo_proto::checkout::ParsedDiffFile>, CheckoutError> {
    safe_ref(&request.sha, "commit").map_err(unknown)?;
    let path = Path::new(&request.path);
    if request.path.is_empty()
        || path.is_absolute()
        || path.components().any(|part| {
            !matches!(
                part,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        })
        || request.path.split(['/', '\\']).any(|part| part == "..")
    {
        return Err(unknown(format!("Invalid path: {}", request.path)));
    }
    let anchor = anchored(workspaces, &request.cwd)?;
    let root = anchor.cwd.as_path();
    let read = async {
        let sha = git
            .rev_sha(root, &request.sha)
            .await?
            .ok_or_else(|| GitError::Failed {
                subcommand: "rev-parse".to_string(),
                status: Some(1),
                stderr: format!("`{}` does not name a commit", request.sha),
            })?;
        // A root commit has no parent, so it is compared with the empty tree.
        let parent = match git.rev_sha(root, &format!("{sha}^")).await? {
            Some(parent) => parent,
            None => git.empty_tree(root).await?,
        };
        let extra = [parent.as_str(), sha.as_str(), "--", request.path.as_str()];
        let diffed = git.diff_args(root, &extra, false).await?;
        Ok::<_, GitError>(diffed)
    };
    match read.await {
        Ok(diffed) => Ok(patch::parse(&diffed.text, diffed.truncated)
            .files
            .into_iter()
            .next()),
        Err(GitError::Failed { stderr, .. }) if stderr.contains("does not name a commit") => {
            Err(unknown(stderr))
        }
        Err(error) => Err(git_error(git, root, error).await),
    }
}

// ------------------------------------------------------------------ branches

async fn validate(
    git: &Git,
    workspaces: &[Workspace],
    request: &ValidateBranchRequest,
) -> ValidateBranchResponse {
    let outcome = resolve_branch(git, workspaces, request).await;
    let (exists, resolved_ref, is_remote, error) = match outcome {
        Ok(Some((resolved, remote))) => (true, Some(resolved), remote, None),
        Ok(None) => (false, None, false, None),
        Err(error) => (false, None, false, Some(error)),
    };
    ValidateBranchResponse {
        payload: ValidateBranchPayload {
            exists,
            resolved_ref,
            is_remote,
            error,
            request_id: request.request_id.clone(),
        },
    }
}

/// The ref a branch name resolves to and whether it is remote-only, `None` when it exists nowhere.
async fn resolve_branch(
    git: &Git,
    workspaces: &[Workspace],
    request: &ValidateBranchRequest,
) -> Result<Option<(String, bool)>, String> {
    safe_ref(&request.branch_name, "branch")?;
    let anchor = anchored(workspaces, &request.cwd).map_err(|error| error.message)?;
    let refs = git
        .branch_refs(&anchor.cwd)
        .await
        .map_err(|error| error.to_string())?;
    let name = &request.branch_name;
    let local = format!("refs/heads/{name}");
    let remote = format!("refs/remotes/origin/{name}");
    if refs.iter().any(|found| found.refname == local) {
        return Ok(Some((name.clone(), false)));
    }
    if refs.iter().any(|found| found.refname == remote) {
        return Ok(Some((format!("origin/{name}"), true)));
    }
    Ok(None)
}

async fn suggestions(
    git: &Git,
    workspaces: &[Workspace],
    request: &BranchSuggestionsRequest,
) -> BranchSuggestionsResponse {
    let outcome = suggest(git, workspaces, request).await;
    let (details, error) = match outcome {
        Ok(details) => (details, None),
        Err(error) => (Vec::new(), Some(error)),
    };
    BranchSuggestionsResponse {
        payload: BranchSuggestionsPayload {
            branches: details.iter().map(|detail| detail.name.clone()).collect(),
            branch_details: details,
            error,
            request_id: request.request_id.clone(),
        },
    }
}

async fn suggest(
    git: &Git,
    workspaces: &[Workspace],
    request: &BranchSuggestionsRequest,
) -> Result<Vec<BranchDetail>, String> {
    let anchor = anchored(workspaces, &request.cwd).map_err(|error| error.message)?;
    let refs = git
        .branch_refs(&anchor.cwd)
        .await
        .map_err(|error| error.to_string())?;
    // A branch held locally and on `origin` is one suggestion; `HEAD` pointers are not branches.
    let mut by_name: HashMap<String, BranchDetail> = HashMap::new();
    for found in refs {
        let (name, local) = if let Some(name) = found.refname.strip_prefix("refs/heads/") {
            (name.to_string(), true)
        } else if let Some(name) = found.refname.strip_prefix("refs/remotes/origin/") {
            (name.to_string(), false)
        } else {
            continue;
        };
        if name == "HEAD" {
            continue;
        }
        let detail = by_name.entry(name.clone()).or_insert(BranchDetail {
            name,
            committer_date: found.committer_date,
            has_local: false,
            has_remote: false,
        });
        detail.committer_date = detail.committer_date.max(found.committer_date);
        if local {
            detail.has_local = true;
        } else {
            detail.has_remote = true;
        }
    }
    let query = request.query.as_deref().map(str::to_lowercase);
    let mut details: Vec<BranchDetail> = by_name
        .into_values()
        .filter(|detail| {
            query
                .as_deref()
                .is_none_or(|query| detail.name.to_lowercase().contains(query))
        })
        .collect();
    details.sort_by(|left, right| {
        right
            .committer_date
            .cmp(&left.committer_date)
            .then_with(|| left.name.cmp(&right.name))
    });
    details.truncate(
        request
            .limit
            .map_or(DEFAULT_SUGGESTIONS, |limit| limit as usize),
    );
    Ok(details)
}
