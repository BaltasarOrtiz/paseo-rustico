//! `agent_attention_required`: the app learns an agent needs the human, without subscribing.
//!
//! The message travels on the feed every connected socket receives, so these tests watch a second
//! socket that never sends a subscribing `fetch_agents_request`, a timeline subscription or any
//! other subscription: whatever reaches it is what a client that is not looking at the agent gets.
//!
//! The fake `claude` (`tests/fixtures/fake_claude.rs`) ends a turn, fails one or asks for
//! permission on request, so no API call is made.

mod common;

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;

use common::{handshake, Harness, Ws};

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

async fn connect(fixture: &Fixture) -> Ws {
    let mut ws = fixture.harness.connect().await;
    handshake(&mut ws).await;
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

/// The attention message the watcher socket sees, asserted against the reason it reports.
async fn expect_attention(
    fixture: &Fixture,
    watcher: &mut Ws,
    agent_id: &str,
    reason: &str,
) -> Value {
    let seen = attention_within(watcher, ARRIVAL).await;
    let message = seen
        .first()
        .unwrap_or_else(|| panic!("no agent_attention_required arrived for {reason}"));
    assert_eq!(message["type"], "agent_attention_required");
    let payload = &message["payload"];
    assert_eq!(payload["agentId"], agent_id, "payload = {payload}");
    assert_eq!(payload["reason"], reason, "payload = {payload}");
    assert_eq!(payload["shouldNotify"], true, "payload = {payload}");
    assert!(
        payload["timestamp"]
            .as_str()
            .is_some_and(|stamp| stamp.contains('T') && stamp.ends_with('Z')),
        "payload = {payload}"
    );
    assert!(
        payload.get("subscriptionId").is_none(),
        "this daemon owns no subscription: {payload}"
    );
    let notification = &payload["notification"];
    assert_eq!(
        notification["data"]["serverId"],
        fixture.harness.server_id.as_str()
    );
    assert_eq!(notification["data"]["workspaceId"], "ws_attention");
    assert_eq!(notification["data"]["agentId"], agent_id);
    assert_eq!(notification["data"]["reason"], reason);
    message.clone()
}

#[tokio::test]
async fn a_finished_turn_reaches_a_socket_with_no_subscription() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    // The watcher never subscribes to anything: this is the feed every client gets.
    let mut watcher = connect(&fixture).await;
    let agent_id = create(&mut ws, &fixture).await;

    send_prompt(&mut ws, &agent_id, "hello").await;

    let message = expect_attention(&fixture, &mut watcher, &agent_id, "finished").await;
    let notification = &message["payload"]["notification"];
    assert_eq!(
        notification["title"], "Agent finished",
        "payload = {message}"
    );
    assert_eq!(
        notification["body"], "Finished working.",
        "payload = {message}"
    );
}

#[tokio::test]
async fn a_failed_turn_reaches_a_socket_with_no_subscription() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let mut watcher = connect(&fixture).await;
    let agent_id = create(&mut ws, &fixture).await;

    send_prompt(&mut ws, &agent_id, "!fail").await;

    let message = expect_attention(&fixture, &mut watcher, &agent_id, "error").await;
    let notification = &message["payload"]["notification"];
    assert_eq!(
        notification["title"], "Agent needs attention",
        "payload = {message}"
    );
    assert_eq!(
        notification["body"], "Encountered an error.",
        "payload = {message}"
    );
}

#[tokio::test]
async fn a_permission_question_reaches_a_socket_with_no_subscription() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let mut watcher = connect(&fixture).await;
    let agent_id = create(&mut ws, &fixture).await;

    send_prompt(&mut ws, &agent_id, "!ask").await;

    let message = expect_attention(&fixture, &mut watcher, &agent_id, "permission").await;
    let notification = &message["payload"]["notification"];
    assert_eq!(
        notification["title"], "Agent needs permission",
        "payload = {message}"
    );
    assert_eq!(
        notification["body"], "Permission requested.",
        "payload = {message}"
    );
    // The question itself still reaches the same socket as its own message.
    let asked = next_message(&mut ws, "agent_permission_request").await;
    assert_eq!(asked["payload"]["agentId"], agent_id);
}

#[tokio::test]
async fn a_cancelled_turn_announces_nothing() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let mut watcher = connect(&fixture).await;
    let agent_id = create(&mut ws, &fixture).await;

    send_prompt(&mut ws, &agent_id, "!slow").await;
    tokio::time::sleep(Duration::from_millis(300)).await;

    let cancelled = ask(
        &mut ws,
        json!({
            "type": "cancel_agent_request",
            "requestId": "cancel-1",
            "agentId": agent_id
        }),
    )
    .await;
    assert_eq!(
        cancelled["type"], "cancel_agent_response",
        "reply = {cancelled}"
    );

    let seen = attention_within(&mut watcher, SILENCE).await;
    assert!(seen.is_empty(), "a cancelled turn needs nobody: {seen:?}");
}
