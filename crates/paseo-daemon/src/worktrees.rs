//! The Paseo worktree family.
//!
//! A Paseo worktree is a git worktree cut under `<repoRoot>/.worktrees/<slug>` and backed by a workspace record
//! of kind `worktree`. The family reads that set, creates one from the current branch, and archives it. Only
//! those two git verbs exist here: `worktree add` and `worktree remove`, and both are confined to the
//! repository's own `.worktrees` directory.

use std::path::{Path, PathBuf};

use paseo_model::project::Project;
use paseo_model::workspace::{Workspace, WorkspaceKind};
use paseo_proto::checkout::{CheckoutError, CheckoutErrorCode};
use paseo_proto::project::ProjectDescriptor;
use paseo_proto::session::{KnownMessage, SessionMessage};
use paseo_proto::workspaces::{WorkspaceDescriptor, WorkspaceUpdate, WorkspaceUpdatePayload};
use paseo_proto::worktrees::{
    CreatePaseoWorktreePayload, CreatePaseoWorktreeRequest, CreatePaseoWorktreeResponse,
    PaseoWorktree, PaseoWorktreeListPayload, PaseoWorktreeListRequest, PaseoWorktreeListResponse,
};
use serde_json::Map;

use crate::state::now_rfc3339;

use crate::checkout_history::{created_at, git_error};
use crate::git::{anchor, Git};
use crate::state::DaemonState;

/// The directory under a repository root that this daemon's worktrees live in.
const WORKTREES_DIR: &str = ".worktrees";
/// Upstream's longest generated slug.
const MAX_SLUG_CHARS: usize = 50;
/// Upstream's longest accepted slug.
const MAX_SLUG_LENGTH: usize = 100;

/// What a worktree request answered, and the notices it earned.
pub struct Answered {
    /// The correlated answer.
    pub answer: SessionMessage,
    /// Messages to send right after the answer, in order.
    pub notices: Vec<SessionMessage>,
}

/// One creation, resolved but not yet run.
struct Plan {
    /// The repository root.
    root: PathBuf,
    /// Where the worktree will live.
    path: PathBuf,
    /// The branch to cut.
    branch: String,
    /// The ref it is cut from.
    base: String,
    /// The base's branch name, for the record.
    base_branch: Option<String>,
    /// The directory and branch name.
    slug: String,
    /// The project the new workspace belongs to.
    project: Project,
}

/// A refusal, with the stable code the answer carries.
struct Failure {
    /// The code: `unknown` unless upstream has one of its own for the case.
    code: &'static str,
    /// What went wrong, for the user.
    message: String,
}

impl Failure {
    fn unknown(message: impl Into<String>) -> Self {
        Self {
            code: "unknown",
            message: message.into(),
        }
    }
}

/// Answers one `create_paseo_worktree_request`.
async fn create(
    state: &DaemonState,
    workspaces: &[Workspace],
    request: &CreatePaseoWorktreeRequest,
) -> Answered {
    let outcome = match plan(state, workspaces, request).await {
        Ok(plan) => commit(state, plan).await,
        Err(failure) => Err(failure),
    };
    let mut notices = Vec::new();
    let payload = match outcome {
        Ok((descriptor, notice)) => {
            notices.push(notice);
            CreatePaseoWorktreePayload {
                workspace: Some(descriptor),
                error: None,
                error_code: None,
                setup_terminal_id: None,
                setup_skipped_reason: None,
                request_id: request.request_id.clone(),
            }
        }
        Err(failure) => CreatePaseoWorktreePayload {
            workspace: None,
            error: Some(failure.message),
            error_code: Some(failure.code.to_string()),
            setup_terminal_id: None,
            setup_skipped_reason: None,
            request_id: request.request_id.clone(),
        },
    };
    Answered {
        answer: SessionMessage::Known(KnownMessage::CreatePaseoWorktreeResponse(Box::new(
            CreatePaseoWorktreeResponse { payload },
        ))),
        notices,
    }
}

