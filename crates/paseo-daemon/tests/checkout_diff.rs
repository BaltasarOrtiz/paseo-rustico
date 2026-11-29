//! `checkout.diff.get.request` over throwaway repositories.
//!
//! Every repository is built by the test in a temp directory and removed when the test ends, so the
//! daemon's own working tree is never read or written. The known patch below is the one git emits
//! for `before\n` -> `after\n`, which is what makes the parsed shape assertable line by line.

mod common;

use std::fmt::Write as _;
use std::path::Path;

use common::git_repo::{register_workspace, Repo};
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

/// Asks for one comparison and returns the response payload.
async fn diff(ws: &mut Ws, cwd: &Path, compare: Value, request_id: &str) -> Value {
    ws.send(json!({
        "type": "session",
        "message": {
            "type": "checkout.diff.get.request",
            "cwd": cwd.to_string_lossy(),
            "compare": compare,
            "requestId": request_id
        }
    }))
    .await;
    let frame = ws.next_json().await;
    assert_eq!(
        frame["message"]["type"], "checkout.diff.get.response",
        "expected a diff response, got {frame}"
    );
    assert_eq!(frame["message"]["payload"]["requestId"], request_id);
    frame["message"]["payload"].clone()
}

/// The files of a response, keyed by path so assertions do not depend on git's order.
fn by_path(payload: &Value) -> Vec<String> {
    payload["files"]
        .as_array()
        .expect("files must be an array")
        .iter()
        .map(|file| file["path"].as_str().expect("a path").to_string())
        .collect()
}

fn file<'a>(payload: &'a Value, path: &str) -> &'a Value {
    payload["files"]
        .as_array()
        .expect("files must be an array")
        .iter()
        .find(|file| file["path"] == json!(path))
        .unwrap_or_else(|| panic!("no {path} in {payload}"))
}

#[tokio::test]
async fn a_modified_file_reports_the_patch_git_wrote() {
    let repo = Repo::new("modified");
    repo.write("a.txt", "before\n");
    repo.commit("one");
    repo.write("a.txt", "after\n");

    let (_harness, mut ws) = daemon_over(repo.root(), Some("main")).await;
    let payload = diff(
        &mut ws,
        repo.root(),
        json!({ "mode": "uncommitted" }),
        "d-1",
    )
    .await;

    assert_eq!(payload["cwd"], json!(repo.root().to_string_lossy()));
    assert_eq!(payload["error"], json!(null));
    assert!(payload.get("diffTooLarge").is_none());
    assert_eq!(by_path(&payload), ["a.txt"]);
    assert_eq!(
        file(&payload, "a.txt"),
        &json!({
            "path": "a.txt",
            "isNew": false,
            "isDeleted": false,
            "additions": 1,
            "deletions": 1,
            "hunks": [
                {
                    "oldStart": 1,
                    "oldCount": 1,
                    "newStart": 1,
                    "newCount": 1,
                    "lines": [
                        { "type": "header", "content": "@@ -1 +1 @@" },
                        { "type": "remove", "content": "before" },
                        { "type": "add", "content": "after" }
                    ]
                }
            ],
            "status": "ok"
        })
    );
}

#[tokio::test]
async fn a_staged_new_file_is_reported_as_new() {
    let repo = Repo::new("new-file");
    repo.write("a.txt", "hello\n");
    repo.commit("one");
    // `git diff HEAD` compares the index too, so the file must be staged to appear, while an
    // untracked file is added to the comparison by the untracked walk instead of by the patch.
    repo.write("b.txt", "fresh\n");
    repo.git(&["add", "b.txt"]);

    let (_harness, mut ws) = daemon_over(repo.root(), None).await;
    let payload = diff(
        &mut ws,
        repo.root(),
        json!({ "mode": "uncommitted" }),
        "d-new",
    )
    .await;

    let new = file(&payload, "b.txt");
    assert_eq!(new["isNew"], json!(true));
    assert_eq!(new["isDeleted"], json!(false));
    assert_eq!(new["additions"], json!(1));
    assert_eq!(new["deletions"], json!(0));
    assert_eq!(new["status"], json!("ok"));
    assert_eq!(
        new["hunks"][0]["lines"],
        json!([
            { "type": "header", "content": "@@ -0,0 +1 @@" },
            { "type": "add", "content": "fresh" }
        ])
    );
}

