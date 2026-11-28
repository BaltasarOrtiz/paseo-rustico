//! Live directory events: `agent_update`.
//!
//! The daemon polls the agent store and pushes `upsert` / `remove` to every socket that
//! subscribed through `fetch_agents_request`. Records are written by other processes, so the poll
//! is the only way to notice a change.

mod common;

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use paseo_store::PaseoHome;
use serde_json::{json, Value};

use common::{handshake, Harness, Ws};

const PROJECTS: &str = r#"[
  {
    "projectId": "prj_live",
    "rootPath": "H:/GitHub Projects/paseo-rustico",
    "kind": "git",
    "displayName": "paseo-rustico",
    "projectKey": null,
    "customName": null,
    "customIconRevision": null,
    "createdAt": "2026-11-27T00:00:00Z",
    "updatedAt": "2026-11-27T00:00:00Z",
    "archivedAt": null
  }
]"#;

const WORKSPACES: &str = r#"[
  {
    "workspaceId": "ws_live",
    "projectId": "prj_live",
    "cwd": "H:/GitHub Projects/paseo-rustico",
    "kind": "local_checkout",
    "displayName": "main",
    "title": null,
    "branch": "main",
    "isPaseoOwnedWorktree": false,
    "createdAt": "2026-11-27T00:00:00Z",
    "updatedAt": "2026-11-27T00:00:00Z",
    "archivedAt": null
  }
]"#;

fn record(id: &str, title: &str, extra: &Value) -> String {
    let mut base = json!({
        "id": id,
        "provider": "claude",
        "cwd": "H:/GitHub Projects/paseo-rustico",
        "workspaceId": "ws_live",
        "createdAt": "2026-11-27T09:00:00Z",
        "updatedAt": "2026-11-27T10:00:00Z",
        "title": title,
        "lastStatus": "idle",
        "config": {}
    });
    if let (Some(base), Some(extra)) = (base.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            base.insert(key.clone(), value.clone());
        }
    }
    base.to_string()
}

/// A home with one agent, `agt_1`, and the directory that places it.
fn scratch_home() -> (PaseoHome, PathBuf) {
    let home = Harness::scratch_home();
    let projects = home.projects_path();
    fs::create_dir_all(projects.parent().expect("projects path has a parent"))
        .expect("create the projects directory");
    fs::write(&projects, PROJECTS).expect("write the projects registry");
    fs::write(home.workspaces_path(), WORKSPACES).expect("write the workspaces registry");

    let dir = home.agents_path().join("paseo-rustico-live");
    fs::create_dir_all(&dir).expect("create the agent record directory");
    fs::write(
        dir.join("agt_1.json"),
        record("agt_1", "Before", &json!({})),
    )
    .expect("write the first agent record");
    (home, dir)
}

async fn subscribe(ws: &mut Ws, extra: &Value) {
    let mut message = json!({
        "type": "fetch_agents_request",
        "requestId": "live-1",
        "subscribe": { "subscriptionId": "sub-live" }
    });
    if let (Some(message), Some(extra)) = (message.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            message.insert(key.clone(), value.clone());
        }
    }
    ws.send(json!({ "type": "session", "message": message }))
        .await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "fetch_agents_response");
}

async fn next_update(ws: &mut Ws) -> Value {
    let frame = ws.next_json().await;
    assert_eq!(frame["type"], "session", "frame = {frame}");
    assert_eq!(frame["message"]["type"], "agent_update", "frame = {frame}");
    frame["message"]["payload"].clone()
}

#[tokio::test]
async fn a_changed_record_is_pushed_as_an_upsert() {
    let (home, dir) = scratch_home();
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    subscribe(&mut ws, &json!({})).await;

    fs::write(dir.join("agt_1.json"), record("agt_1", "After", &json!({})))
        .expect("rewrite the agent record");

    let payload = next_update(&mut ws).await;
    assert_eq!(payload["kind"], "upsert");
    assert_eq!(payload["subscriptionId"], "sub-live");
    assert_eq!(payload["agent"]["id"], "agt_1");
    assert_eq!(payload["agent"]["title"], "After");
    assert_eq!(payload["project"]["projectKey"], "prj_live");
}

#[tokio::test]
async fn a_new_record_is_pushed_as_an_upsert() {
    let (home, dir) = scratch_home();
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    subscribe(&mut ws, &json!({})).await;

    fs::write(dir.join("agt_2.json"), record("agt_2", "Fresh", &json!({})))
        .expect("write a new agent record");

    let payload = next_update(&mut ws).await;
    assert_eq!(payload["kind"], "upsert");
    assert_eq!(payload["agent"]["id"], "agt_2");
}

#[tokio::test]
async fn a_deleted_record_is_pushed_as_a_remove() {
    let (home, dir) = scratch_home();
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    subscribe(&mut ws, &json!({})).await;

    fs::remove_file(dir.join("agt_1.json")).expect("delete the agent record");

    let payload = next_update(&mut ws).await;
    assert_eq!(payload["kind"], "remove");
    assert_eq!(payload["agentId"], "agt_1");
    assert_eq!(payload["subscriptionId"], "sub-live");
}

#[tokio::test]
async fn an_archived_record_is_pushed_as_a_remove() {
    let (home, dir) = scratch_home();
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    subscribe(&mut ws, &json!({})).await;

    fs::write(
        dir.join("agt_1.json"),
        record(
            "agt_1",
            "Before",
            &json!({ "archivedAt": "2026-11-27T11:00:00Z" }),
        ),
    )
    .expect("archive the agent record");

    let payload = next_update(&mut ws).await;
    assert_eq!(payload["kind"], "remove");
    assert_eq!(payload["agentId"], "agt_1");
}

#[tokio::test]
async fn a_background_agent_is_not_pushed_to_a_foreground_subscriber() {
    let (home, dir) = scratch_home();
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    subscribe(&mut ws, &json!({})).await;

    fs::write(
        dir.join("agt_bg.json"),
        record("agt_bg", "Hidden", &json!({ "background": true })),
    )
    .expect("write a background agent");
    // The visible agent changes afterwards, so the first frame proves what was skipped.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    fs::write(dir.join("agt_1.json"), record("agt_1", "After", &json!({})))
        .expect("rewrite the agent record");

    let payload = next_update(&mut ws).await;
    assert_ne!(payload["agentId"], "agt_bg");
    assert_eq!(payload["agent"]["id"], "agt_1");
}

#[tokio::test]
async fn a_socket_that_did_not_subscribe_receives_no_updates() {
    let (home, dir) = scratch_home();
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": { "type": "fetch_agents_request", "requestId": "plain-1" }
    }))
    .await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "fetch_agents_response");

    fs::write(dir.join("agt_1.json"), record("agt_1", "After", &json!({})))
        .expect("rewrite the agent record");

    let outcome = tokio::time::timeout(Duration::from_millis(2500), ws.next_json()).await;
    assert!(
        outcome.is_err(),
        "an unsubscribed socket must stay quiet: {outcome:?}"
    );
}

#[tokio::test]
async fn an_unreadable_record_does_not_remove_its_agent() {
    let (home, dir) = scratch_home();
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    subscribe(&mut ws, &json!({})).await;

    // A half-written file must not look like a deletion.
    fs::write(dir.join("agt_1.json"), "{ \"id\": \"agt_1\", ").expect("truncate the record");

    let outcome = tokio::time::timeout(Duration::from_millis(2500), ws.next_json()).await;
    assert!(
        outcome.is_err(),
        "a record that fails to parse must keep its agent: {outcome:?}"
    );
}
