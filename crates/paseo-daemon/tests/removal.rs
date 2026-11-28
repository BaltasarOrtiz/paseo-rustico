//! Taking an agent out of the directory: `archive_agent_request` and `delete_agent_request`.
//!
//! Archiving keeps the record and hides the agent; deleting removes the record. Both cancel a turn
//! in flight first, both answer the requesting socket alone, and both reach the directory stream
//! through the existing `agent_update` announcement.
//!
//! The fake `claude` (`tests/fixtures/fake_claude.rs`) keeps a turn open with `!slow` and asks for
//! permission with `!ask`, so no API call is made.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use paseo_store::PaseoHome;
use serde_json::{json, Value};

use common::{handshake, Harness, Ws};

const PROJECTS: &str = r#"[
  {
    "projectId": "prj_removal",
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

struct Fixture {
    harness: Harness,
    home: PaseoHome,
    cwd: String,
    claude: PathBuf,
}

async fn start() -> Fixture {
    let home = Harness::scratch_home();
    let cwd = std::env::temp_dir().join(format!("paseo-removal-cwd-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&cwd).expect("create the agent directory");
    let cwd = cwd.to_string_lossy().into_owned();

    let projects = home.projects_path();
    fs::create_dir_all(projects.parent().expect("projects path has a parent"))
        .expect("create the projects directory");
    fs::write(&projects, PROJECTS).expect("write the projects registry");
    fs::write(
        home.workspaces_path(),
        json!([{
            "workspaceId": "ws_removal",
            "projectId": "prj_removal",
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
        home.clone(),
        None,
        Some(claude.clone()),
        Some(PathBuf::from(env!("CARGO_BIN_EXE_fake-claude"))),
    )
    .await;
    Fixture {
        harness,
        home,
        cwd,
        claude,
    }
}

async fn connect(fixture: &Fixture) -> Ws {
    let mut ws = fixture.harness.connect().await;
    handshake(&mut ws).await;
    ws
}

/// Frames already read that the caller has not looked at.
///
/// A reply and a push can arrive in either order, so a test reads until the message it wants and
/// keeps the rest for the next look.
#[derive(Default)]
struct Inbox {
    held: Vec<Value>,
}

impl Inbox {
    /// Reads frames until one is the session message `wanted`.
    async fn until(&mut self, ws: &mut Ws, wanted: &str) -> Value {
        if let Some(index) = self.held.iter().position(|held| held["type"] == wanted) {
            return self.held.remove(index);
        }
        loop {
            let message = ws.next_json().await["message"].clone();
            if message["type"] == wanted {
                return message;
            }
            self.held.push(message);
        }
    }

    /// Sends a session request and returns its answer, whichever frame it arrives in.
    async fn ask(&mut self, ws: &mut Ws, request: Value, wanted: &str) -> Value {
        ws.send(json!({ "type": "session", "message": request }))
            .await;
        self.until(ws, wanted).await
    }

    /// Reads the next `agent_stream` carrying `event_type`; events of other kinds are dropped.
    async fn until_stream(&mut self, ws: &mut Ws, event_type: &str) -> Value {
        let wanted = |message: &Value| {
            message["type"] == "agent_stream" && message["payload"]["event"]["type"] == event_type
        };
        if let Some(index) = self.held.iter().position(wanted) {
            return self.held.remove(index);
        }
        loop {
            let message = ws.next_json().await["message"].clone();
            if wanted(&message) {
                return message;
            }
            if message["type"] != "agent_stream" {
                self.held.push(message);
            }
        }
    }
}

/// Sends a prompt, whose reply only says whether it started.
async fn send_prompt(inbox: &mut Inbox, ws: &mut Ws, agent_id: &str, text: &str) {
    let reply = inbox
        .ask(
            ws,
            json!({
                "type": "send_agent_message_request",
                "requestId": "send-1",
                "agentId": agent_id,
                "text": text
            }),
            "send_agent_message_response",
        )
        .await;
    assert_eq!(reply["payload"]["accepted"], true, "reply = {reply}");
}

/// Creates an idle agent and returns its id.
async fn create(inbox: &mut Inbox, ws: &mut Ws, fixture: &Fixture) -> String {
    let reply = inbox
        .ask(
            ws,
            json!({
                "type": "create_agent_request",
                "requestId": "create-1",
                "workspaceId": "ws_removal",
                "config": { "provider": "claude", "cwd": fixture.cwd }
            }),
            "status",
        )
        .await;
    assert_eq!(
        reply["payload"]["status"], "agent_created",
        "reply = {reply}"
    );
    reply["payload"]["agent"]["id"]
        .as_str()
        .expect("agent id")
        .to_string()
}

/// Subscribes the socket to the directory stream.
async fn subscribe(inbox: &mut Inbox, ws: &mut Ws) {
    inbox
        .ask(
            ws,
            json!({
                "type": "fetch_agents_request",
                "requestId": "sub-1",
                "subscribe": { "subscriptionId": "sub-removal" }
            }),
            "fetch_agents_response",
        )
        .await;
}

/// The ids the directory lists for one fresh snapshot.
async fn listed_agents(inbox: &mut Inbox, ws: &mut Ws) -> Vec<String> {
    let reply = inbox
        .ask(
            ws,
            json!({ "type": "fetch_agents_request", "requestId": "list-1" }),
            "fetch_agents_response",
        )
        .await;
    reply["payload"]["entries"]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .filter_map(|entry| entry["agent"]["id"].as_str().map(str::to_string))
        .collect()
}

/// Where the daemon keeps the agent's record, while the file is still there.
fn record_file(home: &PaseoHome, agent_id: &str) -> Option<PathBuf> {
    fn find(dir: &Path, name: &str) -> Option<PathBuf> {
        for entry in fs::read_dir(dir).ok()?.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if let Some(found) = find(&path, name) {
                    return Some(found);
                }
            } else if path.file_name().is_some_and(|file| file == name) {
                return Some(path);
            }
        }
        None
    }
    find(&home.agents_path(), &format!("{agent_id}.json"))
}

/// The record as the daemon wrote it to disk.
fn record_of(home: &PaseoHome, agent_id: &str) -> Value {
    let file = record_file(home, agent_id).expect("the agent record exists");
    let text = fs::read_to_string(file).expect("read the record");
    serde_json::from_str(&text).expect("parse the record")
}

fn archive_request(agent_id: &str, request_id: &str) -> Value {
    json!({
        "type": "archive_agent_request",
        "requestId": request_id,
        "agentId": agent_id
    })
}

fn delete_request(agent_id: &str, request_id: &str) -> Value {
    json!({
        "type": "delete_agent_request",
        "requestId": request_id,
        "agentId": agent_id
    })
}

/// Subscribes the socket to one agent's live stream, so a cancelled turn is visible.
async fn watch_timeline(inbox: &mut Inbox, ws: &mut Ws, agent_id: &str) {
    inbox
        .ask(
            ws,
            json!({
                "type": "agent.timeline.set_subscription.request",
                "requestId": "watch-1",
                "agentIds": [agent_id]
            }),
            "agent.timeline.set_subscription.response",
        )
        .await;
}

/// Every transcript the provider wrote under its own state directory.
fn transcripts(dir: &Path) -> Vec<PathBuf> {
    fn collect(dir: &Path, found: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect(&path, found);
            } else if path
                .extension()
                .is_some_and(|extension| extension == "jsonl")
            {
                found.push(path);
            }
        }
    }
    let mut found = Vec::new();
    collect(dir, &mut found);
    found.sort();
    found
}

#[tokio::test]
async fn archive_writes_the_instant_and_clears_the_attention_state() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let mut inbox = Inbox::default();
    let agent_id = create(&mut inbox, &mut ws, &fixture).await;

    // A question leaves the agent running and asking for the human, so the archive has both an
    // attention state to clear and a turn to cancel.
    send_prompt(&mut inbox, &mut ws, &agent_id, "!ask").await;
    inbox.until(&mut ws, "agent_permission_request").await;
    let before = record_of(&fixture.home, &agent_id);
    assert_eq!(before["requiresAttention"], true, "record = {before}");
    assert_eq!(before["attentionReason"], "permission", "record = {before}");

    let reply = inbox
        .ask(
            &mut ws,
            archive_request(&agent_id, "arch-1"),
            "agent_archived",
        )
        .await;
    assert_eq!(
        reply["payload"]["agentId"],
        agent_id.as_str(),
        "reply = {reply}"
    );
    assert_eq!(reply["payload"]["requestId"], "arch-1", "reply = {reply}");
    let answered = reply["payload"]["archivedAt"]
        .as_str()
        .expect("the answer carries the instant");

    let record = record_of(&fixture.home, &agent_id);
    assert_eq!(record["archivedAt"], answered, "record = {record}");
    assert_eq!(record["lastStatus"], "idle", "record = {record}");
    assert_eq!(record["requiresAttention"], false, "record = {record}");
    assert_eq!(record["attentionReason"], Value::Null, "record = {record}");
    assert_eq!(
        record["attentionTimestamp"],
        Value::Null,
        "record = {record}"
    );
}

#[tokio::test]
async fn archive_announces_the_removal_to_directory_subscribers() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let mut inbox = Inbox::default();
    let agent_id = create(&mut inbox, &mut ws, &fixture).await;
    subscribe(&mut inbox, &mut ws).await;

    ws.send(json!({ "type": "session", "message": archive_request(&agent_id, "arch-1") }))
        .await;

    let update = inbox.until(&mut ws, "agent_update").await;
    assert_eq!(update["payload"]["kind"], "remove", "update = {update}");
    assert_eq!(
        update["payload"]["agentId"],
        agent_id.as_str(),
        "update = {update}"
    );
}