#[tokio::test]
async fn a_deleted_file_is_reported_as_deleted() {
    let repo = Repo::new("deleted");
    repo.write("a.txt", "hello\n");
    repo.write("b.txt", "bye\n");
    repo.commit("one");
    repo.git(&["rm", "-q", "b.txt"]);

    let (_harness, mut ws) = daemon_over(repo.root(), None).await;
    let payload = diff(
        &mut ws,
        repo.root(),
        json!({ "mode": "uncommitted" }),
        "d-del",
    )
    .await;

    let deleted = file(&payload, "b.txt");
    assert_eq!(deleted["isDeleted"], json!(true));
    assert_eq!(deleted["isNew"], json!(false));
    assert_eq!(deleted["deletions"], json!(1));
    assert_eq!(deleted["additions"], json!(0));
}

#[tokio::test]
async fn a_renamed_file_keeps_the_path_it_came_from() {
    let repo = Repo::new("renamed");
    repo.write(
        "before.txt",
        "content that is long enough to be worth renaming\n",
    );
    repo.commit("one");
    repo.git(&["mv", "before.txt", "after.txt"]);

    let (_harness, mut ws) = daemon_over(repo.root(), None).await;
    let payload = diff(
        &mut ws,
        repo.root(),
        json!({ "mode": "uncommitted" }),
        "d-ren",
    )
    .await;

    assert_eq!(by_path(&payload), ["after.txt"]);
    let renamed = file(&payload, "after.txt");
    assert_eq!(renamed["oldPath"], json!("before.txt"));
    assert_eq!(renamed["isNew"], json!(false));
    assert_eq!(renamed["isDeleted"], json!(false));
    assert_eq!(renamed["status"], json!("ok"));
}

#[tokio::test]
async fn a_binary_file_is_reported_without_hunks() {
    let repo = Repo::new("binary");
    repo.write("a.txt", "hello\n");
    repo.commit("one");
    repo.write_bytes("image.bin", &[0x00, 0x01, 0x02, 0xff, 0x00, 0x7f]);
    repo.git(&["add", "image.bin"]);

    let (_harness, mut ws) = daemon_over(repo.root(), None).await;
    let payload = diff(
        &mut ws,
        repo.root(),
        json!({ "mode": "uncommitted" }),
        "d-bin",
    )
    .await;

    let binary = file(&payload, "image.bin");
    assert_eq!(binary["status"], json!("binary"));
    assert_eq!(binary["hunks"], json!([]));
    assert_eq!(binary["additions"], json!(0));
    assert_eq!(binary["deletions"], json!(0));
    assert_eq!(binary["isNew"], json!(true));
}

#[tokio::test]
async fn a_whitespace_only_change_is_hidden_when_the_request_asks() {
    let repo = Repo::new("whitespace");
    repo.write("a.txt", "one two\n");
    repo.commit("one");
    repo.write("a.txt", "one   two\n");

    let (_harness, mut ws) = daemon_over(repo.root(), None).await;

    let strict = diff(
        &mut ws,
        repo.root(),
        json!({ "mode": "uncommitted" }),
        "d-ws-1",
    )
    .await;
    assert_eq!(by_path(&strict), ["a.txt"]);

    let ignored = diff(
        &mut ws,
        repo.root(),
        json!({ "mode": "uncommitted", "ignoreWhitespace": true }),
        "d-ws-2",
    )
    .await;
    assert_eq!(
        by_path(&ignored),
        Vec::<String>::new(),
        "-w must drop a whitespace-only change: {ignored}"
    );
}

#[tokio::test]
async fn a_base_ref_that_does_not_resolve_is_an_error() {
    let repo = Repo::new("bad-ref");
    repo.write("a.txt", "hello\n");
    repo.commit("one");

    let (_harness, mut ws) = daemon_over(repo.root(), Some("main")).await;
    let payload = diff(
        &mut ws,
        repo.root(),
        json!({ "mode": "base", "baseRef": "no-such-ref" }),
        "d-bad-ref",
    )
    .await;

    assert_eq!(payload["error"]["code"], json!("UNKNOWN"));
    assert_eq!(payload["files"], json!([]));
    assert!(
        payload["error"]["message"]
            .as_str()
            .expect("a message")
            .contains("no-such-ref"),
        "the error must name the ref: {payload}"
    );
    assert!(payload.get("diffTooLarge").is_none());
}

