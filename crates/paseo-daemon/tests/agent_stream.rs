//! Live conversation: `agent_stream` and `agent.timeline.replacement`.
//!
//! The daemon runs no agent, so the only live source is the transcript Claude Code appends to.
//! A socket that subscribed to an agent's timeline receives the rows added after it subscribed.

mod common;

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use paseo_store::PaseoHome;
use serde_json::{json, Value};

use common::{handshake, Harness, Ws};

const PROJECTS: &str = r#"[
  {
    "projectId": "prj_stream",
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
    "workspaceId": "ws_stream",
    "projectId": "prj_stream",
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

fn agent_record(id: &str, session_id: &str) -> String {
    json!({
        "id": id,
        "provider": "claude",
        "cwd": "H:/GitHub Projects/paseo-rustico",
        "workspaceId": "ws_stream",
        "createdAt": "2026-11-27T09:00:00Z",
        "updatedAt": "2026-11-27T10:00:00Z",
        "title": id,
        "lastStatus": "idle",
        "config": {},
        "persistence": { "provider": "claude", "sessionId": session_id }
    })
    .to_string()
}

fn user_line(uuid: &str, text: &str, stamp: &str) -> String {
    json!({ "type": "user", "uuid": uuid, "isSidechain": false, "timestamp": stamp,
            "message": { "role": "user", "content": [{ "type": "text", "text": text }] } })
    .to_string()
}

fn assistant_line(uuid: &str, text: &str, stamp: &str) -> String {
    json!({ "type": "assistant", "uuid": uuid, "isSidechain": false, "timestamp": stamp,
            "message": { "role": "assistant", "content": [{ "type": "text", "text": text }] } })
    .to_string()
}

struct Fixture {
    harness: Harness,
    /// The transcript of `agt_a`, which starts with two rows.
    transcript: PathBuf,
}

async fn start() -> Fixture {
    let home: PaseoHome = Harness::scratch_home();
    let projects = home.projects_path();
    fs::create_dir_all(projects.parent().expect("projects path has a parent"))
        .expect("create the projects directory");
    fs::write(&projects, PROJECTS).expect("write the projects registry");
    fs::write(home.workspaces_path(), WORKSPACES).expect("write the workspaces registry");

    let dir = home.agents_path().join("paseo-rustico-stream");
    fs::create_dir_all(&dir).expect("create the agent record directory");
    fs::write(dir.join("agt_a.json"), agent_record("agt_a", "sess-a")).expect("agent a");
    fs::write(dir.join("agt_b.json"), agent_record("agt_b", "sess-b")).expect("agent b");

    let claude = std::env::temp_dir().join(format!("paseo-claude-{}", uuid::Uuid::new_v4()));
    let project = claude
        .join("projects")
        .join("H--GitHub-Projects-paseo-rustico");
    fs::create_dir_all(&project).expect("create the transcript directory");
    let transcript = project.join("sess-a.jsonl");
    fs::write(
        &transcript,
        [
            user_line("u1", "first question", "2026-11-25T02:00:00.000Z"),
            assistant_line("a1", "first answer", "2026-11-25T02:00:01.000Z"),
        ]
        .join("\n")
            + "\n",
    )
    .expect("write the transcript");
    fs::write(
        project.join("sess-b.jsonl"),
        user_line("b1", "other agent", "2026-11-25T03:00:00.000Z") + "\n",
    )
    .expect("write the second transcript");

    let harness = Harness::start_with_claude(home, None, Some(claude)).await;
    Fixture {
        harness,
        transcript,
    }
}

fn append(path: &PathBuf, lines: &[String]) {
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(path)
        .expect("open the transcript");
    for line in lines {
        writeln!(file, "{line}").expect("append a line");
    }
}

async fn connect(fixture: &Fixture) -> Ws {
    let mut ws = fixture.harness.connect().await;
    handshake(&mut ws).await;
    ws
}

async fn subscribe(ws: &mut Ws, agent_ids: &[&str]) -> Value {
    ws.send(json!({ "type": "session", "message": {
        "type": "agent.timeline.set_subscription.request",
        "requestId": "sub-1",
        "agentIds": agent_ids
    } }))
    .await;
    let frame = ws.next_json().await;
    assert_eq!(
        frame["message"]["type"], "agent.timeline.set_subscription.response",
        "frame = {frame}"
    );
    frame["message"]["payload"].clone()
}

async fn timeline_epoch(ws: &mut Ws, agent_id: &str) -> (String, u64) {
    ws.send(json!({ "type": "session", "message": {
        "type": "fetch_agent_timeline_request",
        "requestId": "tl-1",
        "agentId": agent_id
    } }))
    .await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "fetch_agent_timeline_response");
    let payload = &frame["message"]["payload"];
    (
        payload["epoch"].as_str().expect("epoch").to_string(),
        payload["window"]["maxSeq"].as_u64().expect("maxSeq"),
    )
}

async fn next_stream(ws: &mut Ws) -> Value {
    let frame = ws.next_json().await;
    assert_eq!(frame["type"], "session", "frame = {frame}");
    assert_eq!(frame["message"]["type"], "agent_stream", "frame = {frame}");
    frame["message"]["payload"].clone()
}

