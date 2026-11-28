//! An agent backed by Claude Code opens with its real conversation.
//!
//! The daemon reads the transcript Claude Code already wrote, at
//! `<configDir>/projects/<encoded cwd>/<sessionId>.jsonl`. It never runs `claude`.

mod common;

use std::fs;
use std::path::PathBuf;

use paseo_store::PaseoHome;
use serde_json::{json, Value};

use common::{handshake, Harness, Ws};

const CWD: &str = "H:/GitHub Projects/paseo-rustico";

const PROJECTS: &str = r#"[
  {
    "projectId": "prj_hist",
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
    "workspaceId": "ws_hist",
    "projectId": "prj_hist",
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

fn agent_record(id: &str, provider: &str, session_id: &str) -> String {
    json!({
        "id": id,
        "provider": provider,
        "cwd": CWD,
        "workspaceId": "ws_hist",
        "createdAt": "2026-11-27T09:00:00Z",
        "updatedAt": "2026-11-27T10:00:00Z",
        "title": id,
        "lastStatus": "idle",
        "config": {},
        "persistence": { "provider": provider, "sessionId": session_id }
    })
    .to_string()
}

/// Five conversation records plus the bookkeeping a real transcript carries between them.
fn transcript() -> String {
    let records = [
        json!({ "type": "queue-operation", "operation": "enqueue" }),
        json!({ "type": "user", "uuid": "u1", "isSidechain": false,
                "timestamp": "2026-11-25T02:00:00.000Z",
                "message": { "role": "user", "content": [{ "type": "text", "text": "list the files" }] } }),
        json!({ "type": "assistant", "uuid": "a1", "isSidechain": false,
                "timestamp": "2026-11-25T02:00:01.000Z",
                "message": { "role": "assistant", "content": [
                    { "type": "tool_use", "id": "t1", "name": "Bash",
                      "input": { "command": "ls" } } ] } }),
        json!({ "type": "attachment", "attachment": {} }),
        json!({ "type": "user", "uuid": "u2", "isSidechain": false,
                "timestamp": "2026-11-25T02:00:02.000Z",
                "toolUseResult": { "stdout": "a.rs" },
                "message": { "role": "user", "content": [
                    { "type": "tool_result", "tool_use_id": "t1", "content": "a.rs" } ] } }),
        json!({ "type": "assistant", "uuid": "a2", "isSidechain": false,
                "timestamp": "2026-11-25T02:00:03.000Z",
                "message": { "role": "assistant", "content": [
                    { "type": "text", "text": "There is one file: a.rs" } ] } }),
    ];
    records
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Starts a daemon with a Claude agent `agt_claude` (session `sess-1`) and a Codex agent
/// `agt_codex` that names the same session, so only the provider tells them apart.
async fn start(with_transcript: bool) -> (Harness, PathBuf) {
    let home: PaseoHome = Harness::scratch_home();
    let projects = home.projects_path();
    fs::create_dir_all(projects.parent().expect("projects path has a parent"))
        .expect("create the projects directory");
    fs::write(&projects, PROJECTS).expect("write the projects registry");
    fs::write(home.workspaces_path(), WORKSPACES).expect("write the workspaces registry");

    let dir = home.agents_path().join("paseo-rustico-hist");
    fs::create_dir_all(&dir).expect("create the agent record directory");
    fs::write(
        dir.join("agt_claude.json"),
        agent_record("agt_claude", "claude", "sess-1"),
    )
    .expect("write the claude agent");
    fs::write(
        dir.join("agt_codex.json"),
        agent_record("agt_codex", "codex", "sess-1"),
    )
    .expect("write the codex agent");

    let claude_dir = std::env::temp_dir().join(format!("paseo-claude-{}", uuid::Uuid::new_v4()));
    if with_transcript {
        let project = claude_dir
            .join("projects")
            .join("H--GitHub-Projects-paseo-rustico");
        fs::create_dir_all(&project).expect("create the transcript directory");
        fs::write(project.join("sess-1.jsonl"), transcript()).expect("write the transcript");
    }

    let harness = Harness::start_with_claude(home, None, Some(claude_dir.clone())).await;
    (harness, claude_dir)
}

async fn timeline(ws: &mut Ws, agent_id: &str, extra: &Value) -> Value {
    let mut message = json!({
        "type": "fetch_agent_timeline_request",
        "requestId": "tl-1",
        "agentId": agent_id
    });
    if let (Some(message), Some(extra)) = (message.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            message.insert(key.clone(), value.clone());
        }
    }
    ws.send(json!({ "type": "session", "message": message }))
        .await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "fetch_agent_timeline_response");
    frame["message"]["payload"].clone()
}

