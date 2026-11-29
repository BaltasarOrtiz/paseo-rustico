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
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use paseo_daemon::records;
use paseo_daemon::state::DaemonState;
use paseo_model::agent::StoredAgent;
use paseo_proto::attention::{AgentIds, ClearAgentAttentionRequest};
use paseo_proto::session::{KnownMessage, SessionMessage};
use paseo_store::{DaemonConfig, PaseoHome};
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

/// A stored agent with an attention state to erase, and optionally an archive stamp.
fn stored(id: &str, requires_attention: bool, archived_at: Option<&str>) -> StoredAgent {
    serde_json::from_value(json!({
        "id": id,
        "provider": "claude",
        "cwd": "H:/work/app",
        "createdAt": "2026-11-27T09:00:00Z",
        "updatedAt": "2026-11-27T10:00:00Z",
        "title": id,
        "config": {},
        "requiresAttention": requires_attention,
        "attentionReason": if requires_attention { json!("finished") } else { Value::Null },
        "attentionTimestamp": if requires_attention {
            json!("2026-11-27T10:30:00Z")
        } else {
            Value::Null
        },
        "archivedAt": archived_at.map_or(Value::Null, |stamp| json!(stamp)),
    }))
    .expect("a stored agent")
}

/// A daemon state holding `agents`, each already persisted where a clear rewrites it.
async fn state_with(agents: &[StoredAgent]) -> Arc<DaemonState> {
    let state = DaemonState::new(
        Harness::scratch_home(),
        DaemonConfig::default(),
        "127.0.0.1:0".to_string(),
        None,
        None,
        None,
    );
    for agent in agents {
        records::write_record(&state.home, agent).expect("write the record");
        state.agents.write().await.push(agent.clone());
    }
    state
}

/// The record as a reader finds it on disk after the clear.
fn record_on_disk(state: &DaemonState, agent: &StoredAgent) -> Value {
    let path = records::record_path(&state.home, agent);
    let raw = fs::read_to_string(&path).expect("read the record");
    serde_json::from_str(&raw).expect("json record")
}

/// The three fields a clear erases, asserted cleared in `record`.
fn assert_attention_cleared(record: &Value) {
    assert_eq!(record["requiresAttention"], false, "record = {record}");
    assert_eq!(record["attentionReason"], Value::Null, "record = {record}");
    assert_eq!(
        record["attentionTimestamp"],
        Value::Null,
        "record = {record}"
    );
}

fn clear_request(agent_id: AgentIds, request_id: Option<&str>) -> SessionMessage {
    SessionMessage::Known(KnownMessage::ClearAgentAttention(
        ClearAgentAttentionRequest {
            agent_id,
            request_id: request_id.map(ToString::to_string),
        },
    ))
}

/// The `payload` of the answer, asserted to be a clear response.
fn answer_payload(answer: &SessionMessage) -> Value {
    let frame = serde_json::to_value(answer).expect("json answer");
    assert_eq!(
        frame["type"], "clear_agent_attention_response",
        "frame = {frame}"
    );
    frame["payload"].clone()
}

#[tokio::test]
async fn a_stored_agent_with_attention_is_cleared_and_the_answer_echoes_the_request() {
    let agent = stored("agt_clear", true, None);
    let state = state_with(std::slice::from_ref(&agent)).await;
    let request = clear_request(AgentIds::One("agt_clear".to_string()), Some("clear-1"));

    let answer = paseo_daemon::attention::serve(&state, &request)
        .await
        .expect("a clear request is answered");

    let payload = answer_payload(&answer);
    assert_eq!(payload["requestId"], "clear-1", "payload = {payload}");
    assert_eq!(payload["agentId"], "agt_clear", "payload = {payload}");
    assert_eq!(payload["agents"], json!([]), "payload = {payload}");

    assert_attention_cleared(&record_on_disk(&state, &agent));
    let memory = state.agents.read().await;
    assert!(!memory[0].requires_attention);
    assert_eq!(memory[0].attention_reason, None);
    assert_eq!(memory[0].attention_timestamp, None);
}

