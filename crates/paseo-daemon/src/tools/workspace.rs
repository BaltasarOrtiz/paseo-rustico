//! The workspace tool family: creating, listing and archiving workspaces.
//!
//! Every tool here is upstream's registration byte for byte, and every handler calls this
//! daemon's own backend instead of reimplementing it: a create is a `create_paseo_worktree_request`
//! and an archive is a `paseo_worktree_archive_request`, so the validation, the messages and the
//! locks are the ones the ws counterparts already use.

use std::path::Path;
use std::sync::Arc;

use paseo_model::agent::StoredAgent;
use paseo_model::workspace::{Workspace, WorkspaceKind};
use paseo_proto::session::{KnownMessage, SessionMessage};
use paseo_proto::worktrees::{
    ArchiveScope, CreatePaseoWorktreeRequest, PaseoWorktreeArchiveRequest,
};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::mcp::{CallError, ToolDef, ToolOutcome};
use crate::state::DaemonState;

/// The tools this family registers, in upstream's order.
#[must_use]
pub(crate) fn definitions() -> Vec<ToolDef> {
    vec![
        create_workspace_def(),
        list_workspaces_def(),
        archive_workspace_def(),
    ]
}

/// Answers a call this family owns, or `None` when the name belongs to another family.
pub(crate) async fn call(
    state: &Arc<DaemonState>,
    caller: Option<&StoredAgent>,
    name: &str,
    arguments: Value,
) -> Option<Result<ToolOutcome, CallError>> {
    match name {
        "create_workspace" => Some(create(state, caller, arguments).await),
        "list_workspaces" => Some(list(state, arguments).await),
        "archive_workspace" => Some(archive(state, arguments).await),
        _ => None,
    }
}

/// `create_workspace`, as upstream registers it (`paseo-tools.ts:1437-1578`).
fn create_workspace_def() -> ToolDef {
    ToolDef {
        name: "create_workspace".to_string(),
        title: "Create workspace".to_string(),
        description:
            "Create a workspace using an existing local checkout or a new Paseo-managed worktree."
                .to_string(),
        input_schema: json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object",
            "properties": {
                "isolation": {"type": "string", "enum": ["local", "worktree"]},
                "path": {
                    "description": "Local directory or source checkout. Defaults to your current workspace. Local isolation adopts an existing directory and never creates one.",
                    "type": "string"
                },
                "projectId": {
                    "description": "Existing project id to own the workspace.",
                    "type": "string"
                },
                "title": {"type": "string", "minLength": 1},
                "background": {
                    "description": "Hide the workspace from the UI. Inherits your visibility when omitted. Omit unless the user asks for a specific value.",
                    "type": "boolean"
                },
                "mode": {
                    "description": "Worktree creation mode. Defaults to branch-off.",
                    "type": "string",
                    "enum": ["branch-off", "checkout-branch", "checkout-pr"]
                },
                "worktreeSlug": {"type": "string", "minLength": 1},
                "branchName": {
                    "description": "New branch name for branch-off mode.",
                    "type": "string",
                    "minLength": 1
                },
                "baseBranch": {
                    "description": "Base ref for branch-off mode.",
                    "type": "string",
                    "minLength": 1
                },
                "branch": {
                    "description": "Existing branch for checkout-branch mode.",
                    "type": "string",
                    "minLength": 1
                },
                "prNumber": {
                    "description": "Pull request or change request number for checkout-pr mode.",
                    "type": "integer",
                    "exclusiveMinimum": 0,
                    "maximum": 9_007_199_254_740_991_i64
                },
                "forge": {
                    "description": "Forge for checkout-pr mode. Defaults to the source checkout.",
                    "type": "string",
                    "minLength": 1
                },
                "serverId": {
                    "description": "Destination server ID from list_hosts; omit for this host.",
                    "type": "string",
                    "minLength": 1
                }
            },
            "required": ["isolation"],
        }),
    }
}

/// `list_workspaces`, as upstream registers it (`paseo-tools.ts:1579-1601`).
fn list_workspaces_def() -> ToolDef {
    ToolDef {
        name: "list_workspaces".to_string(),
        title: "List workspaces".to_string(),
        description: "List active workspaces.".to_string(),
        input_schema: json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object",
            "properties": {
                "includeBackground": {"default": false, "type": "boolean"},
                "serverId": {
                    "description": "Destination server ID from list_hosts; omit for this host.",
                    "type": "string",
                    "minLength": 1
                }
            },
        }),
    }
}

