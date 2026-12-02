//! The Paseo worktree family: list, create and archive.
//!
//! These tests are the first place the daemon mutates a repository, so the interesting cases are the refusals:
//! a name that escapes, a directory that is not a Paseo worktree, an action this unit does not serve. Every test
//! builds its own repository with a commit, its own scratch directory and its own home.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::git_repo::{register_workspace, Repo};
use common::{handshake, Harness, Ws};
use paseo_daemon::provider_subagents::{Event as SubagentEvent, Upsert as SubagentUpsert};
use paseo_daemon::DaemonState;
use paseo_model::agent::StoredAgent;
use paseo_model::workspace::Workspace;
use paseo_store::{DaemonConfig, PaseoHome};
use serde_json::{json, Value};

async fn daemon_over(cwd: &Path) -> (Harness, Ws) {
    let home = Harness::scratch_home();
    register_workspace(&home, cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    (harness, ws)
}

async fn ask(ws: &mut Ws, message: Value, expect: &str) -> Value {
    ws.send(json!({ "type": "session", "message": message }))
        .await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], expect, "got {frame}");
    frame["message"]["payload"].clone()
}

async fn list(ws: &mut Ws, cwd: &Path) -> Value {
    ask(
        ws,
        json!({ "type": "paseo_worktree_list_request", "requestId": "w-1",
                "cwd": cwd.to_string_lossy() }),
        "paseo_worktree_list_response",
    )
    .await
}

/// A repository with one commit, and a worktree cut from it under .worktrees/.
fn repo_with_worktree(label: &str) -> (Repo, String, PathBuf) {
    let repo = Repo::new(label);
    repo.write("README.md", "hello\n");
    repo.commit("init");
    let path = repo.root().join(".worktrees").join("wt-one");
    repo.git(&[
        "worktree",
        "add",
        "-b",
        "wt-one",
        path.to_str().unwrap(),
        "HEAD",
    ]);
    (repo, "wt-one".to_string(), path)
}

// ------------------------------------------------------------------ list

#[tokio::test]
async fn a_paseo_worktree_is_listed_with_its_branch_and_head() {
    let (repo, branch, path) = repo_with_worktree("wt-list");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = list(&mut ws, repo.root()).await;
    assert_eq!(answer["error"], Value::Null, "answer = {answer}");
    let worktrees = answer["worktrees"].as_array().expect("worktrees");
    assert_eq!(worktrees.len(), 1, "worktrees = {worktrees:?}");
    let entry = &worktrees[0];
    // git prints the path with forward slashes on every platform.
    assert_eq!(
        entry["worktreePath"],
        path.to_string_lossy().replace('\\', "/").as_str()
    );
    assert_eq!(entry["branchName"], branch.as_str());
    assert!(
        entry["head"].as_str().is_some_and(|head| head.len() == 40),
        "head = {}",
        entry["head"]
    );
    assert!(
        entry["createdAt"]
            .as_str()
            .is_some_and(|value| value.contains('T')),
        "createdAt = {}",
        entry["createdAt"]
    );
}

#[tokio::test]
async fn a_worktree_outside_dot_worktrees_is_not_listed() {
    let (repo, _branch, _path) = repo_with_worktree("wt-list-outside");
    let elsewhere = common::git_repo::scratch("wt-list-elsewhere");
    repo.git(&[
        "worktree",
        "add",
        "-b",
        "elsewhere",
        elsewhere.to_str().unwrap(),
        "HEAD",
    ]);
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = list(&mut ws, repo.root()).await;
    let worktrees = answer["worktrees"].as_array().expect("worktrees");
    assert_eq!(worktrees.len(), 1, "only the paseo one: {worktrees:?}");
}

#[tokio::test]
async fn a_repository_with_no_worktrees_answers_an_empty_list() {
    let repo = Repo::new("wt-list-empty");
    repo.write("README.md", "hello\n");
    repo.commit("init");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = list(&mut ws, repo.root()).await;
    assert_eq!(answer["error"], Value::Null);
    assert_eq!(answer["worktrees"], json!([]));
}

#[tokio::test]
async fn a_list_without_a_directory_is_refused() {
    let repo = Repo::new("wt-list-missing");
    repo.write("README.md", "x");
    repo.commit("init");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = ask(
        &mut ws,
        json!({ "type": "paseo_worktree_list_request", "requestId": "w-2" }),
        "paseo_worktree_list_response",
    )
    .await;
    assert_eq!(answer["error"]["code"], "UNKNOWN");
    assert_eq!(answer["error"]["message"], "cwd or repoRoot is required");
}

