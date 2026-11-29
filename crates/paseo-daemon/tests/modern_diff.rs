//! `diff.subscribe.request`: the modern diff protocol, over throwaway repositories.
//!
//! The answer carries no files; the patch arrives as binary frames addressed by slot. Every test builds
//! its own repository and decodes the frames with the same codec the daemon encodes with, which is
//! pinned against upstream's published byte vectors in `paseo-proto`.

mod common;

use std::path::Path;
use std::time::{Duration, Instant};

use common::git_repo::{register_workspace, Repo};
use common::{Harness, Ws};
use paseo_proto::diff_frame::{
    decode, Body, Change, Content, DiffErrorCode, DiffFrame, EndError, Entry, LineKind,
};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;

const PATIENCE: Duration = Duration::from_secs(10);

async fn daemon_over(cwd: &Path) -> (Harness, Ws) {
    let home = Harness::scratch_home();
    register_workspace(&home, cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    let mut hello = common::hello(1);
    hello["capabilities"] = json!({ "owned_subscriptions": true });
    ws.send(hello).await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["payload"]["status"], "server_info");
    (harness, ws)
}

fn rev(name: &str) -> Value {
    json!({ "kind": "rev", "rev": name })
}

/// Sends a subscribe and returns the answer's payload.
async fn subscribe(ws: &mut Ws, cwd: &Path, base: Value, head: Value, extra: Value) -> Value {
    let mut message = json!({
        "type": "diff.subscribe.request",
        "requestId": "d-1",
        "cwd": cwd.to_string_lossy(),
        "base": base,
        "head": head
    });
    if let Value::Object(extra) = extra {
        for (key, value) in extra {
            message[key] = value;
        }
    }
    ws.send(json!({ "type": "session", "message": message }))
        .await;
    loop {
        match ws.next_raw().await {
            Message::Text(text) => {
                let frame: Value = serde_json::from_str(&text).expect("json frame");
                if frame["message"]["type"] == "diff.subscribe.response" {
                    assert_eq!(frame["message"]["payload"]["requestId"], "d-1");
                    return frame["message"]["payload"].clone();
                }
                panic!("expected the subscribe response, got {frame}");
            }
            Message::Ping(_) | Message::Pong(_) => {}
            other => panic!("unexpected frame before the response: {other:?}"),
        }
    }
}

/// One committed revision of a stream.
#[derive(Debug)]
struct Revision {
    slot: u8,
    number: u64,
    built_on: u64,
    base_sha: String,
    head_sha: String,
    merge_base_sha: String,
    entries: Vec<Entry>,
    bodies: Vec<Body>,
    diff_too_large: bool,
    omitted: Vec<String>,
    error: Option<EndError>,
}

/// Reads binary frames until an End commits a revision.
async fn next_revision(ws: &mut Ws) -> Revision {
    let deadline = Instant::now() + PATIENCE;
    let mut begin: Option<Revision> = None;
    loop {
        assert!(Instant::now() < deadline, "no revision arrived in time");
        let bytes = match ws.next_raw().await {
            Message::Binary(bytes) => bytes,
            Message::Text(text) => panic!("unexpected text frame {text}"),
            _ => continue,
        };
        match decode(&bytes).expect("a valid diff frame") {
            DiffFrame::Begin {
                slot,
                revision,
                base_revision,
                base_sha,
                head_sha,
                merge_base_sha,
                entries,
            } => {
                assert!(begin.is_none(), "a Begin arrived inside an open revision");
                begin = Some(Revision {
                    slot,
                    number: revision,
                    built_on: base_revision,
                    base_sha,
                    head_sha,
                    merge_base_sha,
                    entries,
                    bodies: vec![],
                    diff_too_large: false,
                    omitted: vec![],
                    error: None,
                });
            }
            DiffFrame::Bodies {
                revision, files, ..
            } => {
                let open = begin.as_mut().expect("Bodies before Begin");
                assert_eq!(open.number, revision);
                open.bodies.extend(files);
            }
            DiffFrame::End {
                revision,
                diff_too_large,
                omitted,
                error,
                ..
            } => {
                let mut done = begin.take().expect("End before Begin");
                assert_eq!(done.number, revision);
                done.diff_too_large = diff_too_large;
                done.omitted = omitted;
                done.error = error;
                return done;
            }
        }
    }
}