/// `archive_workspace`, as upstream registers it (`paseo-tools.ts:1603-1645`).
fn archive_workspace_def() -> ToolDef {
    ToolDef {
        name: "archive_workspace".to_string(),
        title: "Archive workspace".to_string(),
        description: "Archive a workspace and everything it owns.".to_string(),
        input_schema: json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object",
            "properties": {"workspaceId": {"type": "string", "minLength": 1}},
            "required": ["workspaceId"],
        }),
    }
}

/// One `create_workspace` call, as its schema describes it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateWorkspace {
    /// How the directory is provisioned. Required.
    isolation: Isolation,
    /// The directory the worktree is cut from, when the caller names one.
    path: Option<String>,
    /// The project the new workspace belongs to, when the caller names one.
    project_id: Option<String>,
    /// A title for the new workspace.
    title: Option<String>,
    /// Whether the workspace is hidden from the UI.
    background: Option<bool>,
    /// Which worktree shape is asked for. Defaults to `branch-off`.
    mode: Option<WorktreeMode>,
    /// The directory and branch name to use.
    worktree_slug: Option<String>,
    /// A new branch name for `branch-off`.
    branch_name: Option<String>,
    /// The base ref for `branch-off`.
    base_branch: Option<String>,
    /// An existing branch for `checkout-branch`.
    branch: Option<String>,
    /// A change request number for `checkout-pr`.
    pr_number: Option<u64>,
    /// The forge hosting that change request.
    forge: Option<String>,
    /// The host the call is meant for.
    server_id: Option<String>,
}

/// How a create asks for its workspace directory.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Isolation {
    /// Adopt an existing directory.
    Local,
    /// Cut a new worktree.
    Worktree,
}

/// The worktree shape a create asks for.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum WorktreeMode {
    /// Cut a new branch from a base.
    BranchOff,
    /// Check out an existing branch.
    CheckoutBranch,
    /// Check out a change request.
    CheckoutPr,
}

/// One `list_workspaces` call, as its schema describes it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListWorkspaces {
    /// Whether background workspaces are listed.
    include_background: Option<bool>,
    /// The host the call is meant for.
    server_id: Option<String>,
}

/// One `archive_workspace` call, as its schema describes it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArchiveWorkspace {
    /// The workspace to archive.
    workspace_id: String,
}

/// Deserializes a call's arguments into the tool's own request type.
fn parse<T: DeserializeOwned>(arguments: Value) -> Result<T, CallError> {
    serde_json::from_value(arguments)
        .map_err(|error| CallError::InvalidArguments(error.to_string()))
}

/// Answers `create_workspace`.
async fn create(
    state: &Arc<DaemonState>,
    caller: Option<&StoredAgent>,
    arguments: Value,
) -> Result<ToolOutcome, CallError> {
    let input: CreateWorkspace = parse(arguments)?;
    validate_create(&input)?;
    if let Some(refusal) = unsupported(&input, &state.server_id) {
        return Ok(ToolOutcome::Failed(refusal));
    }
    let cwd = match source_cwd(state, caller, &input).await {
        Ok(cwd) => cwd,
        Err(refusal) => return Ok(ToolOutcome::Failed(refusal)),
    };
    let request = CreatePaseoWorktreeRequest {
        request_id: "mcp:create_workspace".to_string(),
        cwd,
        project_id: input.project_id.clone(),
        worktree_slug: input.worktree_slug.clone(),
        name_context: None,
        attachments: None,
        first_agent_context: None,
        ref_name: input.base_branch.clone(),
        action: Some("branch-off".to_string()),
        checkout_source: None,
        github_pr_number: None,
    };
    let message =
        SessionMessage::Known(KnownMessage::CreatePaseoWorktreeRequest(Box::new(request)));
    let Some(answered) = crate::worktrees::serve(state, &message).await else {
        return Ok(ToolOutcome::Failed(
            "the worktree family did not answer a create request".to_string(),
        ));
    };
    // The app learns about a new workspace the way it learns about any other one: on the feed
    // every socket reads, never through a ws caller's own notice queue.
    for notice in answered.notices {
        let _ = state.push_events.send(notice);
    }
    let SessionMessage::Known(KnownMessage::CreatePaseoWorktreeResponse(response)) =
        answered.answer
    else {
        return Ok(ToolOutcome::Failed(
            "the worktree family answered a foreign message".to_string(),
        ));
    };
    if let Some(error) = response.payload.error {
        return Ok(ToolOutcome::Failed(error));
    }
    let Some(descriptor) = response.payload.workspace else {
        return Ok(ToolOutcome::Failed(
            "the worktree was not recorded".to_string(),
        ));
    };
    let summary = {
        let workspaces = state.workspaces.read().await;
        workspaces
            .iter()
            .find(|workspace| workspace.workspace_id == descriptor.id)
            .map(summary_of)
    };
    summary.map_or_else(
        || {
            Ok(ToolOutcome::Failed(format!(
                "the new workspace {} is not in the registry",
                descriptor.id
            )))
        },
        |summary| {
            Ok(ToolOutcome::Ok {
                structured_content: summary,
            })
        },
    )
}