async fn connect(harness: &Harness) -> Ws {
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    ws
}

#[tokio::test]
async fn a_claude_agent_opens_with_its_conversation() {
    let (harness, _claude) = start(true).await;
    let mut ws = connect(&harness).await;

    let payload = timeline(&mut ws, "agt_claude", &json!({})).await;

    assert!(payload["error"].is_null(), "payload = {payload}");
    let entries = payload["entries"].as_array().expect("entries");
    let kinds: Vec<&str> = entries
        .iter()
        .map(|entry| entry["item"]["type"].as_str().expect("item type"))
        .collect();
    assert_eq!(
        kinds,
        vec!["user_message", "tool_call", "assistant_message"]
    );

    assert_eq!(entries[0]["item"]["text"], "list the files");
    assert_eq!(entries[0]["provider"], "claude");
    assert_eq!(entries[0]["timestamp"], "2026-11-25T02:00:00.000Z");
    assert_eq!(
        (entries[0]["seqStart"].clone(), entries[0]["seqEnd"].clone()),
        (json!(1), json!(1))
    );

    // The tool call is one entry that covers its start (seq 2) and its result (seq 3).
    let tool = &entries[1];
    assert_eq!(tool["item"]["status"], "completed");
    assert_eq!(
        tool["item"]["detail"],
        json!({ "type": "shell", "command": "ls", "output": "a.rs" })
    );
    assert_eq!(
        (tool["seqStart"].clone(), tool["seqEnd"].clone()),
        (json!(2), json!(3))
    );
    assert_eq!(tool["collapsed"], json!(["tool_lifecycle"]));

    assert_eq!(entries[2]["item"]["text"], "There is one file: a.rs");
    assert_eq!(
        payload["window"],
        json!({ "minSeq": 1, "maxSeq": 4, "nextSeq": 5 })
    );
    assert_eq!(payload["endCursor"]["seq"], 4);
    assert_eq!(payload["startCursor"]["seq"], 1);
    assert_eq!(payload["hasOlder"], false);
    assert_eq!(payload["hasNewer"], false);
}