fn dirty_repo(label: &str) -> Repo {
    let repo = Repo::new(label);
    repo.write("a.txt", "one\n");
    repo.commit("first");
    repo.write("a.txt", "two\n");
    repo
}

fn head_sha(repo: &Repo) -> String {
    repo.git(&["rev-parse", "HEAD"]).trim().to_string()
}

#[tokio::test]
async fn the_working_tree_against_head_streams_one_whole_revision() {
    let repo = dirty_repo("modern-basic");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = subscribe(
        &mut ws,
        repo.root(),
        rev("HEAD"),
        json!({ "kind": "worktree" }),
        json!({}),
    )
    .await;
    assert_eq!(answer["error"], Value::Null, "answer = {answer}");
    let id = answer["subscriptionId"].as_str().expect("an id");
    assert!(id.starts_with("diff-"), "id = {id}");
    assert_eq!(answer["slot"], 0);

    let revision = next_revision(&mut ws).await;
    assert_eq!(revision.slot, 0);
    assert_eq!(revision.number, 1);
    assert_eq!(revision.built_on, 0);
    assert_eq!(revision.base_sha, head_sha(&repo));
    assert_eq!(revision.head_sha, "");
    assert_eq!(revision.merge_base_sha, "");
    assert_eq!(revision.entries.len(), 1);
    let entry = &revision.entries[0];
    assert_eq!(entry.path, "a.txt");
    assert_eq!(entry.change, Change::Modified);
    assert_eq!(entry.content, Content::Text);
    assert_eq!((entry.additions, entry.deletions), (1, 1));
    assert!(entry.body);
    let kinds: Vec<LineKind> = revision.bodies[0].hunks[0]
        .lines
        .iter()
        .map(|line| line.kind)
        .collect();
    assert!(
        kinds.contains(&LineKind::Add) && kinds.contains(&LineKind::Remove),
        "kinds = {kinds:?}"
    );
    assert_eq!(revision.error, None);
    assert!(!revision.diff_too_large);
}

#[tokio::test]
async fn a_new_revision_follows_a_change_and_an_unchanged_comparison_sends_nothing() {
    let repo = dirty_repo("modern-update");
    let (_harness, mut ws) = daemon_over(repo.root()).await;
    subscribe(
        &mut ws,
        repo.root(),
        rev("HEAD"),
        json!({ "kind": "worktree" }),
        json!({}),
    )
    .await;
    assert_eq!(next_revision(&mut ws).await.number, 1);

    repo.write("a.txt", "three\n");
    let second = next_revision(&mut ws).await;
    assert_eq!(second.number, 2);
    assert_eq!(second.built_on, 0, "every revision is sent whole");
    let added: Vec<&str> = second.bodies[0].hunks[0]
        .lines
        .iter()
        .filter(|line| line.kind == LineKind::Add)
        .map(|line| line.content.as_str())
        .collect();
    assert_eq!(added, ["three"]);

    // Nothing changed since: the next thing on the socket is the pong.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    ws.send(json!({ "type": "ping" })).await;
    loop {
        match ws.next_raw().await {
            Message::Text(text) => {
                assert!(text.contains("pong"), "frame = {text}");
                return;
            }
            Message::Binary(bytes) => panic!("an unchanged comparison pushed {:?}", decode(&bytes)),
            _ => {}
        }
    }
}