#[tokio::test]
async fn a_list_outside_every_workspace_is_refused() {
    let repo = Repo::new("wt-list-inside");
    repo.write("README.md", "x");
    repo.commit("init");
    let outside = Repo::new("wt-list-unregistered");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = list(&mut ws, outside.root()).await;
    assert_eq!(answer["error"]["code"], "NOT_ALLOWED", "answer = {answer}");
    assert_eq!(answer["worktrees"], json!([]));
}

// ------------------------------------------------------------------ create

async fn create(ws: &mut Ws, cwd: &Path, slug: &str) -> Value {
    ask(
        ws,
        json!({ "type": "create_paseo_worktree_request", "requestId": "c-1",
                "cwd": cwd.to_string_lossy(), "worktreeSlug": slug, "action": "branch-off" }),
        "create_paseo_worktree_response",
    )
    .await
}

fn forwarded(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[tokio::test]
async fn a_worktree_is_created_recorded_and_announced() {
    let repo = Repo::new("wt-create");
    repo.write("README.md", "hello\n");
    repo.commit("init");
    let (harness, mut ws) = daemon_over(repo.root()).await;

    let answer = create(&mut ws, repo.root(), "feature-one").await;
    assert_eq!(answer["error"], Value::Null, "answer = {answer}");
    assert_eq!(answer["errorCode"], Value::Null);
    assert_eq!(answer["setupTerminalId"], Value::Null);
    let workspace = &answer["workspace"];
    let id = workspace["id"].as_str().expect("id");
    assert!(id.starts_with("wks_"), "id = {id}");
    assert_eq!(workspace["workspaceKind"], "worktree");
    assert_eq!(workspace["name"], "feature-one");
    let path = repo.root().join(".worktrees").join("feature-one");
    assert_eq!(workspace["workspaceDirectory"], forwarded(&path));
    assert!(
        path.join("README.md").is_file(),
        "the worktree has the file"
    );

    // The sidebar is told right after the answer.
    let update = ws.next_json().await;
    assert_eq!(
        update["message"]["type"], "workspace_update",
        "got {update}"
    );
    assert_eq!(update["message"]["payload"]["kind"], "upsert");
    assert_eq!(update["message"]["payload"]["workspace"]["id"], id);

    let registry = std::fs::read_to_string(harness.home.root().join("projects/workspaces.json"))
        .expect("registry");
    let records: Value = serde_json::from_str(&registry).expect("json");
    let record = records
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["workspaceId"] == id)
        .unwrap_or_else(|| panic!("no record for {id}: {records}"));
    assert_eq!(record["kind"], "worktree");
    assert_eq!(record["branch"], "feature-one");
    assert_eq!(record["isPaseoOwnedWorktree"], true);
    assert_eq!(record["mainRepoRoot"], forwarded(repo.root()));
    assert_eq!(record["archivedAt"], Value::Null);
}

#[tokio::test]
async fn a_repeated_slug_gets_a_free_directory_and_branch() {
    let repo = Repo::new("wt-create-again");
    repo.write("README.md", "hello\n");
    repo.commit("init");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let first = create(&mut ws, repo.root(), "repeat").await;
    assert_eq!(first["error"], Value::Null, "answer = {first}");
    let _ = ws.next_json().await;

    let second = create(&mut ws, repo.root(), "repeat").await;
    assert_eq!(second["error"], Value::Null, "answer = {second}");
    let _ = ws.next_json().await;

    assert_eq!(
        second["workspace"]["workspaceDirectory"],
        forwarded(&repo.root().join(".worktrees").join("repeat-1"))
    );
    let branches = repo.git(&["worktree", "list", "--porcelain"]);
    assert!(
        branches.contains("branch refs/heads/repeat\n"),
        "{branches}"
    );
    assert!(
        branches.contains("branch refs/heads/repeat-2\n"),
        "{branches}"
    );
}

#[tokio::test]
async fn a_branch_that_already_exists_is_not_reused() {
    let repo = Repo::new("wt-create-branch");
    repo.write("README.md", "hello\n");
    repo.commit("init");
    repo.git(&["branch", "taken"]);
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = create(&mut ws, repo.root(), "taken").await;
    assert_eq!(answer["error"], Value::Null, "answer = {answer}");
    let branches = repo.git(&["worktree", "list", "--porcelain"]);
    assert!(
        branches.contains("branch refs/heads/taken-2\n"),
        "{branches}"
    );
}

#[tokio::test]
async fn a_name_that_slugifies_to_nothing_is_refused() {
    let repo = Repo::new("wt-create-empty");
    repo.write("README.md", "hello\n");
    repo.commit("init");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = create(&mut ws, repo.root(), "..").await;
    assert_eq!(answer["workspace"], Value::Null);
    assert_eq!(answer["error"], "Branch name cannot be empty");
    assert_eq!(answer["errorCode"], "unknown");
    let worktrees = repo.root().join(".worktrees");
    assert!(!worktrees.exists() || std::fs::read_dir(&worktrees).unwrap().count() == 0);
}

