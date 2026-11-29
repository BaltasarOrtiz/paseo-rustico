//! The git writes that talk to a remote: pull and push.
//!
//! Every repository is a fresh directory under the system temp directory, and a "remote" is a bare
//! repository in another one. Nothing here names a network address, and no repository outside the
//! temp tree is touched.

mod common;

use std::path::{Path, PathBuf};

use common::git_repo::{register_workspace, Repo};
use common::{handshake, Harness, Ws};
use serde_json::{json, Value};

const NO_ORIGIN: &str = "Remote 'origin' is not configured.";
const NO_PULL_BRANCH: &str = "Unable to determine current branch for pull";
const NO_PUSH_BRANCH: &str = "Unable to determine current branch for push";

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

async fn push(ws: &mut Ws, cwd: &Path) -> Value {
    ask(
        ws,
        json!({
            "type": "checkout_push_request",
            "cwd": cwd.to_string_lossy(),
            "requestId": "push-1"
        }),
        "checkout_push_response",
    )
    .await
}

async fn pull(ws: &mut Ws, cwd: &Path) -> Value {
    ask(
        ws,
        json!({
            "type": "checkout_pull_request",
            "cwd": cwd.to_string_lossy(),
            "requestId": "pull-1"
        }),
        "checkout_pull_response",
    )
    .await
}

/// A successful answer: the echo, and an error that is written as null.
fn assert_succeeded(answer: &Value, cwd: &Path, request_id: &str) {
    let cwd = cwd.to_string_lossy();
    assert_eq!(answer["success"], true, "answer = {answer}");
    assert_eq!(answer["error"], Value::Null, "answer = {answer}");
    assert_eq!(answer["cwd"], cwd.as_ref(), "answer = {answer}");
    assert_eq!(answer["requestId"], request_id, "answer = {answer}");
}

/// A refused answer: UNKNOWN with the exact message, and the echo.
fn assert_refused(answer: &Value, cwd: &Path, request_id: &str, message: &str) {
    let cwd = cwd.to_string_lossy();
    assert_eq!(answer["success"], false, "answer = {answer}");
    assert_eq!(answer["cwd"], cwd.as_ref(), "answer = {answer}");
    assert_eq!(answer["requestId"], request_id, "answer = {answer}");
    assert_eq!(answer["error"]["code"], "UNKNOWN", "answer = {answer}");
    assert_eq!(answer["error"]["message"], message, "answer = {answer}");
}

/// No merge or rebase may be left half applied behind the answer.
fn assert_nothing_half_applied(repo: &Repo) {
    let git_dir = repo.root().join(".git");
    for state in ["MERGE_HEAD", "rebase-merge", "rebase-apply"] {
        assert!(
            !git_dir.join(state).exists(),
            ".git/{state} must not survive the answer"
        );
    }
}

/// A bare repository whose default branch is main, so a clone checks it out.
fn bare_remote(label: &str) -> Repo {
    let remote = Repo::bare(label);
    remote.git(&["symbolic-ref", "HEAD", "refs/heads/main"]);
    remote
}

/// A repository published to a fresh bare origin, with main tracking origin/main.
fn published(label: &str) -> (Repo, Repo) {
    let repo = Repo::new(label);
    repo.write("a.txt", "one\n");
    repo.commit("init");
    let origin = bare_remote(&format!("{label}-origin"));
    repo.add_remote("origin", origin.root());
    repo.push_branch("origin", "main");
    repo.set_upstream("origin", "main");
    // A diverged pull merges or rebases depending on this, and the test pins the merging one.
    repo.git(&["config", "pull.rebase", "false"]);
    (repo, origin)
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).expect("read the file")
}

/// The commit id a bare repository holds for a branch.
fn remote_tip(remote: &Repo, branch: &str) -> String {
    remote
        .git(&["rev-parse", &format!("refs/heads/{branch}")])
        .trim()
        .to_string()
}

fn local_tip(repo: &Repo) -> String {
    repo.git(&["rev-parse", "HEAD"]).trim().to_string()
}