#[tokio::test]
async fn the_all_comparison_is_refused_instead_of_guessed() {
    let repo = Repo::new("all");
    repo.write("a.txt", "hello\n");
    repo.commit("one");
    repo.write("a.txt", "hello again\n");

    let (_harness, mut ws) = daemon_over(repo.root(), None).await;
    let payload = diff(&mut ws, repo.root(), json!({ "mode": "all" }), "d-all").await;

    assert_eq!(payload["error"]["code"], json!("NOT_ALLOWED"));
    assert_eq!(payload["files"], json!([]));
    assert!(
        payload["error"]["message"]
            .as_str()
            .expect("a message")
            .contains("not implemented"),
        "the refusal must say why: {payload}"
    );
}

#[tokio::test]
async fn the_base_comparison_falls_back_to_the_recorded_base_branch() {
    let repo = Repo::new("base");
    repo.write("a.txt", "one\n");
    repo.commit("one");
    repo.git(&["checkout", "-q", "-b", "feature"]);
    repo.write("a.txt", "one\ntwo\n");
    repo.commit("two");

    let (_harness, mut ws) = daemon_over(repo.root(), Some("main")).await;

    let fallback = diff(&mut ws, repo.root(), json!({ "mode": "base" }), "d-base-1").await;
    assert_eq!(fallback["error"], json!(null));
    let changed = file(&fallback, "a.txt");
    assert_eq!(changed["additions"], json!(1));
    assert_eq!(changed["deletions"], json!(0));

    // An explicit ref wins over the record's base branch, and the base's own tip differs.
    repo.git(&["checkout", "-q", "main"]);
    let explicit = diff(
        &mut ws,
        repo.root(),
        json!({ "mode": "base", "baseRef": "feature" }),
        "d-base-2",
    )
    .await;
    assert_eq!(explicit["error"], json!(null));
    let removed = file(&explicit, "a.txt");
    assert_eq!(removed["additions"], json!(0));
    assert_eq!(removed["deletions"], json!(1));
}

#[tokio::test]
async fn a_file_over_the_per_file_cap_is_too_large() {
    let repo = Repo::new("cap");
    repo.write("generated.txt", "one\n");
    repo.commit("one");

    // A generated file well past the per-file cap, so the patch of the rewrite is too large too.
    let mut big = String::with_capacity(600 * 1024);
    for line in 0..20_000 {
        writeln!(big, "generated line number {line}").expect("write");
    }
    repo.write("generated.txt", &big);

    let (_harness, mut ws) = daemon_over(repo.root(), None).await;
    let payload = diff(
        &mut ws,
        repo.root(),
        json!({ "mode": "uncommitted" }),
        "d-cap",
    )
    .await;

    let capped = file(&payload, "generated.txt");
    assert_eq!(capped["status"], json!("too_large"));
    assert_eq!(capped["hunks"], json!([]));
    assert_eq!(payload["error"], json!(null));
}

#[tokio::test]
async fn a_workspace_that_is_not_a_repository_is_named_as_such() {
    let directory = common::git_repo::scratch("diff-not-a-repo");

    let (_harness, mut ws) = daemon_over(&directory, None).await;
    let payload = diff(
        &mut ws,
        &directory,
        json!({ "mode": "uncommitted" }),
        "d-not-git",
    )
    .await;

    assert_eq!(payload["error"]["code"], json!("NOT_GIT_REPO"));
    assert_eq!(payload["files"], json!([]));
    assert!(
        !payload["error"]["message"]
            .as_str()
            .expect("a message")
            .is_empty(),
        "the error must say what git said: {payload}"
    );

    std::fs::remove_dir_all(&directory).expect("remove the scratch directory");
}