#[tokio::test]
async fn checking_out_a_change_request_is_refused() {
    let repo = Repo::new("wt-create-checkout");
    repo.write("README.md", "hello\n");
    repo.commit("init");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = ask(
        &mut ws,
        json!({ "type": "create_paseo_worktree_request", "requestId": "c-2",
                "cwd": repo.root().to_string_lossy(), "worktreeSlug": "pr-1",
                "action": "checkout", "githubPrNumber": 7 }),
        "create_paseo_worktree_response",
    )
    .await;
    assert_eq!(answer["workspace"], Value::Null);
    assert!(
        answer["error"]
            .as_str()
            .is_some_and(|message| message.contains("not implemented")),
        "answer = {answer}"
    );
    let worktrees = repo.root().join(".worktrees");
    assert!(!worktrees.exists() || std::fs::read_dir(&worktrees).unwrap().count() == 0);
}

#[tokio::test]
async fn an_unsafe_base_ref_is_refused() {
    let repo = Repo::new("wt-create-ref");
    repo.write("README.md", "hello\n");
    repo.commit("init");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = ask(
        &mut ws,
        json!({ "type": "create_paseo_worktree_request", "requestId": "c-3",
                "cwd": repo.root().to_string_lossy(), "worktreeSlug": "safe",
                "refName": "--force" }),
        "create_paseo_worktree_response",
    )
    .await;
    assert_eq!(answer["workspace"], Value::Null);
    assert_eq!(answer["error"], "Unknown branch: --force");
    let worktrees = repo.root().join(".worktrees");
    assert!(!worktrees.exists() || std::fs::read_dir(&worktrees).unwrap().count() == 0);
}

#[tokio::test]
async fn a_create_outside_every_workspace_is_refused() {
    let repo = Repo::new("wt-create-inside");
    repo.write("README.md", "hello\n");
    repo.commit("init");
    let outside = Repo::new("wt-create-outside");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = create(&mut ws, outside.root(), "nope").await;
    assert_eq!(answer["workspace"], Value::Null);
    assert_eq!(answer["errorCode"], "unknown");
}

// ------------------------------------------------------------------ archive

/// Adds a worktree record to the registry the daemon read at start.
fn seed_worktree(
    home: &paseo_store::PaseoHome,
    path: &Path,
    branch: &str,
    id: &str,
    repo_root: &Path,
) {
    let file = home.workspaces_path();
    let mut records: Value =
        serde_json::from_str(&std::fs::read_to_string(&file).expect("registry")).expect("json");
    let path = forwarded(path);
    records.as_array_mut().expect("array").push(json!({
        "workspaceId": id,
        "projectId": "prj_1",
        "cwd": path,
        "kind": "worktree",
        "displayName": branch,
        "title": null,
        "branch": branch,
        "worktreeRoot": path,
        "baseBranch": "main",
        "isPaseoOwnedWorktree": true,
        "mainRepoRoot": forwarded(repo_root),
        "createdAt": "2026-11-29T00:00:00Z",
        "updatedAt": "2026-11-29T00:00:00Z",
        "archivedAt": null
    }));
    std::fs::write(&file, records.to_string()).expect("write registry");
}

/// Adds an agent record owned by a workspace, so an archive can report it.
fn seed_agent(home: &paseo_store::PaseoHome, cwd: &Path, workspace_id: &str, id: &str) {
    std::fs::create_dir_all(home.agents_path()).expect("agents dir");
    std::fs::write(
        home.agents_path().join(format!("{id}.json")),
        json!({
            "id": id,
            "provider": "claude",
            "cwd": forwarded(cwd),
            "workspaceId": workspace_id,
            "createdAt": "2026-11-29T00:00:00Z",
            "updatedAt": "2026-11-29T00:00:00Z",
            "lastStatus": "idle"
        })
        .to_string(),
    )
    .expect("write agent");
}

/// A repository with a commit and one worktree record at .worktrees/<branch>.
fn repo_with_record(label: &str, id: &str) -> (Repo, PathBuf, paseo_store::PaseoHome) {
    let repo = Repo::new(label);
    repo.write("README.md", "hello\n");
    repo.commit("init");
    let path = repo.root().join(".worktrees").join("wt-archive");
    repo.git(&[
        "worktree",
        "add",
        "-b",
        "wt-archive",
        path.to_str().unwrap(),
        "HEAD",
    ]);
    let home = Harness::scratch_home();
    register_workspace(&home, repo.root(), None);
    seed_worktree(&home, &path, "wt-archive", id, repo.root());
    (repo, path, home)
}

