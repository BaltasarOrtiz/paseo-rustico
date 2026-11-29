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
