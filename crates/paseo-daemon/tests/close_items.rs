//! `close_items_request`: archive agents and close terminals in one call.
//!
//! Every entry answers on its own: an unknown agent is left out of the payload instead of failing
//! the whole request, and a terminal reports whether the PTY it names was tracked and killed.

mod common;

use std::fs;
use std::sync::Arc;

use paseo_daemon::records;
use paseo_daemon::state::DaemonState;
use paseo_model::agent::StoredAgent;
use paseo_proto::close_items::CloseItemsRequest;
use paseo_proto::session::{KnownMessage, SessionMessage};
use paseo_proto::terminal::ListTerminalsRequest;
use paseo_store::DaemonConfig;
use serde_json::{json, Value};

use common::{handshake, Harness};

/// A stored agent shaped as the record reader expects.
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

/// A daemon state holding `agents`, each already persisted where an archive rewrites it.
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

/// A close request over the given ids.
fn close_request(agent_ids: &[&str], terminal_ids: &[&str], request_id: &str) -> SessionMessage {
    SessionMessage::Known(KnownMessage::CloseItemsRequest(CloseItemsRequest {
        agent_ids: agent_ids.iter().map(ToString::to_string).collect(),
        terminal_ids: terminal_ids.iter().map(ToString::to_string).collect(),
        request_id: request_id.to_string(),
    }))
}

/// The `payload` of the answer, asserted to be a close response.
fn answer_payload(answer: &SessionMessage) -> Value {
    let frame = serde_json::to_value(answer).expect("json answer");
    assert_eq!(frame["type"], "close_items_response", "frame = {frame}");
    frame["payload"].clone()
}

/// The archived agent ids the payload lists, in order.
fn listed_agent_ids(payload: &Value) -> Vec<String> {
    payload["agents"]
        .as_array()
        .unwrap_or_else(|| panic!("agents list: {payload}"))
        .iter()
        .map(|agent| {
            agent["agentId"]
                .as_str()
                .unwrap_or_else(|| panic!("agent id: {agent}"))
                .to_string()
        })
        .collect()
}

/// The `archivedAt` the payload reports for `agent_id`.
fn listed_archived_at(payload: &Value, agent_id: &str) -> String {
    payload["agents"]
        .as_array()
        .unwrap_or_else(|| panic!("agents list: {payload}"))
        .iter()
        .find(|agent| agent["agentId"] == agent_id)
        .and_then(|agent| agent["archivedAt"].as_str())
        .unwrap_or_else(|| panic!("{agent_id} with archivedAt: {payload}"))
        .to_string()
}

/// The record as a reader finds it on disk after the close.
fn record_on_disk(state: &DaemonState, agent: &StoredAgent) -> Value {
    let path = records::record_path(&state.home, agent);
    let raw = fs::read_to_string(&path).expect("read the record");
    serde_json::from_str(&raw).expect("json record")
}

/// The three fields an archive erases, asserted cleared in `record`.
fn assert_attention_cleared(record: &Value) {
    assert_eq!(record["requiresAttention"], false, "record = {record}");
    assert_eq!(record["attentionReason"], Value::Null, "record = {record}");
    assert_eq!(
        record["attentionTimestamp"],
        Value::Null,
        "record = {record}"
    );
}

#[tokio::test]
async fn a_live_agent_is_closed_and_an_untracked_terminal_reports_false() {
    let agent = stored("agt_live", true, None);
    let state = state_with(std::slice::from_ref(&agent)).await;
    let request = close_request(&["agt_live"], &["term_1"], "close-1");

    let answer = paseo_daemon::close_items::serve(&state, &request)
        .await
        .expect("a close request is answered");

    let payload = answer_payload(&answer);
    assert_eq!(payload["requestId"], "close-1", "payload = {payload}");
    assert_eq!(listed_agent_ids(&payload), vec!["agt_live"]);
    let archived_at = listed_archived_at(&payload, "agt_live");
    assert!(!archived_at.is_empty(), "payload = {payload}");

    let terminals = payload["terminals"]
        .as_array()
        .unwrap_or_else(|| panic!("terminals list: {payload}"));
    assert_eq!(terminals.len(), 1, "payload = {payload}");
    assert_eq!(terminals[0]["terminalId"], "term_1", "payload = {payload}");
    assert_eq!(terminals[0]["success"], false, "payload = {payload}");

    let record = record_on_disk(&state, &agent);
    assert_eq!(
        record["archivedAt"],
        json!(archived_at),
        "record = {record}"
    );
}

#[tokio::test]
async fn two_agents_are_both_listed_in_request_order() {
    let first = stored("agt_one", false, None);
    let second = stored("agt_two", false, None);
    let state = state_with(&[first.clone(), second.clone()]).await;
    let request = close_request(&["agt_two", "agt_one"], &[], "close-2");

    let answer = paseo_daemon::close_items::serve(&state, &request)
        .await
        .expect("a close request is answered");

    let payload = answer_payload(&answer);
    assert_eq!(listed_agent_ids(&payload), vec!["agt_two", "agt_one"]);
    assert_eq!(
        record_on_disk(&state, &first)["archivedAt"],
        json!(listed_archived_at(&payload, "agt_one"))
    );
    assert_eq!(
        record_on_disk(&state, &second)["archivedAt"],
        json!(listed_archived_at(&payload, "agt_two"))
    );
}