async fn assert_quiet(ws: &mut Ws, what: &str) {
    let outcome = tokio::time::timeout(Duration::from_millis(2500), ws.next_json()).await;
    assert!(
        outcome.is_err(),
        "{what}: expected silence, got {outcome:?}"
    );
}

#[tokio::test]
async fn rows_appended_after_subscribing_arrive_in_order_with_their_sequence() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    subscribe(&mut ws, &["agt_a"]).await;
    let (epoch, max_seq) = timeline_epoch(&mut ws, "agt_a").await;
    assert_eq!(max_seq, 2);

    append(
        &fixture.transcript,
        &[
            assistant_line("a2", "second answer", "2026-11-25T02:01:00.000Z"),
            user_line("u2", "second question", "2026-11-25T02:01:30.000Z"),
        ],
    );

    let first = next_stream(&mut ws).await;
    assert_eq!(first["agentId"], "agt_a");
    assert_eq!(first["seq"], 3);
    assert_eq!(first["epoch"], epoch.as_str());
    assert_eq!(first["timestamp"], "2026-11-25T02:01:00.000Z");
    assert_eq!(first["event"]["type"], "timeline");
    assert_eq!(first["event"]["provider"], "claude");
    assert_eq!(
        first["event"]["item"],
        json!({ "type": "assistant_message", "text": "second answer", "messageId": "a2" })
    );

    let second = next_stream(&mut ws).await;
    assert_eq!(second["seq"], 4);
    assert_eq!(second["event"]["item"]["type"], "user_message");
    assert_eq!(second["event"]["item"]["text"], "second question");
}

#[tokio::test]
async fn history_is_not_replayed_over_the_stream() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;

    subscribe(&mut ws, &["agt_a"]).await;

    assert_quiet(&mut ws, "subscribing alone").await;
}

#[tokio::test]
async fn a_socket_that_did_not_subscribe_receives_nothing() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let _ = timeline_epoch(&mut ws, "agt_a").await;

    append(
        &fixture.transcript,
        &[assistant_line("a2", "unheard", "2026-11-25T02:01:00.000Z")],
    );

    assert_quiet(&mut ws, "no subscription").await;
}

#[tokio::test]
async fn only_the_subscribed_agents_stream() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    subscribe(&mut ws, &["agt_b"]).await;

    append(
        &fixture.transcript,
        &[assistant_line(
            "a2",
            "agent a moved",
            "2026-11-25T02:01:00.000Z",
        )],
    );

    assert_quiet(&mut ws, "agt_a is not subscribed").await;
}

#[tokio::test]
async fn a_new_subscription_replaces_the_previous_one() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    subscribe(&mut ws, &["agt_a"]).await;
    let payload = subscribe(&mut ws, &[]).await;
    assert_eq!(payload["agentIds"], json!([]));

    append(
        &fixture.transcript,
        &[assistant_line("a2", "unheard", "2026-11-25T02:01:00.000Z")],
    );

    assert_quiet(&mut ws, "an empty subscription").await;
}

#[tokio::test]
async fn an_unknown_agent_is_echoed_but_never_streams() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;

    let payload = subscribe(&mut ws, &["agt_missing", "agt_a"]).await;

    assert_eq!(payload["agentIds"], json!(["agt_missing", "agt_a"]));
    append(
        &fixture.transcript,
        &[assistant_line(
            "a2",
            "still works",
            "2026-11-25T02:01:00.000Z",
        )],
    );
    let event = next_stream(&mut ws).await;
    assert_eq!(event["agentId"], "agt_a");
}

#[tokio::test]
async fn a_transcript_that_stops_being_an_extension_gets_a_new_epoch() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    subscribe(&mut ws, &["agt_a"]).await;
    let (old_epoch, _) = timeline_epoch(&mut ws, "agt_a").await;

    // Claude Code rewrote the file: it is shorter than what the socket already saw.
    fs::write(
        &fixture.transcript,
        user_line("u9", "a fresh start", "2026-11-25T05:00:00.000Z") + "\n",
    )
    .expect("rewrite the transcript");

    let frame = ws.next_json().await;
    assert_eq!(
        frame["message"]["type"], "agent.timeline.replacement",
        "frame = {frame}"
    );
    let payload = &frame["message"]["payload"];
    assert_eq!(payload["agentId"], "agt_a");
    let new_epoch = payload["epoch"].as_str().expect("epoch").to_string();
    assert_ne!(new_epoch, old_epoch);

    // A fetch now answers with the new epoch and the new rows.
    let (fetched_epoch, max_seq) = timeline_epoch(&mut ws, "agt_a").await;
    assert_eq!(fetched_epoch, new_epoch);
    assert_eq!(max_seq, 1);

    // Streaming resumes from the new end of the rows.
    append(
        &fixture.transcript,
        &[assistant_line(
            "a9",
            "after the rewrite",
            "2026-11-25T05:01:00.000Z",
        )],
    );
    let event = next_stream(&mut ws).await;
    assert_eq!(event["seq"], 2);
    assert_eq!(event["epoch"], new_epoch.as_str());
}
