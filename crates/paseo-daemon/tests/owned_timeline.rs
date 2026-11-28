//! Owned subscriptions, slice three: timeline subscriptions.
//!
//! On an owned socket every `agent.timeline.set_subscription.request` is its own subscription, named by
//! the host; several coexist, and each `agent_stream` carries the id of the subscription it serves.

mod common;

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use paseo_store::PaseoHome;
use serde_json::{json, Value};

use common::{Harness, Ws};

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

async fn subscribe(ws: &mut Ws, request_id: &str, agent_ids: &[&str]) -> Value {
    ws.send(json!({ "type": "session", "message": {
        "type": "agent.timeline.set_subscription.request",
        "requestId": request_id,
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

fn id_of(payload: &Value) -> String {
    payload["subscriptionId"]
        .as_str()
        .expect("an id")
        .to_string()
}

async fn streams(ws: &mut Ws, count: usize) -> Vec<Value> {
    let mut found = Vec::new();
    while found.len() < count {
        let frame = tokio::time::timeout(Duration::from_secs(10), ws.next_json())
            .await
            .expect("an agent_stream in time");
        assert_eq!(frame["message"]["type"], "agent_stream", "frame = {frame}");
        found.push(frame["message"]["payload"].clone());
    }
    found
}

async fn assert_quiet(ws: &mut Ws, what: &str) {
    let outcome = tokio::time::timeout(Duration::from_millis(2500), ws.next_json()).await;
    assert!(
        outcome.is_err(),
        "{what}: expected silence, got {outcome:?}"
    );
}

fn another_row(fixture: &Fixture, id: &str) {
    append(
        &fixture.transcript,
        &[assistant_line(id, "more", "2026-11-25T02:05:00.000Z")],
    );
}

#[tokio::test]
async fn an_owned_timeline_subscription_is_named_and_its_stream_tagged() {
    let fixture = start().await;
    let mut ws = connect(&fixture, true).await;
    let id = id_of(&subscribe(&mut ws, "s-1", &["agt_a"]).await);

    another_row(&fixture, "a2");
    let pushed = streams(&mut ws, 1).await;
    assert_eq!(pushed[0]["subscriptionId"], json!(id));
    assert_eq!(pushed[0]["agentId"], "agt_a");
}

#[tokio::test]
async fn owned_timeline_subscriptions_coexist() {
    let fixture = start().await;
    let mut ws = connect(&fixture, true).await;
    let first = id_of(&subscribe(&mut ws, "s-1", &["agt_a"]).await);
    let second = id_of(&subscribe(&mut ws, "s-2", &["agt_b"]).await);
    assert_ne!(first, second);

    another_row(&fixture, "a2");
    let pushed = streams(&mut ws, 1).await;
    assert_eq!(pushed[0]["subscriptionId"], json!(first));
    assert_quiet(&mut ws, "only the subscription that holds agt_a hears it").await;
}

#[tokio::test]
async fn an_agent_held_by_two_subscriptions_is_streamed_to_both() {
    let fixture = start().await;
    let mut ws = connect(&fixture, true).await;
    let first = id_of(&subscribe(&mut ws, "s-1", &["agt_a"]).await);
    let second = id_of(&subscribe(&mut ws, "s-2", &["agt_a"]).await);

    another_row(&fixture, "a2");
    let pushed = streams(&mut ws, 2).await;
    let mut ids: Vec<String> = pushed.iter().map(id_of).collect();
    ids.sort();
    let mut expected = vec![first, second];
    expected.sort();
    assert_eq!(ids, expected);
}

#[tokio::test]
async fn releasing_a_timeline_subscription_stops_its_stream() {
    let fixture = start().await;
    let mut ws = connect(&fixture, true).await;
    let id = id_of(&subscribe(&mut ws, "s-1", &["agt_a"]).await);
    ws.send(json!({ "type": "session", "message": {
        "type": "subscription.release.request", "subscriptionId": id, "requestId": "r-1"
    }}))
    .await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "subscription.release.response");

    another_row(&fixture, "a2");
    assert_quiet(&mut ws, "a released subscription").await;
}

#[tokio::test]
async fn a_legacy_socket_gets_no_id_and_no_tag() {
    let fixture = start().await;
    let mut ws = connect(&fixture, false).await;
    let answer = subscribe(&mut ws, "s-1", &["agt_a"]).await;
    assert!(answer.get("subscriptionId").is_none(), "answer = {answer}");

    another_row(&fixture, "a2");
    let pushed = streams(&mut ws, 1).await;
    assert!(
        pushed[0].get("subscriptionId").is_none(),
        "push = {}",
        pushed[0]
    );
}
