//! `checkout_status_request` over a throwaway repository.
//!
//! Every test builds its own repository in a temp directory, so nothing here reads or writes the
//! daemon's own working tree. The daemon is told about the directory by writing the workspace
//! registry before it starts: a `cwd` that is not a registered workspace is refused before git
//! runs, which the last test below pins.

mod common;

use std::path::Path;

use common::git_repo::{register_workspace, scratch, Repo};
use common::{handshake, Harness, Ws};
use serde_json::{json, Value};

/// A daemon whose only workspace is `cwd`, and a socket that has said hello.
async fn daemon_over(cwd: &Path, base_branch: Option<&str>) -> (Harness, Ws) {
    let home = Harness::scratch_home();
    register_workspace(&home, cwd, base_branch);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    (harness, ws)
}

/// Asks for the status of `cwd` and returns the response payload.
async fn status(ws: &mut Ws, cwd: &Path, request_id: &str) -> Value {
    ws.send(json!({
        "type": "session",
        "message": {
            "type": "checkout_status_request",
            "cwd": cwd.to_string_lossy(),
            "requestId": request_id
        }
    }))
    .await;
    let frame = ws.next_json().await;
    assert_eq!(
        frame["message"]["type"], "checkout_status_response",
        "expected a status response, got {frame}"
    );
    assert_eq!(frame["message"]["payload"]["requestId"], request_id);
    frame["message"]["payload"].clone()
}

#[tokio::test]
async fn a_clean_repository_reports_its_branch_and_an_undirty_tree() {
    let repo = Repo::new("clean");
    repo.write("a.txt", "hello\n");
    repo.commit("one");

    let (_harness, mut ws) = daemon_over(repo.root(), Some("main")).await;
    let payload = status(&mut ws, repo.root(), "cs-clean").await;

    assert_eq!(payload["isGit"], json!(true));
    assert_eq!(payload["isPaseoOwnedWorktree"], json!(false));
    assert_eq!(payload["error"], json!(null));
    assert_eq!(payload["cwd"], json!(repo.root().to_string_lossy()));
    assert_eq!(payload["currentBranch"], json!("main"));
    assert_eq!(payload["isDirty"], json!(false));
    assert_eq!(payload["baseRef"], json!("main"));
    // The repository has no remote at all: no counts are invented.
    assert_eq!(payload["hasRemote"], json!(false));
    assert_eq!(payload["remoteUrl"], json!(null));
    assert_eq!(payload["aheadBehind"], json!(null));
    assert_eq!(payload["aheadOfOrigin"], json!(null));
    assert_eq!(payload["behindOfOrigin"], json!(null));

    let repo_root = payload["repoRoot"]
        .as_str()
        .expect("a git report names its repository");
    assert!(
        Path::new(repo_root).canonicalize().unwrap() == repo.root().canonicalize().unwrap(),
        "repoRoot must be the repository, got {repo_root}"
    );

    // The optional fields this daemon cannot fill are absent, not guessed.
    for absent in [
        "baseRefExact",
        "comparisonBaseRef",
        "upstreamRef",
        "upstreamState",
        "pullRemote",
        "pushRemote",
        "firstPushRemote",
        "forgeWeb",
        "mainRepoRoot",
    ] {
        assert!(
            payload.get(absent).is_none(),
            "{absent} must be absent: {payload}"
        );
    }
}

#[tokio::test]
async fn a_dirty_repository_says_so() {
    let repo = Repo::new("dirty");
    repo.write("a.txt", "hello\n");
    repo.commit("one");
    repo.write("a.txt", "hello again\n");
    repo.write("untracked.txt", "new\n");

    let (_harness, mut ws) = daemon_over(repo.root(), None).await;
    let payload = status(&mut ws, repo.root(), "cs-dirty").await;

    assert_eq!(payload["isGit"], json!(true));
    assert_eq!(payload["isDirty"], json!(true));
    // No base branch was recorded for this workspace, so none is reported.
    assert_eq!(payload["baseRef"], json!(null));
}

#[tokio::test]
async fn a_detached_head_reports_a_null_branch() {
    let repo = Repo::new("detached");
    repo.write("a.txt", "hello\n");
    repo.commit("one");
    repo.git(&["checkout", "-q", "--detach"]);

    let (_harness, mut ws) = daemon_over(repo.root(), None).await;
    let payload = status(&mut ws, repo.root(), "cs-detached").await;

    assert_eq!(payload["isGit"], json!(true));
    assert_eq!(payload["currentBranch"], json!(null));
    assert_eq!(payload["isDirty"], json!(false));
    // A detached head tracks nothing, so all three counts stay null.
    assert_eq!(payload["aheadBehind"], json!(null));
    assert_eq!(payload["aheadOfOrigin"], json!(null));
    assert_eq!(payload["behindOfOrigin"], json!(null));
}