async fn archive(ws: &mut Ws, request: Value) -> Value {
    ask(ws, request, "paseo_worktree_archive_response").await
}

#[tokio::test]
async fn archiving_a_workspace_removes_its_directory_and_reports_its_agents() {
    let (_repo, path, home) = repo_with_record("wt-archive-one", "wks_archive");
    seed_agent(&home, &path, "wks_archive", "agt_archive");
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let answer = archive(
        &mut ws,
        json!({ "type": "paseo_worktree_archive_request", "requestId": "a-1",
                "worktreePath": path.to_string_lossy(), "scope": "workspace" }),
    )
    .await;
    assert_eq!(answer["success"], true, "answer = {answer}");
    assert_eq!(answer["error"], Value::Null);
    assert_eq!(answer["removedAgents"], json!(["agt_archive"]));
    assert!(!path.exists(), "the directory is gone");

    let update = ws.next_json().await;
    assert_eq!(
        update["message"]["type"], "workspace_update",
        "got {update}"
    );
    assert_eq!(update["message"]["payload"]["kind"], "remove");
    assert_eq!(update["message"]["payload"]["id"], "wks_archive");

    let registry: Value = serde_json::from_str(
        &std::fs::read_to_string(harness.home.root().join("projects/workspaces.json")).unwrap(),
    )
    .unwrap();
    let records = registry.as_array().unwrap();
    let archived = records
        .iter()
        .find(|record| record["workspaceId"] == "wks_archive")
        .unwrap();
    assert!(archived["archivedAt"].is_string() || archived["archivedAt"].is_null());
    assert!(
        archived["archivedAt"].as_str().is_some(),
        "record = {archived}"
    );
    let checkout = records
        .iter()
        .find(|record| record["workspaceId"] == "wks_checkout")
        .unwrap();
    assert_eq!(checkout["archivedAt"], Value::Null);
}

#[tokio::test]
async fn the_worktree_scope_archives_every_record_at_the_path() {
    let (repo, path, home) = repo_with_record("wt-archive-scope", "wks_a");
    seed_worktree(&home, &path, "wt-archive", "wks_b", repo.root());
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let answer = archive(
        &mut ws,
        json!({ "type": "paseo_worktree_archive_request", "requestId": "a-2",
                "worktreePath": path.to_string_lossy(), "scope": "worktree" }),
    )
    .await;
    assert_eq!(answer["success"], true, "answer = {answer}");
    assert!(!path.exists());
    let mut removed = Vec::new();
    for _ in 0..2 {
        let update = ws.next_json().await;
        assert_eq!(update["message"]["payload"]["kind"], "remove");
        removed.push(update["message"]["payload"]["id"].clone());
    }
    assert!(removed.contains(&json!("wks_a")), "removed = {removed:?}");
    assert!(removed.contains(&json!("wks_b")), "removed = {removed:?}");
}

// ------------------------------------------------------- archive audience (S5)

/// An archive reaches every connected socket, not only the one that asked.
///
/// The harness offers no owned-socket helper, so both sockets here are legacy: a legacy socket hears
/// every push, which is the audience this asserts. An owned socket hears only a type it registered,
/// through the existing subscription path, which this test does not invent.
#[tokio::test]
async fn an_archive_is_announced_to_every_connected_socket() {
    let (_repo, path, home) = repo_with_record("wt-archive-audience", "wks_gone");
    let harness = Harness::start_in(home, None).await;
    let mut asker = harness.connect().await;
    handshake(&mut asker).await;
    let mut other = harness.connect().await;
    handshake(&mut other).await;

    let answer = archive(
        &mut asker,
        json!({ "type": "paseo_worktree_archive_request", "requestId": "a-10",
                "worktreePath": path.to_string_lossy(), "scope": "workspace" }),
    )
    .await;
    assert_eq!(answer["success"], true, "answer = {answer}");
    assert!(!path.exists(), "the directory is gone");

    // The asking socket keeps its own after-answer notice.
    let mine = asker.next_json().await;
    assert_eq!(mine["message"]["type"], "workspace_update", "got {mine}");
    assert_eq!(mine["message"]["payload"]["kind"], "remove");
    assert_eq!(mine["message"]["payload"]["id"], "wks_gone");

    // And a socket that never asked hears it too.
    let theirs = other.next_json().await;
    assert_eq!(
        theirs["message"]["type"], "workspace_update",
        "the other socket got {theirs}"
    );
    assert_eq!(theirs["message"]["payload"]["kind"], "remove");
    assert_eq!(theirs["message"]["payload"]["id"], "wks_gone");
}

