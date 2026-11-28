//! `fs.file.subscribe.request` over throwaway workspaces.
//!
//! A file subscription carries metadata only, so these tests check what the daemon says about a file
//! and, above all, what it refuses to say. The stream is polled, so a test that expects an update
//! waits for it with a deadline.

mod common;

use std::path::Path;
use std::time::{Duration, Instant};

use common::git_repo::{register_workspace, Repo};
use common::{handshake, Harness, Ws};
use serde_json::{json, Value};

const PATIENCE: Duration = Duration::from_secs(10);
const OUTSIDE: &str = "Access outside of workspace is not allowed";

async fn daemon_over(cwd: &Path) -> (Harness, Ws) {
    let home = Harness::scratch_home();
    register_workspace(&home, cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    (harness, ws)
}

/// Subscribes and returns the response payload.
async fn subscribe(ws: &mut Ws, cwd: &Path, path: &str, id: Option<&str>) -> Value {
    let mut message = json!({
        "type": "fs.file.subscribe.request",
        "cwd": cwd.to_string_lossy(),
        "path": path,
        "requestId": "file-1"
    });
    if let Some(id) = id {
        message["subscriptionId"] = json!(id);
    }
    ws.send(json!({ "type": "session", "message": message }))
        .await;
    let frame = ws.next_json().await;
    assert_eq!(
        frame["message"]["type"], "fs.file.subscribe.response",
        "expected a subscribe response, got {frame}"
    );
    assert_eq!(frame["message"]["payload"]["requestId"], "file-1");
    frame["message"]["payload"].clone()
}

/// Waits for the update of `id` that satisfies `wanted`.
///
/// The stream reports what the file really is at each poll, so a rewrite can be seen half done (the
/// file truncated, or briefly unreadable while it is replaced). A test waits for the state it cares
/// about rather than for the next update.
async fn next_update(ws: &mut Ws, id: &str, wanted: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let frame = ws.next_json().await;
        let message = &frame["message"];
        if message["type"] == "fs.file.update" && message["payload"]["subscriptionId"] == json!(id)
        {
            let version = message["payload"]["version"].clone();
            if wanted(&version) {
                return version;
            }
        }
        assert!(Instant::now() < deadline, "no update; last frame = {frame}");
    }
}

#[tokio::test]
async fn a_ready_file_reports_size_revision_and_kind() {
    let repo = Repo::new("file-ready");
    repo.write("notes.txt", "hello\n");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let payload = subscribe(&mut ws, repo.root(), "notes.txt", None).await;

    let id = payload["subscriptionId"].as_str().expect("an id");
    assert!(id.starts_with("file-"), "generated id = {id}");
    let initial = &payload["initial"];
    assert_eq!(initial["status"], "ready", "initial = {initial}");
    assert_eq!(initial["size"], 6);
    assert_eq!(initial["path"], "notes.txt");
    assert_eq!(initial["cwd"], json!(repo.root().to_string_lossy()));
    assert_eq!(initial["kind"], "text");
    assert!(initial["revision"]
        .as_str()
        .is_some_and(|r| r.starts_with("6:")));
    assert!(initial["modifiedAt"]
        .as_str()
        .is_some_and(|t| t.ends_with('Z')));
}

#[tokio::test]
async fn the_clients_subscription_id_is_echoed() {
    let repo = Repo::new("file-id");
    repo.write("a.txt", "x");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let payload = subscribe(&mut ws, repo.root(), "a.txt", Some("mine")).await;
    assert_eq!(payload["subscriptionId"], "mine");
}

#[tokio::test]
async fn files_are_classified_without_being_sent() {
    let repo = Repo::new("file-kind");
    repo.write_bytes("logo.png", &[0x89, b'P', b'N', b'G', 0, 1, 2]);
    repo.write_bytes("blob.bin", &[1, 2, 0, 3, 4]);
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let image = subscribe(&mut ws, repo.root(), "logo.png", None).await;
    assert_eq!(image["initial"]["kind"], "image");
    assert_eq!(image["initial"]["mimeType"], "image/png");
    let binary = subscribe(&mut ws, repo.root(), "blob.bin", None).await;
    assert_eq!(binary["initial"]["kind"], "binary");
    assert!(binary["initial"].get("content").is_none());
}

#[tokio::test]
async fn a_missing_file_is_missing_not_an_error() {
    let repo = Repo::new("file-missing");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let payload = subscribe(&mut ws, repo.root(), "nope.txt", None).await;
    assert_eq!(payload["initial"]["status"], "missing");
    assert_eq!(payload["initial"]["path"], "nope.txt");
}