#[tokio::test]
async fn binary_new_and_renamed_files_are_summarised_as_upstream_does() {
    let repo = Repo::new("modern-kinds");
    repo.write("old.txt", "alpha\nbeta\ngamma\ndelta\nepsilon\n");
    repo.write_bytes("logo.bin", &[1, 2, 0, 3]);
    repo.commit("first");
    repo.git(&["mv", "old.txt", "new.txt"]);
    repo.write_bytes("logo.bin", &[9, 9, 0, 9]);
    repo.write("fresh.txt", "hello\n");
    repo.git(&["add", "fresh.txt"]);
    let (_harness, mut ws) = daemon_over(repo.root()).await;
    subscribe(
        &mut ws,
        repo.root(),
        rev("HEAD"),
        json!({ "kind": "worktree" }),
        json!({}),
    )
    .await;

    let revision = next_revision(&mut ws).await;
    let by_path = |path: &str| {
        revision
            .entries
            .iter()
            .find(|entry| entry.path == path)
            .unwrap_or_else(|| panic!("no entry {path}: {:?}", revision.entries))
    };
    let renamed = by_path("new.txt");
    assert_eq!(renamed.change, Change::Renamed);
    assert_eq!(renamed.old_path.as_deref(), Some("old.txt"));
    let binary = by_path("logo.bin");
    assert_eq!(binary.content, Content::Binary);
    assert!(!binary.body, "a binary entry has no body");
    let fresh = by_path("fresh.txt");
    assert_eq!(fresh.change, Change::Added);
    assert!(fresh.body);
}

#[tokio::test]
async fn a_merge_base_comparison_names_the_fork_and_shows_only_the_branch() {
    let repo = Repo::new("modern-merge-base");
    repo.write("a.txt", "one\n");
    repo.commit("first");
    let fork = head_sha(&repo);
    repo.git(&["checkout", "-q", "-b", "topic"]);
    repo.write("topic.txt", "topic\n");
    repo.commit("topic work");
    repo.git(&["checkout", "-q", "main"]);
    repo.write("main.txt", "main\n");
    repo.commit("main moved");
    repo.git(&["checkout", "-q", "topic"]);
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = subscribe(
        &mut ws,
        repo.root(),
        rev("main"),
        rev("HEAD"),
        json!({ "mergeBase": true }),
    )
    .await;
    assert_eq!(answer["error"], Value::Null, "answer = {answer}");
    let revision = next_revision(&mut ws).await;
    assert_eq!(revision.merge_base_sha, fork);
    assert_eq!(revision.base_sha, repo.git(&["rev-parse", "main"]).trim());
    assert_eq!(revision.head_sha, head_sha(&repo));
    let paths: Vec<&str> = revision
        .entries
        .iter()
        .map(|entry| entry.path.as_str())
        .collect();
    assert_eq!(paths, ["topic.txt"], "main's own change must not appear");
}

#[tokio::test]
async fn the_index_and_the_empty_tree_are_endpoints_too() {
    let repo = Repo::new("modern-endpoints");
    repo.write("a.txt", "one\n");
    repo.commit("first");
    repo.write("a.txt", "staged\n");
    repo.git(&["add", "a.txt"]);
    repo.write("a.txt", "unstaged\n");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    subscribe(
        &mut ws,
        repo.root(),
        rev("HEAD"),
        json!({ "kind": "index" }),
        json!({}),
    )
    .await;
    let staged = next_revision(&mut ws).await;
    let lines: Vec<&str> = staged.bodies[0].hunks[0]
        .lines
        .iter()
        .filter(|l| l.kind == LineKind::Add)
        .map(|l| l.content.as_str())
        .collect();
    assert_eq!(lines, ["staged"]);

    subscribe(
        &mut ws,
        repo.root(),
        json!({ "kind": "index" }),
        json!({ "kind": "worktree" }),
        json!({}),
    )
    .await;
    let unstaged = next_revision(&mut ws).await;
    let lines: Vec<&str> = unstaged.bodies[0].hunks[0]
        .lines
        .iter()
        .filter(|l| l.kind == LineKind::Add)
        .map(|l| l.content.as_str())
        .collect();
    assert_eq!(lines, ["unstaged"]);
    assert_eq!(
        unstaged.slot, 1,
        "the second subscription takes the next slot"
    );

    subscribe(
        &mut ws,
        repo.root(),
        json!({ "kind": "empty" }),
        rev("HEAD"),
        json!({}),
    )
    .await;
    let everything = next_revision(&mut ws).await;
    assert_eq!(everything.entries.len(), 1);
    assert_eq!(everything.entries[0].change, Change::Added);
}

