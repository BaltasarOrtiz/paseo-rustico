//! The reversible git writes: commit, switch branch, discard changes.
//!
//! Every test builds its own repository under the system temp directory, registers it as the only
//! workspace, and runs the daemon over it. A "remote" is another temp directory, never a URL.

mod common;

use std::path::Path;

use common::git_repo::{register_workspace, Repo};
use common::{handshake, Harness, Ws};
use serde_json::{json, Value};

const FALLBACK_MESSAGE: &str = "Update files";
const DIRTY_TREE: &str =
    "Working directory has uncommitted changes. Commit or stash before switching branches.";
const OUTSIDE_WORKSPACE: &str = "The path is outside the workspace";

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

async fn commit(ws: &mut Ws, cwd: &Path, message: Option<&str>, add_all: Option<bool>) -> Value {
    let mut request = json!({
        "type": "checkout_commit_request",
        "cwd": cwd.to_string_lossy(),
        "requestId": "commit-1"
    });
    if let Some(message) = message {
        request["message"] = json!(message);
    }
    if let Some(add_all) = add_all {
        request["addAll"] = json!(add_all);
    }
    ask(ws, request, "checkout_commit_response").await
}

async fn switch(ws: &mut Ws, cwd: &Path, branch: &str) -> Value {
    ask(
        ws,
        json!({
            "type": "checkout_switch_branch_request",
            "cwd": cwd.to_string_lossy(),
            "branch": branch,
            "requestId": "switch-1"
        }),
        "checkout_switch_branch_response",
    )
    .await
}

async fn discard(ws: &mut Ws, cwd: &Path, paths: &[&str]) -> Value {
    ask(
        ws,
        json!({
            "type": "checkout.discard_changes.request",
            "cwd": cwd.to_string_lossy(),
            "paths": paths,
            "requestId": "discard-1"
        }),
        "checkout.discard_changes.response",
    )
    .await
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).expect("read the file")
}

fn current_branch(repo: &Repo) -> String {
    repo.git(&["branch", "--show-current"]).trim().to_string()
}

/// The workspace update that follows a successful switch.
async fn upsert_notice(ws: &mut Ws) -> Value {
    let update = ws.next_json().await;
    assert_eq!(
        update["message"]["type"], "workspace_update",
        "got {update}"
    );
    let payload = update["message"]["payload"].clone();
    assert_eq!(payload["kind"], "upsert", "got {payload}");
    payload
}

// ------------------------------------------------------------------ commit

#[tokio::test]
async fn a_commit_without_a_message_uses_the_fallback_and_leaves_a_clean_tree() {
    let repo = Repo::new("cw-commit-fallback");
    repo.write("README.md", "hello\n");
    repo.commit("init");
    repo.write("next.txt", "one\n");
    let (_harness, mut ws) = daemon_over(repo.root()).await;
    let cwd = repo.root().to_string_lossy().into_owned();

    let answer = commit(&mut ws, repo.root(), None, None).await;
    assert_eq!(answer["success"], true, "answer = {answer}");
    assert_eq!(answer["error"], Value::Null);
    assert_eq!(answer["requestId"], "commit-1");
    assert_eq!(answer["cwd"], cwd);
    assert_eq!(
        repo.git(&["log", "-1", "--pretty=%s"]).trim(),
        FALLBACK_MESSAGE
    );
    assert_eq!(repo.git(&["status", "--porcelain"]).trim(), "");
}

#[tokio::test]
async fn a_commit_uses_the_trimmed_message() {
    let repo = Repo::new("cw-commit-message");
    repo.write("README.md", "hello\n");
    repo.commit("init");
    repo.write("next.txt", "one\n");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = commit(&mut ws, repo.root(), Some("  chore: tidy  "), None).await;
    assert_eq!(answer["success"], true, "answer = {answer}");
    assert_eq!(answer["error"], Value::Null);
    assert_eq!(
        repo.git(&["log", "-1", "--pretty=%s"]).trim(),
        "chore: tidy"
    );
    assert_eq!(repo.git(&["status", "--porcelain"]).trim(), "");
}