#[tokio::test]
async fn an_archived_agent_leaves_the_directory_listing() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let mut inbox = Inbox::default();
    let agent_id = create(&mut inbox, &mut ws, &fixture).await;
    assert_eq!(
        listed_agents(&mut inbox, &mut ws).await,
        [agent_id.as_str()]
    );

    let reply = inbox
        .ask(
            &mut ws,
            archive_request(&agent_id, "arch-1"),
            "agent_archived",
        )
        .await;
    assert_eq!(
        reply["payload"]["agentId"],
        agent_id.as_str(),
        "reply = {reply}"
    );

    assert!(
        listed_agents(&mut inbox, &mut ws).await.is_empty(),
        "an archived agent is not in the active directory"
    );
}

#[tokio::test]
async fn archiving_twice_keeps_the_first_instant_and_moves_the_update_forward() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let mut inbox = Inbox::default();
    let agent_id = create(&mut inbox, &mut ws, &fixture).await;

    let first = inbox
        .ask(
            &mut ws,
            archive_request(&agent_id, "arch-1"),
            "agent_archived",
        )
        .await;
    let after_first = record_of(&fixture.home, &agent_id);
    assert_eq!(
        after_first["archivedAt"], first["payload"]["archivedAt"],
        "record = {after_first}"
    );

    // A later second, so the rule under test is the one about keeping the first instant and not
    // about the second-precision tie.
    tokio::time::sleep(Duration::from_millis(1_200)).await;

    let second = inbox
        .ask(
            &mut ws,
            archive_request(&agent_id, "arch-2"),
            "agent_archived",
        )
        .await;
    let after_second = record_of(&fixture.home, &agent_id);
    assert_eq!(
        second["payload"]["archivedAt"], after_first["archivedAt"],
        "re-archiving keeps the original instant: {second}"
    );
    assert_eq!(
        after_second["archivedAt"], after_first["archivedAt"],
        "record = {after_second}"
    );
    assert_ne!(
        after_second["updatedAt"], after_first["updatedAt"],
        "archiving moves the record forward: {after_second}"
    );
}