// ------------------------------------------------------- prune (S6)

#[tokio::test]
async fn archiving_a_worktree_prunes_the_records_of_deleted_ones() {
    let (repo, _path, home) = repo_with_record("wt-prune-records", "wks_prune");
    // A second worktree whose directory disappears behind git's back.
    let gone = repo.root().join(".worktrees").join("wt-gone");
    repo.git(&[
        "worktree",
        "add",
        "-b",
        "wt-gone",
        gone.to_str().unwrap(),
        "HEAD",
    ]);
    std::fs::remove_dir_all(&gone).expect("delete the worktree directory");
    let before = repo.git(&["worktree", "list", "--porcelain"]);
    assert!(before.contains("wt-gone"), "still registered: {before}");

    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    let archived = repo.root().join(".worktrees").join("wt-archive");

    let answer = archive(
        &mut ws,
        json!({ "type": "paseo_worktree_archive_request", "requestId": "a-12",
                "worktreePath": archived.to_string_lossy(), "scope": "workspace" }),
    )
    .await;
    assert_eq!(answer["success"], true, "answer = {answer}");

    let after = repo.git(&["worktree", "list", "--porcelain"]);
    assert!(
        !after.contains("wt-gone"),
        "the deleted worktree was pruned: {after}"
    );
    assert!(
        !after.contains("refs/heads/wt-archive"),
        "the archived worktree is gone: {after}"
    );
}