#[tokio::test]
async fn an_unknown_agent_is_omitted_and_the_request_still_answers() {
    let agent = stored("agt_known", false, None);
    let state = state_with(std::slice::from_ref(&agent)).await;
    let request = close_request(&["agt_missing", "agt_known"], &["term_1"], "close-3");

    let answer = paseo_daemon::close_items::serve(&state, &request)
        .await
        .expect("an unknown id is not an error");

    let payload = answer_payload(&answer);
    assert_eq!(payload["requestId"], "close-3", "payload = {payload}");
    assert_eq!(listed_agent_ids(&payload), vec!["agt_known"]);
    assert_eq!(
        payload["terminals"]
            .as_array()
            .unwrap_or_else(|| panic!("terminals list: {payload}"))
            .len(),
        1,
        "payload = {payload}"
    );
}

#[tokio::test]
async fn an_already_archived_agent_keeps_its_original_instant_and_is_listed() {
    let agent = stored("agt_archived", false, Some("2026-11-27T11:00:00Z"));
    let state = state_with(std::slice::from_ref(&agent)).await;
    let request = close_request(&["agt_archived"], &[], "close-4");

    let answer = paseo_daemon::close_items::serve(&state, &request)
        .await
        .expect("a close request is answered");

    let payload = answer_payload(&answer);
    assert_eq!(listed_agent_ids(&payload), vec!["agt_archived"]);
    assert_eq!(
        listed_archived_at(&payload, "agt_archived"),
        "2026-11-27T11:00:00Z"
    );
    assert_eq!(
        record_on_disk(&state, &agent)["archivedAt"],
        "2026-11-27T11:00:00Z"
    );
}

#[tokio::test]
async fn closing_an_agent_clears_its_attention_fields() {
    let agent = stored("agt_attention", true, None);
    let state = state_with(std::slice::from_ref(&agent)).await;
    let request = close_request(&["agt_attention"], &[], "close-5");

    let _answer = paseo_daemon::close_items::serve(&state, &request)
        .await
        .expect("a close request is answered");

    assert_attention_cleared(&record_on_disk(&state, &agent));
    let memory = state.agents.read().await;
    assert!(!memory[0].requires_attention);
    assert_eq!(memory[0].attention_reason, None);
    assert_eq!(memory[0].attention_timestamp, None);
}

#[tokio::test]
async fn empty_lists_answer_with_empty_lists() {
    let state = state_with(&[]).await;
    let request = close_request(&[], &[], "close-6");

    let answer = paseo_daemon::close_items::serve(&state, &request)
        .await
        .expect("a close request is answered");

    let payload = answer_payload(&answer);
    assert_eq!(payload["requestId"], "close-6", "payload = {payload}");
    assert_eq!(payload["agents"], json!([]), "payload = {payload}");
    assert_eq!(payload["terminals"], json!([]), "payload = {payload}");
}

#[tokio::test]
async fn a_message_that_is_not_a_close_request_is_not_answered() {
    let state = state_with(&[]).await;
    let other = SessionMessage::Known(KnownMessage::ListTerminalsRequest(ListTerminalsRequest {
        request_id: "list-1".to_string(),
        cwd: None,
        workspace_id: None,
    }));

    assert!(paseo_daemon::close_items::serve(&state, &other)
        .await
        .is_none());
}

/// Seeds a record where the daemon loads it at startup, and returns its path.
fn seed(home: &paseo_store::PaseoHome, id: &str) -> std::path::PathBuf {
    let body = stored(id, true, None);
    let dir = home.agents_path().join("H-work-app");
    fs::create_dir_all(&dir).expect("create the record directory");
    let path = dir.join(format!("{id}.json"));
    fs::write(&path, serde_json::to_string(&body).expect("json record")).expect("write the record");
    path
}

#[tokio::test]
async fn the_socket_answers_a_close_request_and_persists_the_archive() {
    let home = Harness::scratch_home();
    let path = seed(&home, "agt_socket");
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({ "type": "session", "message": {
        "type": "close_items_request",
        "agentIds": ["agt_socket"],
        "terminalIds": ["term_socket"],
        "requestId": "close-socket"
    } }))
    .await;

    let reply = loop {
        let frame = ws.next_json().await;
        if frame["message"]["type"] == "close_items_response" {
            break frame["message"].clone();
        }
    };
    assert_eq!(
        reply["payload"]["requestId"], "close-socket",
        "reply = {reply}"
    );
    assert_eq!(
        reply["payload"]["agents"][0]["agentId"], "agt_socket",
        "reply = {reply}"
    );
    assert_eq!(
        reply["payload"]["terminals"][0]["terminalId"], "term_socket",
        "reply = {reply}"
    );
    assert_eq!(
        reply["payload"]["terminals"][0]["success"], false,
        "reply = {reply}"
    );

    let raw = fs::read_to_string(&path).expect("read the record");
    let record: Value = serde_json::from_str(&raw).expect("json record");
    assert_eq!(
        record["archivedAt"], reply["payload"]["agents"][0]["archivedAt"],
        "record = {record}"
    );
    assert_attention_cleared(&record);
}
