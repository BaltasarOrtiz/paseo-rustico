//! The merges that move a branch: the current one into its base, and the base into the current one.
//!
//! Every repository is a fresh directory under the system temp directory, registered as the only
//! workspace and reached through the daemon's websocket. No test touches the daemon's own
//! repository, and no merge leaves a half-applied state behind an answer.

mod common;

use std::path::Path;

use common::git_repo::{register_workspace, scratch, Repo};
use common::{handshake, Harness, Ws};
use serde_json::{json, Value};

const MERGE_DIRTY: &str = "Working directory has uncommitted changes.";
const MERGE_SELF: &str = "Cannot merge a branch into itself";
const MERGE_OUTSIDE: &str = "The base branch is checked out outside every registered workspace";
const CONFLICT_TO_BASE: &str = "Merge conflict while merging feature into main";
const CONFLICT_FROM_BASE: &str =
    "Merge conflict while merging main into feature. Please merge manually.";
const BASE_MISSING: &str = "Base ref not found: nope";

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

async fn merge(
    ws: &mut Ws,
    cwd: &Path,
    base_ref: Option<&str>,
    strategy: Option<&str>,
    require_clean_target: Option<bool>,
) -> Value {
    let mut request = json!({
        "type": "checkout_merge_request",
        "cwd": cwd.to_string_lossy(),
        "requestId": "merge-1"
    });
    if let Some(base_ref) = base_ref {
        request["baseRef"] = json!(base_ref);
    }
    if let Some(strategy) = strategy {
        request["strategy"] = json!(strategy);
    }
    if let Some(require_clean_target) = require_clean_target {
        request["requireCleanTarget"] = json!(require_clean_target);
    }
    ask(ws, request, "checkout_merge_response").await
}

async fn merge_from_base(
    ws: &mut Ws,
    cwd: &Path,
    base_ref: Option<&str>,
    require_clean_target: Option<bool>,
) -> Value {
    let mut request = json!({
        "type": "checkout_merge_from_base_request",
        "cwd": cwd.to_string_lossy(),
        "requestId": "merge-base-1"
    });
    if let Some(base_ref) = base_ref {
        request["baseRef"] = json!(base_ref);
    }
    if let Some(require_clean_target) = require_clean_target {
        request["requireCleanTarget"] = json!(require_clean_target);
    }
    ask(ws, request, "checkout_merge_from_base_response").await
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).expect("read the file")
}

fn current_branch(repo: &Repo) -> String {
    repo.git(&["branch", "--show-current"]).trim().to_string()
}

fn tip(repo: &Repo, reference: &str) -> String {
    repo.git(&["rev-parse", reference]).trim().to_string()
}

fn commits(repo: &Repo, reference: &str) -> usize {
    repo.git(&["rev-list", "--count", reference])
        .trim()
        .parse()
        .expect("a commit count")
}

/// The parents of the tip named by reference: more than one means a merge commit.
fn parents(repo: &Repo, reference: &str) -> Vec<String> {
    repo.git(&["rev-list", "--parents", "-n", "1", reference])
        .split_whitespace()
        .map(ToString::to_string)
        .collect()
}

/// A successful answer: the echo, and an error that is written as null.
fn assert_succeeded(answer: &Value, cwd: &Path, request_id: &str) {
    let cwd = cwd.to_string_lossy();
    assert_eq!(answer["success"], true, "answer = {answer}");
    assert_eq!(answer["error"], Value::Null, "answer = {answer}");
    assert_eq!(answer["cwd"], cwd.as_ref(), "answer = {answer}");
    assert_eq!(answer["requestId"], request_id, "answer = {answer}");
}

/// A refused answer: the exact code and message, and the echo.
fn assert_refused(answer: &Value, cwd: &Path, request_id: &str, code: &str, message: &str) {
    let cwd = cwd.to_string_lossy();
    assert_eq!(answer["success"], false, "answer = {answer}");
    assert_eq!(answer["cwd"], cwd.as_ref(), "answer = {answer}");
    assert_eq!(answer["requestId"], request_id, "answer = {answer}");
    assert_eq!(answer["error"]["code"], code, "answer = {answer}");
    assert_eq!(answer["error"]["message"], message, "answer = {answer}");
}

/// No merge may be left half applied behind the answer.
fn assert_nothing_half_applied(repo: &Repo) {
    let git_dir = repo.root().join(".git");
    assert!(
        !git_dir.join("MERGE_HEAD").exists(),
        "a merge state must not survive the answer"
    );
    assert_eq!(
        repo.git(&["diff", "--name-only", "--diff-filter=U"]).trim(),
        "",
        "an unmerged path must not survive the answer"
    );
    for entry in repo.git(&["status", "--porcelain"]).lines() {
        let state = entry.get(..3).unwrap_or_default();
        assert!(
            !["UU ", "AA ", "DD ", "AU ", "UA ", "UD ", "DU "].contains(&state),
            "the tree kept an unmerged entry: {entry}"
        );
    }
}

