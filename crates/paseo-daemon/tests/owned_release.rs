//! Owned subscriptions, slice one: the socket knows it is owned, and `subscription.release.request`
//! releases whatever it owns.
//!
//! A socket is owned when its hello carries `owned_subscriptions: true`. The streams are polled, so a
//! test that must see no update drains to a pong first and then waits out more than one poll.

mod common;

use std::path::Path;
use std::time::{Duration, Instant};

use common::git_repo::{register_workspace, Repo};
use common::{Harness, Ws};
use serde_json::{json, Value};

const PATIENCE: Duration = Duration::from_secs(10);

async fn daemon_over(cwd: &Path, owned: bool) -> (Harness, Ws) {
    let home = Harness::scratch_home();
    register_workspace(&home, cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    let mut hello = common::hello(1);
    if owned {
        hello["capabilities"] = json!({ "owned_subscriptions": true });
    }
    ws.send(hello).await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["payload"]["status"], "server_info");
    (harness, ws)
}

async fn request(ws: &mut Ws, message: Value, expect: &str) -> Value {
    ws.send(json!({ "type": "session", "message": message }))
        .await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], expect, "got {frame}");
    frame["message"]["payload"].clone()
}

async fn subscribe_file(ws: &mut Ws, cwd: &Path, id: Option<&str>) -> Value {
    let mut message = json!({
        "type": "fs.file.subscribe.request",
        "cwd": cwd.to_string_lossy(),
        "path": "a.txt",
        "requestId": "f-1"
    });
    if let Some(id) = id {
        message["subscriptionId"] = json!(id);
    }
    request(ws, message, "fs.file.subscribe.response").await
}

async fn release(ws: &mut Ws, id: &str) -> Value {
    request(
        ws,
        json!({ "type": "subscription.release.request", "subscriptionId": id, "requestId": "r-1" }),
        "subscription.release.response",
    )
    .await
}

/// Waits long enough for several polls, failing on an update of `kind`.
async fn expect_silence(ws: &mut Ws, kind: &str) {
    tokio::time::sleep(Duration::from_millis(2500)).await;
    ws.send(json!({ "type": "ping" })).await;
    let deadline = Instant::now() + PATIENCE;
    loop {
        let frame = ws.next_json().await;
        assert_ne!(
            frame["message"]["type"], kind,
            "released stream pushed: {frame}"
        );
        if frame["type"] == "pong" {
            return;
        }
        assert!(Instant::now() < deadline, "no pong; last frame = {frame}");
    }
}

#[tokio::test]
async fn an_owned_socket_gets_an_id_the_server_chose() {
    let repo = Repo::new("owned-id");
    repo.write("a.txt", "one");
    let (_harness, mut ws) = daemon_over(repo.root(), true).await;

    let payload = subscribe_file(&mut ws, repo.root(), Some("client-chosen")).await;
    let id = payload["subscriptionId"].as_str().expect("an id");
    assert_ne!(id, "client-chosen");
}

#[tokio::test]
async fn a_legacy_socket_keeps_the_clients_id() {
    let repo = Repo::new("owned-legacy");
    repo.write("a.txt", "one");
    let (_harness, mut ws) = daemon_over(repo.root(), false).await;

    let payload = subscribe_file(&mut ws, repo.root(), Some("client-chosen")).await;
    assert_eq!(payload["subscriptionId"], "client-chosen");
}

#[tokio::test]
async fn releasing_a_file_stream_stops_it() {
    let repo = Repo::new("owned-release-file");
    repo.write("a.txt", "one");
    let (_harness, mut ws) = daemon_over(repo.root(), true).await;
    let id = subscribe_file(&mut ws, repo.root(), None).await["subscriptionId"]
        .as_str()
        .unwrap()
        .to_string();

    let answer = release(&mut ws, &id).await;
    assert_eq!(answer["subscriptionId"], json!(id));
    assert_eq!(answer["requestId"], "r-1");

    repo.write("a.txt", "changed");
    expect_silence(&mut ws, "fs.file.update").await;
}

#[tokio::test]
async fn releasing_a_diff_stream_stops_it() {
    let repo = Repo::new("owned-release-diff");
    repo.write("a.txt", "one\n");
    repo.commit("first");
    repo.write("a.txt", "two\n");
    let (_harness, mut ws) = daemon_over(repo.root(), true).await;
    let payload = request(
        &mut ws,
        json!({
            "type": "subscribe_checkout_diff_request",
            "cwd": repo.root().to_string_lossy(),
            "compare": { "mode": "uncommitted" },
            "requestId": "d-1"
        }),
        "subscribe_checkout_diff_response",
    )
    .await;
    let id = payload["subscriptionId"].as_str().unwrap().to_string();

    release(&mut ws, &id).await;

    repo.write("a.txt", "three\n");
    expect_silence(&mut ws, "checkout_diff_update").await;
}

#[tokio::test]
async fn releasing_an_unknown_id_is_still_answered() {
    let repo = Repo::new("owned-release-unknown");
    let (_harness, mut ws) = daemon_over(repo.root(), true).await;

    let answer = release(&mut ws, "never-existed").await;
    assert_eq!(answer["subscriptionId"], "never-existed");
}

#[tokio::test]
async fn one_release_leaves_the_other_streams_alone() {
    let repo = Repo::new("owned-release-one");
    repo.write("a.txt", "one");
    let (_harness, mut ws) = daemon_over(repo.root(), true).await;
    let first = subscribe_file(&mut ws, repo.root(), None).await["subscriptionId"]
        .as_str()
        .unwrap()
        .to_string();
    let second = subscribe_file(&mut ws, repo.root(), None).await["subscriptionId"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(first, second);

    release(&mut ws, &first).await;
    repo.write("a.txt", "changed");

    let deadline = Instant::now() + PATIENCE;
    loop {
        let frame = ws.next_json().await;
        if frame["message"]["type"] == "fs.file.update" {
            assert_eq!(frame["message"]["payload"]["subscriptionId"], json!(second));
            return;
        }
        assert!(Instant::now() < deadline, "no update for the kept stream");
    }
}