#[tokio::test]
async fn a_remote_without_an_upstream_reports_the_url_and_no_counts() {
    let remote = Repo::bare("remote");
    let repo = Repo::new("no-upstream");
    repo.write("a.txt", "hello\n");
    repo.commit("one");
    repo.git(&["remote", "add", "origin", &remote.root().to_string_lossy()]);

    let (_harness, mut ws) = daemon_over(repo.root(), None).await;
    let payload = status(&mut ws, repo.root(), "cs-no-upstream").await;

    assert_eq!(payload["hasRemote"], json!(true));
    assert_eq!(payload["remoteUrl"], json!(remote.root().to_string_lossy()));
    // `origin` exists but the branch tracks nothing.
    assert_eq!(payload["aheadBehind"], json!(null));
    assert_eq!(payload["aheadOfOrigin"], json!(null));
    assert_eq!(payload["behindOfOrigin"], json!(null));
}

#[tokio::test]
async fn a_branch_tracking_an_upstream_reports_both_counts() {
    let remote = Repo::bare("tracked-remote");
    let repo = Repo::new("tracked");
    repo.write("a.txt", "hello\n");
    repo.commit("one");
    repo.git(&["remote", "add", "origin", &remote.root().to_string_lossy()]);
    repo.git(&["push", "-q", "--set-upstream", "origin", "main"]);
    repo.write("a.txt", "hello again\n");
    repo.commit("two");

    let (_harness, mut ws) = daemon_over(repo.root(), None).await;
    let payload = status(&mut ws, repo.root(), "cs-tracked").await;

    assert_eq!(payload["hasRemote"], json!(true));
    assert_eq!(payload["aheadBehind"], json!({ "ahead": 1, "behind": 0 }));
    assert_eq!(payload["aheadOfOrigin"], json!(1));
    assert_eq!(payload["behindOfOrigin"], json!(0));
}

#[tokio::test]
async fn a_workspace_that_is_not_a_repository_answers_the_not_git_variant() {
    let directory = scratch("not-a-repo");

    let (_harness, mut ws) = daemon_over(&directory, None).await;
    let payload = status(&mut ws, &directory, "cs-not-git").await;

    assert_eq!(payload["isGit"], json!(false));
    assert_eq!(payload["isPaseoOwnedWorktree"], json!(false));
    // This is a report about the workspace, not a failure.
    assert_eq!(payload["error"], json!(null));
    assert_eq!(payload["hasRemote"], json!(false));
    assert_eq!(payload["remoteUrl"], json!(null));
    for null in [
        "repoRoot",
        "currentBranch",
        "isDirty",
        "baseRef",
        "aheadBehind",
        "aheadOfOrigin",
        "behindOfOrigin",
    ] {
        assert_eq!(payload[null], json!(null), "{null} must be null");
    }

    std::fs::remove_dir_all(&directory).expect("remove the scratch directory");
}

#[tokio::test]
async fn a_cwd_that_is_not_a_registered_workspace_is_refused() {
    let registered = Repo::new("registered");
    registered.write("a.txt", "hello\n");
    registered.commit("one");
    let stranger = Repo::new("stranger");
    stranger.write("secret.txt", "not yours\n");
    stranger.commit("one");

    let (_harness, mut ws) = daemon_over(registered.root(), None).await;
    let payload = status(&mut ws, stranger.root(), "cs-stranger").await;

    assert_eq!(payload["isGit"], json!(false));
    assert_eq!(payload["error"]["code"], json!("UNKNOWN"));
    assert!(
        payload["error"]["message"]
            .as_str()
            .expect("a message")
            .contains("is not a registered workspace directory"),
        "the refusal must say why: {payload}"
    );
    assert_eq!(payload["repoRoot"], json!(null));
}

#[tokio::test]
async fn a_github_origin_reports_its_forge_web_address() {
    let repo = Repo::new("forge-web");
    repo.write("a.txt", "hello\n");
    repo.commit("one");
    // A plain remote, never a cloned one: no network is named or reached.
    repo.git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/acme/widget.git",
    ]);

    let (_harness, mut ws) = daemon_over(repo.root(), None).await;
    let payload = status(&mut ws, repo.root(), "cs-forge-web").await;

    assert_eq!(payload["hasRemote"], json!(true));
    assert_eq!(
        payload["remoteUrl"],
        json!("https://github.com/acme/widget.git")
    );
    // The only key this phase can fill: referenceRepository needs a network gh repo view.
    assert_eq!(payload["forgeWeb"], json!({ "host": "github.com" }));
}