#[tokio::test]
async fn archiving_a_running_agent_leaves_it_idle_and_out_of_the_directory() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let mut inbox = Inbox::default();
    let agent_id = create(&mut inbox, &mut ws, &fixture).await;

    send_prompt(&mut inbox, &mut ws, &agent_id, "!slow").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let running = record_of(&fixture.home, &agent_id);
    assert_eq!(running["lastStatus"], "running", "record = {running}");

    let reply = inbox
        .ask(
            &mut ws,
            archive_request(&agent_id, "arch-1"),
            "agent_archived",
        )
        .await;
    assert_eq!(
        reply["payload"]["agentId"],
        agent_id.as_str(),
        "reply = {reply}"
    );

    let record = record_of(&fixture.home, &agent_id);
    assert_eq!(record["lastStatus"], "idle", "record = {record}");
    assert!(record["archivedAt"].is_string(), "record = {record}");
    assert!(
        listed_agents(&mut inbox, &mut ws).await.is_empty(),
        "an archived agent is not in the active directory"
    );
}

#[tokio::test]
async fn archiving_an_unknown_agent_is_an_rpc_error() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let mut inbox = Inbox::default();

    let reply = inbox
        .ask(
            &mut ws,
            archive_request("agt_missing", "arch-missing"),
            "rpc_error",
        )
        .await;

    assert_eq!(
        reply["payload"]["requestId"], "arch-missing",
        "reply = {reply}"
    );
    assert_eq!(reply["payload"]["code"], "handler_error", "reply = {reply}");
    assert_eq!(
        reply["payload"]["requestType"], "archive_agent_request",
        "reply = {reply}"
    );
    assert_eq!(
        reply["payload"]["error"], "Request failed: Agent not found: agt_missing",
        "reply = {reply}"
    );
}