/// A repository where main and a feature branch each hold a diverging commit of their own.
fn feature_ahead_of_main(label: &str) -> Repo {
    let repo = Repo::new(label);
    repo.write("a.txt", "one\n");
    repo.commit("init");
    repo.create_branch("feature");
    repo.write_and_commit("b.txt", "two\n", "feature work");
    repo.checkout_branch("main");
    repo.write_and_commit("c.txt", "base\n", "main work");
    repo.checkout_branch("feature");
    repo
}

// ------------------------------------------------------------------ merge into the base

#[tokio::test]
async fn a_merge_into_the_base_lands_a_merge_commit_and_restores_the_branch() {
    let repo = feature_ahead_of_main("cw-merge-to-base");
    let feature_before = tip(&repo, "feature");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = merge(&mut ws, repo.root(), Some("main"), None, None).await;
    assert_succeeded(&answer, repo.root(), "merge-1");

    // The request began on feature, and the answer leaves it there.
    assert_eq!(current_branch(&repo), "feature");
    assert_eq!(commits(&repo, "main"), 4);
    let line = parents(&repo, "main");
    assert_eq!(line.len(), 3, "main must hold a merge commit: {line:?}");
    assert_eq!(
        line[2], feature_before,
        "the second parent is the merged branch"
    );
    assert_eq!(read(&repo.root().join("b.txt")).trim(), "two");
    assert_eq!(repo.git(&["status", "--porcelain"]).trim(), "");
}

#[tokio::test]
async fn a_squash_merge_leaves_one_commit_titled_after_both_branches() {
    let repo = feature_ahead_of_main("cw-merge-squash");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = merge(&mut ws, repo.root(), Some("main"), Some("squash"), None).await;
    assert_succeeded(&answer, repo.root(), "merge-1");

    assert_eq!(current_branch(&repo), "feature");
    assert_eq!(commits(&repo, "main"), 3);
    assert_eq!(
        parents(&repo, "main").len(),
        2,
        "a squash merge is not a merge commit"
    );
    assert_eq!(
        repo.git(&["log", "-1", "--pretty=%s", "main"]).trim(),
        "Squash merge feature into main"
    );
    assert_eq!(read(&repo.root().join("b.txt")).trim(), "two");
    assert_eq!(repo.git(&["status", "--porcelain"]).trim(), "");
}

#[tokio::test]
async fn a_conflicted_squash_merge_is_reset_and_the_branch_restored() {
    let repo = Repo::new("cw-merge-squash-conflict");
    repo.write("a.txt", "one\n");
    repo.commit("init");
    repo.create_branch("feature");
    repo.write_and_commit("a.txt", "feature\n", "feature change");
    repo.checkout_branch("main");
    repo.write_and_commit("a.txt", "main\n", "main change");
    repo.checkout_branch("feature");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = merge(&mut ws, repo.root(), Some("main"), Some("squash"), None).await;
    assert_refused(
        &answer,
        repo.root(),
        "merge-1",
        "MERGE_CONFLICT",
        CONFLICT_TO_BASE,
    );
    // A squash merge records no MERGE_HEAD, so merge --abort cannot clear it: the index must be
    // reset instead, and the branch the request started on comes back to a clean tree.
    assert_nothing_half_applied(&repo);
    assert_eq!(current_branch(&repo), "feature");
    assert_eq!(repo.git(&["status", "--porcelain"]).trim(), "");
    assert_eq!(read(&repo.root().join("a.txt")).trim(), "feature");
}

#[tokio::test]
async fn a_conflicted_merge_into_the_base_is_aborted_and_named() {
    let repo = Repo::new("cw-merge-conflict");
    repo.write("a.txt", "one\n");
    repo.commit("init");
    repo.create_branch("feature");
    repo.write_and_commit("a.txt", "feature\n", "feature change");
    repo.checkout_branch("main");
    repo.write_and_commit("a.txt", "main\n", "main change");
    repo.checkout_branch("feature");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = merge(&mut ws, repo.root(), Some("main"), None, None).await;
    assert_refused(
        &answer,
        repo.root(),
        "merge-1",
        "MERGE_CONFLICT",
        CONFLICT_TO_BASE,
    );
    assert_nothing_half_applied(&repo);
    // The branch the request started on is back, with its own content and a clean tree.
    assert_eq!(current_branch(&repo), "feature");
    assert_eq!(read(&repo.root().join("a.txt")).trim(), "feature");
    assert_eq!(repo.git(&["status", "--porcelain"]).trim(), "");
    assert_eq!(commits(&repo, "main"), 2);
}