#[tokio::test]
async fn a_commit_outside_a_repository_is_not_a_git_repo() {
    let directory = common::git_repo::scratch("cw-commit-not-a-repo");
    let (_harness, mut ws) = daemon_over(&directory).await;

    let answer = commit(&mut ws, &directory, None, None).await;
    assert_eq!(answer["success"], false, "answer = {answer}");
    assert_eq!(answer["error"]["code"], "NOT_GIT_REPO", "answer = {answer}");
    assert!(
        answer["error"]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()),
        "answer = {answer}"
    );
}

#[tokio::test]
async fn a_commit_without_add_all_commits_only_what_was_staged() {
    let repo = Repo::new("cw-commit-staged");
    repo.write("a.txt", "one\n");
    repo.write("b.txt", "one\n");
    repo.commit("init");
    repo.write("a.txt", "two\n");
    repo.write("b.txt", "two\n");
    repo.git(&["add", "a.txt"]);
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = commit(&mut ws, repo.root(), Some("staged only"), Some(false)).await;
    assert_eq!(answer["success"], true, "answer = {answer}");
    assert_eq!(answer["error"], Value::Null);
    let files = repo.git(&["show", "--name-only", "--pretty=format:", "HEAD"]);
    assert_eq!(files.trim(), "a.txt");
    assert_eq!(repo.git(&["status", "--porcelain"]).trim(), "M b.txt");
}

// ------------------------------------------------------------------ switch

#[tokio::test]
async fn switching_to_a_local_branch_moves_head_and_announces_the_workspace() {
    let repo = Repo::new("cw-switch-local");
    repo.write("README.md", "hello\n");
    repo.commit("init");
    repo.create_branch("feature");
    repo.checkout_branch("main");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = switch(&mut ws, repo.root(), "feature").await;
    assert_eq!(answer["success"], true, "answer = {answer}");
    assert_eq!(answer["error"], Value::Null);
    assert_eq!(answer["requestId"], "switch-1");
    assert_eq!(answer["branch"], "feature");
    assert_eq!(answer["source"], "local");
    assert_eq!(current_branch(&repo), "feature");

    let notice = upsert_notice(&mut ws).await;
    assert_eq!(notice["workspace"]["id"], "wks_checkout");
}

#[tokio::test]
async fn switching_to_the_current_branch_answers_without_running_git() {
    let repo = Repo::new("cw-switch-current");
    repo.write("README.md", "hello\n");
    repo.commit("init");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = switch(&mut ws, repo.root(), "main").await;
    assert_eq!(answer["success"], true, "answer = {answer}");
    assert_eq!(answer["error"], Value::Null);
    assert_eq!(answer["branch"], "main");
    assert_eq!(answer["source"], "local");
    assert_eq!(current_branch(&repo), "main");

    let notice = upsert_notice(&mut ws).await;
    assert_eq!(notice["workspace"]["id"], "wks_checkout");
}

#[tokio::test]
async fn switching_with_a_dirty_tree_is_refused_with_the_exact_message() {
    let repo = Repo::new("cw-switch-dirty");
    repo.write("README.md", "hello\n");
    repo.commit("init");
    repo.create_branch("feature");
    repo.checkout_branch("main");
    repo.write("README.md", "changed\n");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = switch(&mut ws, repo.root(), "feature").await;
    assert_eq!(answer["success"], false, "answer = {answer}");
    assert_eq!(answer["error"]["code"], "UNKNOWN");
    assert_eq!(answer["error"]["message"], DIRTY_TREE);
    assert_eq!(current_branch(&repo), "main");
}

#[tokio::test]
async fn switching_to_an_unknown_branch_names_it() {
    let repo = Repo::new("cw-switch-unknown");
    repo.write("README.md", "hello\n");
    repo.commit("init");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = switch(&mut ws, repo.root(), "nope").await;
    assert_eq!(answer["success"], false, "answer = {answer}");
    assert_eq!(answer["error"]["code"], "UNKNOWN");
    assert_eq!(answer["error"]["message"], "Branch not found: nope");
    assert_eq!(current_branch(&repo), "main");
}