/// The git directory a worktree resolves to, which a linked worktree keeps outside itself.
fn worktree_git_dir(repo: &Repo, worktree: &Path) -> PathBuf {
    let label = worktree.to_string_lossy().into_owned();
    let printed = repo.git(&["-C", &label, "rev-parse", "--git-dir"]);
    let printed = PathBuf::from(printed.trim());
    if printed.is_absolute() {
        printed
    } else {
        worktree.join(printed)
    }
}

// ------------------------------------------------------------------ push

#[tokio::test]
async fn a_push_without_a_remote_names_origin() {
    let repo = Repo::new("cw-push-no-origin");
    repo.write("a.txt", "one\n");
    repo.commit("init");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = push(&mut ws, repo.root()).await;
    assert_refused(&answer, repo.root(), "push-1", NO_ORIGIN);
}

#[tokio::test]
async fn a_push_on_a_detached_head_cannot_name_a_branch() {
    let repo = Repo::new("cw-push-detached");
    repo.write("a.txt", "one\n");
    repo.commit("init");
    repo.git(&["checkout", "-q", "--detach"]);
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = push(&mut ws, repo.root()).await;
    assert_refused(&answer, repo.root(), "push-1", NO_PUSH_BRANCH);
}

#[tokio::test]
async fn a_push_publishes_the_branch_to_the_bare_origin() {
    let repo = Repo::new("cw-push-publish");
    repo.write("a.txt", "one\n");
    repo.commit("init");
    let origin = bare_remote("cw-push-publish-origin");
    repo.add_remote("origin", origin.root());
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = push(&mut ws, repo.root()).await;
    assert_succeeded(&answer, repo.root(), "push-1");
    assert_eq!(remote_tip(&origin, "main"), local_tip(&repo));
}

#[tokio::test]
async fn a_push_with_an_upstream_updates_that_remote_branch() {
    let (repo, origin) = published("cw-push-upstream");
    let (_harness, mut ws) = daemon_over(repo.root()).await;
    repo.write_and_commit("b.txt", "two\n", "two");

    let answer = push(&mut ws, repo.root()).await;
    assert_succeeded(&answer, repo.root(), "push-1");
    assert_eq!(remote_tip(&origin, "main"), local_tip(&repo));
}

// ------------------------------------------------------------------ pull

#[tokio::test]
async fn a_pull_on_a_detached_head_cannot_name_a_branch() {
    let (repo, _origin) = published("cw-pull-detached");
    repo.git(&["checkout", "-q", "--detach"]);
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = pull(&mut ws, repo.root()).await;
    assert_refused(&answer, repo.root(), "pull-1", NO_PULL_BRANCH);
    assert_nothing_half_applied(&repo);
}

#[tokio::test]
async fn a_pull_without_an_upstream_is_unknown_and_leaves_no_merge() {
    let repo = Repo::new("cw-pull-no-upstream");
    repo.write("a.txt", "one\n");
    repo.commit("init");
    let origin = bare_remote("cw-pull-no-upstream-origin");
    repo.add_remote("origin", origin.root());
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = pull(&mut ws, repo.root()).await;
    let cwd = repo.root().to_string_lossy();
    assert_eq!(answer["success"], false, "answer = {answer}");
    assert_eq!(answer["cwd"], cwd.as_ref(), "answer = {answer}");
    assert_eq!(answer["requestId"], "pull-1", "answer = {answer}");
    assert_eq!(answer["error"]["code"], "UNKNOWN", "answer = {answer}");
    assert!(
        answer["error"]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()),
        "answer = {answer}"
    );
    assert_nothing_half_applied(&repo);
}

#[tokio::test]
async fn a_pull_fast_forwards_after_another_clone_pushed() {
    let (repo, origin) = published("cw-pull-fast-forward");
    let other = Repo::clone_from(origin.root(), "cw-pull-fast-forward-other");
    other.write_and_commit("b.txt", "two\n", "second");
    other.push_branch("origin", "main");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = pull(&mut ws, repo.root()).await;
    assert_succeeded(&answer, repo.root(), "pull-1");
    assert_eq!(read(&repo.root().join("b.txt")).trim(), "two");
    assert_eq!(local_tip(&repo), remote_tip(&origin, "main"));
    assert_nothing_half_applied(&repo);
}

