//! Owned subscriptions, slice four: session events.
//!
//! An owned socket hears the broadcast events (attention, permission questions) only through a
//! `session.events.set_subscription.request` naming them, and each message carries that subscription's
//! id. A legacy socket keeps hearing them all, untagged.

mod common;

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;

use common::{Harness, Ws};

const PROJECTS: &str = r#"[
  {
    "projectId": "prj_attention",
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

/// How long a test waits for a message that must arrive.
const ARRIVAL: Duration = Duration::from_secs(10);

/// How long the cancelled-turn test watches for a message that must not arrive.
const SILENCE: Duration = Duration::from_millis(1500);

struct Fixture {
    harness: Harness,
    cwd: String,
}

async fn start() -> Fixture {
    let home = Harness::scratch_home();
    let cwd = std::env::temp_dir().join(format!("paseo-attention-cwd-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&cwd).expect("create the agent directory");
    let cwd = cwd.to_string_lossy().into_owned();

    let projects = home.projects_path();
    fs::create_dir_all(projects.parent().expect("projects path has a parent"))
        .expect("create the projects directory");
    fs::write(&projects, PROJECTS).expect("write the projects registry");
    fs::write(
        home.workspaces_path(),
        json!([{
            "workspaceId": "ws_attention",
            "projectId": "prj_attention",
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
        .to_string(),
    )
    .expect("write the workspaces registry");

    let claude = std::env::temp_dir().join(format!("paseo-claude-{}", uuid::Uuid::new_v4()));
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

async fn connect(fixture: &Fixture, owned: bool) -> Ws {
    let mut ws = fixture.harness.connect().await;
    let mut hello = common::hello(1);
    if owned {
        hello["capabilities"] = json!({ "owned_subscriptions": true });
    }
    ws.send(hello).await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["payload"]["status"], "server_info");
    ws
}

/// Reads frames until one is the session message `wanted`.
async fn next_message(ws: &mut Ws, wanted: &str) -> Value {
    loop {
        let frame = tokio::time::timeout(ARRIVAL, ws.next_json())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {wanted}"));
        let message = frame["message"].clone();
        if message["type"] == wanted {
            return message;
        }
    }
}

/// Reads frames for `window` and keeps every attention message seen in it.
async fn attention_within(ws: &mut Ws, window: Duration) -> Vec<Value> {
    let mut seen = Vec::new();
    let deadline = tokio::time::Instant::now() + window;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return seen;
        }
        match tokio::time::timeout(remaining, ws.socket.next()).await {
            Err(_elapsed) => return seen,
            Ok(None) => return seen,
            Ok(Some(Err(error))) => panic!("socket error: {error}"),
            Ok(Some(Ok(Message::Text(text)))) => {
                let frame: Value = serde_json::from_str(&text).expect("json frame");
                if frame["message"]["type"] == "agent_attention_required" {
                    seen.push(frame["message"].clone());
                }
            }
            Ok(Some(Ok(_))) => {}
        }
    }
}

async fn ask(ws: &mut Ws, message: Value) -> Value {
    ws.send(json!({ "type": "session", "message": message }))
        .await;
    ws.next_json().await["message"].clone()
}

/// Creates an agent that belongs to a workspace, so the daemon knows enough to write a
/// notification.
async fn create(ws: &mut Ws, fixture: &Fixture) -> String {
    let reply = ask(
        ws,
        json!({
            "type": "create_agent_request",
            "requestId": "create-1",
            "workspaceId": "ws_attention",
            "config": { "provider": "claude", "cwd": fixture.cwd }
        }),
    )
    .await;
    assert_eq!(reply["type"], "status", "reply = {reply}");
    assert_eq!(
        reply["payload"]["status"], "agent_created",
        "reply = {reply}"
    );
    reply["payload"]["agent"]["id"]
        .as_str()
        .expect("agent id")
        .to_string()
}

async fn send_prompt(ws: &mut Ws, agent_id: &str, text: &str) {
    let reply = ask(
        ws,
        json!({
            "type": "send_agent_message_request",
            "requestId": "send-1",
            "agentId": agent_id,
            "text": text
        }),
    )
    .await;
    assert_eq!(
        reply["type"], "send_agent_message_response",
        "reply = {reply}"
    );
    assert_eq!(reply["payload"]["accepted"], true, "reply = {reply}");
}

async fn events(ws: &mut Ws, request_id: &str, names: &[&str]) -> String {
    let reply = ask(
        ws,
        json!({
            "type": "session.events.set_subscription.request",
            "requestId": request_id,
            "events": names
        }),
    )
    .await;
    assert_eq!(
        reply["type"], "session.events.set_subscription.response",
        "reply = {reply}"
    );
    assert_eq!(reply["payload"]["requestId"], request_id);
    reply["payload"]["subscriptionId"]
        .as_str()
        .expect("an id")
        .to_string()
}

#[tokio::test]
async fn a_subscribed_owned_socket_hears_attention_tagged_and_an_unsubscribed_one_does_not() {
    let fixture = start().await;
    let mut creator = connect(&fixture, false).await;
    let mut listening = connect(&fixture, true).await;
    let mut deaf = connect(&fixture, true).await;
    let id = events(&mut listening, "e-1", &["agent_attention_required"]).await;

    let agent = create(&mut creator, &fixture).await;
    send_prompt(&mut creator, &agent, "finish").await;

    let heard = next_message(&mut listening, "agent_attention_required").await;
    assert_eq!(heard["payload"]["subscriptionId"], json!(id));
    assert_eq!(heard["payload"]["agentId"], json!(agent));
    // The legacy creator heard it as before, untagged, which also says the turn is over.
    let legacy = next_message(&mut creator, "agent_attention_required").await;
    assert!(
        legacy["payload"].get("subscriptionId").is_none(),
        "legacy = {legacy}"
    );
    assert_eq!(
        attention_within(&mut deaf, SILENCE).await,
        Vec::<Value>::new()
    );
}

#[tokio::test]
async fn a_subscription_to_another_event_does_not_hear_attention() {
    let fixture = start().await;
    let mut creator = connect(&fixture, false).await;
    let mut other = connect(&fixture, true).await;
    events(&mut other, "e-1", &["agent_permission_request"]).await;

    let agent = create(&mut creator, &fixture).await;
    send_prompt(&mut creator, &agent, "finish").await;
    next_message(&mut creator, "agent_attention_required").await;

    assert_eq!(
        attention_within(&mut other, SILENCE).await,
        Vec::<Value>::new()
    );
}

#[tokio::test]
async fn releasing_an_events_subscription_stops_it() {
    let fixture = start().await;
    let mut creator = connect(&fixture, false).await;
    let mut listening = connect(&fixture, true).await;
    let id = events(&mut listening, "e-1", &["agent_attention_required"]).await;
    let released = ask(
        &mut listening,
        json!({ "type": "subscription.release.request", "subscriptionId": id, "requestId": "r-1" }),
    )
    .await;
    assert_eq!(released["type"], "subscription.release.response");

    let agent = create(&mut creator, &fixture).await;
    send_prompt(&mut creator, &agent, "finish").await;
    next_message(&mut creator, "agent_attention_required").await;

    assert_eq!(
        attention_within(&mut listening, SILENCE).await,
        Vec::<Value>::new()
    );
}

#[tokio::test]
async fn a_legacy_socket_is_answered_without_an_id_and_still_hears_everything() {
    let fixture = start().await;
    let mut creator = connect(&fixture, false).await;
    let reply = ask(
        &mut creator,
        json!({
            "type": "session.events.set_subscription.request",
            "requestId": "e-1",
            "events": ["agent_attention_required"]
        }),
    )
    .await;
    assert_eq!(reply["type"], "session.events.set_subscription.response");
    assert!(
        reply["payload"].get("subscriptionId").is_none(),
        "reply = {reply}"
    );

    let agent = create(&mut creator, &fixture).await;
    send_prompt(&mut creator, &agent, "finish").await;
    next_message(&mut creator, "agent_attention_required").await;
}