#[tokio::test]
async fn a_directory_that_is_not_a_paseo_worktree_is_refused() {
    let repo = Repo::new("wt-archive-refused");
    repo.write("README.md", "hello\n");
    repo.commit("init");
    let home = Harness::scratch_home();
    register_workspace(&home, repo.root(), None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let answer = archive(
        &mut ws,
        json!({ "type": "paseo_worktree_archive_request", "requestId": "a-3",
                "worktreePath": repo.root().to_string_lossy(), "scope": "worktree" }),
    )
    .await;
    assert_eq!(answer["success"], false);
    assert_eq!(answer["error"]["code"], "NOT_ALLOWED");
    assert_eq!(
        answer["error"]["message"],
        "Worktree is not a Paseo-owned worktree"
    );
    assert!(repo.root().exists(), "nothing is deleted");
}

#[tokio::test]
async fn an_unknown_workspace_id_is_refused() {
    let (repo, path, home) = repo_with_record("wt-archive-unknown", "wks_known");
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let answer = archive(
        &mut ws,
        json!({ "type": "paseo_worktree_archive_request", "requestId": "a-4",
                "workspaceId": "wks_nope" }),
    )
    .await;
    assert_eq!(answer["success"], false);
    assert_eq!(answer["error"]["code"], "UNKNOWN");
    assert_eq!(answer["error"]["message"], "Workspace not found: wks_nope");
    assert!(path.exists());
    assert!(repo.root().exists());
}

#[tokio::test]
async fn archiving_by_branch_finds_the_worktree() {
    let (repo, path, home) = repo_with_record("wt-archive-branch", "wks_branch");
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let answer = archive(
        &mut ws,
        json!({ "type": "paseo_worktree_archive_request", "requestId": "a-5",
                "repoRoot": repo.root().to_string_lossy(), "branchName": "wt-archive" }),
    )
    .await;
    assert_eq!(answer["success"], true, "answer = {answer}");
    assert!(!path.exists());
}

#[tokio::test]
async fn a_second_record_keeps_the_directory_until_it_is_archived_too() {
    let (repo, path, home) = repo_with_record("wt-archive-last", "wks_first");
    seed_worktree(&home, &path, "wt-archive", "wks_second", repo.root());
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let first = archive(
        &mut ws,
        json!({ "type": "paseo_worktree_archive_request", "requestId": "a-6",
                "workspaceId": "wks_first" }),
    )
    .await;
    assert_eq!(first["success"], true, "answer = {first}");
    assert!(path.exists(), "a live record still uses it");
    // The asker hears its own notice and the broadcast copy of it, so drain both (S11.5).
    for _ in 0..2 {
        let notice = ws.next_json().await;
        assert_eq!(
            notice["message"]["payload"]["kind"], "remove",
            "got {notice}"
        );
        assert_eq!(notice["message"]["payload"]["id"], "wks_first");
    }

    let second = archive(
        &mut ws,
        json!({ "type": "paseo_worktree_archive_request", "requestId": "a-7",
                "workspaceId": "wks_second" }),
    )
    .await;
    assert_eq!(second["success"], true, "answer = {second}");
    assert!(!path.exists(), "the last record took the directory with it");
}

// ------------------------------------------------------------------ registry safety

#[tokio::test]
async fn a_create_with_an_unreadable_registry_does_not_overwrite_it() {
    let repo = Repo::new("wt-create-corrupt");
    repo.write("README.md", "hello\n");
    repo.commit("init");
    let (harness, mut ws) = daemon_over(repo.root()).await;
    let registry = harness.home.root().join("projects/workspaces.json");
    std::fs::write(&registry, "not json").expect("corrupt the registry");

    let answer = create(&mut ws, repo.root(), "feature-one").await;
    assert_eq!(answer["workspace"], Value::Null);
    assert!(
        answer["error"]
            .as_str()
            .is_some_and(|value| !value.is_empty()),
        "answer = {answer}"
    );
    assert_eq!(
        std::fs::read_to_string(&registry).unwrap(),
        "not json",
        "the registry is untouched"
    );
    let worktrees = repo.root().join(".worktrees");
    assert!(
        !worktrees.exists() || std::fs::read_dir(&worktrees).unwrap().count() == 0,
        "the worktree was removed again"
    );
}

#[tokio::test]
async fn an_archive_with_an_unreadable_registry_changes_nothing() {
    let (repo, path, home) = repo_with_record("wt-archive-corrupt", "wks_corrupt");
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    let registry = harness.home.root().join("projects/workspaces.json");
    std::fs::write(&registry, "not json").expect("corrupt the registry");

    let answer = archive(
        &mut ws,
        json!({ "type": "paseo_worktree_archive_request", "requestId": "a-9",
                "workspaceId": "wks_corrupt" }),
    )
    .await;
    assert_eq!(answer["success"], false, "answer = {answer}");
    assert_eq!(answer["error"]["code"], "UNKNOWN");
    assert_eq!(std::fs::read_to_string(&registry).unwrap(), "not json");
    assert!(path.exists(), "the directory stays");
    assert!(repo.root().exists());
}

// ------------------------------------------------ archive ordering & off-loop (S10)

/// A real daemon whose `DaemonState` the test can inspect and gate via its locks.
struct SeededDaemon {
    url: String,
    state: Arc<DaemonState>,
    task: tokio::task::JoinHandle<()>,
    root: PathBuf,
}

impl SeededDaemon {
    async fn connect(&self) -> Ws {
        let (socket, _) = tokio_tungstenite::connect_async(self.url.as_str())
            .await
            .expect("ws connect");
        let mut ws = Ws { socket };
        handshake(&mut ws).await;
        ws
    }

    async fn stop(self) {
        self.task.abort();
        let _ = self.task.await;
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Starts a real WebSocket daemon with registries and agent files loaded from `home`.
async fn start_seeded(home: PaseoHome) -> SeededDaemon {
    let root = home.root().to_path_buf();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("bound addr");
    let state = DaemonState::new(
        home.clone(),
        DaemonConfig::default(),
        addr.to_string(),
        None,
        None,
        None,
    );
    if let Ok(raw) = std::fs::read_to_string(home.workspaces_path()) {
        let workspaces: Vec<Workspace> = serde_json::from_str(&raw).expect("workspaces json");
        *state.workspaces.write().await = workspaces;
    }
    if let Ok(entries) = std::fs::read_dir(home.agents_path()) {
        let mut agents = Vec::new();
        for entry in entries.flatten() {
            let file = entry.path();
            if file.extension().and_then(|ext| ext.to_str()) == Some("json") {
                let raw = std::fs::read_to_string(&file).expect("agent json");
                let agent: StoredAgent = serde_json::from_str(&raw).expect("stored agent");
                agents.push(agent);
            }
        }
        *state.agents.write().await = agents;
    }
    let task = tokio::spawn({
        let state = Arc::clone(&state);
        async move {
            if let Err(error) = paseo_daemon::server::serve(listener, state).await {
                eprintln!("seeded worktree test daemon stopped: {error:#}");
            }
        }
    });
    SeededDaemon {
        url: format!("ws://{addr}/ws"),
        state,
        task,
        root,
    }
}

async fn wait_until_workspace_archived(state: &DaemonState, workspace_id: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let archived = state.workspaces.read().await.iter().any(|workspace| {
            workspace.workspace_id == workspace_id && workspace.archived_at.is_some()
        });
        if archived {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "workspace {workspace_id} was never marked archived in state"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn an_archive_archives_its_agents_before_broadcasting_remove() {
    let (_repo, path, home) = repo_with_record("wt-archive-agent-order", "wks_order");
    seed_agent(&home, &path, "wks_order", "agt_order");
    let daemon = start_seeded(home).await;
    daemon.state.provider_subagents.apply(
        "agt_order",
        "codex",
        SubagentEvent::Upsert(SubagentUpsert {
            id: "child-order".into(),
            ..SubagentUpsert::default()
        }),
    );

    let mut asker = daemon.connect().await;
    let mut other = daemon.connect().await;

    let agent_gate = daemon.state.agent_write.lock().await;
    asker
        .send(json!({
            "type": "session",
            "message": {
                "type": "paseo_worktree_archive_request",
                "requestId": "a-order",
                "worktreePath": path.to_string_lossy(),
                "scope": "workspace"
            }
        }))
        .await;

    // Wait until archive_registry has finished so run_archive is deterministically parked on
    // agent_gate before asserting that no Remove broadcast escaped early.
    wait_until_workspace_archived(&daemon.state, "wks_order").await;

    if let Some(early) = other.try_next_json(Duration::from_millis(200)).await {
        let fetched = ask(
            &mut other,
            json!({
                "type": "fetch_agent_request",
                "requestId": "f-early",
                "agentId": "agt_order"
            }),
            "fetch_agent_response",
        )
        .await;
        drop(agent_gate);
        daemon.stop().await;
        panic!("other socket observed {early} before agents finished archiving; agent = {fetched}");
    }

    drop(agent_gate);

    let remove = other.next_json().await;
    assert_eq!(
        remove["message"]["type"], "workspace_update",
        "got {remove}"
    );
    assert_eq!(remove["message"]["payload"]["kind"], "remove");
    assert_eq!(remove["message"]["payload"]["id"], "wks_order");

    let fetched = ask(
        &mut other,
        json!({
            "type": "fetch_agent_request",
            "requestId": "f-after",
            "agentId": "agt_order"
        }),
        "fetch_agent_response",
    )
    .await;
    assert!(
        fetched["agent"]["archivedAt"].as_str().is_some(),
        "agent must already be archived when Remove arrives: {fetched}"
    );
    let listed = ask(
        &mut other,
        json!({ "type": "fetch_agents_request", "requestId": "l-after" }),
        "fetch_agents_response",
    )
    .await;
    let entries = listed["entries"].as_array().expect("entries");
    assert!(
        !entries
            .iter()
            .any(|entry| entry["agent"]["id"] == "agt_order"),
        "archived agent must not remain in active directory: {listed}"
    );
    assert!(
        daemon.state.provider_subagents.list("agt_order").is_empty(),
        "provider subagents must already be forgotten when Remove arrives"
    );

    let answer = asker.next_json().await;
    assert_eq!(
        answer["message"]["type"], "paseo_worktree_archive_response",
        "got {answer}"
    );
    assert_eq!(answer["message"]["payload"]["success"], true);
    assert_eq!(
        answer["message"]["payload"]["removedAgents"],
        json!(["agt_order"])
    );
    assert!(!path.exists(), "directory is gone when response arrives");

    daemon.stop().await;
}

#[tokio::test]
async fn an_archive_forgets_codex_history_locks_for_its_archived_agents() {
    let (_repo, path, home) = repo_with_record("wt-archive-codex-forget", "wks_codex_forget");
    seed_agent(&home, &path, "wks_codex_forget", "agt_codex_forget");
    let daemon = start_seeded(home).await;
    daemon.state.codex_history_locks.lock().unwrap().insert(
        "agt_codex_forget".to_string(),
        Arc::new(tokio::sync::Mutex::new(())),
    );
    assert!(daemon
        .state
        .codex_history_locks
        .lock()
        .unwrap()
        .contains_key("agt_codex_forget"));

    let mut ws = daemon.connect().await;
    let answer = ask(
        &mut ws,
        json!({
            "type": "paseo_worktree_archive_request",
            "requestId": "a-codex-forget",
            "worktreePath": path.to_string_lossy(),
            "scope": "workspace"
        }),
        "paseo_worktree_archive_response",
    )
    .await;
    assert_eq!(answer["success"], true, "answer = {answer}");
    assert_eq!(answer["removedAgents"], json!(["agt_codex_forget"]));
    assert!(
        !daemon
            .state
            .codex_history_locks
            .lock()
            .unwrap()
            .contains_key("agt_codex_forget"),
        "codex_history_locks must drop entries for agents archived with a worktree"
    );

    daemon.stop().await;
}

#[tokio::test]
async fn an_archive_in_flight_does_not_block_ping_and_removes_directory_before_answering() {
    let (_repo, path, home) = repo_with_record("wt-archive-offloop", "wks_offloop");
    let daemon = start_seeded(home).await;
    let mut ws = daemon.connect().await;

    let gate = daemon.state.worktree_write.lock().await;
    ws.send(json!({
        "type": "session",
        "message": {
            "type": "paseo_worktree_archive_request",
            "requestId": "a-offloop",
            "worktreePath": path.to_string_lossy(),
            "scope": "workspace"
        }
    }))
    .await;

    ws.send(json!({ "type": "ping" })).await;
    let pong = ws
        .try_next_json(Duration::from_millis(500))
        .await
        .expect("socket must answer ping while worktree archive is in flight");
    assert_eq!(pong["type"], "pong", "got {pong}");

    ws.send(json!({
        "type": "session",
        "message": { "type": "daemon.get_status.request", "requestId": "st-offloop" }
    }))
    .await;
    let status = ws
        .try_next_json(Duration::from_millis(500))
        .await
        .expect("socket must answer status request while worktree archive is in flight");
    assert_eq!(
        status["message"]["type"], "daemon.get_status.response",
        "got {status}"
    );
    assert!(path.exists(), "archive is still gated on worktree_write");

    drop(gate);

    let answer = ws.next_json().await;
    assert_eq!(
        answer["message"]["type"], "paseo_worktree_archive_response",
        "got {answer}"
    );
    assert_eq!(answer["message"]["payload"]["requestId"], "a-offloop");
    assert_eq!(answer["message"]["payload"]["success"], true);
    assert!(
        !path.exists(),
        "directory must be gone before archive answers"
    );

    let update = ws.next_json().await;
    assert_eq!(
        update["message"]["type"], "workspace_update",
        "got {update}"
    );
    assert_eq!(update["message"]["payload"]["kind"], "remove");
    assert_eq!(update["message"]["payload"]["id"], "wks_offloop");

    daemon.stop().await;
}

#[tokio::test]
async fn archiving_a_workspace_request_in_flight_does_not_block_ping() {
    let (_repo, path, home) = repo_with_record("wt-archive-ws-offloop", "wks_ws_offloop");
    let daemon = start_seeded(home).await;
    let mut ws = daemon.connect().await;

    let gate = daemon.state.worktree_write.lock().await;
    ws.send(json!({
        "type": "session",
        "message": {
            "type": "archive_workspace_request",
            "requestId": "aw-offloop",
            "workspaceId": "wks_ws_offloop"
        }
    }))
    .await;

    ws.send(json!({ "type": "ping" })).await;
    let pong = ws
        .try_next_json(Duration::from_millis(500))
        .await
        .expect("socket must answer ping while archive_workspace_request is in flight");
    assert_eq!(pong["type"], "pong", "got {pong}");

    drop(gate);

    let answer = ws.next_json().await;
    assert_eq!(
        answer["message"]["type"], "archive_workspace_response",
        "got {answer}"
    );
    assert_eq!(answer["message"]["payload"]["requestId"], "aw-offloop");
    assert_eq!(answer["message"]["payload"]["error"], Value::Null);
    assert!(answer["message"]["payload"]["archivedAt"].is_string());
    assert!(
        !path.exists(),
        "directory must be gone before archive answers"
    );

    let update = ws.next_json().await;
    assert_eq!(
        update["message"]["type"], "workspace_update",
        "got {update}"
    );
    assert_eq!(update["message"]["payload"]["kind"], "remove");
    assert_eq!(update["message"]["payload"]["id"], "wks_ws_offloop");

    daemon.stop().await;
}

#[tokio::test]
async fn an_archive_still_broadcasts_remove_when_the_asking_socket_disconnects() {
    let (_repo, path, home) = repo_with_record("wt-archive-disconnect", "wks_disc");
    let daemon = start_seeded(home).await;
    let mut asker = daemon.connect().await;
    let mut other = daemon.connect().await;

    let gate = daemon.state.worktree_write.lock().await;
    asker
        .send(json!({
            "type": "session",
            "message": {
                "type": "paseo_worktree_archive_request",
                "requestId": "a-disc",
                "worktreePath": path.to_string_lossy(),
                "scope": "workspace"
            }
        }))
        .await;
    // Confirm the socket loop received and spawned the archive before disconnecting.
    asker.send(json!({ "type": "ping" })).await;
    let pong = asker
        .try_next_json(Duration::from_millis(500))
        .await
        .expect("ping answered before disconnect");
    assert_eq!(pong["type"], "pong");
    drop(asker);

    drop(gate);

    let remove = other.next_json().await;
    assert_eq!(
        remove["message"]["type"], "workspace_update",
        "got {remove}"
    );
    assert_eq!(remove["message"]["payload"]["kind"], "remove");
    assert_eq!(remove["message"]["payload"]["id"], "wks_disc");
    assert!(
        !path.exists(),
        "directory removed even after asker disconnected"
    );

    daemon.stop().await;
}