#[tokio::test]
async fn a_patch_past_the_total_cap_stops_and_says_it_is_short() {
    let repo = Repo::new("total-cap");
    repo.write("a.txt", "hello\n");
    repo.commit("one");

    // Well past the total cap, so the reader stops git and the answer says so.
    let mut huge = String::with_capacity(4 * 1024 * 1024);
    for line in 0..200_000 {
        writeln!(huge, "generated line number {line}").expect("write");
    }
    repo.write("generated.txt", &huge);
    repo.git(&["add", "generated.txt"]);

    let (_harness, mut ws) = daemon_over(repo.root(), None).await;
    let payload = diff(
        &mut ws,
        repo.root(),
        json!({ "mode": "uncommitted" }),
        "d-total",
    )
    .await;

    assert_eq!(payload["diffTooLarge"], json!(true));
    assert_eq!(payload["error"], json!(null));
    assert_eq!(
        payload["files"],
        json!([]),
        "the file the cap cut is not a patch and is dropped"
    );
}

#[tokio::test]
async fn an_untracked_text_file_is_part_of_the_uncommitted_comparison() {
    let repo = Repo::new("untracked-text");
    repo.write("a.txt", "before\n");
    repo.commit("one");
    repo.write("a.txt", "after\n");
    repo.write("b.txt", "one\ntwo\n");

    let (_harness, mut ws) = daemon_over(repo.root(), None).await;
    let payload = diff(
        &mut ws,
        repo.root(),
        json!({ "mode": "uncommitted" }),
        "d-untracked",
    )
    .await;

    assert_eq!(payload["error"], json!(null));
    // The tracked change is still there, and the untracked file follows it.
    assert_eq!(by_path(&payload), ["a.txt", "b.txt"]);

    let untracked = file(&payload, "b.txt");
    assert_eq!(untracked["isNew"], json!(true));
    assert_eq!(untracked["isDeleted"], json!(false));
    assert_eq!(untracked["additions"], json!(2));
    assert_eq!(untracked["deletions"], json!(0));
    assert_eq!(untracked["status"], json!("ok"));
    assert!(
        untracked.get("oldPath").is_none(),
        "an untracked file came from nowhere: {untracked}"
    );
    assert_eq!(
        untracked["hunks"],
        json!([{
            "oldStart": 0,
            "oldCount": 0,
            "newStart": 1,
            "newCount": 2,
            "lines": [
                { "type": "header", "content": "@@ -0,0 +1,2 @@" },
                { "type": "add", "content": "one" },
                { "type": "add", "content": "two" }
            ]
        }])
    );
}

#[tokio::test]
async fn an_ignored_file_is_not_an_untracked_change() {
    let repo = Repo::new("untracked-ignored");
    repo.write(".gitignore", "ignored.txt\n");
    repo.write("a.txt", "hello\n");
    repo.commit("one");
    repo.write("ignored.txt", "not for the panel\n");

    let (_harness, mut ws) = daemon_over(repo.root(), None).await;
    let payload = diff(
        &mut ws,
        repo.root(),
        json!({ "mode": "uncommitted" }),
        "d-ignored",
    )
    .await;

    assert_eq!(payload["error"], json!(null));
    assert_eq!(
        by_path(&payload),
        Vec::<String>::new(),
        "an ignored file is not a change: {payload}"
    );
}

#[tokio::test]
async fn the_base_comparison_never_includes_an_untracked_file() {
    let repo = Repo::new("untracked-base");
    repo.write("a.txt", "hello\n");
    repo.commit("one");
    repo.write("untracked.txt", "fresh\n");

    let (_harness, mut ws) = daemon_over(repo.root(), Some("main")).await;
    let payload = diff(
        &mut ws,
        repo.root(),
        json!({ "mode": "base", "baseRef": "main" }),
        "d-base-untracked",
    )
    .await;

    assert_eq!(payload["error"], json!(null));
    assert_eq!(
        by_path(&payload),
        Vec::<String>::new(),
        "a base comparison is between commits: {payload}"
    );
}

#[tokio::test]
async fn an_untracked_binary_file_is_reported_without_hunks() {
    let repo = Repo::new("untracked-binary");
    repo.write("a.txt", "hello\n");
    repo.commit("one");
    repo.write_bytes("image.bin", &[0x00, 0x01, 0x02, 0xff, 0x7f]);

    let (_harness, mut ws) = daemon_over(repo.root(), None).await;
    let payload = diff(
        &mut ws,
        repo.root(),
        json!({ "mode": "uncommitted" }),
        "d-untracked-binary",
    )
    .await;

    let binary = file(&payload, "image.bin");
    assert_eq!(binary["isNew"], json!(true));
    assert_eq!(binary["status"], json!("binary"));
    assert_eq!(binary["hunks"], json!([]));
    assert_eq!(binary["additions"], json!(0));
    assert_eq!(binary["deletions"], json!(0));
}

