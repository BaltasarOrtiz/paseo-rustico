//! What the app needs to open one agent: `fetch_agent_request`, the timeline subscription and
//! `fetch_agent_timeline_request`. The timeline is empty until the provider history is read.

mod common;

use std::fs;

use paseo_store::PaseoHome;
use serde_json::{json, Value};

use common::{handshake, Harness, Ws};

const PROJECTS: &str = r#"[
  {
    "projectId": "prj_screen",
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
    "workspaceId": "ws_screen",
    "projectId": "prj_screen",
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
        "workspaceId": "ws_screen",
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

fn scratch_home() -> PaseoHome {
    let home = Harness::scratch_home();
    let projects = home.projects_path();
    fs::create_dir_all(projects.parent().expect("projects path has a parent"))
        .expect("create the projects directory");
    fs::write(&projects, PROJECTS).expect("write the projects registry");
    fs::write(home.workspaces_path(), WORKSPACES).expect("write the workspaces registry");

    let dir = home.agents_path().join("paseo-rustico-screen");
    fs::create_dir_all(&dir).expect("create the agent record directory");
    for (name, contents) in [
        (
            "agt_alpha.json",
            record("agt_alpha", "Fix login", &json!({})),
        ),
        (
            "agt_beta.json",
            record("agt_beta", "Write docs", &json!({})),
        ),
        (
            "agt_archived.json",
            record(
                "agt_archived",
                "Old work",
                &json!({ "archivedAt": "2026-11-27T11:00:00Z" }),
            ),
        ),
    ] {
        fs::write(dir.join(name), contents).expect("write an agent record");
    }
    home
}

async fn ask(ws: &mut Ws, message: Value, expect: &str) -> Value {
    ws.send(json!({ "type": "session", "message": message }))
        .await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], expect, "frame = {frame}");
    frame["message"]["payload"].clone()
}

async fn fetch_agent(ws: &mut Ws, agent_id: &str) -> Value {
    ask(
        ws,
        json!({ "type": "fetch_agent_request", "requestId": "fa-1", "agentId": agent_id }),
        "fetch_agent_response",
    )
    .await
}

async fn fetch_timeline(ws: &mut Ws, agent_id: &str, extra: &Value) -> Value {
    let mut message = json!({
        "type": "fetch_agent_timeline_request",
        "requestId": "ft-1",
        "agentId": agent_id
    });
    if let (Some(message), Some(extra)) = (message.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            message.insert(key.clone(), value.clone());
        }
    }
    ask(ws, message, "fetch_agent_timeline_response").await
}