/// Rejects an argument its schema forbids, before any work runs.
fn validate_create(input: &CreateWorkspace) -> Result<(), CallError> {
    for (field, value) in [
        ("title", input.title.as_deref()),
        ("worktreeSlug", input.worktree_slug.as_deref()),
        ("branchName", input.branch_name.as_deref()),
        ("baseBranch", input.base_branch.as_deref()),
        ("branch", input.branch.as_deref()),
        ("forge", input.forge.as_deref()),
        ("serverId", input.server_id.as_deref()),
    ] {
        if value.is_some_and(|value| value.trim().is_empty()) {
            return Err(CallError::InvalidArguments(format!(
                "{field} must not be empty"
            )));
        }
    }
    if let Some(pr_number) = input.pr_number {
        if pr_number == 0 || pr_number > 9_007_199_254_740_991 {
            return Err(CallError::InvalidArguments(
                "prNumber must be a positive integer".to_string(),
            ));
        }
    }
    Ok(())
}

/// What this daemon cannot materialize, named exactly, or `None` when it can serve the call.
///
/// Upstream provisions a directory workspace and checks out branches and change requests; this
/// daemon does neither, and a silently accepted input would produce a workspace the caller never
/// asked for.
fn unsupported(input: &CreateWorkspace, server_id: &str) -> Option<String> {
    if let Some(refusal) = foreign_host(input.server_id.as_deref(), server_id) {
        return Some(refusal);
    }
    if matches!(input.isolation, Isolation::Local) {
        return Some(
            "isolation 'local' is not supported by this daemon: it has no directory-workspace \
             provisioning and only records a workspace through a worktree (use isolation \
             'worktree')"
                .to_string(),
        );
    }
    match input.mode {
        Some(WorktreeMode::CheckoutBranch) => {
            return Some(
                "mode 'checkout-branch' is not supported by this daemon: it only cuts a new \
                 branch (branch-off)"
                    .to_string(),
            );
        }
        Some(WorktreeMode::CheckoutPr) => {
            return Some(
                "mode 'checkout-pr' is not supported by this daemon: checking out a change request \
                 is not implemented"
                    .to_string(),
            );
        }
        Some(WorktreeMode::BranchOff) | None => {}
    }
    if input.branch.is_some() || input.pr_number.is_some() || input.forge.is_some() {
        return Some("branch, prNumber, and forge require a checkout mode".to_string());
    }
    if input.title.is_some() {
        return Some(
            "title is not supported by this daemon: a new worktree keeps its derived name"
                .to_string(),
        );
    }
    if input.branch_name.is_some() {
        return Some(
            "branchName is not supported by this daemon: the new branch is named after worktreeSlug"
                .to_string(),
        );
    }
    if input.background == Some(true) {
        return Some(
            "background workspaces are not supported by this daemon: a workspace it creates is \
             always visible"
                .to_string(),
        );
    }
    None
}

/// Refuses a `serverId` that names a host other than this daemon.
///
/// Upstream routes these tools to the host the caller named; this daemon is the only host it can
/// answer for, so a foreign name is named back rather than silently answered with its own state.
fn foreign_host(server_id: Option<&str>, own: &str) -> Option<String> {
    let target = server_id?;
    (target != own).then(|| {
        format!("serverId '{target}' names another host: this daemon serves only its own worktrees")
    })
}

/// Expands a leading `~`, `~/...`, or `~\...` against `USERPROFILE` or `HOME`, matching
/// `tools/agents.rs::expand_user_path`.
fn expand_tilde(trimmed: &str) -> String {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok()
        .filter(|value| !value.is_empty());
    let Some(home) = home else {
        return trimmed.to_string();
    };
    if trimmed == "~" {
        return home;
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        let mut path = std::path::PathBuf::from(home);
        path.push(rest);
        return path.to_string_lossy().into_owned();
    }
    trimmed.to_string()
}

