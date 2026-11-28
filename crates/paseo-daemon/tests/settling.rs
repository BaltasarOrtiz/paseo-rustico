//! What a restart settles, and what it keeps.
//!
//! No turn survives a restart, so a record that says one is still running would make the app spin
//! forever. `pendingPermissions` lives in memory only, so a `permission` attention that outlived the
//! process has no question left to answer. Both are corrected on load, and the record is rewritten so
//! the next reader sees the truth. Attention that still describes what happened is kept.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use paseo_store::PaseoHome;
use serde_json::{json, Value};

use common::{handshake, Harness, Ws};

const CWD: &str = "H:/work/app";

/// Seeds one record under the directory upstream names for [`CWD`], and returns its path.
fn seed(home: &PaseoHome, id: &str, fields: &Value) -> PathBuf {
    let mut base = json!({
        "id": id,
        "provider": "claude",
        "cwd": CWD,
        "createdAt": "2026-11-27T09:00:00Z",
        "updatedAt": "2026-11-27T10:00:00Z",
        "title": id,
        "config": {}
    });
    if let (Some(base), Some(fields)) = (base.as_object_mut(), fields.as_object()) {
        for (key, value) in fields {
            base.insert(key.clone(), value.clone());
        }
    }
    let dir = home.agents_path().join("H-work-app");
    fs::create_dir_all(&dir).expect("create the record directory");
    let path = dir.join(format!("{id}.json"));
    fs::write(&path, base.to_string()).expect("write the record");
    path
}

fn read_record(path: &Path) -> Value {
    let raw = fs::read_to_string(path).expect("read the record");
    serde_json::from_str(&raw).expect("json record")
}

async fn fetch_agent(ws: &mut Ws, agent_id: &str) -> Value {
    ws.send(json!({ "type": "session", "message": {
        "type": "fetch_agent_request", "requestId": "fa-1", "agentId": agent_id
    } }))
    .await;
    let frame = ws.next_json().await;
    assert_eq!(
        frame["message"]["type"], "fetch_agent_response",
        "frame = {frame}"
    );
    frame["message"]["payload"]["agent"].clone()
}

#[tokio::test]
async fn a_restart_settles_a_running_status_and_an_unanswerable_question() {
    let home = Harness::scratch_home();
    let path = seed(
        &home,
        "agt_busy",
        &json!({
            "lastStatus": "running",
            "requiresAttention": true,
            "attentionReason": "permission",
            "attentionTimestamp": "2026-11-27T10:00:00Z"
        }),
    );

    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let agent = fetch_agent(&mut ws, "agt_busy").await;
    assert_eq!(agent["status"], "idle", "agent = {agent}");
    assert_eq!(agent["requiresAttention"], false, "agent = {agent}");
    assert_eq!(agent["attentionReason"], Value::Null, "agent = {agent}");
    assert_eq!(agent["attentionTimestamp"], Value::Null, "agent = {agent}");

    let record = read_record(&path);
    assert_eq!(record["lastStatus"], "idle", "record = {record}");
    assert_eq!(record["requiresAttention"], false, "record = {record}");
    assert_eq!(record["attentionReason"], Value::Null, "record = {record}");
    assert_eq!(
        record["attentionTimestamp"],
        Value::Null,
        "record = {record}"
    );

    drop(ws);
    drop(harness);
}

#[tokio::test]
async fn a_restart_settles_a_status_that_never_finished_starting() {
    let home = Harness::scratch_home();
    let path = seed(&home, "agt_new", &json!({ "lastStatus": "initializing" }));

    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let agent = fetch_agent(&mut ws, "agt_new").await;
    assert_eq!(agent["status"], "idle", "agent = {agent}");
    assert_eq!(read_record(&path)["lastStatus"], "idle");

    drop(ws);
    drop(harness);
}

#[tokio::test]
async fn a_restart_keeps_an_attention_that_still_describes_what_happened() {
    let home = Harness::scratch_home();
    let path = seed(
        &home,
        "agt_failed",
        &json!({
            "lastStatus": "running",
            "requiresAttention": true,
            "attentionReason": "error",
            "attentionTimestamp": "2026-11-27T10:30:00Z"
        }),
    );

    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let agent = fetch_agent(&mut ws, "agt_failed").await;
    // The status settles; the failure it records does not stop being true.
    assert_eq!(agent["status"], "idle", "agent = {agent}");
    assert_eq!(agent["requiresAttention"], true, "agent = {agent}");
    assert_eq!(agent["attentionReason"], "error", "agent = {agent}");
    assert_eq!(
        agent["attentionTimestamp"], "2026-11-27T10:30:00Z",
        "agent = {agent}"
    );

    let record = read_record(&path);
    assert_eq!(record["lastStatus"], "idle", "record = {record}");
    assert_eq!(record["requiresAttention"], true, "record = {record}");
    assert_eq!(record["attentionReason"], "error", "record = {record}");
    assert_eq!(
        record["attentionTimestamp"], "2026-11-27T10:30:00Z",
        "record = {record}"
    );

    drop(ws);
    drop(harness);
}