async fn connected() -> (Harness, Ws) {
    let harness = Harness::start_in(scratch_home(), None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    (harness, ws)
}

#[tokio::test]
async fn fetch_agent_resolves_a_full_id() {
    let (_harness, mut ws) = connected().await;

    let payload = fetch_agent(&mut ws, "agt_alpha").await;
    assert_eq!(payload["requestId"], "fa-1");
    assert_eq!(payload["agent"]["id"], "agt_alpha");
    assert_eq!(payload["agent"]["title"], "Fix login");
    assert_eq!(payload["project"]["projectKey"], "prj_screen");
    assert!(payload["error"].is_null(), "payload = {payload}");
}

#[tokio::test]
async fn fetch_agent_resolves_a_unique_prefix_but_not_an_ambiguous_one() {
    let (_harness, mut ws) = connected().await;

    let unique = fetch_agent(&mut ws, "agt_al").await;
    assert_eq!(unique["agent"]["id"], "agt_alpha");

    // `agt_` matches every record, so nothing is chosen on the caller's behalf.
    let ambiguous = fetch_agent(&mut ws, "agt_").await;
    assert!(ambiguous["agent"].is_null(), "payload = {ambiguous}");
    assert!(ambiguous["error"].is_null(), "payload = {ambiguous}");
}

#[tokio::test]
async fn fetch_agent_resolves_an_exact_title() {
    let (_harness, mut ws) = connected().await;

    let payload = fetch_agent(&mut ws, "Write docs").await;
    assert_eq!(payload["agent"]["id"], "agt_beta");
}

#[tokio::test]
async fn fetch_agent_answers_null_for_an_unknown_agent() {
    let (_harness, mut ws) = connected().await;

    let payload = fetch_agent(&mut ws, "agt_missing").await;
    assert!(payload["agent"].is_null(), "payload = {payload}");
    assert!(payload["error"].is_null(), "payload = {payload}");
}

#[tokio::test]
async fn fetch_agent_returns_an_archived_agent() {
    let (_harness, mut ws) = connected().await;

    let payload = fetch_agent(&mut ws, "agt_archived").await;
    assert_eq!(payload["agent"]["id"], "agt_archived");
    assert_eq!(payload["agent"]["archivedAt"], "2026-11-27T11:00:00Z");
}

#[tokio::test]
async fn the_timeline_subscription_echoes_its_request() {
    let (_harness, mut ws) = connected().await;

    let payload = ask(
        &mut ws,
        json!({
            "type": "agent.timeline.set_subscription.request",
            "requestId": "sub-1",
            "agentIds": ["agt_alpha", "agt_beta"]
        }),
        "agent.timeline.set_subscription.response",
    )
    .await;
    assert_eq!(payload["requestId"], "sub-1");
    assert_eq!(payload["agentIds"], json!(["agt_alpha", "agt_beta"]));
    assert!(
        payload.get("timelines").is_none() && payload.get("agents").is_none(),
        "freshness is not claimed, so it must not be answered: {payload}"
    );
}

#[tokio::test]
async fn a_known_agent_has_an_empty_valid_timeline() {
    let (_harness, mut ws) = connected().await;

    let payload = fetch_timeline(&mut ws, "agt_alpha", &json!({})).await;
    assert_eq!(payload["requestId"], "ft-1");
    assert_eq!(payload["agentId"], "agt_alpha");
    assert_eq!(payload["agent"]["id"], "agt_alpha");
    assert_eq!(payload["direction"], "tail");
    assert_eq!(payload["projection"], "projected");
    assert!(
        payload["epoch"]
            .as_str()
            .is_some_and(|epoch| !epoch.is_empty()),
        "payload = {payload}"
    );
    assert_eq!(payload["entries"], json!([]));
    assert_eq!(
        payload["window"],
        json!({ "minSeq": 0, "maxSeq": 0, "nextSeq": 1 })
    );
    assert!(payload["startCursor"].is_null() && payload["endCursor"].is_null());
    assert_eq!(payload["hasOlder"], false);
    assert_eq!(payload["hasNewer"], false);
    assert_eq!(payload["reset"], false);
    assert_eq!(payload["staleCursor"], false);
    assert_eq!(payload["gap"], false);
    assert!(payload["error"].is_null(), "payload = {payload}");
}

#[tokio::test]
async fn a_cursor_decides_the_direction_and_its_epoch_decides_the_reset() {
    let (_harness, mut ws) = connected().await;
    let first = fetch_timeline(&mut ws, "agt_alpha", &json!({})).await;
    let epoch = first["epoch"].as_str().expect("epoch").to_string();

    let current = fetch_timeline(
        &mut ws,
        "agt_alpha",
        &json!({ "cursor": { "epoch": epoch, "seq": 0 } }),
    )
    .await;
    assert_eq!(current["direction"], "after");
    assert_eq!(current["staleCursor"], false);
    assert_eq!(current["reset"], false);
    assert_eq!(
        current["epoch"], first["epoch"],
        "the epoch is stable per process"
    );

    let stale = fetch_timeline(
        &mut ws,
        "agt_alpha",
        &json!({ "cursor": { "epoch": "another-process", "seq": 7 } }),
    )
    .await;
    assert_eq!(stale["staleCursor"], true);
    assert_eq!(stale["reset"], true);
    assert_eq!(stale["entries"], json!([]));
}

#[tokio::test]
async fn an_unknown_agent_timeline_answers_the_upstream_error_shape() {
    let (_harness, mut ws) = connected().await;

    let payload = fetch_timeline(&mut ws, "agt_missing", &json!({})).await;
    assert!(payload["agent"].is_null(), "payload = {payload}");
    assert_eq!(payload["epoch"], "");
    assert_eq!(
        payload["window"],
        json!({ "minSeq": 0, "maxSeq": 0, "nextSeq": 0 })
    );
    assert!(payload["startCursor"].is_null() && payload["endCursor"].is_null());
    assert!(
        payload["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty()),
        "payload = {payload}"
    );
}
