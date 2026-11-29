//! The read-only git the changes panel still needs: commits, worktrees, one file of a commit, branch
//! validation and branch suggestions. Every repository is built by the test itself.

mod common;

use std::path::Path;

use common::git_repo::{register_workspace, scratch, Repo};
use common::{handshake, Harness, Ws};
use serde_json::{json, Value};

async fn daemon_over(cwd: &Path, base_branch: Option<&str>) -> (Harness, Ws) {
    let home = Harness::scratch_home();
    register_workspace(&home, cwd, base_branch);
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

async fn commits(ws: &mut Ws, cwd: &Path) -> Value {
    ask(
        ws,
        json!({ "type": "checkout.commits.list.request", "requestId": "c-1", "cwd": cwd.to_string_lossy() }),
        "checkout.commits.list.response",
    )
    .await
}

/// `main` with two commits, and `topic` with two more on top of the first one.
fn forked_repo(label: &str) -> Repo {
    let repo = Repo::new(label);
    repo.write("a.txt", "one\n");
    repo.commit("first");
    repo.git(&["checkout", "-q", "-b", "topic"]);
    repo.write("topic.txt", "t1\n");
    repo.commit("topic one");
    repo.write("a.txt", "one\ntwo\n");
    repo.commit("topic two");
    repo.git(&["checkout", "-q", "main"]);
    repo.write("main.txt", "m\n");
    repo.commit("main moved");
    repo.git(&["checkout", "-q", "topic"]);
    repo
}

// ---------------------------------------------------------------- commits

#[tokio::test]
async fn the_branch_commits_come_first_and_then_the_base_history() {
    let repo = forked_repo("history-commits");
    let (_harness, mut ws) = daemon_over(repo.root(), Some("main")).await;

    let answer = commits(&mut ws, repo.root()).await;
    assert_eq!(answer["error"], Value::Null, "answer = {answer}");
    assert_eq!(answer["baseRef"], "main");
    let list = answer["commits"].as_array().unwrap();
    let subjects: Vec<&str> = list
        .iter()
        .map(|c| c["subject"].as_str().unwrap())
        .collect();
    assert_eq!(
        subjects,
        ["topic two", "topic one", "first"],
        "main's own commit is not on this branch"
    );
    assert_eq!(list[0]["isOnBase"], false);
    assert_eq!(list[1]["isOnBase"], false);
    assert_eq!(
        list[2]["isOnBase"], true,
        "the merge base and what precedes it belong to the base"
    );
    assert_eq!(list[0]["sha"].as_str().unwrap().len(), 40);
    assert!(list[0]["sha"]
        .as_str()
        .unwrap()
        .starts_with(list[0]["shortSha"].as_str().unwrap()));
    assert_eq!(list[0]["authorName"], "Paseo Tests");
    assert!(list[0]["authorDate"].as_str().unwrap().contains('T'));
    assert_eq!(list[0]["isOnRemote"], false, "no remote holds it");
}

#[tokio::test]
async fn a_commit_lists_its_files_with_counts_and_status() {
    let repo = forked_repo("history-files");
    let (_harness, mut ws) = daemon_over(repo.root(), Some("main")).await;

    let answer = commits(&mut ws, repo.root()).await;
    let list = answer["commits"].as_array().unwrap();
    let modified = &list[0]["files"][0];
    assert_eq!(modified["path"], "a.txt");
    assert_eq!(
        (modified["additions"].clone(), modified["deletions"].clone()),
        (json!(1), json!(0))
    );
    assert_eq!(modified["status"], "modified");
    let added = &list[1]["files"][0];
    assert_eq!(added["path"], "topic.txt");
    assert_eq!(added["status"], "added");
}

#[tokio::test]
async fn a_pushed_commit_is_on_the_remote_and_a_local_one_is_not() {
    let repo = forked_repo("history-remote");
    let remote = Repo::bare("history-origin");
    repo.git(&["remote", "add", "origin", &remote.root().to_string_lossy()]);
    repo.git(&["push", "-q", "origin", "main"]);
    repo.git(&["push", "-q", "origin", "topic:topic"]);
    repo.write("later.txt", "l\n");
    repo.commit("local only");
    let (_harness, mut ws) = daemon_over(repo.root(), Some("main")).await;

    let answer = commits(&mut ws, repo.root()).await;
    let list = answer["commits"].as_array().unwrap();
    assert_eq!(list[0]["subject"], "local only");
    assert_eq!(list[0]["isOnRemote"], false);
    assert_eq!(list[1]["subject"], "topic two");
    assert_eq!(list[1]["isOnRemote"], true);
}

#[tokio::test]
async fn a_detached_head_has_none_and_a_missing_base_lists_the_history_as_base() {
    let repo = forked_repo("history-detached");
    let (_harness, mut ws) = daemon_over(repo.root(), Some("main")).await;
    repo.git(&["checkout", "-q", "--detach"]);
    let detached = commits(&mut ws, repo.root()).await;
    assert_eq!(detached["baseRef"], Value::Null);
    assert_eq!(detached["commits"], json!([]));
    assert_eq!(detached["error"], Value::Null);

    let lonely = Repo::new("history-nobase");
    lonely.git(&["checkout", "-q", "-b", "feature"]);
    lonely.write("a.txt", "x\n");
    lonely.commit("only");
    let (_second, mut other) = daemon_over(lonely.root(), None).await;
    let answer = commits(&mut other, lonely.root()).await;
    assert_eq!(
        answer["baseRef"],
        Value::Null,
        "no base branch and no main or master"
    );
    // Upstream still lists the branch's history, all of it as base history, when nothing is compared.
    let list = answer["commits"].as_array().unwrap();
    assert_eq!(list.len(), 1, "answer = {answer}");
    assert_eq!(
        (list[0]["subject"].clone(), list[0]["isOnBase"].clone()),
        (json!("only"), json!(true))
    );
}

#[tokio::test]
async fn a_directory_outside_every_workspace_is_an_error_in_the_payload() {
    let repo = forked_repo("history-anchor");
    let stranger = Repo::new("history-stranger");
    let (_harness, mut ws) = daemon_over(repo.root(), Some("main")).await;
    let answer = commits(&mut ws, stranger.root()).await;
    assert_eq!(answer["error"]["code"], "NOT_ALLOWED", "answer = {answer}");
    assert_eq!(answer["commits"], json!([]));
}

// ---------------------------------------------------------------- worktrees

#[tokio::test]
async fn worktrees_are_listed_and_the_one_holding_the_directory_is_marked() {
    let repo = forked_repo("history-worktrees");
    let sibling = scratch("history-sibling").join("wt");
    repo.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "wt-branch",
        &sibling.to_string_lossy(),
    ]);
    let (_harness, mut ws) = daemon_over(repo.root(), Some("main")).await;

    let answer = ask(
        &mut ws,
        json!({ "type": "checkout.worktrees.list.request", "requestId": "w-1", "cwd": repo.root().to_string_lossy() }),
        "checkout.worktrees.list.response",
    )
    .await;
    assert_eq!(answer["error"], Value::Null, "answer = {answer}");
    let list = answer["worktrees"].as_array().unwrap();
    assert_eq!(list.len(), 2, "answer = {answer}");
    let main = list
        .iter()
        .find(|w| w["branchName"] == "topic")
        .expect("the checkout itself");
    assert_eq!(main["containsCwd"], true);
    assert_eq!(main["head"].as_str().unwrap().len(), 40);
    let other = list
        .iter()
        .find(|w| w["branchName"] == "wt-branch")
        .expect("the added worktree");
    assert_eq!(other["containsCwd"], false);
    assert!(other["createdAt"].as_str().unwrap().contains('T'));
}