#[tokio::test]
async fn a_request_that_cannot_start_is_refused_with_the_diff_codes() {
    let repo = dirty_repo("modern-refused");
    let outside = Repo::new("modern-outside");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let missing = subscribe(
        &mut ws,
        repo.root(),
        rev("no-such-ref"),
        json!({ "kind": "worktree" }),
        json!({}),
    )
    .await;
    assert_eq!(
        missing["error"]["code"], "REF_NOT_FOUND",
        "answer = {missing}"
    );
    assert_eq!(missing["subscriptionId"], "");
    assert_eq!(missing["slot"], 0);

    let dashed = subscribe(
        &mut ws,
        repo.root(),
        rev("--output=x"),
        json!({ "kind": "worktree" }),
        json!({}),
    )
    .await;
    assert_eq!(
        dashed["error"]["code"], "REF_NOT_FOUND",
        "answer = {dashed}"
    );

    let nonsense = subscribe(
        &mut ws,
        repo.root(),
        json!({ "kind": "worktree" }),
        rev("HEAD"),
        json!({}),
    )
    .await;
    assert_eq!(
        nonsense["error"]["code"], "INVALID_COMPARE",
        "answer = {nonsense}"
    );

    let anchorless = subscribe(
        &mut ws,
        outside.root(),
        rev("HEAD"),
        json!({ "kind": "worktree" }),
        json!({}),
    )
    .await;
    assert_eq!(
        anchorless["error"]["code"], "UNKNOWN",
        "answer = {anchorless}"
    );
    assert_eq!(anchorless["subscriptionId"], "");
}

#[tokio::test]
async fn releasing_frees_the_slot_and_stops_the_stream() {
    let repo = dirty_repo("modern-release");
    let (_harness, mut ws) = daemon_over(repo.root()).await;
    let first = subscribe(
        &mut ws,
        repo.root(),
        rev("HEAD"),
        json!({ "kind": "worktree" }),
        json!({}),
    )
    .await;
    next_revision(&mut ws).await;
    let second = subscribe(
        &mut ws,
        repo.root(),
        rev("HEAD"),
        json!({ "kind": "worktree" }),
        json!({}),
    )
    .await;
    assert_eq!(second["slot"], 1);
    next_revision(&mut ws).await;

    // `diff.unsubscribe.request` carries no request id: nothing answers it.
    ws.send(json!({ "type": "session", "message": {
        "type": "diff.unsubscribe.request", "subscriptionId": first["subscriptionId"]
    }}))
    .await;
    let third = subscribe(
        &mut ws,
        repo.root(),
        rev("HEAD"),
        json!({ "kind": "worktree" }),
        json!({}),
    )
    .await;
    assert_eq!(third["slot"], 0, "the released slot is the lowest free one");
    next_revision(&mut ws).await;

    // The owned release works for the same stream family.
    ws.send(json!({ "type": "session", "message": {
        "type": "subscription.release.request", "requestId": "r-1", "subscriptionId": second["subscriptionId"]
    }}))
    .await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "subscription.release.response");

    // Only the third stream is left, and it is the only one that hears the change.
    repo.write("a.txt", "changed\n");
    let revision = next_revision(&mut ws).await;
    assert_eq!(revision.slot, 0);
    ws.send(json!({ "type": "ping" })).await;
    loop {
        match ws.next_raw().await {
            Message::Text(text) => {
                assert!(text.contains("pong"), "frame = {text}");
                return;
            }
            Message::Binary(bytes) => panic!("a released stream pushed {:?}", decode(&bytes)),
            _ => {}
        }
    }
}

#[tokio::test]
async fn a_directory_that_stops_being_a_repository_ends_the_stream_with_its_error() {
    let repo = dirty_repo("modern-error");
    let (_harness, mut ws) = daemon_over(repo.root()).await;
    subscribe(
        &mut ws,
        repo.root(),
        rev("HEAD"),
        json!({ "kind": "worktree" }),
        json!({}),
    )
    .await;
    next_revision(&mut ws).await;

    std::fs::remove_dir_all(repo.root().join(".git")).expect("remove the repository");
    let ended = next_revision(&mut ws).await;
    assert_eq!(ended.number, 2);
    let error = ended.error.expect("an error");
    assert_eq!(error.code, DiffErrorCode::NotGitRepo);
    assert_eq!(ended.entries, Vec::<Entry>::new());
}