#[tokio::test]
async fn a_directory_is_not_a_file() {
    let repo = Repo::new("file-dir");
    repo.write("src/a.txt", "x");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let payload = subscribe(&mut ws, repo.root(), "src", None).await;
    assert_eq!(payload["initial"]["status"], "error");
    assert_eq!(payload["initial"]["error"], "Requested path is not a file");
}

#[tokio::test]
async fn nothing_outside_the_workspace_is_answered() {
    let repo = Repo::new("file-outside");
    repo.write("a.txt", "x");
    let secret = Repo::new("file-secret");
    secret.write("secret.txt", "classified");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let absolute = secret.root().join("secret.txt");
    let parent = format!(
        "../{}/secret.txt",
        secret.root().file_name().unwrap().to_string_lossy()
    );
    for path in [
        absolute.to_string_lossy().as_ref(),
        parent.as_str(),
        "src/../../x",
    ] {
        let payload = subscribe(&mut ws, repo.root(), path, None).await;
        assert_eq!(
            payload["initial"]["status"], "error",
            "path {path}: {payload}"
        );
        assert_eq!(payload["initial"]["error"], OUTSIDE, "path {path}");
        assert!(!payload.to_string().contains("classified"));
    }
}

#[tokio::test]
async fn a_directory_outside_every_workspace_is_refused() {
    let repo = Repo::new("file-anchor");
    let stranger = Repo::new("file-stranger");
    stranger.write("a.txt", "x");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let payload = subscribe(&mut ws, stranger.root(), "a.txt", None).await;
    assert_eq!(payload["initial"]["status"], "error");
    assert_eq!(payload["initial"]["error"], OUTSIDE);
}

#[tokio::test]
async fn a_change_is_pushed_once() {
    let repo = Repo::new("file-update");
    repo.write("a.txt", "one");
    let (_harness, mut ws) = daemon_over(repo.root()).await;
    let payload = subscribe(&mut ws, repo.root(), "a.txt", Some("w")).await;
    assert_eq!(payload["initial"]["size"], 3);

    repo.write("a.txt", "three");
    let version = next_update(&mut ws, "w", |version| version["size"] == 5).await;
    assert_eq!(version["status"], "ready");
    assert_eq!(version["path"], "a.txt");
}

#[tokio::test]
async fn a_file_that_disappears_is_reported() {
    let repo = Repo::new("file-gone");
    repo.write("a.txt", "one");
    let (_harness, mut ws) = daemon_over(repo.root()).await;
    subscribe(&mut ws, repo.root(), "a.txt", Some("w")).await;

    std::fs::remove_file(repo.root().join("a.txt")).unwrap();
    let version = next_update(&mut ws, "w", |version| version["status"] == "missing").await;
    assert_eq!(version["status"], "missing");
}

#[tokio::test]
async fn unsubscribing_is_answered_and_stops_the_stream() {
    let repo = Repo::new("file-unsub");
    repo.write("a.txt", "one");
    let (_harness, mut ws) = daemon_over(repo.root()).await;
    subscribe(&mut ws, repo.root(), "a.txt", Some("w")).await;

    ws.send(json!({ "type": "session", "message": {
        "type": "fs.file.unsubscribe.request", "subscriptionId": "w", "requestId": "u-1"
    }}))
    .await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "fs.file.unsubscribe.response");
    assert_eq!(frame["message"]["payload"]["subscriptionId"], "w");
    assert_eq!(frame["message"]["payload"]["requestId"], "u-1");

    repo.write("a.txt", "changed");
    tokio::time::sleep(Duration::from_millis(2500)).await;
    ws.send(json!({ "type": "ping" })).await;
    loop {
        let frame = ws.next_json().await;
        assert_ne!(
            frame["message"]["type"], "fs.file.update",
            "released: {frame}"
        );
        if frame["type"] == "pong" {
            break;
        }
    }
}

#[tokio::test]
async fn unsubscribing_an_unknown_id_is_still_answered() {
    let repo = Repo::new("file-unsub-unknown");
    let (_harness, mut ws) = daemon_over(repo.root()).await;
    ws.send(json!({ "type": "session", "message": {
        "type": "fs.file.unsubscribe.request", "subscriptionId": "ghost", "requestId": "u-2"
    }}))
    .await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "fs.file.unsubscribe.response");
    assert_eq!(frame["message"]["payload"]["requestId"], "u-2");
}