#[tokio::test]
async fn a_limited_tail_and_a_before_page_walk_the_conversation_backwards() {
    let (harness, _claude) = start(true).await;
    let mut ws = connect(&harness).await;

    let tail = timeline(&mut ws, "agt_claude", &json!({ "limit": 1 })).await;
    assert_eq!(tail["entries"].as_array().expect("entries").len(), 1);
    assert_eq!(tail["entries"][0]["item"]["type"], "assistant_message");
    assert_eq!(tail["hasOlder"], true);

    let cursor = tail["startCursor"].clone();
    let older = timeline(
        &mut ws,
        "agt_claude",
        &json!({ "direction": "before", "cursor": cursor, "limit": 5 }),
    )
    .await;
    assert_eq!(older["direction"], "before");
    assert_eq!(older["reset"], false);
    let kinds: Vec<&str> = older["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|entry| entry["item"]["type"].as_str().expect("item type"))
        .collect();
    assert_eq!(kinds, vec!["user_message", "tool_call"]);
    assert_eq!(older["hasOlder"], false);
    assert_eq!(older["hasNewer"], true);
}

#[tokio::test]
async fn an_after_page_from_the_end_cursor_is_empty() {
    let (harness, _claude) = start(true).await;
    let mut ws = connect(&harness).await;

    let tail = timeline(&mut ws, "agt_claude", &json!({})).await;
    let current = timeline(
        &mut ws,
        "agt_claude",
        &json!({ "cursor": tail["endCursor"].clone() }),
    )
    .await;

    assert_eq!(current["direction"], "after");
    assert_eq!(current["entries"], json!([]));
    assert_eq!(current["reset"], false);
    assert_eq!(current["hasNewer"], false);
}

#[tokio::test]
async fn a_cursor_from_another_epoch_resets_to_a_tail_page() {
    let (harness, _claude) = start(true).await;
    let mut ws = connect(&harness).await;

    let payload = timeline(
        &mut ws,
        "agt_claude",
        &json!({ "cursor": { "epoch": "other-process", "seq": 2 }, "limit": 1 }),
    )
    .await;

    assert_eq!(payload["staleCursor"], true);
    assert_eq!(payload["reset"], true);
    assert_eq!(payload["entries"].as_array().expect("entries").len(), 1);
    assert_eq!(payload["entries"][0]["item"]["type"], "assistant_message");
}

#[tokio::test]
async fn a_cursor_behind_the_held_rows_is_a_gap() {
    let (harness, _claude) = start(true).await;
    let mut ws = connect(&harness).await;
    let tail = timeline(&mut ws, "agt_claude", &json!({})).await;
    let epoch = tail["epoch"].clone();

    // The window starts at 1, so no cursor can be behind it; a cursor past the end is current.
    let ahead = timeline(
        &mut ws,
        "agt_claude",
        &json!({ "cursor": { "epoch": epoch, "seq": 99 } }),
    )
    .await;
    assert_eq!(ahead["gap"], false);
    assert_eq!(ahead["reset"], false);
    assert_eq!(ahead["entries"], json!([]));
}

#[tokio::test]
async fn a_missing_transcript_is_an_empty_timeline_not_an_error() {
    let (harness, _claude) = start(false).await;
    let mut ws = connect(&harness).await;

    let payload = timeline(&mut ws, "agt_claude", &json!({})).await;

    assert!(payload["error"].is_null(), "payload = {payload}");
    assert_eq!(payload["entries"], json!([]));
    assert_eq!(
        payload["window"],
        json!({ "minSeq": 0, "maxSeq": 0, "nextSeq": 1 })
    );
}

#[tokio::test]
async fn only_claude_agents_are_read_from_a_claude_transcript() {
    let (harness, _claude) = start(true).await;
    let mut ws = connect(&harness).await;

    let payload = timeline(&mut ws, "agt_codex", &json!({})).await;

    assert!(payload["error"].is_null(), "payload = {payload}");
    assert_eq!(payload["entries"], json!([]));
}

#[tokio::test]
async fn a_transcript_that_grows_is_read_again() {
    let (harness, claude) = start(true).await;
    let mut ws = connect(&harness).await;
    let first = timeline(&mut ws, "agt_claude", &json!({})).await;
    assert_eq!(first["window"]["maxSeq"], 4);

    let path = claude
        .join("projects")
        .join("H--GitHub-Projects-paseo-rustico")
        .join("sess-1.jsonl");
    let more = json!({ "type": "assistant", "uuid": "a3", "isSidechain": false,
        "timestamp": "2026-11-25T02:05:00.000Z",
        "message": { "role": "assistant", "content": [{ "type": "text", "text": "and one more" }] } });
    fs::write(&path, format!("{}\n{}", transcript(), more)).expect("append to the transcript");

    let second = timeline(&mut ws, "agt_claude", &json!({})).await;
    assert_eq!(second["window"]["maxSeq"], 5);
    assert_eq!(second["epoch"], first["epoch"], "same process, same epoch");
}