#[tokio::test]
async fn the_working_tree_head_carries_untracked_files_as_added_entries() {
    let repo = Repo::new("modern-untracked");
    repo.write(".gitignore", "*.log\n");
    repo.write("a.txt", "one\n");
    repo.commit("first");
    repo.write("a.txt", "two\n");
    // Files git does not track yet, and one it will never report.
    repo.write("0-first.txt", "early\n");
    repo.write("b.txt", "one\ntwo\n");
    repo.write("noise.log", "ignored\n");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = subscribe(
        &mut ws,
        repo.root(),
        rev("HEAD"),
        json!({ "kind": "worktree" }),
        json!({}),
    )
    .await;
    assert_eq!(answer["error"], Value::Null, "answer = {answer}");
    let revision = next_revision(&mut ws).await;

    let paths: Vec<&str> = revision
        .entries
        .iter()
        .map(|entry| entry.path.as_str())
        .collect();
    assert_eq!(
        paths,
        ["0-first.txt", "a.txt", "b.txt"],
        "the snapshot is sorted, and an ignored file is not in it: {:?}",
        revision.entries
    );

    // The tracked change is still summarised as it was.
    let tracked = revision
        .entries
        .iter()
        .find(|entry| entry.path == "a.txt")
        .expect("a.txt");
    assert_eq!(tracked.change, Change::Modified);
    assert_eq!((tracked.additions, tracked.deletions), (1, 1));

    // An untracked file is a new file, and its lines travel in the bodies.
    let untracked = revision
        .entries
        .iter()
        .find(|entry| entry.path == "b.txt")
        .expect("b.txt");
    assert_eq!(untracked.change, Change::Added);
    assert_eq!(untracked.content, Content::Text);
    assert_eq!(untracked.old_path, None);
    assert_eq!((untracked.additions, untracked.deletions), (2, 0));
    assert!(untracked.body, "a text untracked file has a body");

    let body = revision
        .bodies
        .iter()
        .find(|body| body.path == "b.txt")
        .expect("b.txt's hunks");
    assert_eq!(body.hunks.len(), 1);
    let hunk = &body.hunks[0];
    assert_eq!(
        (
            hunk.old_start,
            hunk.old_count,
            hunk.new_start,
            hunk.new_count
        ),
        (0, 0, 1, 2)
    );
    let lines: Vec<(LineKind, &str)> = hunk
        .lines
        .iter()
        .map(|line| (line.kind, line.content.as_str()))
        .collect();
    assert_eq!(
        lines,
        [
            (LineKind::Header, "@@ -0,0 +1,2 @@"),
            (LineKind::Add, "one"),
            (LineKind::Add, "two"),
        ]
    );
    assert_eq!(revision.error, None);
}

#[tokio::test]
async fn a_revision_head_never_includes_untracked_files() {
    let repo = Repo::new("modern-untracked-rev");
    repo.write("a.txt", "one\n");
    repo.commit("first");
    repo.write("a.txt", "two\n");
    repo.write("b.txt", "not committed\n");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    subscribe(
        &mut ws,
        repo.root(),
        json!({ "kind": "empty" }),
        rev("HEAD"),
        json!({}),
    )
    .await;
    let revision = next_revision(&mut ws).await;

    let paths: Vec<&str> = revision
        .entries
        .iter()
        .map(|entry| entry.path.as_str())
        .collect();
    assert_eq!(paths, ["a.txt"], "a revision compares what git tracks");
    let lines: Vec<&str> = revision.bodies[0].hunks[0]
        .lines
        .iter()
        .filter(|line| line.kind == LineKind::Add)
        .map(|line| line.content.as_str())
        .collect();
    assert_eq!(lines, ["one"], "the revision's content, not the worktree's");
}