#[tokio::test]
async fn delete_removes_the_record_and_answers_with_the_ids() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let mut inbox = Inbox::default();
    let agent_id = create(&mut inbox, &mut ws, &fixture).await;
    assert!(record_file(&fixture.home, &agent_id).is_some());

    let reply = inbox
        .ask(&mut ws, delete_request(&agent_id, "del-1"), "agent_deleted")
        .await;

    assert_eq!(
        reply["payload"]["agentId"],
        agent_id.as_str(),
        "reply = {reply}"
    );
    assert_eq!(reply["payload"]["requestId"], "del-1", "reply = {reply}");
    assert_eq!(
        reply["payload"].as_object().map(serde_json::Map::len),
        Some(2),
        "the notice carries nothing but the ids: {reply}"
    );
    assert!(
        record_file(&fixture.home, &agent_id).is_none(),
        "the record file is gone"
    );
}

#[tokio::test]
async fn delete_announces_the_removal_to_directory_subscribers() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let mut inbox = Inbox::default();
    let agent_id = create(&mut inbox, &mut ws, &fixture).await;
    subscribe(&mut inbox, &mut ws).await;

    ws.send(json!({ "type": "session", "message": delete_request(&agent_id, "del-1") }))
        .await;

    let update = inbox.until(&mut ws, "agent_update").await;
    assert_eq!(update["payload"]["kind"], "remove", "update = {update}");
    assert_eq!(
        update["payload"]["agentId"],
        agent_id.as_str(),
        "update = {update}"
    );
}

#[tokio::test]
async fn a_deleted_agent_leaves_the_directory_listing() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let mut inbox = Inbox::default();
    let agent_id = create(&mut inbox, &mut ws, &fixture).await;

    let reply = inbox
        .ask(&mut ws, delete_request(&agent_id, "del-1"), "agent_deleted")
        .await;
    assert_eq!(
        reply["payload"]["agentId"],
        agent_id.as_str(),
        "reply = {reply}"
    );

    assert!(
        listed_agents(&mut inbox, &mut ws).await.is_empty(),
        "a deleted agent is not in the directory"
    );
}