#[tokio::test]
async fn an_untracked_file_over_the_cap_is_too_large() {
    let repo = Repo::new("untracked-cap");
    repo.write("a.txt", "hello\n");
    repo.commit("one");
    // One byte past the per-file cap, so the file is not read as text.
    repo.write("big.txt", &"x".repeat(1024 * 1024 + 1));

    let (_harness, mut ws) = daemon_over(repo.root(), None).await;
    let payload = diff(
        &mut ws,
        repo.root(),
        json!({ "mode": "uncommitted" }),
        "d-untracked-cap",
    )
    .await;

    assert_eq!(payload["error"], json!(null));
    let capped = file(&payload, "big.txt");
    assert_eq!(capped["isNew"], json!(true));
    assert_eq!(capped["status"], json!("too_large"));
    assert_eq!(capped["hunks"], json!([]));
    assert_eq!(capped["additions"], json!(0));
    assert_eq!(capped["deletions"], json!(0));
}

#[tokio::test]
async fn a_nested_untracked_path_and_a_path_with_a_space_appear_as_they_are() {
    let repo = Repo::new("untracked-paths");
    repo.write("a.txt", "hello\n");
    repo.commit("one");
    repo.write("nested/deep/file.txt", "one\n");
    repo.write("with space.txt", "only line\n");

    let (_harness, mut ws) = daemon_over(repo.root(), None).await;
    let payload = diff(
        &mut ws,
        repo.root(),
        json!({ "mode": "uncommitted" }),
        "d-untracked-paths",
    )
    .await;

    assert_eq!(
        by_path(&payload),
        ["nested/deep/file.txt", "with space.txt"]
    );
    assert_eq!(
        file(&payload, "nested/deep/file.txt")["additions"],
        json!(1)
    );
    let spaced = file(&payload, "with space.txt");
    assert_eq!(spaced["additions"], json!(1));
    // A one-line region omits the count, which is what git writes for a new file too.
    assert_eq!(
        spaced["hunks"][0]["lines"],
        json!([
            { "type": "header", "content": "@@ -0,0 +1 @@" },
            { "type": "add", "content": "only line" }
        ])
    );
}

#[tokio::test]
async fn an_empty_untracked_file_reports_no_additions() {
    let repo = Repo::new("untracked-empty");
    repo.write("a.txt", "hello\n");
    repo.commit("one");
    repo.write("empty.txt", "");

    let (_harness, mut ws) = daemon_over(repo.root(), None).await;
    let payload = diff(
        &mut ws,
        repo.root(),
        json!({ "mode": "uncommitted" }),
        "d-untracked-empty",
    )
    .await;

    assert_eq!(payload["error"], json!(null));
    let empty = file(&payload, "empty.txt");
    assert_eq!(empty["isNew"], json!(true));
    assert_eq!(empty["status"], json!("ok"));
    assert_eq!(empty["additions"], json!(0));
    assert_eq!(empty["deletions"], json!(0));
    // No line, so no hunk: the file is new and holds nothing.
    assert_eq!(empty["hunks"], json!([]));
}

#[tokio::test]
async fn the_untracked_list_stops_when_the_total_budget_is_spent() {
    let repo = Repo::new("untracked-budget");
    repo.write("a.txt", "hello\n");
    repo.commit("one");
    // Three files of 900 KiB each: the first two fit under the total cap, the rest cannot.
    for name in ["a.txt", "b.txt", "c.txt"] {
        repo.write(&format!("big-{name}"), &"x".repeat(900 * 1024));
    }

    let (_harness, mut ws) = daemon_over(repo.root(), None).await;
    let payload = diff(
        &mut ws,
        repo.root(),
        json!({ "mode": "uncommitted" }),
        "d-untracked-budget",
    )
    .await;

    // An overflowing untracked list is truncated, not a failed snapshot.
    assert_eq!(payload["error"], json!(null));
    assert!(payload.get("diffTooLarge").is_none());
    let paths = by_path(&payload);
    assert!(
        paths.iter().any(|path| path == "big-a.txt"),
        "the first files survive the cut: {paths:?}"
    );
}