/// Everything a creation needs that does not write: the slug, the ref, the path and the branch.
async fn plan(
    state: &DaemonState,
    workspaces: &[Workspace],
    request: &CreatePaseoWorktreeRequest,
) -> Result<Plan, Failure> {
    if request.action.as_deref() == Some("checkout")
        || request.checkout_source.is_some()
        || request.github_pr_number.is_some()
    {
        return Err(Failure::unknown(
            "Checking out a change request is not implemented yet",
        ));
    }
    let anchored =
        anchor(workspaces, &request.cwd).map_err(|error| Failure::unknown(error.to_string()))?;
    let requested = request
        .worktree_slug
        .clone()
        .unwrap_or_else(|| directory_name(&anchored.cwd));
    let slug = slugify(&requested);
    validate_slug(&slug)?;
    if let Some(base) = &request.ref_name {
        safe_base(base)?;
    }

    let git = Git::new();
    let root = match git.rev_parse_toplevel(&anchored.cwd).await {
        Ok(root) => main_root(Path::new(&root)),
        Err(_) => {
            return Err(Failure::unknown("the directory is not a git repository"));
        }
    };
    let path = available_path(&root, &slug);
    let branch = available_branch(&git, &root, &slug)
        .await
        .map_err(|error| Failure::unknown(error.to_string()))?;
    let base = request
        .ref_name
        .clone()
        .unwrap_or_else(|| "HEAD".to_string());
    let base_branch = if base == "HEAD" {
        git.current_branch(&root).await.ok().flatten()
    } else {
        Some(base.trim_start_matches("refs/heads/").to_string())
    };
    let project = project_for(state, request, &root).await?;
    Ok(Plan {
        root,
        path,
        branch,
        base,
        base_branch,
        slug,
        project,
    })
}

/// Runs the one git write, then records the workspace; a record that cannot be written undoes the
/// worktree rather than leave it unlisted.
async fn commit(
    state: &DaemonState,
    plan: Plan,
) -> Result<(WorkspaceDescriptor, SessionMessage), Failure> {
    let git = Git::new();
    git.worktree_add(&plan.root, &plan.branch, &plan.path, &plan.base)
        .await
        .map_err(|error| Failure::unknown(error.to_string()))?;
    let record = record_for(&plan);
    if let Err(error) = append(state, &record).await {
        let _ = git.worktree_remove(&plan.root, &plan.path).await;
        let _ = std::fs::remove_dir_all(&plan.path);
        return Err(Failure::unknown(error.to_string()));
    }
    let descriptor =
        WorkspaceDescriptor::from_record(&record, &ProjectDescriptor::from(&plan.project));
    let notice = SessionMessage::Known(KnownMessage::WorkspaceUpdate(Box::new(WorkspaceUpdate {
        payload: WorkspaceUpdatePayload::Upsert {
            workspace: Box::new(descriptor.clone()),
            subscription_id: None,
        },
    })));
    Ok((descriptor, notice))
}

