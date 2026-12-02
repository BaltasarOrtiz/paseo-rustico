//! The Paseo worktree family.
//!
//! A Paseo worktree is a git worktree cut under `<repoRoot>/.worktrees/<slug>` and backed by a workspace record
//! of kind `worktree`. The family reads that set, creates one from the current branch, and archives it. Only
//! those two git verbs exist here: `worktree add` and `worktree remove`, and both are confined to the
//! repository's own `.worktrees` directory.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use paseo_model::project::Project;
use paseo_model::workspace::{Workspace, WorkspaceKind};
use paseo_proto::checkout::{CheckoutError, CheckoutErrorCode};
use paseo_proto::project::ProjectDescriptor;
use paseo_proto::session::{KnownMessage, SessionMessage};
use paseo_proto::workspaces::{
    ArchiveWorkspacePayload, ArchiveWorkspaceRequest, ArchiveWorkspaceResponse,
    WorkspaceDescriptor, WorkspaceUpdate, WorkspaceUpdatePayload,
};
use paseo_proto::worktrees::{
    ArchiveScope, CreatePaseoWorktreePayload, CreatePaseoWorktreeRequest,
    CreatePaseoWorktreeResponse, PaseoWorktree, PaseoWorktreeArchivePayload,
    PaseoWorktreeArchiveRequest, PaseoWorktreeArchiveResponse, PaseoWorktreeListPayload,
    PaseoWorktreeListRequest, PaseoWorktreeListResponse,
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
/// How many suffixes a branch name may collide with before the create is refused.
const MAX_BRANCH_SUFFIXES: u32 = 100;

/// What a worktree request answered, and the notices it earned.
pub struct Answered {
    /// The correlated answer.
    pub answer: SessionMessage,
    /// Messages to send right after the answer, in order.
    pub notices: Vec<SessionMessage>,
}

/// What an archive request answered, its asker notices, and the broadcasts to announce after.
pub struct ArchiveAnswered {
    /// The correlated answer.
    pub answer: SessionMessage,
    /// Messages to send to the asking socket right after the answer, in order.
    pub notices: Vec<SessionMessage>,
    /// Broadcasts to publish on `state.push_events` after the asking socket has sent its answer
    /// and notices (or immediately if the asking socket disconnected).
    pub broadcasts: Vec<SessionMessage>,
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
    let outcome = {
        // The path and the branch are chosen from what is on disk, so one writer at a time.
        let _serial = state.worktree_write.lock().await;
        match plan(state, workspaces, request).await {
            Ok(plan) => commit(state, plan).await,
            Err(failure) => Err(failure),
        }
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
        .map_err(Failure::unknown)?;
    let base = request
        .ref_name
        .clone()
        .unwrap_or_else(|| "HEAD".to_string());
    let base_branch = if base == "HEAD" {
        git.current_branch(&anchored.cwd).await.ok().flatten()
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
        tracing::warn!(%error, "could not record the new worktree; removing it again");
        remove_directory(&forward(&plan.root), &forward(&plan.path)).await;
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

/// Reads the workspace registry.
///
/// A missing file is an empty registry. A file that cannot be read or parsed is an error, never an empty
/// registry: writing over it would delete every record it holds.
fn read_registry(path: &Path) -> std::io::Result<Vec<Workspace>> {
    match std::fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// Appends one record to the registry, under the lock every registry write takes.
async fn append(state: &DaemonState, record: &Workspace) -> std::io::Result<()> {
    let _serial = state.workspace_write.lock().await;
    let path = state.home.workspaces_path();
    let mut records = read_registry(&path)?;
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

/// A path as this daemon stores it: git's own spelling, with forward slashes and without the
/// Windows verbatim prefix a canonicalized path carries.
fn forward(path: &Path) -> String {
    let text = path.to_string_lossy();
    let text = text.strip_prefix("\\\\?\\").unwrap_or(&text);
    text.replace('\\', "/")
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
async fn available_branch(git: &Git, root: &Path, slug: &str) -> Result<String, String> {
    for suffix in 1..=MAX_BRANCH_SUFFIXES {
        let candidate = if suffix == 1 {
            slug.to_string()
        } else {
            format!("{slug}-{suffix}")
        };
        let taken = git
            .ref_resolves(root, &format!("refs/heads/{candidate}"))
            .await
            .map_err(|error| error.to_string())?;
        if !taken {
            return Ok(candidate);
        }
    }
    Err(format!(
        "Too many branches are already named {slug}; rename the worktree"
    ))
}

/// One archive's target: the directory and the repository it belongs to.
struct Target {
    /// The worktree directory, as stored.
    path: String,
    /// The main repository's root, when it can be proven.
    repo_root: Option<String>,
}

/// Answers one `paseo_worktree_archive_request`.
pub async fn archive(
    state: &Arc<DaemonState>,
    request: &PaseoWorktreeArchiveRequest,
) -> ArchiveAnswered {
    let mut notices = Vec::new();
    let mut broadcasts = Vec::new();
    let outcome = run_archive(state, request, &mut notices, &mut broadcasts).await;
    let payload = match outcome {
        Ok(removed) => PaseoWorktreeArchivePayload {
            success: true,
            removed_agents: Some(removed),
            error: None,
            request_id: request.request_id.clone(),
        },
        Err(error) => PaseoWorktreeArchivePayload {
            success: false,
            removed_agents: Some(Vec::new()),
            error: Some(error),
            request_id: request.request_id.clone(),
        },
    };
    ArchiveAnswered {
        answer: SessionMessage::Known(KnownMessage::PaseoWorktreeArchiveResponse(Box::new(
            PaseoWorktreeArchiveResponse { payload },
        ))),
        notices,
        broadcasts,
    }
}

/// Answers one `archive_workspace_request`: the message the app sends when it archives a workspace.
///
/// It runs the same teardown the worktree archive runs, scoped to one workspace id, and answers with
/// the plain-string error upstream answers (`packages/server/src/server/session.ts:8380-8471`).
pub async fn archive_workspace(
    state: &Arc<DaemonState>,
    request: &ArchiveWorkspaceRequest,
) -> ArchiveAnswered {
    let mut notices = Vec::new();
    let mut broadcasts = Vec::new();
    let known = state
        .workspaces
        .read()
        .await
        .iter()
        .any(|workspace| workspace.workspace_id == request.workspace_id);
    let error = if known {
        let derived = PaseoWorktreeArchiveRequest {
            request_id: request.request_id.clone(),
            worktree_path: None,
            repo_root: None,
            branch_name: None,
            workspace_id: Some(request.workspace_id.clone()),
            scope: Some(ArchiveScope::Workspace),
            delete_worktree_from_disk: None,
        };
        run_archive(state, &derived, &mut notices, &mut broadcasts)
            .await
            .err()
            .map(|failure| failure.message)
    } else {
        Some(format!("Workspace not found: {}", request.workspace_id))
    };
    let archived_at = if error.is_none() {
        state
            .workspaces
            .read()
            .await
            .iter()
            .find(|workspace| workspace.workspace_id == request.workspace_id)
            .and_then(|workspace| workspace.archived_at.clone())
            .or_else(|| Some(crate::state::now_rfc3339()))
    } else {
        None
    };
    ArchiveAnswered {
        answer: SessionMessage::Known(KnownMessage::ArchiveWorkspaceResponse(Box::new(
            ArchiveWorkspaceResponse {
                payload: ArchiveWorkspacePayload {
                    request_id: request.request_id.clone(),
                    workspace_id: request.workspace_id.clone(),
                    archived_at,
                    error,
                    // This daemon has no archive undo, so nothing can cancel an archive.
                    canceled: None,
                },
            },
        ))),
        notices,
        broadcasts,
    }
}

/// The archive itself: resolve, kill shells, archive the records and agents, remove the directory,
/// and collect the removal notices.
async fn run_archive(
    state: &Arc<DaemonState>,
    request: &PaseoWorktreeArchiveRequest,
    notices: &mut Vec<SessionMessage>,
    broadcasts: &mut Vec<SessionMessage>,
) -> Result<Vec<String>, CheckoutError> {
    let _serial = state.worktree_write.lock().await;
    let workspaces = state.workspaces.read().await.clone();
    let target = target_of(&workspaces, request).await?;
    let scope = request.scope.unwrap_or(ArchiveScope::Workspace);
    let owned = owned(&workspaces, &target);
    if scope == ArchiveScope::Worktree && !owned {
        return Err(not_allowed("Worktree is not a Paseo-owned worktree"));
    }

    let chosen = choose_records(&workspaces, &target, request, scope)?;
    // The workspace's shells die with the workspace, before its record is archived, exactly where
    // upstream kills them (`packages/server/src/server/workspace-archive-service.ts:774-783`).
    for id in &chosen {
        state.terminals.kill_for_workspace(id);
    }
    let remove = owned
        && (scope == ArchiveScope::Worktree || !other_active(&workspaces, &chosen, &target.path));
    if !chosen.is_empty() {
        archive_registry(state, &chosen)
            .await
            .map_err(|error| unknown(error.to_string()))?;
    }
    // Archive agents (cancelling active turns, persisting archivedAt, and forgetting provider
    // subagents) before removing the directory and before any socket hears `remove`.
    let agents = archived_agents(state, &chosen).await;
    if let (true, Some(root)) = (remove, &target.repo_root) {
        remove_directory(root, &target.path).await;
    }
    for id in &chosen {
        let update = remove_update(id);
        // Every connected socket learns the workspace is gone, not only the asker. The asker
        // also receives the notice below, so it may see the same remove twice; a remove is
        // idempotent by id (S11.5). Create, update and switch stay asker-only.
        broadcasts.push(update.clone());
        notices.push(update);
    }
    Ok(agents)
}

/// Resolves what the request names to a directory and its repository.
async fn target_of(
    workspaces: &[Workspace],
    request: &PaseoWorktreeArchiveRequest,
) -> Result<Target, CheckoutError> {
    if let Some(path) = &request.worktree_path {
        return Ok(Target {
            path: forward(Path::new(path)),
            repo_root: repo_root_for(workspaces, request, path),
        });
    }
    if let Some(id) = &request.workspace_id {
        let record = workspaces
            .iter()
            .find(|workspace| &workspace.workspace_id == id)
            .ok_or_else(|| unknown(format!("Workspace not found: {id}")))?;
        let repo_root = match (&record.main_repo_root, &request.repo_root) {
            (Some(root), _) | (None, Some(root)) => Some(forward(Path::new(root))),
            (None, None) => None,
        };
        return Ok(Target {
            path: forward(Path::new(&record.cwd)),
            repo_root,
        });
    }
    if let (Some(root), Some(branch)) = (&request.repo_root, &request.branch_name) {
        let anchored = anchor(workspaces, root).map_err(|error| not_allowed(error.to_string()))?;
        let git = Git::new();
        let listed = git
            .worktrees(&anchored.cwd)
            .await
            .map_err(|error| unknown(error.to_string()))?;
        let found = listed
            .into_iter()
            .find(|entry| entry.branch.as_deref() == Some(branch.as_str()))
            .ok_or_else(|| unknown(format!("Paseo worktree not found for branch {branch}")))?;
        return Ok(Target {
            path: forward(Path::new(&found.path)),
            repo_root: Some(forward(&main_root(&anchored.cwd))),
        });
    }
    Err(unknown(
        "worktreePath, worktreeSlug, or repoRoot+branchName is required",
    ))
}

/// The repository a named worktree belongs to: the request's, else the record's, else the path's own
/// `.worktrees` parent.
fn repo_root_for(
    workspaces: &[Workspace],
    request: &PaseoWorktreeArchiveRequest,
    path: &str,
) -> Option<String> {
    if let Some(root) = &request.repo_root {
        if anchor(workspaces, root).is_ok() {
            return Some(forward(Path::new(root)));
        }
    }
    let target = forward(Path::new(path));
    if let Some(root) = workspaces
        .iter()
        .find(|workspace| forward(Path::new(&workspace.cwd)) == target)
        .and_then(|workspace| workspace.main_repo_root.as_deref())
    {
        return Some(forward(Path::new(root)));
    }
    target
        .find(&format!("/{WORKTREES_DIR}/"))
        .map(|at| target[..at].to_string())
}

/// Whether this daemon created the directory: it sits under the repository's `.worktrees` and a record
/// names it.
fn owned(workspaces: &[Workspace], target: &Target) -> bool {
    let named = workspaces.iter().any(|workspace| {
        workspace.is_paseo_owned_worktree && forward(Path::new(&workspace.cwd)) == target.path
    });
    if !named {
        return false;
    }
    match &target.repo_root {
        Some(root) => target
            .path
            .starts_with(&format!("{}/{WORKTREES_DIR}/", root.trim_end_matches('/'))),
        None => target.path.split('/').any(|part| part == WORKTREES_DIR),
    }
}

/// The records an archive covers.
fn choose_records(
    workspaces: &[Workspace],
    target: &Target,
    request: &PaseoWorktreeArchiveRequest,
    scope: ArchiveScope,
) -> Result<Vec<String>, CheckoutError> {
    if let Some(id) = &request.workspace_id {
        let record = workspaces
            .iter()
            .find(|workspace| &workspace.workspace_id == id)
            .ok_or_else(|| unknown(format!("Workspace not found: {id}")))?;
        return Ok(if record.archived_at.is_some() {
            Vec::new()
        } else {
            vec![id.clone()]
        });
    }
    let matching: Vec<&Workspace> = workspaces
        .iter()
        .filter(|workspace| workspace.archived_at.is_none())
        .filter(|workspace| forward(Path::new(&workspace.cwd)) == target.path)
        .collect();
    let chosen: Vec<&Workspace> = if scope == ArchiveScope::Worktree {
        matching
    } else {
        matching
            .iter()
            .copied()
            .find(|workspace| workspace.kind == WorkspaceKind::Worktree)
            .or_else(|| matching.first().copied())
            .into_iter()
            .collect()
    };
    Ok(chosen
        .into_iter()
        .map(|workspace| workspace.workspace_id.clone())
        .collect())
}

/// Whether an active record this archive does not touch still uses the directory.
fn other_active(workspaces: &[Workspace], chosen: &[String], path: &str) -> bool {
    workspaces.iter().any(|workspace| {
        workspace.archived_at.is_none()
            && !chosen.contains(&workspace.workspace_id)
            && forward(Path::new(&workspace.cwd)) == path
    })
}

/// Archives the agents of the archived workspaces, returning their ids.
async fn archived_agents(state: &Arc<DaemonState>, workspace_ids: &[String]) -> Vec<String> {
    let mut removed = Vec::new();
    let now = now_rfc3339();
    // The read guard must not outlive this statement: the loop below takes the write lock.
    let agents = state.agents.read().await.clone();
    for agent in agents {
        let archived = agent.archived_at.is_some();
        let mine = agent
            .workspace_id
            .as_ref()
            .is_some_and(|id| workspace_ids.contains(id));
        if archived || !mine {
            continue;
        }
        crate::runner::cancel_turn(state, &agent.id).await;
        crate::codex::session::forget(state, &agent.id);
        if crate::records::update_agent(state, &agent.id, |record| {
            crate::removal::archive_record(record, &now);
        })
        .await
        .is_some()
        {
            state.forget_provider_subagents(&agent.id);
            removed.push(agent.id);
        }
    }
    removed
}

/// Marks the records archived, on disk first and then in memory.
async fn archive_registry(state: &Arc<DaemonState>, ids: &[String]) -> std::io::Result<()> {
    let _serial = state.workspace_write.lock().await;
    let path = state.home.workspaces_path();
    let mut records = read_registry(&path)?;
    let now = now_rfc3339();
    for record in &mut records {
        if ids.contains(&record.workspace_id) && record.archived_at.is_none() {
            record.archived_at = Some(now.clone());
            record.updated_at.clone_from(&now);
        }
    }
    paseo_store::write_json_atomic(&path, &records)?;
    for record in state.workspaces.write().await.iter_mut() {
        if ids.contains(&record.workspace_id) && record.archived_at.is_none() {
            record.archived_at = Some(now.clone());
            record.updated_at.clone_from(&now);
        }
    }
    Ok(())
}

/// Removes the directory: git first, then a recursive delete only inside `.worktrees`, and then
/// drops the records of worktrees whose directory is already gone.
///
/// The prune runs in the main repository, never in the worktree being deleted, and only after a
/// removal succeeded. It is best effort: a failure leaves working records alone and is swallowed.
async fn remove_directory(repo_root: &str, path: &str) {
    let root = PathBuf::from(repo_root);
    let target = PathBuf::from(path);
    let git = Git::new();
    let removed = if git.worktree_remove(&root, &target).await.is_ok() {
        true
    } else {
        let root_for_fs = root.clone();
        let target_for_fs = target.clone();
        tokio::task::spawn_blocking(move || {
            safe_to_remove(&root_for_fs, &target_for_fs)
                && std::fs::remove_dir_all(&target_for_fs).is_ok()
        })
        .await
        .unwrap_or(false)
    };
    if removed {
        let _ = git.worktree_prune(&root).await;
    }
}

/// Whether a directory is a strict child of a repository's `.worktrees` directory, after resolving both.
fn safe_to_remove(root: &Path, target: &Path) -> bool {
    let Ok(base) = std::fs::canonicalize(root.join(WORKTREES_DIR)) else {
        return false;
    };
    let Ok(target) = std::fs::canonicalize(target) else {
        return false;
    };
    target != base && target.starts_with(&base)
}

/// The sidebar notice for a workspace that went away.
fn remove_update(id: &str) -> SessionMessage {
    SessionMessage::Known(KnownMessage::WorkspaceUpdate(Box::new(WorkspaceUpdate {
        payload: WorkspaceUpdatePayload::Remove {
            id: id.to_string(),
            subscription_id: None,
        },
    })))
}

/// A refusal with the checkout code the payload carries.
fn not_allowed(message: impl Into<String>) -> CheckoutError {
    CheckoutError {
        code: CheckoutErrorCode::NotAllowed,
        message: message.into(),
    }
}

/// Anything else, with the message that names it.
fn unknown(message: impl Into<String>) -> CheckoutError {
    CheckoutError {
        code: CheckoutErrorCode::Unknown,
        message: message.into(),
    }
}
/// Answers the worktree requests this module serves, or `None` when the message is not one.
pub async fn serve(state: &Arc<DaemonState>, message: &SessionMessage) -> Option<Answered> {
    match message {
        SessionMessage::Known(KnownMessage::PaseoWorktreeListRequest(request)) => {
            let workspaces = state.workspaces.read().await.clone();
            Some(Answered {
                answer: SessionMessage::Known(KnownMessage::PaseoWorktreeListResponse(Box::new(
                    list(&workspaces, request).await,
                ))),
                notices: Vec::new(),
            })
        }
        SessionMessage::Known(KnownMessage::CreatePaseoWorktreeRequest(request)) => {
            let workspaces = state.workspaces.read().await.clone();
            Some(create(state, &workspaces, request).await)
        }
        SessionMessage::Known(KnownMessage::PaseoWorktreeArchiveRequest(request)) => {
            Some(finish_archive(state, archive(state, request).await))
        }
        SessionMessage::Known(KnownMessage::ArchiveWorkspaceRequest(request)) => Some(
            finish_archive(state, archive_workspace(state, request).await),
        ),
        _ => None,
    }
}

/// Publishes an archive's broadcasts immediately when served synchronously rather than via the
/// socket's deferred queue.
fn finish_archive(state: &DaemonState, archived: ArchiveAnswered) -> Answered {
    for update in archived.broadcasts {
        let _ = state.push_events.send(update);
    }
    Answered {
        answer: archived.answer,
        notices: archived.notices,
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