#[tokio::test]
async fn switching_to_a_remote_only_branch_creates_it_locally() {
    let repo = Repo::new("cw-switch-remote");
    repo.write("README.md", "hello\n");
    repo.commit("init");
    let remote = Repo::bare("cw-switch-remote-origin");
    repo.add_remote("origin", remote.root());
    repo.push_branch("origin", "main");
    repo.create_branch("feature");
    repo.write_and_commit("feature.txt", "feature\n", "feature");
    repo.push_branch("origin", "feature");
    repo.checkout_branch("main");
    repo.git(&["branch", "-D", "feature"]);
    repo.git(&["fetch", "origin"]);
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = switch(&mut ws, repo.root(), "feature").await;
    assert_eq!(answer["success"], true, "answer = {answer}");
    assert_eq!(answer["error"], Value::Null);
    assert_eq!(answer["branch"], "feature");
    assert_eq!(answer["source"], "remote");
    assert_eq!(current_branch(&repo), "feature");
    let created = repo.git(&["rev-parse", "--verify", "refs/heads/feature"]);
    assert_eq!(created.trim().len(), 40);

    let notice = upsert_notice(&mut ws).await;
    assert_eq!(notice["workspace"]["id"], "wks_checkout");
}

// ------------------------------------------------------------------ discard

#[tokio::test]
async fn discard_restores_unstages_and_deletes_the_named_paths() {
    let repo = Repo::new("cw-discard");
    repo.write("tracked.txt", "one\n");
    repo.write("staged.txt", "one\n");
    repo.commit("init");
    repo.write("tracked.txt", "two\n");
    repo.write("staged.txt", "two\n");
    repo.write("untracked.txt", "new\n");
    repo.git(&["add", "staged.txt"]);
    let (_harness, mut ws) = daemon_over(repo.root()).await;
    let cwd = repo.root().to_string_lossy().into_owned();

    let answer = discard(
        &mut ws,
        repo.root(),
        &["tracked.txt", "staged.txt", "untracked.txt"],
    )
    .await;
    assert_eq!(answer["success"], true, "answer = {answer}");
    assert_eq!(answer["error"], Value::Null);
    assert_eq!(answer["requestId"], "discard-1");
    assert_eq!(answer["cwd"], cwd);
    // The restored bytes come back through the platform's line-ending conversion.
    assert_eq!(read(&repo.root().join("tracked.txt")).trim(), "one");
    assert_eq!(read(&repo.root().join("staged.txt")).trim(), "one");
    assert!(!repo.root().join("untracked.txt").exists());
    assert_eq!(repo.git(&["status", "--porcelain"]).trim(), "");
}

#[tokio::test]
async fn an_empty_path_list_succeeds_without_touching_anything() {
    let repo = Repo::new("cw-discard-empty");
    repo.write("tracked.txt", "one\n");
    repo.commit("init");
    repo.write("tracked.txt", "two\n");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = discard(&mut ws, repo.root(), &[]).await;
    assert_eq!(answer["success"], true, "answer = {answer}");
    assert_eq!(answer["error"], Value::Null);
    assert_eq!(read(&repo.root().join("tracked.txt")), "two\n");
}

#[tokio::test]
async fn a_path_that_escapes_the_workspace_is_refused() {
    let repo = Repo::new("cw-discard-escape");
    repo.write("tracked.txt", "one\n");
    repo.commit("init");
    repo.write("tracked.txt", "two\n");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    for path in ["../x", ".git/config"] {
        let answer = discard(&mut ws, repo.root(), &[path]).await;
        assert_eq!(answer["success"], false, "path = {path}: {answer}");
        assert_eq!(answer["error"]["code"], "NOT_ALLOWED", "path = {path}");
        assert_eq!(
            answer["error"]["message"], OUTSIDE_WORKSPACE,
            "path = {path}"
        );
    }
    assert_eq!(read(&repo.root().join("tracked.txt")), "two\n");
}