#[tokio::test]
async fn deleting_a_running_agent_cancels_the_turn_and_removes_the_record() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let mut inbox = Inbox::default();
    let agent_id = create(&mut inbox, &mut ws, &fixture).await;
    watch_timeline(&mut inbox, &mut ws, &agent_id).await;

    send_prompt(&mut inbox, &mut ws, &agent_id, "!slow").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let running = record_of(&fixture.home, &agent_id);
    assert_eq!(running["lastStatus"], "running", "record = {running}");

    ws.send(json!({ "type": "session", "message": delete_request(&agent_id, "del-1") }))
        .await;

    // The cancel lands before the record is removed: without it the turn would outlive the agent.
    let cancelled = inbox.until_stream(&mut ws, "turn_canceled").await;
    assert_eq!(
        cancelled["payload"]["agentId"],
        agent_id.as_str(),
        "event = {cancelled}"
    );
    let reply = inbox.until(&mut ws, "agent_deleted").await;
    assert_eq!(
        reply["payload"]["agentId"],
        agent_id.as_str(),
        "reply = {reply}"
    );
    assert!(record_file(&fixture.home, &agent_id).is_none());

    // A whole poll cycle later nothing wrote the record back.
    tokio::time::sleep(Duration::from_millis(1_400)).await;
    assert!(record_file(&fixture.home, &agent_id).is_none());

    let cancelled = inbox
        .ask(
            &mut ws,
            json!({
                "type": "cancel_agent_request",
                "requestId": "cancel-1",
                "agentId": agent_id
            }),
            "cancel_agent_response",
        )
        .await;
    assert_eq!(
        cancelled["payload"]["agent"],
        Value::Null,
        "reply = {cancelled}"
    );
    assert_eq!(
        cancelled["payload"]["error"],
        format!("Agent not found: {agent_id}"),
        "reply = {cancelled}"
    );
}

#[tokio::test]
async fn delete_leaves_the_provider_transcript_and_every_other_agent_alone() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let mut inbox = Inbox::default();
    let doomed = create(&mut inbox, &mut ws, &fixture).await;
    let sibling = create(&mut inbox, &mut ws, &fixture).await;

    // A finished turn writes a transcript under the provider's own state directory.
    send_prompt(&mut inbox, &mut ws, &doomed, "hello").await;
    inbox.until(&mut ws, "agent_attention_required").await;
    let written = transcripts(&fixture.claude);
    assert!(!written.is_empty(), "the provider wrote a transcript");
    let sibling_record = record_of(&fixture.home, &sibling);

    let reply = inbox
        .ask(&mut ws, delete_request(&doomed, "del-1"), "agent_deleted")
        .await;
    assert_eq!(
        reply["payload"]["agentId"],
        doomed.as_str(),
        "reply = {reply}"
    );

    assert!(record_file(&fixture.home, &doomed).is_none());
    assert_eq!(
        transcripts(&fixture.claude),
        written,
        "the provider's transcripts are not the daemon's to remove"
    );
    assert!(
        Path::new(&fixture.cwd).is_dir(),
        "delete removes no directory"
    );
    assert_eq!(
        record_of(&fixture.home, &sibling),
        sibling_record,
        "another agent's record is untouched"
    );
}

#[tokio::test]
async fn deleting_an_unknown_agent_is_an_rpc_error() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let mut inbox = Inbox::default();

    let reply = inbox
        .ask(
            &mut ws,
            delete_request("agt_missing", "del-missing"),
            "rpc_error",
        )
        .await;

    assert_eq!(
        reply["payload"]["requestId"], "del-missing",
        "reply = {reply}"
    );
    assert_eq!(reply["payload"]["code"], "handler_error", "reply = {reply}");
    assert_eq!(
        reply["payload"]["requestType"], "delete_agent_request",
        "reply = {reply}"
    );
    assert_eq!(
        reply["payload"]["error"], "Request failed: Agent not found: agt_missing",
        "reply = {reply}"
    );
}