/// The directory the worktree is cut from: the request's `path` (with `~` expanded, then resolved
/// against `caller.cwd` when relative), else the named project's root, else `caller.cwd`.
///
/// Mirrors upstream `packages/server/src/server/agent/tools/paseo-tools.ts:915-935, 1492-1576`;
/// a caller-less request that supplies neither `path` nor `projectId` is refused instead of
/// guessing.
async fn source_cwd(
    state: &Arc<DaemonState>,
    caller: Option<&StoredAgent>,
    input: &CreateWorkspace,
) -> Result<String, String> {
    if let Some(trimmed) = input
        .path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty())
    {
        let expanded = expand_tilde(trimmed);
        if Path::new(&expanded).is_relative() {
            if let Some(agent) = caller {
                return Ok(Path::new(&agent.cwd)
                    .join(&expanded)
                    .to_string_lossy()
                    .into_owned());
            }
        }
        return Ok(expanded);
    }
    if let Some(project_id) = &input.project_id {
        let projects = state.projects.read().await;
        return projects
            .iter()
            .find(|project| &project.project_id == project_id && project.archived_at.is_none())
            .map(|project| project.root_path.clone())
            .ok_or_else(|| format!("Project not found: {project_id}"));
    }
    if let Some(agent) = caller {
        return Ok(agent.cwd.clone());
    }
    Err("path is required: this daemon has no caller workspace to default to".to_string())
}

/// Answers `list_workspaces`.
async fn list(state: &Arc<DaemonState>, arguments: Value) -> Result<ToolOutcome, CallError> {
    let input: ListWorkspaces = parse(arguments)?;
    if let Some(refusal) = foreign_host(input.server_id.as_deref(), &state.server_id) {
        return Ok(ToolOutcome::Failed(refusal));
    }
    let include_background = input.include_background.unwrap_or(false);
    let projects = state.projects.read().await.clone();
    let workspaces = state.workspaces.read().await.clone();
    // The same filters the ws directory applies: an archived record is gone, a background one is
    // opt-in, and a record whose project is archived or unknown is skipped.
    let summaries: Vec<Value> = workspaces
        .iter()
        .filter(|workspace| workspace.archived_at.is_none())
        .filter(|workspace| include_background || !workspace.background)
        .filter(|workspace| {
            projects.iter().any(|project| {
                project.project_id == workspace.project_id && project.archived_at.is_none()
            })
        })
        .map(summary_of)
        .collect();
    Ok(ToolOutcome::Ok {
        structured_content: json!({ "workspaces": summaries }),
    })
}

/// The automation summary upstream's handlers return for one workspace record.
fn summary_of(workspace: &Workspace) -> Value {
    let mut summary = Map::new();
    summary.insert("workspaceId".to_string(), json!(workspace.workspace_id));
    summary.insert("projectId".to_string(), json!(workspace.project_id));
    summary.insert("cwd".to_string(), json!(workspace.cwd));
    summary.insert(
        "isolation".to_string(),
        json!(if workspace.kind == WorkspaceKind::Worktree {
            "worktree"
        } else {
            "local"
        }),
    );
    summary.insert("kind".to_string(), json!(kind_of(workspace.kind)));
    summary.insert("title".to_string(), json!(workspace.title));
    summary.insert("background".to_string(), json!(workspace.background));
    if let Some(parent) = &workspace.parent_workspace_id {
        summary.insert("parentWorkspaceId".to_string(), json!(parent));
    }
    Value::Object(summary)
}

/// The registry spelling of a workspace kind.
const fn kind_of(kind: WorkspaceKind) -> &'static str {
    match kind {
        WorkspaceKind::LocalCheckout => "local_checkout",
        WorkspaceKind::Worktree => "worktree",
        WorkspaceKind::Directory => "directory",
    }
}