#[tokio::test]
async fn a_diverged_pull_is_aborted_and_reported_as_unknown() {
    let (repo, origin) = published("cw-pull-diverged");
    let other = Repo::clone_from(origin.root(), "cw-pull-diverged-other");
    other.write_and_commit("a.txt", "theirs\n", "theirs");
    other.push_branch("origin", "main");
    repo.write_and_commit("a.txt", "ours\n", "ours");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = pull(&mut ws, repo.root()).await;
    assert_eq!(answer["success"], false, "answer = {answer}");
    assert_eq!(answer["requestId"], "pull-1", "answer = {answer}");
    // A conflicted pull is aborted and the original error is rethrown, so it is never a conflict.
    assert_eq!(answer["error"]["code"], "UNKNOWN", "answer = {answer}");
    assert!(
        answer["error"]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()),
        "answer = {answer}"
    );
    assert_nothing_half_applied(&repo);
    // The tree is still the one it was before the pull, and it still works.
    assert_eq!(read(&repo.root().join("a.txt")).trim(), "ours");
    assert_eq!(repo.git(&["status", "--porcelain"]).trim(), "");
    assert_eq!(repo.git(&["branch", "--show-current"]).trim(), "main");
}

#[tokio::test]
async fn a_diverged_pull_in_a_linked_worktree_is_aborted_too() {
    let repo = Repo::new("cw-pull-worktree");
    repo.write("a.txt", "one\n");
    repo.commit("init");
    let origin = bare_remote("cw-pull-worktree-origin");
    repo.add_remote("origin", origin.root());
    repo.push_branch("origin", "main");
    repo.set_upstream("origin", "main");
    repo.git(&["config", "pull.rebase", "false"]);

    // Publish the branch first, then commit locally, so the branch diverges from what it tracks.
    repo.create_branch("feature");
    repo.push_branch("origin", "feature");
    repo.set_upstream("origin", "feature");
    repo.write_and_commit("a.txt", "ours\n", "ours");
    repo.checkout_branch("main");
    let worktree = repo.root().join(".worktrees").join("feature");
    std::fs::create_dir_all(worktree.parent().expect("the worktree has a parent"))
        .expect("create the worktrees directory");
    let path = worktree.to_string_lossy().into_owned();
    repo.git(&["worktree", "add", "-q", &path, "feature"]);

    // Another clone moves the same file, so this pull cannot fast-forward or merge cleanly.
    let other = Repo::clone_from(origin.root(), "cw-pull-worktree-other");
    other.git(&["checkout", "-q", "feature"]);
    other.write_and_commit("a.txt", "theirs\n", "theirs");
    other.push_branch("origin", "feature");

    let (_harness, mut ws) = daemon_over(&worktree).await;
    let answer = pull(&mut ws, &worktree).await;
    assert_eq!(answer["success"], false, "answer = {answer}");
    assert_eq!(answer["cwd"], path.as_str(), "answer = {answer}");
    assert_eq!(answer["requestId"], "pull-1", "answer = {answer}");
    assert_eq!(answer["error"]["code"], "UNKNOWN", "answer = {answer}");

    let status = repo.git(&["-C", &path, "status", "--porcelain"]);
    for entry in status.lines() {
        let state = entry.get(..2).unwrap_or_default();
        assert!(
            !["UU", "AA", "DD"].contains(&state),
            "the worktree kept an unmerged entry: {entry}"
        );
    }
    let git_dir = worktree_git_dir(&repo, &worktree);
    assert!(
        !git_dir.join("MERGE_HEAD").exists(),
        "{} must not survive the answer",
        git_dir.join("MERGE_HEAD").display()
    );
    assert_eq!(status.trim(), "");
    assert_eq!(read(&worktree.join("a.txt")).trim(), "ours");
}
