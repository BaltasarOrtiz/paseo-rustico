//! `subscribe_checkout_diff_request` over throwaway repositories.
//!
//! The stream is polled, not watched on disk, so a test that expects an update waits for it with a
//! deadline rather than asserting on the next frame. Every repository is built in a temp directory and
//! removed with the harness, so the daemon's own working tree is never read or written.

mod common;

use std::path::Path;
use std::time::{Duration, Instant};

use common::git_repo::{register_workspace, Repo};
use common::{handshake, Harness, Ws};
use serde_json::{json, Value};

/// How long a test waits for a polled update before calling it missing.
const PATIENCE: Duration = Duration::from_secs(10);

/// A daemon whose only workspace is `cwd`, and a socket that has said hello.
async fn daemon_over(cwd: &Path, base_branch: Option<&str>) -> (Harness, Ws) {
    let home = Harness::scratch_home();
    register_workspace(&home, cwd, base_branch);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    (harness, ws)
}

/// Subscribes and returns the first payload.
async fn subscribe(
    ws: &mut Ws,
    cwd: &Path,
    compare: Value,
    subscription_id: Option<&str>,
) -> Value {
    let mut message = json!({
        "type": "subscribe_checkout_diff_request",
        "cwd": cwd.to_string_lossy(),
        "compare": compare,
        "requestId": "sub-1"
    });
    if let Some(id) = subscription_id {
        message["subscriptionId"] = json!(id);
    }
    ws.send(json!({ "type": "session", "message": message }))
        .await;
    let frame = ws.next_json().await;
    assert_eq!(
        frame["message"]["type"], "subscribe_checkout_diff_response",
        "expected a subscribe response, got {frame}"
    );
    assert_eq!(frame["message"]["payload"]["requestId"], "sub-1");
    frame["message"]["payload"].clone()
}

/// Waits for an update of `subscription_id`.
async fn next_update(ws: &mut Ws, subscription_id: &str) -> Value {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let frame = ws.next_json().await;
        let message = &frame["message"];
        if message["type"] == "checkout_diff_update"
            && message["payload"]["subscriptionId"] == json!(subscription_id)
        {
            return message["payload"].clone();
        }
        assert!(
            Instant::now() < deadline,
            "no update for {subscription_id}; last frame = {frame}"
        );
    }
}

/// A repository with one committed file, modified afterwards so the comparison is never empty.
fn dirty_repo(label: &str) -> Repo {
    let repo = Repo::new(label);
    repo.write("a.txt", "one\n");
    repo.commit("first");
    repo.write("a.txt", "two\n");
    repo
}

/// Drains frames until the envelope answers a ping.
///
/// A ping is answered in order, so its pong proves the daemon has already handled everything this
/// socket sent before it. Without that a test races the poll: the file can change while the daemon has
/// not read the unsubscribe yet, and the update it then sends is correct. A `rpc_error` anywhere in
/// between fails the test, because none of these requests may be answered that way.
async fn settle(ws: &mut Ws) {
    ws.send(json!({ "type": "ping" })).await;
    let deadline = Instant::now() + PATIENCE;
    loop {
        let frame = ws.next_json().await;
        assert_ne!(
            frame["message"]["type"], "rpc_error",
            "an unsubscribe must not be answered: {frame}"
        );
        if frame["type"] == "pong" {
            return;
        }
        assert!(Instant::now() < deadline, "no pong; last frame = {frame}");
    }
}

#[tokio::test]
async fn subscribing_answers_the_current_files_and_an_id() {
    let repo = dirty_repo("sub-first");
    let (_harness, mut ws) = daemon_over(repo.root(), None).await;

    let payload = subscribe(&mut ws, repo.root(), json!({ "mode": "uncommitted" }), None).await;
    let id = payload["subscriptionId"]
        .as_str()
        .expect("a subscription id");
    assert!(id.starts_with("diff-"), "generated id = {id}");
    assert_eq!(payload["error"], Value::Null, "payload = {payload}");
    assert_eq!(
        payload["files"].as_array().map(Vec::len),
        Some(1),
        "payload = {payload}"
    );
    assert_eq!(payload["files"][0]["path"], "a.txt");
}

#[tokio::test]
async fn a_subscription_id_the_app_sent_is_echoed() {
    let repo = dirty_repo("sub-echo");
    let (_harness, mut ws) = daemon_over(repo.root(), None).await;

    let payload = subscribe(
        &mut ws,
        repo.root(),
        json!({ "mode": "uncommitted" }),
        Some("mine-1"),
    )
    .await;
    assert_eq!(payload["subscriptionId"], "mine-1");
}

