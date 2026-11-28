//! The id a caller gave a message comes back on the timeline's user row.
//!
//! Claude Code writes the user row itself and knows nothing of the ids this daemon was given, so the
//! daemon remembers `(text, id)` per agent and puts the id back by matching text and order. The
//! mapping is computed fresh on every projection, so paging one timeline twice answers the same ids.
//!
//! Only a fake `claude` is ever launched: `CARGO_BIN_EXE_fake-claude` writes the transcript a real one
//! would, without an API call.

mod common;

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use paseo_store::PaseoHome;
use serde_json::{json, Value};

use common::{handshake, Harness, Ws};

const PROJECTS: &str = r#"[
  {
    "projectId": "prj_ids",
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

fn workspaces(cwd: &str) -> String {
    json!([{
        "workspaceId": "ws_ids",
        "projectId": "prj_ids",
        "cwd": cwd,
        "kind": "local_checkout",
        "displayName": "main",
        "title": null,
        "branch": "main",
        "isPaseoOwnedWorktree": false,
        "createdAt": "2026-11-27T00:00:00Z",
        "updatedAt": "2026-11-27T00:00:00Z",
        "archivedAt": null
    }])
    .to_string()
}

struct Fixture {
    harness: Harness,
    cwd: String,
}

async fn start() -> Fixture {
    let home: PaseoHome = Harness::scratch_home();
    let cwd = std::env::temp_dir().join(format!("paseo-ids-cwd-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&cwd).expect("create the agent directory");
    let cwd = cwd.to_string_lossy().into_owned();

    let projects = home.projects_path();
    fs::create_dir_all(projects.parent().expect("projects path has a parent"))
        .expect("create the projects directory");
    fs::write(&projects, PROJECTS).expect("write the projects registry");
    fs::write(home.workspaces_path(), workspaces(&cwd)).expect("write the workspaces registry");

    let claude = std::env::temp_dir().join(format!("paseo-ids-claude-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&claude).expect("create the claude directory");

    let harness = Harness::start_full(
        home,
        None,
        Some(claude),
        Some(PathBuf::from(env!("CARGO_BIN_EXE_fake-claude"))),
    )
    .await;
    Fixture { harness, cwd }
}

async fn connect(fixture: &Fixture) -> Ws {
    let mut ws = fixture.harness.connect().await;
    handshake(&mut ws).await;
    ws
}

/// Sends `message` and returns the answer, skipping the attention announcements a running turn pushes.
async fn ask(ws: &mut Ws, message: Value) -> Value {
    ws.send(json!({ "type": "session", "message": message }))
        .await;
    loop {
        let answer = ws.next_json().await["message"].clone();
        if answer["type"] != "agent_attention_required" {
            return answer;
        }
    }
}

async fn create(ws: &mut Ws, fixture: &Fixture, extra: &Value) -> String {
    let mut message = json!({
        "type": "create_agent_request",
        "requestId": "create-1",
        "workspaceId": "ws_ids",
        "config": { "provider": "claude", "cwd": fixture.cwd }
    });
    if let (Some(message), Some(extra)) = (message.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            message.insert(key.clone(), value.clone());
        }
    }
    let reply = ask(ws, message).await;
    assert_eq!(reply["type"], "status", "reply = {reply}");
    reply["payload"]["agent"]["id"]
        .as_str()
        .expect("the created agent id")
        .to_string()
}

async fn send(ws: &mut Ws, agent_id: &str, text: &str, extra: &Value) -> Value {
    let mut message = json!({
        "type": "send_agent_message_request",
        "requestId": "send-1",
        "agentId": agent_id,
        "text": text
    });
    if let (Some(message), Some(extra)) = (message.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            message.insert(key.clone(), value.clone());
        }
    }
    let reply = ask(ws, message).await;
    assert_eq!(
        reply["type"], "send_agent_message_response",
        "reply = {reply}"
    );
    reply["payload"].clone()
}

/// Polls until the agent stops working.
async fn wait_for_idle(ws: &mut Ws, agent_id: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let reply = ask(
            ws,
            json!({ "type": "fetch_agent_request", "requestId": "fa", "agentId": agent_id }),
        )
        .await;
        if reply["payload"]["agent"]["status"] == "idle" {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{agent_id} never settled: {reply}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The timeline entries, oldest first.
async fn entries(ws: &mut Ws, agent_id: &str) -> Vec<Value> {
    let reply = ask(
        ws,
        json!({ "type": "fetch_agent_timeline_request", "requestId": "tl-1", "agentId": agent_id,
                "direction": "tail", "limit": 0 }),
    )
    .await;
    assert_eq!(
        reply["type"], "fetch_agent_timeline_response",
        "reply = {reply}"
    );
    assert_eq!(reply["payload"]["error"], Value::Null, "reply = {reply}");
    reply["payload"]["entries"]
        .as_array()
        .expect("entries")
        .clone()
}

/// The `(text, clientMessageId)` of every user row, oldest first.
fn user_rows(entries: &[Value]) -> Vec<(String, Value)> {
    entries
        .iter()
        .filter(|entry| entry["item"]["type"] == "user_message")
        .map(|entry| {
            (
                entry["item"]["text"].as_str().expect("text").to_string(),
                entry["item"]
                    .get("clientMessageId")
                    .cloned()
                    .unwrap_or(Value::Null),
            )
        })
        .collect()
}

#[tokio::test]
async fn the_client_message_id_comes_back_on_the_user_row() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create(
        &mut ws,
        &fixture,
        &json!({ "initialPrompt": "hello", "clientMessageId": "client-1" }),
    )
    .await;
    wait_for_idle(&mut ws, &agent_id).await;
    send(
        &mut ws,
        &agent_id,
        "again",
        &json!({ "messageId": "client-2" }),
    )
    .await;
    wait_for_idle(&mut ws, &agent_id).await;

    let rows = user_rows(&entries(&mut ws, &agent_id).await);
    assert_eq!(
        rows,
        vec![
            ("hello".to_string(), json!("client-1")),
            ("again".to_string(), json!("client-2")),
        ]
    );
}

#[tokio::test]
async fn fetching_the_same_page_twice_returns_the_same_ids() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create(
        &mut ws,
        &fixture,
        &json!({ "initialPrompt": "hello", "clientMessageId": "client-1" }),
    )
    .await;
    wait_for_idle(&mut ws, &agent_id).await;

    let first = entries(&mut ws, &agent_id).await;
    let second = entries(&mut ws, &agent_id).await;

    assert_eq!(user_rows(&first), user_rows(&second));
    assert_eq!(first, second);
}

#[tokio::test]
async fn a_row_whose_text_matches_no_sent_id_carries_none() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create(
        &mut ws,
        &fixture,
        &json!({ "initialPrompt": "with an id", "clientMessageId": "client-1" }),
    )
    .await;
    wait_for_idle(&mut ws, &agent_id).await;
    // A message the caller gave no id is still a row; it just has nothing to echo.
    send(&mut ws, &agent_id, "without an id", &json!({})).await;
    wait_for_idle(&mut ws, &agent_id).await;

    let rows = user_rows(&entries(&mut ws, &agent_id).await);
    assert_eq!(
        rows,
        vec![
            ("with an id".to_string(), json!("client-1")),
            ("without an id".to_string(), Value::Null),
        ]
    );
}

#[tokio::test]
async fn two_messages_with_the_same_text_get_their_own_ids() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create(&mut ws, &fixture, &json!({})).await;
    send(
        &mut ws,
        &agent_id,
        "same words",
        &json!({ "messageId": "client-1" }),
    )
    .await;
    wait_for_idle(&mut ws, &agent_id).await;
    send(
        &mut ws,
        &agent_id,
        "same words",
        &json!({ "messageId": "client-2" }),
    )
    .await;
    wait_for_idle(&mut ws, &agent_id).await;

    let rows = user_rows(&entries(&mut ws, &agent_id).await);
    assert_eq!(
        rows,
        vec![
            ("same words".to_string(), json!("client-1")),
            ("same words".to_string(), json!("client-2")),
        ]
    );
}