/// Answers `archive_workspace`.
async fn archive(state: &Arc<DaemonState>, arguments: Value) -> Result<ToolOutcome, CallError> {
    let input: ArchiveWorkspace = parse(arguments)?;
    if input.workspace_id.trim().is_empty() {
        return Err(CallError::InvalidArguments(
            "workspaceId must not be empty".to_string(),
        ));
    }
    let (cwd, existed) = {
        let workspaces = state.workspaces.read().await;
        // Upstream archives an active workspace and answers this exact message otherwise, which
        // covers a record that never existed and one that is already archived.
        let active = workspaces.iter().find(|workspace| {
            workspace.workspace_id == input.workspace_id && workspace.archived_at.is_none()
        });
        let Some(workspace) = active else {
            return Ok(ToolOutcome::Failed(format!(
                "Workspace not found: {}",
                input.workspace_id
            )));
        };
        (workspace.cwd.clone(), Path::new(&workspace.cwd).exists())
    };
    let request = PaseoWorktreeArchiveRequest {
        request_id: "mcp:archive_workspace".to_string(),
        worktree_path: None,
        repo_root: None,
        branch_name: None,
        workspace_id: Some(input.workspace_id.clone()),
        scope: Some(ArchiveScope::Workspace),
        delete_worktree_from_disk: None,
    };
    let message = SessionMessage::Known(KnownMessage::PaseoWorktreeArchiveRequest(request));
    let Some(answered) = crate::worktrees::serve(state, &message).await else {
        return Ok(ToolOutcome::Failed(
            "the worktree family did not answer an archive request".to_string(),
        ));
    };
    // The archive itself already announced every removed workspace on `push_events`; its notices
    // are the asker's copy of those same messages, and an MCP caller has no queue to drain.
    let SessionMessage::Known(KnownMessage::PaseoWorktreeArchiveResponse(response)) =
        answered.answer
    else {
        return Ok(ToolOutcome::Failed(
            "the worktree family answered a foreign message".to_string(),
        ));
    };
    if let Some(error) = response.payload.error {
        return Ok(ToolOutcome::Failed(error.message));
    }
    // `removedDirectory` is upstream's report of what the archive did to the disk. The backend
    // does not return it, so it is observed: the directory existed before and is gone after.
    let removed_directory = existed && !Path::new(&cwd).exists();
    Ok(ToolOutcome::Ok {
        structured_content: json!({
            "workspaceId": input.workspace_id,
            "archivedAgentIds": response.payload.removed_agents.unwrap_or_default(),
            "removedDirectory": removed_directory,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::PathBuf;
    use std::process::Command;

    use paseo_model::project::{PersistedProjectKind, Project};
    use paseo_store::{DaemonConfig, PaseoHome};

    /// A daemon state on a scratch home the test owns.
    fn state() -> Arc<DaemonState> {
        let root = std::env::temp_dir().join(format!("paseo-tools-ws-{}", uuid::Uuid::new_v4()));
        DaemonState::new(
            PaseoHome::at(root),
            DaemonConfig::default(),
            "127.0.0.1:0".to_string(),
            None,
            Some(std::env::temp_dir()),
            None,
        )
    }

    /// A path as this daemon stores it: forward slashes, no Windows verbatim prefix.
    fn slash(path: &Path) -> String {
        path.to_string_lossy().replace('\\', "/")
    }

    fn git(dir: &Path, args: &[&str]) {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// A scratch repository with one commit, outside the workspace.
    fn repository(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "paseo-tools-{label}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).expect("create the scratch repository");
        git(&root, &["init", "-q", "-b", "main"]);
        git(&root, &["config", "user.name", "Paseo Tests"]);
        git(&root, &["config", "user.email", "tests@example.com"]);
        std::fs::write(root.join("a.txt"), "hello\n").expect("write the tracked file");
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-qm", "init"]);
        root
    }

    /// The project a scratch repository is registered under.
    fn project(root: &Path) -> Project {
        Project {
            project_id: "prj_tools".to_string(),
            root_path: slash(root),
            kind: PersistedProjectKind::Git,
            display_name: "tools".to_string(),
            project_key: None,
            custom_name: None,
            custom_icon_revision: None,
            created_at: "2026-11-29T00:00:00Z".to_string(),
            updated_at: "2026-11-29T00:00:00Z".to_string(),
            archived_at: None,
        }
    }

    /// The checkout record a create is anchored by, as the registry would hold it.
    fn checkout(root: &Path, project_id: &str) -> Workspace {
        Workspace {
            parent_workspace_id: None,
            workspace_id: "wks_checkout".to_string(),
            project_id: project_id.to_string(),
            cwd: slash(root),
            kind: WorkspaceKind::LocalCheckout,
            display_name: "tools".to_string(),
            title: None,
            branch: Some("main".to_string()),
            head: None,
            worktree_root: None,
            base_branch: None,
            is_paseo_owned_worktree: false,
            main_repo_root: None,
            worktree_manager_plugin_id: None,
            created_at: "2026-11-29T00:00:00Z".to_string(),
            updated_at: "2026-11-29T00:00:00Z".to_string(),
            archived_at: None,
            auto_archived_change_request_url: None,
            pinned_at: None,
            labels: None,
            metadata: Map::new(),
            untrusted_source: None,
            background: false,
        }
    }

    /// A state whose registry holds one checkout of a scratch repository.
    async fn anchored(label: &str) -> (Arc<DaemonState>, Project) {
        let root = repository(label);
        let state = state();
        let project = project(&root);
        state.projects.write().await.push(project.clone());
        state
            .workspaces
            .write()
            .await
            .push(checkout(&root, &project.project_id));
        (state, project)
    }

    fn refused(outcome: Result<ToolOutcome, CallError>) -> String {
        match outcome {
            Ok(ToolOutcome::Failed(message)) => message,
            Ok(ToolOutcome::Ok { .. }) => panic!("expected a refusal"),
            Err(CallError::InvalidArguments(message)) => {
                panic!("expected a refusal, not invalid arguments: {message}")
            }
            Err(CallError::UnknownTool) => panic!("expected a refusal, not an unknown tool"),
        }
    }

    fn succeeded(outcome: Result<ToolOutcome, CallError>) -> Value {
        match outcome {
            Ok(ToolOutcome::Ok { structured_content }) => structured_content,
            Ok(ToolOutcome::Failed(message)) => panic!("expected a success: {message}"),
            Err(CallError::InvalidArguments(message)) => {
                panic!("expected a success, not invalid arguments: {message}")
            }
            Err(CallError::UnknownTool) => panic!("expected a success, not an unknown tool"),
        }
    }

    struct TempCleanup(Vec<PathBuf>);

    impl Drop for TempCleanup {
        fn drop(&mut self) {
            for path in &self.0 {
                let _ = std::fs::remove_dir_all(path);
            }
        }
    }

    fn caller_agent(id: &str, cwd: &str) -> StoredAgent {
        serde_json::from_value(json!({
            "id": id,
            "provider": "claude",
            "cwd": cwd,
            "workspaceId": "wks_checkout",
            "createdAt": "2026-11-29T00:00:00Z",
            "updatedAt": "2026-11-29T00:00:00Z",
        }))
        .expect("a stored agent")
    }

    #[tokio::test]
    async fn create_workspace_branch_offs_a_worktree_and_reports_the_summary() {
        let (state, project) = anchored("create").await;
        let root = project.root_path.clone();

        let summary = succeeded(
            call(
                &state,
                None,
                "create_workspace",
                json!({"isolation": "worktree", "path": root, "worktreeSlug": "tools-work"}),
            )
            .await
            .expect("create_workspace is a known tool"),
        );

        assert_eq!(summary["projectId"], project.project_id);
        assert_eq!(summary["isolation"], "worktree");
        assert_eq!(summary["kind"], "worktree");
        assert_eq!(summary["title"], Value::Null);
        assert_eq!(summary["background"], false);
        assert!(summary.get("parentWorkspaceId").is_none());
        let cwd = summary["cwd"].as_str().expect("a cwd").to_string();
        assert!(cwd.contains("/.worktrees/tools-work"), "{cwd}");
        assert!(Path::new(&cwd).is_dir(), "the worktree exists on disk");
        assert!(summary["workspaceId"]
            .as_str()
            .expect("an id")
            .starts_with("wks_"));
        assert_eq!(state.workspaces.read().await.len(), 2);
    }

    #[tokio::test]
    async fn create_workspace_refuses_a_local_directory_it_cannot_provision() {
        let (state, _) = anchored("local").await;

        let message = refused(
            call(
                &state,
                None,
                "create_workspace",
                json!({"isolation": "local"}),
            )
            .await
            .expect("create_workspace is a known tool"),
        );

        assert!(message.contains("isolation 'local'"), "{message}");
        assert!(message.contains("directory-workspace"), "{message}");
    }

    #[tokio::test]
    async fn create_workspace_refuses_the_worktree_shapes_it_does_not_implement() {
        let (state, _) = anchored("modes").await;

        let checkout_pr = refused(
            call(
                &state,
                None,
                "create_workspace",
                json!({"isolation": "worktree", "mode": "checkout-pr", "prNumber": 7}),
            )
            .await
            .expect("create_workspace is a known tool"),
        );
        assert!(checkout_pr.contains("'checkout-pr'"), "{checkout_pr}");

        let checkout_branch = refused(
            call(
                &state,
                None,
                "create_workspace",
                json!({"isolation": "worktree", "mode": "checkout-branch", "branch": "main"}),
            )
            .await
            .expect("create_workspace is a known tool"),
        );
        assert!(
            checkout_branch.contains("'checkout-branch'"),
            "{checkout_branch}"
        );

        let title = refused(
            call(
                &state,
                None,
                "create_workspace",
                json!({"isolation": "worktree", "path": "/tmp/x", "title": "Renamed"}),
            )
            .await
            .expect("create_workspace is a known tool"),
        );
        assert!(title.contains("title"), "{title}");

        let background = refused(
            call(
                &state,
                None,
                "create_workspace",
                json!({"isolation": "worktree", "path": "/tmp/x", "background": true}),
            )
            .await
            .expect("create_workspace is a known tool"),
        );
        assert!(background.contains("background"), "{background}");
    }

    #[tokio::test]
    async fn create_workspace_rejects_arguments_its_schema_forbids() {
        let state = state();

        for arguments in [
            json!({}),
            json!({"isolation": "branch"}),
            json!({"isolation": "worktree", "worktreeSlug": ""}),
            json!({"isolation": "worktree", "prNumber": 0}),
            json!({"isolation": 7}),
        ] {
            match call(&state, None, "create_workspace", arguments.clone()).await {
                Some(Err(CallError::InvalidArguments(_))) => {}
                _ => panic!("expected invalid arguments for {arguments}"),
            }
        }
    }

    #[tokio::test]
    async fn create_workspace_needs_a_path_or_a_known_project() {
        let state = state();

        let message = refused(
            call(
                &state,
                None,
                "create_workspace",
                json!({"isolation": "worktree"}),
            )
            .await
            .expect("create_workspace is a known tool"),
        );
        assert!(message.contains("path is required"), "{message}");

        let unknown = refused(
            call(
                &state,
                None,
                "create_workspace",
                json!({"isolation": "worktree", "projectId": "prj_missing"}),
            )
            .await
            .expect("create_workspace is a known tool"),
        );
        assert_eq!(unknown, "Project not found: prj_missing");
    }

    #[tokio::test]
    async fn create_workspace_with_caller_defaults_to_caller_cwd_when_path_and_project_omitted() {
        let (state, project) = anchored("caller-default").await;
        let _cleanup = TempCleanup(vec![
            state.home.root().to_path_buf(),
            PathBuf::from(&project.root_path),
        ]);
        let caller = caller_agent("agt_caller", &project.root_path);

        let summary = succeeded(
            call(
                &state,
                Some(&caller),
                "create_workspace",
                json!({"isolation": "worktree", "worktreeSlug": "caller-default"}),
            )
            .await
            .expect("create_workspace is a known tool"),
        );

        assert_eq!(summary["projectId"], project.project_id);
        assert_eq!(summary["kind"], "worktree");
        let cwd = summary["cwd"].as_str().expect("a cwd");
        assert!(cwd.contains("/.worktrees/caller-default"), "{cwd}");
        assert!(Path::new(cwd).is_dir(), "the worktree exists on disk");
    }

    #[tokio::test]
    async fn create_workspace_with_caller_resolves_relative_path_against_caller_cwd() {
        let (state, project) = anchored("caller-relative").await;
        let _cleanup = TempCleanup(vec![
            state.home.root().to_path_buf(),
            PathBuf::from(&project.root_path),
        ]);
        let caller = caller_agent("agt_caller", &project.root_path);

        let summary = succeeded(
            call(
                &state,
                Some(&caller),
                "create_workspace",
                json!({"isolation": "worktree", "path": ".", "worktreeSlug": "caller-rel"}),
            )
            .await
            .expect("create_workspace is a known tool"),
        );

        assert_eq!(summary["projectId"], project.project_id);
        let cwd = summary["cwd"].as_str().expect("a cwd");
        assert!(cwd.contains("/.worktrees/caller-rel"), "{cwd}");
        assert!(Path::new(cwd).is_dir(), "the worktree exists on disk");
    }

    #[tokio::test]
    async fn source_cwd_expands_tilde_instead_of_joining_onto_caller_cwd() {
        let home = std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .expect("USERPROFILE or HOME must be set");
        let state = state();
        let caller_cwd = PathBuf::from(&home).join("caller-workspace");
        let caller = caller_agent("agt_caller", &slash(&caller_cwd));

        let tilde_sub: CreateWorkspace =
            serde_json::from_value(json!({"isolation": "worktree", "path": "~/repo"}))
                .expect("parse CreateWorkspace");
        let resolved = source_cwd(&state, Some(&caller), &tilde_sub)
            .await
            .expect("source_cwd resolves ~/repo");
        assert_eq!(
            PathBuf::from(&resolved),
            PathBuf::from(&home).join("repo"),
            "~/repo must expand against home, not join onto caller.cwd ({resolved})"
        );
        assert!(
            !resolved.contains("caller-workspace"),
            "expanded path must not be joined onto caller.cwd: {resolved}"
        );

        let bare_tilde: CreateWorkspace =
            serde_json::from_value(json!({"isolation": "worktree", "path": "~"}))
                .expect("parse CreateWorkspace");
        let resolved_home = source_cwd(&state, Some(&caller), &bare_tilde)
            .await
            .expect("source_cwd resolves ~");
        assert_eq!(PathBuf::from(&resolved_home), PathBuf::from(&home));

        let backslash_tilde: CreateWorkspace =
            serde_json::from_value(json!({"isolation": "worktree", "path": "~\\sub\\repo"}))
                .expect("parse CreateWorkspace");
        let resolved_bs = source_cwd(&state, Some(&caller), &backslash_tilde)
            .await
            .expect("source_cwd resolves ~\\sub\\repo");
        assert_eq!(
            PathBuf::from(&resolved_bs),
            PathBuf::from(&home).join("sub\\repo")
        );
    }

    #[tokio::test]
    async fn list_workspaces_reports_active_summaries_and_the_empty_case() {
        let empty = state();
        assert_eq!(
            succeeded(
                call(&empty, None, "list_workspaces", json!({}))
                    .await
                    .expect("list_workspaces is a known tool")
            ),
            json!({"workspaces": []})
        );

        let (state, project) = anchored("list").await;
        {
            let mut workspaces = state.workspaces.write().await;
            let mut hidden = checkout(Path::new(&project.root_path), &project.project_id);
            hidden.workspace_id = "wks_hidden".to_string();
            hidden.display_name = "hidden".to_string();
            hidden.background = true;
            workspaces.push(hidden);
        }

        let visible = succeeded(
            call(&state, None, "list_workspaces", json!({}))
                .await
                .expect("list_workspaces is a known tool"),
        );
        let entries = visible["workspaces"].as_array().expect("a list");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["workspaceId"], "wks_checkout");
        assert_eq!(entries[0]["isolation"], "local");
        assert_eq!(entries[0]["kind"], "local_checkout");

        let all = succeeded(
            call(
                &state,
                None,
                "list_workspaces",
                json!({"includeBackground": true}),
            )
            .await
            .expect("list_workspaces is a known tool"),
        );
        assert_eq!(all["workspaces"].as_array().expect("a list").len(), 2);

        let foreign = refused(
            call(
                &state,
                None,
                "list_workspaces",
                json!({"serverId": "other"}),
            )
            .await
            .expect("list_workspaces is a known tool"),
        );
        assert!(foreign.contains("another host"), "{foreign}");
    }

    #[tokio::test]
    async fn archive_workspace_archives_the_record_and_removes_its_directory() {
        let (state, project) = anchored("archive").await;
        let created = succeeded(
            call(
                &state,
                None,
                "create_workspace",
                json!({"isolation": "worktree", "path": project.root_path, "worktreeSlug": "gone"}),
            )
            .await
            .expect("create_workspace is a known tool"),
        );
        let id = created["workspaceId"].as_str().expect("an id").to_string();
        let cwd = created["cwd"].as_str().expect("a cwd").to_string();

        let archived = succeeded(
            call(
                &state,
                None,
                "archive_workspace",
                json!({"workspaceId": id.clone()}),
            )
            .await
            .expect("archive_workspace is a known tool"),
        );

        assert_eq!(archived["workspaceId"], id);
        assert_eq!(archived["archivedAgentIds"], json!([]));
        assert_eq!(archived["removedDirectory"], true);
        assert!(!Path::new(&cwd).exists(), "the worktree is gone");
        let workspaces = state.workspaces.read().await;
        let record = workspaces
            .iter()
            .find(|workspace| workspace.workspace_id == id)
            .expect("the record stays, archived");
        assert!(record.archived_at.is_some());
    }

    #[tokio::test]
    async fn archive_workspace_refuses_an_unknown_id_with_upstreams_message() {
        let (state, _) = anchored("archive-missing").await;

        let message = refused(
            call(
                &state,
                None,
                "archive_workspace",
                json!({"workspaceId": "wks_missing"}),
            )
            .await
            .expect("archive_workspace is a known tool"),
        );

        assert_eq!(message, "Workspace not found: wks_missing");
    }

    #[test]
    fn every_tool_carries_the_catalog_contract_an_agent_caches() {
        let tools: Vec<ToolDef> = super::definitions()
            .into_iter()
            .chain(crate::tools::permissions::definitions())
            .chain(crate::tools::providers::definitions())
            .collect();

        assert_eq!(tools.len(), 8);
        for tool in tools {
            assert!(!tool.name.is_empty(), "a tool needs a name");
            assert!(!tool.title.is_empty(), "{} has no title", tool.name);
            assert!(
                !tool.description.is_empty(),
                "{} has no description",
                tool.name
            );
            assert_eq!(
                tool.input_schema["type"], "object",
                "{} must describe an object",
                tool.name
            );
        }
    }
}