// ---------------------------------------------------------------- one file of one commit

#[tokio::test]
async fn one_file_of_a_commit_comes_back_parsed() {
    let repo = forked_repo("history-file-diff");
    let sha = repo.git(&["rev-parse", "HEAD"]).trim().to_string();
    let (_harness, mut ws) = daemon_over(repo.root(), Some("main")).await;
    let diff = |sha: &str, path: &str| {
        json!({ "type": "checkout.commits.file_diff.request", "requestId": "f-1",
        "cwd": repo.root().to_string_lossy(), "sha": sha, "path": path })
    };

    let answer = ask(
        &mut ws,
        diff(&sha, "a.txt"),
        "checkout.commits.file_diff.response",
    )
    .await;
    assert_eq!(answer["error"], Value::Null, "answer = {answer}");
    assert_eq!(answer["file"]["path"], "a.txt");
    assert_eq!(answer["file"]["additions"], 1);
    assert_eq!(
        answer["file"]["hunks"][0]["lines"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|l| l["type"] == "add")
            .count(),
        1
    );

    let absent = ask(
        &mut ws,
        diff(&sha, "not-in-this-commit.txt"),
        "checkout.commits.file_diff.response",
    )
    .await;
    assert_eq!(absent["file"], Value::Null);
    assert_eq!(absent["error"], Value::Null);

    let root_sha = repo
        .git(&["rev-list", "--max-parents=0", "HEAD"])
        .trim()
        .to_string();
    let root_commit = ask(
        &mut ws,
        diff(&root_sha, "a.txt"),
        "checkout.commits.file_diff.response",
    )
    .await;
    assert_eq!(
        root_commit["file"]["isNew"], true,
        "a root commit diffs against the empty tree"
    );
}

#[tokio::test]
async fn an_unsafe_path_or_sha_is_refused_before_git_runs() {
    let repo = forked_repo("history-file-refused");
    let (_harness, mut ws) = daemon_over(repo.root(), Some("main")).await;
    for (sha, path) in [
        ("HEAD", "../x"),
        ("HEAD", "src/../../x"),
        ("HEAD", ""),
        ("-p", "a.txt"),
        ("", "a.txt"),
        ("a b", "a.txt"),
    ] {
        let answer = ask(
            &mut ws,
            json!({ "type": "checkout.commits.file_diff.request", "requestId": "f-1",
                    "cwd": repo.root().to_string_lossy(), "sha": sha, "path": path }),
            "checkout.commits.file_diff.response",
        )
        .await;
        assert_eq!(answer["file"], Value::Null, "{sha:?} {path:?}");
        assert_eq!(
            answer["error"]["code"], "UNKNOWN",
            "{sha:?} {path:?}: {answer}"
        );
    }
}