#[tokio::test]
async fn a_dirty_tree_is_refused_before_a_merge_that_needs_a_clean_target() {
    let repo = feature_ahead_of_main("cw-merge-dirty");
    repo.write("b.txt", "uncommitted\n");
    let main_before = tip(&repo, "main");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = merge(&mut ws, repo.root(), Some("main"), None, Some(true)).await;
    assert_refused(&answer, repo.root(), "merge-1", "UNKNOWN", MERGE_DIRTY);

    assert_eq!(tip(&repo, "main"), main_before);
    assert_eq!(current_branch(&repo), "feature");
}

#[tokio::test]
async fn a_branch_cannot_be_merged_into_itself() {
    let repo = feature_ahead_of_main("cw-merge-self");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = merge(&mut ws, repo.root(), Some("feature"), None, None).await;
    assert_refused(&answer, repo.root(), "merge-1", "UNKNOWN", MERGE_SELF);
    assert_eq!(current_branch(&repo), "feature");
}

#[tokio::test]
async fn a_base_checked_out_outside_every_workspace_is_refused_and_nothing_runs() {
    let repo = Repo::new("cw-merge-outside");
    repo.write("a.txt", "one\n");
    repo.commit("init");
    repo.create_branch("release");
    repo.checkout_branch("main");
    repo.create_branch("feature");
    repo.write_and_commit("b.txt", "two\n", "feature work");
    // A linked worktree that holds the base, in a directory the daemon's registry does not cover.
    let outside = scratch("cw-merge-outside-root");
    let worktree = outside.join("release");
    let path = worktree.to_string_lossy().into_owned();
    repo.git(&["worktree", "add", "-q", &path, "release"]);
    let release_before = tip(&repo, "release");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = merge(&mut ws, repo.root(), Some("release"), None, None).await;
    assert_refused(
        &answer,
        repo.root(),
        "merge-1",
        "NOT_ALLOWED",
        MERGE_OUTSIDE,
    );

    assert_eq!(
        tip(&repo, "release"),
        release_before,
        "release must not move"
    );
    assert_eq!(current_branch(&repo), "feature");
    assert_eq!(
        repo.git(&["-C", &path, "branch", "--show-current"]).trim(),
        "release"
    );
}

// ------------------------------------------------------------------ merge from the base

#[tokio::test]
async fn a_merge_from_the_base_brings_its_commit_in_without_checking_it_out() {
    let repo = Repo::new("cw-merge-from-base");
    repo.write("a.txt", "one\n");
    repo.commit("init");
    repo.create_branch("feature");
    repo.checkout_branch("main");
    repo.write_and_commit("b.txt", "two\n", "main work");
    repo.checkout_branch("feature");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = merge_from_base(&mut ws, repo.root(), Some("main"), None).await;
    assert_succeeded(&answer, repo.root(), "merge-base-1");

    assert_eq!(current_branch(&repo), "feature");
    assert_eq!(read(&repo.root().join("b.txt")).trim(), "two");
    assert_eq!(tip(&repo, "feature"), tip(&repo, "main"));
}

#[tokio::test]
async fn a_conflicted_merge_from_the_base_is_aborted_and_named() {
    let repo = Repo::new("cw-merge-from-base-conflict");
    repo.write("a.txt", "one\n");
    repo.commit("init");
    repo.create_branch("feature");
    repo.write_and_commit("a.txt", "feature\n", "feature change");
    repo.checkout_branch("main");
    repo.write_and_commit("a.txt", "main\n", "main change");
    repo.checkout_branch("feature");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = merge_from_base(&mut ws, repo.root(), Some("main"), None).await;
    assert_refused(
        &answer,
        repo.root(),
        "merge-base-1",
        "MERGE_CONFLICT",
        CONFLICT_FROM_BASE,
    );
    assert_nothing_half_applied(&repo);
    assert_eq!(current_branch(&repo), "feature");
    assert_eq!(read(&repo.root().join("a.txt")).trim(), "feature");
    assert_eq!(repo.git(&["status", "--porcelain"]).trim(), "");
}

#[tokio::test]
async fn a_merge_from_a_missing_base_ref_is_unknown() {
    let repo = feature_ahead_of_main("cw-merge-from-base-missing");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = merge_from_base(&mut ws, repo.root(), Some("nope"), None).await;
    assert_refused(
        &answer,
        repo.root(),
        "merge-base-1",
        "UNKNOWN",
        BASE_MISSING,
    );
    assert_eq!(current_branch(&repo), "feature");
}

// ------------------------------------------------------------------ not a repository

#[tokio::test]
async fn a_merge_in_a_directory_that_is_not_a_repository_is_unknown() {
    let directory = scratch("cw-merge-not-a-repo");
    let cwd = directory.to_string_lossy().into_owned();
    let (_harness, mut ws) = daemon_over(&directory).await;

    let answer = merge(&mut ws, &directory, Some("main"), None, None).await;
    assert_refused(
        &answer,
        &directory,
        "merge-1",
        "UNKNOWN",
        &format!("Not a git repository: {cwd}"),
    );
}
