//! The Paseo worktree family: list, create and archive.
//!
//! These tests are the first place the daemon mutates a repository, so the interesting cases are the refusals:
//! a name that escapes, a directory that is not a Paseo worktree, an action this unit does not serve. Every test
//! builds its own repository with a commit, its own scratch directory and its own home.

mod common;

use std::path::{Path, PathBuf};

use common::git_repo::{register_workspace, Repo};
use common::{handshake, Harness, Ws};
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