// ---------------------------------------------------------------- branches

async fn validate(ws: &mut Ws, cwd: &Path, name: &str) -> Value {
    ask(
        ws,
        json!({ "type": "validate_branch_request", "requestId": "v-1", "cwd": cwd.to_string_lossy(), "branchName": name }),
        "validate_branch_response",
    )
    .await
}

#[tokio::test]
async fn a_branch_is_local_remote_only_or_unknown() {
    let repo = forked_repo("history-validate");
    let remote = Repo::bare("history-validate-origin");
    repo.git(&["remote", "add", "origin", &remote.root().to_string_lossy()]);
    repo.git(&["push", "-q", "origin", "main"]);
    repo.git(&["push", "-q", "origin", "topic:remote-only"]);
    repo.git(&["fetch", "-q", "origin"]);
    let (_harness, mut ws) = daemon_over(repo.root(), Some("main")).await;

    let local = validate(&mut ws, repo.root(), "topic").await;
    assert_eq!(
        (
            local["exists"].clone(),
            local["resolvedRef"].clone(),
            local["isRemote"].clone()
        ),
        (json!(true), json!("topic"), json!(false))
    );
    let remote_only = validate(&mut ws, repo.root(), "remote-only").await;
    assert_eq!(
        (
            remote_only["exists"].clone(),
            remote_only["resolvedRef"].clone(),
            remote_only["isRemote"].clone()
        ),
        (json!(true), json!("origin/remote-only"), json!(true))
    );
    let unknown = validate(&mut ws, repo.root(), "nope").await;
    assert_eq!(
        (
            unknown["exists"].clone(),
            unknown["resolvedRef"].clone(),
            unknown["error"].clone()
        ),
        (json!(false), Value::Null, Value::Null)
    );
    for bad in ["-x", "a b", "a..b", ""] {
        let refused = validate(&mut ws, repo.root(), bad).await;
        assert_eq!(refused["exists"], false, "{bad:?}");
        assert!(refused["error"].is_string(), "{bad:?}: {refused}");
    }
}

#[tokio::test]
async fn suggestions_are_newest_first_filtered_and_limited() {
    let repo = forked_repo("history-suggest");
    let remote = Repo::bare("history-suggest-origin");
    repo.git(&["remote", "add", "origin", &remote.root().to_string_lossy()]);
    repo.git(&["push", "-q", "origin", "topic:feature/remote-one"]);
    repo.git(&["fetch", "-q", "origin"]);
    let (_harness, mut ws) = daemon_over(repo.root(), Some("main")).await;
    let suggest = |extra: Value| {
        let mut message = json!({ "type": "branch_suggestions_request", "requestId": "s-1", "cwd": repo.root().to_string_lossy() });
        for (key, value) in extra.as_object().unwrap() {
            message[key] = value.clone();
        }
        message
    };

    let all = ask(&mut ws, suggest(json!({})), "branch_suggestions_response").await;
    assert_eq!(all["error"], Value::Null, "answer = {all}");
    let names: Vec<&str> = all["branches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"main")
            && names.contains(&"topic")
            && names.contains(&"feature/remote-one"),
        "names = {names:?}"
    );
    assert!(
        !names.iter().any(|n| n.contains("HEAD")),
        "names = {names:?}"
    );
    let details = all["branchDetails"].as_array().unwrap();
    let topic = details.iter().find(|d| d["name"] == "topic").unwrap();
    assert_eq!(
        (topic["hasLocal"].clone(), topic["hasRemote"].clone()),
        (json!(true), json!(false))
    );
    let remote_one = details
        .iter()
        .find(|d| d["name"] == "feature/remote-one")
        .unwrap();
    assert_eq!(
        (
            remote_one["hasLocal"].clone(),
            remote_one["hasRemote"].clone()
        ),
        (json!(false), json!(true))
    );
    let dates: Vec<i64> = details
        .iter()
        .map(|d| d["committerDate"].as_i64().unwrap())
        .collect();
    assert!(
        dates.windows(2).all(|pair| pair[0] >= pair[1]),
        "dates = {dates:?}"
    );

    let filtered = ask(
        &mut ws,
        suggest(json!({ "query": "REMOTE" })),
        "branch_suggestions_response",
    )
    .await;
    assert_eq!(filtered["branches"], json!(["feature/remote-one"]));
    let limited = ask(
        &mut ws,
        suggest(json!({ "limit": 1 })),
        "branch_suggestions_response",
    )
    .await;
    assert_eq!(limited["branches"].as_array().unwrap().len(), 1);
}