#[tokio::test]
async fn a_change_pushes_an_update_under_the_same_id() {
    let repo = dirty_repo("sub-change");
    let (_harness, mut ws) = daemon_over(repo.root(), None).await;

    let payload = subscribe(
        &mut ws,
        repo.root(),
        json!({ "mode": "uncommitted" }),
        Some("stream-1"),
    )
    .await;
    let before = payload["files"][0]["additions"]
        .as_u64()
        .unwrap_or_default();

    repo.write("a.txt", "two\nthree\n");
    let update = next_update(&mut ws, "stream-1").await;
    assert_eq!(update["subscriptionId"], "stream-1");
    assert!(
        update["files"][0]["additions"].as_u64().unwrap_or_default() > before,
        "update = {update}"
    );
    assert!(
        update.get("requestId").is_none(),
        "an update carries no request id: {update}"
    );
}

#[tokio::test]
async fn the_same_change_is_not_pushed_twice() {
    let repo = dirty_repo("sub-once");
    let (_harness, mut ws) = daemon_over(repo.root(), None).await;

    subscribe(
        &mut ws,
        repo.root(),
        json!({ "mode": "uncommitted" }),
        Some("stream-2"),
    )
    .await;
    repo.write("a.txt", "two\nthree\n");
    let _first = next_update(&mut ws, "stream-2").await;

    // The next tick sees the same comparison; nothing may arrive before the socket closes.
    ws.send(json!({ "type": "ping" })).await;
    let frame = ws.next_json().await;
    assert_ne!(
        frame["message"]["type"], "checkout_diff_update",
        "the unchanged comparison was pushed again: {frame}"
    );
}

#[tokio::test]
async fn releasing_a_subscription_stops_the_updates() {
    let repo = dirty_repo("sub-release");
    let (_harness, mut ws) = daemon_over(repo.root(), None).await;

    subscribe(
        &mut ws,
        repo.root(),
        json!({ "mode": "uncommitted" }),
        Some("stream-3"),
    )
    .await;
    ws.send(json!({
        "type": "session",
        "message": { "type": "unsubscribe_checkout_diff_request", "subscriptionId": "stream-3" }
    }))
    .await;
    settle(&mut ws).await;

    repo.write(
        "a.txt",
        "two
three
four
",
    );
    ws.send(json!({ "type": "ping" })).await;
    let frame = ws.next_json().await;
    assert_ne!(
        frame["message"]["type"], "checkout_diff_update",
        "a released stream still pushed: {frame}"
    );
}

#[tokio::test]
async fn releasing_is_answered_with_nothing_at_all() {
    let repo = dirty_repo("sub-silent");
    let (_harness, mut ws) = daemon_over(repo.root(), None).await;

    subscribe(
        &mut ws,
        repo.root(),
        json!({ "mode": "uncommitted" }),
        Some("stream-4"),
    )
    .await;
    ws.send(json!({
        "type": "session",
        "message": { "type": "unsubscribe_checkout_diff_request", "subscriptionId": "stream-4" }
    }))
    .await;
    settle(&mut ws).await;

    // An unknown id is not an error either.
    ws.send(json!({
        "type": "session",
        "message": { "type": "unsubscribe_checkout_diff_request", "subscriptionId": "never-existed" }
    }))
    .await;
    settle(&mut ws).await;
}

#[tokio::test]
async fn a_refused_comparison_subscribes_and_reports_its_reason() {
    let repo = dirty_repo("sub-refused");
    let (_harness, mut ws) = daemon_over(repo.root(), None).await;

    let payload = subscribe(
        &mut ws,
        repo.root(),
        json!({ "mode": "all" }),
        Some("stream-5"),
    )
    .await;
    assert_eq!(
        payload["error"]["code"], "INVALID_COMPARE",
        "payload = {payload}"
    );
    assert_eq!(
        payload["files"].as_array().map(Vec::len),
        Some(0),
        "payload = {payload}"
    );
}

#[tokio::test]
async fn two_subscriptions_on_one_socket_keep_their_own_ids() {
    let repo = dirty_repo("sub-two");
    let (_harness, mut ws) = daemon_over(repo.root(), None).await;

    subscribe(
        &mut ws,
        repo.root(),
        json!({ "mode": "uncommitted" }),
        Some("stream-a"),
    )
    .await;
    subscribe(
        &mut ws,
        repo.root(),
        json!({ "mode": "base", "baseRef": "HEAD" }),
        Some("stream-b"),
    )
    .await;

    repo.write(
        "a.txt",
        "two
three
four
five
",
    );
    // The poll walks a map, so the two updates can arrive in either order.
    let deadline = Instant::now() + PATIENCE;
    let mut seen: Vec<String> = Vec::new();
    while seen.len() < 2 {
        let frame = ws.next_json().await;
        let message = &frame["message"];
        if message["type"] == "checkout_diff_update" {
            let id = message["payload"]["subscriptionId"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            assert!(
                !message["payload"]["files"]
                    .as_array()
                    .unwrap_or(&Vec::new())
                    .is_empty(),
                "an update of {id} carries the change: {frame}"
            );
            seen.push(id);
        }
        assert!(Instant::now() < deadline, "only {seen:?} arrived");
    }
    seen.sort();
    assert_eq!(seen, ["stream-a", "stream-b"]);
}