/// The record the new worktree backs.
fn record_for(plan: &Plan) -> Workspace {
    let now = now_rfc3339();
    let path = forward(&plan.path);
    Workspace {
        parent_workspace_id: None,
        workspace_id: format!("wks_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]),
        project_id: plan.project.project_id.clone(),
        cwd: path.clone(),
        kind: WorkspaceKind::Worktree,
        display_name: plan.slug.clone(),
        title: None,
        branch: Some(plan.branch.clone()),
        head: None,
        worktree_root: Some(path),
        base_branch: plan.base_branch.clone(),
        is_paseo_owned_worktree: true,
        main_repo_root: Some(forward(&plan.root)),
        worktree_manager_plugin_id: None,
        created_at: now.clone(),
        updated_at: now,
        archived_at: None,
        auto_archived_change_request_url: None,
        pinned_at: None,
        labels: None,
        metadata: Map::new(),
        untrusted_source: None,
        background: false,
    }
}

/// Appends one record to the registry, under the lock every registry write takes.
async fn append(state: &DaemonState, record: &Workspace) -> std::io::Result<()> {
    let _serial = state.workspace_write.lock().await;
    let path = state.home.workspaces_path();
    let mut records: Vec<Workspace> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    records.push(record.clone());
    paseo_store::write_json_atomic(&path, &records)?;
    state.workspaces.write().await.push(record.clone());
    Ok(())
}

/// The project a new worktree belongs to: the one the request names, else the one holding the repo.
async fn project_for(
    state: &DaemonState,
    request: &CreatePaseoWorktreeRequest,
    root: &Path,
) -> Result<Project, Failure> {
    let projects = state.projects.read().await.clone();
    let active: Vec<&Project> = projects
        .iter()
        .filter(|project| project.archived_at.is_none())
        .collect();
    if let Some(id) = &request.project_id {
        if let Some(found) = active
            .iter()
            .copied()
            .find(|project| &project.project_id == id)
        {
            return Ok(found.clone());
        }
    }
    let root_path = forward(root);
    active
        .into_iter()
        .find(|project| {
            let base = project.root_path.replace('\\', "/");
            root_path == base || root_path.starts_with(&format!("{base}/"))
        })
        .cloned()
        .ok_or_else(|| Failure::unknown("the repository is not inside a registered project"))
}

/// A path as this daemon stores it: git's own spelling, with forward slashes.
fn forward(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// The last component of a directory, used when the request names no slug.
fn directory_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || "worktree".to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// Upstream's kebab-case slug: lowercased, runs outside `[a-z0-9]` collapsed to `-`, cut to 50
/// characters at a hyphen boundary.
fn slugify(input: &str) -> String {
    let mut out = String::new();
    let mut after_separator = true;
    for ch in input.chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            after_separator = false;
        } else if !after_separator && !out.is_empty() {
            out.push('-');
            after_separator = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.len() <= MAX_SLUG_CHARS {
        return out;
    }
    let truncated = &out[..MAX_SLUG_CHARS];
    match truncated.rfind('-') {
        Some(at) if at > MAX_SLUG_CHARS / 2 => truncated[..at].to_string(),
        _ => truncated.trim_end_matches('-').to_string(),
    }
}

/// Upstream's slug rules, with its messages verbatim.
fn validate_slug(slug: &str) -> Result<(), Failure> {
    let refuse = |message: &str| Err(Failure::unknown(message));
    if slug.is_empty() {
        return refuse("Branch name cannot be empty");
    }
    if slug.len() > MAX_SLUG_LENGTH {
        return refuse("Branch name too long (max 100 characters)");
    }
    if !slug
        .chars()
        .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '-' | '/'))
    {
        return refuse(
            "Branch name must contain only lowercase letters, numbers, hyphens, and forward slashes",
        );
    }
    if slug.starts_with('-') || slug.ends_with('-') {
        return refuse("Branch name cannot start or end with a hyphen");
    }
    if slug.contains("--") {
        return refuse("Branch name cannot have consecutive hyphens");
    }
    Ok(())
}

/// A base ref that may be handed to git as an argument.
fn safe_base(value: &str) -> Result<(), Failure> {
    if value.is_empty()
        || value.starts_with('-')
        || value.contains("..")
        || value.contains("@{")
        || value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(Failure::unknown(format!("Unknown branch: {value}")));
    }
    Ok(())
}

/// The first free directory for a slug, the way upstream suffixes a collision.
fn available_path(root: &Path, slug: &str) -> PathBuf {
    let base = root.join(WORKTREES_DIR);
    let mut candidate = base.join(slug);
    let mut suffix = 1;
    while candidate.exists() {
        candidate = base.join(format!("{slug}-{suffix}"));
        suffix += 1;
    }
    candidate
}

/// The first free branch name for a slug.
async fn available_branch(
    git: &Git,
    root: &Path,
    slug: &str,
) -> Result<String, crate::git::GitError> {
    let mut candidate = slug.to_string();
    let mut suffix = 2;
    while git
        .ref_resolves(root, &format!("refs/heads/{candidate}"))
        .await?
    {
        candidate = format!("{slug}-{suffix}");
        suffix += 1;
    }
    Ok(candidate)
}

/// Answers the worktree requests this module serves, or `None` when the message is not one.
pub async fn serve(state: &DaemonState, message: &SessionMessage) -> Option<Answered> {
    let workspaces = state.workspaces.read().await.clone();
    match message {
        SessionMessage::Known(KnownMessage::PaseoWorktreeListRequest(request)) => Some(Answered {
            answer: SessionMessage::Known(KnownMessage::PaseoWorktreeListResponse(Box::new(
                list(&workspaces, request).await,
            ))),
            notices: Vec::new(),
        }),
        SessionMessage::Known(KnownMessage::CreatePaseoWorktreeRequest(request)) => {
            Some(create(state, &workspaces, request).await)
        }
        _ => None,
    }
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
