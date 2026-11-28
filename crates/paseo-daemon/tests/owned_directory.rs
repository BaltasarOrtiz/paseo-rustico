//! Owned subscriptions, slice two: the agent directory and the workspace list.
//!
//! On an owned socket the host names every subscription, several may coexist, and each push carries
//! the id of the subscription it belongs to. On a legacy socket the latest subscribing fetch still
//! replaces the earlier one.

mod common;

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use paseo_store::PaseoHome;
use serde_json::{json, Value};

use common::{Harness, Ws};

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

async fn connect(home: PaseoHome, owned: bool) -> (Harness, Ws) {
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

/// Sends a subscribing request and returns the response payload.
async fn subscribe(ws: &mut Ws, kind: &str, request_id: &str, subscribe: Value) -> Value {
    ws.send(json!({ "type": "session", "message": {
        "type": format!("{kind}_request"), "requestId": request_id, "subscribe": subscribe
    }}))
    .await;
    let frame = ws.next_json().await;
    assert_eq!(
        frame["message"]["type"],
        format!("{kind}_response"),
        "got {frame}"
    );
    frame["message"]["payload"].clone()
}

async fn updates(ws: &mut Ws, count: usize) -> Vec<Value> {
    let mut found = Vec::new();
    while found.len() < count {
        let frame = tokio::time::timeout(Duration::from_secs(10), ws.next_json())
            .await
            .expect("an agent_update in time");
        assert_eq!(frame["message"]["type"], "agent_update", "frame = {frame}");
        found.push(frame["message"]["payload"].clone());
    }
    found
}

fn retitle(dir: &std::path::Path, title: &str) {
    fs::write(dir.join("agt_1.json"), record("agt_1", title, &json!({}))).unwrap();
}

#[tokio::test]
async fn an_owned_directory_subscription_is_named_by_the_host() {
    let (home, dir) = scratch_home();
    let (_harness, mut ws) = connect(home, true).await;

    let payload = subscribe(&mut ws, "fetch_agents", "a-1", json!({})).await;
    let id = payload["subscriptionId"]
        .as_str()
        .expect("an id")
        .to_string();
    assert!(!id.starts_with("legacy:"), "id = {id}");

    retitle(&dir, "After");
    let pushed = updates(&mut ws, 1).await;
    assert_eq!(pushed[0]["subscriptionId"], json!(id));
}

#[tokio::test]
async fn an_owned_socket_ignores_an_id_the_client_proposes() {
    let (home, _dir) = scratch_home();
    let (_harness, mut ws) = connect(home, true).await;

    let payload = subscribe(
        &mut ws,
        "fetch_agents",
        "a-1",
        json!({ "subscriptionId": "mine" }),
    )
    .await;
    assert_ne!(payload["subscriptionId"], "mine");
}

#[tokio::test]
async fn owned_subscriptions_coexist_and_each_hears_the_change() {
    let (home, dir) = scratch_home();
    let (_harness, mut ws) = connect(home, true).await;
    let first = subscribe(&mut ws, "fetch_agents", "a-1", json!({})).await["subscriptionId"]
        .as_str()
        .unwrap()
        .to_string();
    let second = subscribe(&mut ws, "fetch_agents", "a-2", json!({})).await["subscriptionId"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(first, second);

    retitle(&dir, "After");
    let pushed = updates(&mut ws, 2).await;
    let mut ids: Vec<String> = pushed
        .iter()
        .map(|payload| payload["subscriptionId"].as_str().unwrap().to_string())
        .collect();
    ids.sort();
    let mut expected = vec![first, second];
    expected.sort();
    assert_eq!(ids, expected);
}

#[tokio::test]
async fn releasing_one_directory_subscription_keeps_the_other() {
    let (home, dir) = scratch_home();
    let (_harness, mut ws) = connect(home, true).await;
    let first = subscribe(&mut ws, "fetch_agents", "a-1", json!({})).await["subscriptionId"]
        .as_str()
        .unwrap()
        .to_string();
    let second = subscribe(&mut ws, "fetch_agents", "a-2", json!({})).await["subscriptionId"]
        .as_str()
        .unwrap()
        .to_string();
    ws.send(json!({ "type": "session", "message": {
        "type": "subscription.release.request", "subscriptionId": first, "requestId": "r-1"
    }}))
    .await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "subscription.release.response");

    retitle(&dir, "After");
    let pushed = updates(&mut ws, 1).await;
    assert_eq!(pushed[0]["subscriptionId"], json!(second));
}

#[tokio::test]
async fn a_legacy_socket_still_keeps_only_its_latest_subscription() {
    let (home, dir) = scratch_home();
    let (_harness, mut ws) = connect(home, false).await;
    subscribe(
        &mut ws,
        "fetch_agents",
        "a-1",
        json!({ "subscriptionId": "old" }),
    )
    .await;
    subscribe(
        &mut ws,
        "fetch_agents",
        "a-2",
        json!({ "subscriptionId": "new" }),
    )
    .await;

    retitle(&dir, "After");
    let pushed = updates(&mut ws, 1).await;
    assert_eq!(pushed[0]["subscriptionId"], "new");
    ws.send(json!({ "type": "ping" })).await;
    let frame = ws.next_json().await;
    assert_eq!(frame["type"], "pong", "a second push arrived: {frame}");
}

#[tokio::test]
async fn an_owned_workspace_subscription_is_named_by_the_host() {
    let (home, _dir) = scratch_home();
    let (_harness, mut ws) = connect(home, true).await;

    let payload = subscribe(&mut ws, "fetch_workspaces", "w-1", json!({})).await;
    let id = payload["subscriptionId"].as_str().expect("an id");
    assert!(!id.starts_with("legacy:"), "id = {id}");
}
