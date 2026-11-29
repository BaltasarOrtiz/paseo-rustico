//! The checkout read path: what a workspace changed.
//!
//! Both checkout requests are answered in the same three steps: the requested `cwd` is anchored to a
//! registered workspace ([`crate::git::anchor`]), git is run as a reader ([`crate::git::Git`]), and
//! the answer is built from what git actually said.
//!
//! Nothing here is an `rpc_error`. A refused `cwd` or a git that could not answer travels in the
//! payload's own `error` field, so the panel stays on screen with a reason instead of losing the
//! request, and a workspace that is not a repository is a report rather than a failure.

use std::io::Read;
use std::path::{Path, PathBuf};

use paseo_model::workspace::Workspace;
use paseo_proto::checkout::{
    CheckoutDiffCompare, CheckoutDiffGetPayload, CheckoutDiffGetRequest, CheckoutDiffGetResponse,
    CheckoutDiffMode, CheckoutError, CheckoutErrorCode, CheckoutStatusGit, CheckoutStatusNotGit,
    CheckoutStatusPayload, CheckoutStatusRequest, CheckoutStatusResponse, DiffFileStatus, DiffHunk,
    DiffLine, DiffLineKind, ParsedDiffFile,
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
    let mut files = parsed.files;
    // Only the panel's default view shows the working tree as it is, so only it sees files git
    // does not track yet (S2). A base comparison stays a comparison between commits.
    if compare.mode == CheckoutDiffMode::Uncommitted {
        append_untracked(git, &anchor, &mut files, patch.text.len()).await;
    }
    Ok((files, parsed.too_large.then_some(true)))
}

/// Appends the working tree's untracked files to an `uncommitted` comparison.
///
/// `used` is how much of [`patch::TOTAL_CAP`] the tracked patch already took, so the comparison
/// keeps its own budget while the listing itself is shared with every other caller.
async fn append_untracked(
    git: &Git,
    anchor: &Anchor,
    files: &mut Vec<ParsedDiffFile>,
    used: usize,
) {
    files.extend(untracked_within(git, &anchor.cwd, used).await);
}

/// The working tree's untracked files, ready to join a comparison (S2).
///
/// Both diff read paths report them, so the panel and the legacy view cannot disagree about a file
/// git does not track yet. `root` is the comparison's directory; the paths git names are resolved
/// against the repository top level above it. The listing is truncated to the total cap, so a
/// generated directory cannot push the answer past it (S11.2).
pub(crate) async fn untracked_files(git: &Git, root: &Path) -> Vec<ParsedDiffFile> {
    untracked_within(git, root, 0).await
}

/// The untracked list, with `used` bytes of the total cap already spent.
///
/// The first file that would not fit ends the list instead of failing the whole snapshot
/// (S11.2). A listing git cannot produce is an empty list, which is what this daemon reported
/// before untracked files were added.
async fn untracked_within(git: &Git, root: &Path, used: usize) -> Vec<ParsedDiffFile> {
    let Ok(paths) = git.list_untracked(root).await else {
        return Vec::new();
    };
    // `git status` names each path from the repository root, which is not the workspace directory
    // when the workspace is a subdirectory of it.
    let repo_root = match git.rev_parse_toplevel(root).await {
        Ok(toplevel) => PathBuf::from(toplevel),
        Err(_) => root.to_path_buf(),
    };
    let mut budget = used.min(patch::TOTAL_CAP);
    let mut files = Vec::new();
    for path in paths {
        let Some(file) = untracked_file(&repo_root, &path) else {
            continue;
        };
        let cost = synthesized_len(&file);
        if budget.saturating_add(cost) > patch::TOTAL_CAP {
            break;
        }
        budget += cost;
        files.push(file);
    }
    files
}

/// Bytes of one untracked file this daemon reads before calling it `too_large`.
const UNTRACKED_CAP: u64 = 1024 * 1024;

/// Bytes of an untracked file scanned for a NUL, which makes it binary.
const BINARY_SCAN: usize = 8 * 1024;

/// One untracked file as the comparison reports it.
///
/// `None` for anything that is not a readable regular file under `root`: a directory, a symlink, a
/// path git named but the filesystem no longer holds, or anything else that is not a file.
fn untracked_file(root: &Path, path: &str) -> Option<ParsedDiffFile> {
    let full = root.join(path);
    if !std::fs::symlink_metadata(&full).is_ok_and(|metadata| metadata.is_file()) {
        return None;
    }

    let bytes = read_prefix(&full, UNTRACKED_CAP + 1)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > UNTRACKED_CAP {
        return Some(untracked_without_text(path, DiffFileStatus::TooLarge));
    }
    if bytes.iter().take(BINARY_SCAN).any(|byte| *byte == 0) {
        return Some(untracked_without_text(path, DiffFileStatus::Binary));
    }
    // A path is not a promise that the bytes are text, so an invalid sequence must not panic.
    Some(untracked_text(path, &String::from_utf8_lossy(&bytes)))
}

/// At most `cap` bytes of `path`, or `None` when it cannot be read.
fn read_prefix(path: &Path, cap: u64) -> Option<Vec<u8>> {
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(cap).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// An untracked file that carries no text, because it is binary or was not read.
fn untracked_without_text(path: &str, status: DiffFileStatus) -> ParsedDiffFile {
    ParsedDiffFile {
        path: path.to_string(),
        old_path: None,
        is_new: true,
        is_deleted: false,
        additions: 0,
        deletions: 0,
        hunks: Vec::new(),
        status,
    }
}

/// A text untracked file as one hunk of additions.
///
/// A trailing newline ends the last line instead of adding an empty one, so an empty file is zero
/// lines and carries no hunk at all. The header follows git's own shape for a new file, which
/// omits the count when the region holds one line.
fn untracked_text(path: &str, text: &str) -> ParsedDiffFile {
    let body = text.strip_suffix('\n').unwrap_or(text);
    let lines: Vec<&str> = if text.is_empty() {
        Vec::new()
    } else {
        body.split('\n').collect()
    };
    let count = u64::try_from(lines.len()).unwrap_or(u64::MAX);

    let hunks = if lines.is_empty() {
        Vec::new()
    } else {
        let header = if count == 1 {
            "@@ -0,0 +1 @@".to_string()
        } else {
            format!("@@ -0,0 +1,{count} @@")
        };
        let mut hunk_lines = Vec::with_capacity(lines.len() + 1);
        hunk_lines.push(DiffLine {
            kind: DiffLineKind::Header,
            content: header,
        });
        hunk_lines.extend(lines.into_iter().map(|line| DiffLine {
            kind: DiffLineKind::Add,
            content: line.to_string(),
        }));
        vec![DiffHunk {
            old_start: 0,
            old_count: 0,
            new_start: 1,
            new_count: count,
            lines: hunk_lines,
        }]
    };

    ParsedDiffFile {
        path: path.to_string(),
        old_path: None,
        is_new: true,
        is_deleted: false,
        additions: count,
        deletions: 0,
        hunks,
        status: DiffFileStatus::Ok,
    }
}

/// How much of the total budget one untracked file's synthesized text takes.
fn synthesized_len(file: &ParsedDiffFile) -> usize {
    file.hunks
        .iter()
        .flat_map(|hunk| &hunk.lines)
        .map(|line| line.content.len() + 1)
        .sum()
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