#[tokio::test]
async fn the_array_form_clears_every_agent_named() {
    let first = stored("agt_one", true, None);
    let second = stored("agt_two", true, None);
    let state = state_with(&[first.clone(), second.clone()]).await;
    let request = clear_request(
        AgentIds::Many(vec!["agt_one".to_string(), "agt_two".to_string()]),
        Some("clear-2"),
    );

    let answer = paseo_daemon::attention::serve(&state, &request)
        .await
        .expect("a clear request is answered");

    let payload = answer_payload(&answer);
    assert_eq!(
        payload["agentId"],
        json!(["agt_one", "agt_two"]),
        "payload = {payload}"
    );
    assert_attention_cleared(&record_on_disk(&state, &first));
    assert_attention_cleared(&record_on_disk(&state, &second));
}

#[tokio::test]
async fn an_archived_agent_is_left_untouched() {
    let agent = stored("agt_archived", true, Some("2026-11-27T11:00:00Z"));
    let state = state_with(std::slice::from_ref(&agent)).await;
    let request = clear_request(AgentIds::One("agt_archived".to_string()), Some("clear-3"));

    let answer = paseo_daemon::attention::serve(&state, &request)
        .await
        .expect("a clear request is answered even when it changes nothing");
    assert_eq!(answer_payload(&answer)["agents"], json!([]));

    let record = record_on_disk(&state, &agent);
    assert_eq!(record["requiresAttention"], true, "record = {record}");
    assert_eq!(record["attentionReason"], "finished", "record = {record}");
}

#[tokio::test]
async fn an_unknown_id_is_skipped_and_the_answer_is_still_produced() {
    let agent = stored("agt_known", true, None);
    let state = state_with(std::slice::from_ref(&agent)).await;
    let request = clear_request(
        AgentIds::Many(vec!["agt_missing".to_string(), "agt_known".to_string()]),
        Some("clear-4"),
    );

    let answer = paseo_daemon::attention::serve(&state, &request)
        .await
        .expect("an unknown id is not an error");

    let payload = answer_payload(&answer);
    assert_eq!(payload["requestId"], "clear-4", "payload = {payload}");
    assert_attention_cleared(&record_on_disk(&state, &agent));
}

#[tokio::test]
async fn a_request_without_a_request_id_is_not_answered() {
    let agent = stored("agt_silent", true, None);
    let state = state_with(std::slice::from_ref(&agent)).await;
    let request = clear_request(AgentIds::One("agt_silent".to_string()), None);

    let answer = paseo_daemon::attention::serve(&state, &request).await;

    assert!(answer.is_none(), "no requestId means no response");
    let record = record_on_disk(&state, &agent);
    assert_eq!(
        record["requiresAttention"], false,
        "upstream still clears, it only withholds the answer: {record}"
    );
}
/// Seeds a record where the daemon loads it at startup, and returns its path.
fn seed(home: &PaseoHome, id: &str, archived_at: Option<&str>) -> PathBuf {
    let body = json!({
        "id": id,
        "provider": "claude",
        "cwd": "H:/work/app",
        "createdAt": "2026-11-27T09:00:00Z",
        "updatedAt": "2026-11-27T10:00:00Z",
        "title": id,
        "config": {},
        "requiresAttention": true,
        "attentionReason": "finished",
        "attentionTimestamp": "2026-11-27T10:30:00Z",
        "archivedAt": archived_at.map_or(Value::Null, |stamp| json!(stamp)),
    });
    let dir = home.agents_path().join("H-work-app");
    fs::create_dir_all(&dir).expect("create the record directory");
    let path = dir.join(format!("{id}.json"));
    fs::write(&path, body.to_string()).expect("write the record");
    path
}

#[tokio::test]
async fn the_socket_answers_a_clear_request_and_persists_it() {
    let home = Harness::scratch_home();
    let path = seed(&home, "agt_socket", None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({ "type": "session", "message": {
        "type": "clear_agent_attention",
        "agentId": "agt_socket",
        "requestId": "clear-socket"
    } }))
    .await;

    let reply = loop {
        let frame = ws.next_json().await;
        if frame["message"]["type"] == "clear_agent_attention_response" {
            break frame["message"].clone();
        }
    };
    assert_eq!(
        reply["payload"]["requestId"], "clear-socket",
        "reply = {reply}"
    );
    assert_eq!(reply["payload"]["agentId"], "agt_socket", "reply = {reply}");
    assert_eq!(reply["payload"]["agents"], json!([]), "reply = {reply}");

    let raw = fs::read_to_string(&path).expect("read the record");
    let record: Value = serde_json::from_str(&raw).expect("json record");
    assert_attention_cleared(&record);
}
