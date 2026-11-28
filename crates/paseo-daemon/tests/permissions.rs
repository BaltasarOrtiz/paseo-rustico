//! Tool permission prompts: Claude Code asks, the app answers.
//!
//! The fake `claude` (`tests/fixtures/fake_claude.rs`) sends the same `can_use_tool` control
//! request the real CLI does and reports what it was answered, so each test reads that report in
//! the conversation.

mod common;

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use common::{handshake, Harness, Ws};

const PROJECTS: &str = r#"[
  {
    "projectId": "prj_perm",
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
    cwd: String,
}

async fn start() -> Fixture {
    let home = Harness::scratch_home();
    let cwd = std::env::temp_dir().join(format!("paseo-perm-cwd-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&cwd).expect("create the agent directory");
    let cwd = cwd.to_string_lossy().into_owned();
    let projects = home.projects_path();
    fs::create_dir_all(projects.parent().expect("projects path has a parent"))
        .expect("create the projects directory");
    fs::write(&projects, PROJECTS).expect("write the projects registry");
    fs::write(
        home.workspaces_path(),
        json!([{
            "workspaceId": "ws_perm", "projectId": "prj_perm", "cwd": cwd,
            "kind": "local_checkout", "displayName": "main", "title": null, "branch": "main",
            "isPaseoOwnedWorktree": false, "createdAt": "2026-11-27T00:00:00Z",
            "updatedAt": "2026-11-27T00:00:00Z", "archivedAt": null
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

/// Reads frames until one is a session message of `wanted`, returning that message.
async fn next_message(ws: &mut Ws, wanted: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < deadline, "no {wanted} arrived");
        let frame = tokio::time::timeout(Duration::from_secs(5), ws.next_json())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {wanted}"));
        let message = frame["message"].clone();
        if message["type"] == wanted {
            return message;
        }
    }
}

/// Reads frames until an `agent_stream` whose event has the type `wanted`.
async fn next_event(ws: &mut Ws, wanted: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < deadline, "no {wanted} event arrived");
        let message = next_message(ws, "agent_stream").await;
        if message["payload"]["event"]["type"] == wanted {
            return message["payload"].clone();
        }
    }
}

async fn request(ws: &mut Ws, message: Value, response_type: &str) -> Value {
    ws.send(json!({ "type": "session", "message": message }))
        .await;
    next_message(ws, response_type).await
}

async fn create_agent(ws: &mut Ws, fixture: &Fixture, mode: &str) -> String {
    let reply = request(
        ws,
        json!({ "type": "create_agent_request", "requestId": "c", "workspaceId": "ws_perm",
                "config": { "provider": "claude", "cwd": fixture.cwd, "modeId": mode } }),
        "status",
    )
    .await;
    assert_eq!(
        reply["payload"]["status"], "agent_created",
        "reply = {reply}"
    );
    reply["payload"]["agentId"]
        .as_str()
        .expect("id")
        .to_string()
}

async fn send_prompt(ws: &mut Ws, agent_id: &str, text: &str) {
    let reply = request(
        ws,
        json!({ "type": "send_agent_message_request", "requestId": "s", "agentId": agent_id,
                "text": text }),
        "send_agent_message_response",
    )
    .await;
    assert_eq!(reply["payload"]["accepted"], true, "reply = {reply}");
}

async fn fetch_agent(ws: &mut Ws, agent_id: &str) -> Value {
    request(
        ws,
        json!({ "type": "fetch_agent_request", "requestId": "fa", "agentId": agent_id }),
        "fetch_agent_response",
    )
    .await["payload"]["agent"]
        .clone()
}

async fn wait_for_status(ws: &mut Ws, agent_id: &str, status: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let agent = fetch_agent(ws, agent_id).await;
        if agent["status"] == status {
            return agent;
        }
        assert!(Instant::now() < deadline, "never {status}: {agent}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn last_assistant_text(ws: &mut Ws, agent_id: &str) -> String {
    let reply = request(
        ws,
        json!({ "type": "fetch_agent_timeline_request", "requestId": "tl", "agentId": agent_id,
                "direction": "tail", "limit": 0 }),
        "fetch_agent_timeline_response",
    )
    .await;
    reply["payload"]["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .rev()
        .find(|entry| entry["item"]["type"] == "assistant_message")
        .and_then(|entry| entry["item"]["text"].as_str())
        .expect("an assistant message")
        .to_string()
}

async fn answer(ws: &mut Ws, agent_id: &str, permission_id: &str, response: Value) {
    ws.send(json!({ "type": "session", "message": {
        "type": "agent_permission_response", "agentId": agent_id,
        "requestId": permission_id, "response": response
    } }))
    .await;
}

/// Starts a turn that asks, waits for the request and returns `(agent id, permission request)`.
async fn ask(ws: &mut Ws, fixture: &Fixture, prompt: &str) -> (String, Value) {
    let agent_id = create_agent(ws, fixture, "default").await;
    send_prompt(ws, &agent_id, prompt).await;
    let message = next_message(ws, "agent_permission_request").await;
    assert_eq!(message["payload"]["agentId"], agent_id.as_str());
    (agent_id, message["payload"]["request"].clone())
}

#[tokio::test]
async fn a_tool_that_asks_reaches_the_app_with_what_it_needs_to_decide() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;

    let (agent_id, permission) = ask(&mut ws, &fixture, "!ask please").await;

    assert!(
        permission["id"]
            .as_str()
            .is_some_and(|id| id.starts_with("permission-") && id.len() > 20),
        "permission = {permission}"
    );
    assert_eq!(permission["provider"], "claude");
    assert_eq!(permission["name"], "Write");
    assert_eq!(permission["kind"], "tool");
    assert_eq!(permission["description"], "probe.txt");
    assert_eq!(
        permission["input"],
        json!({ "file_path": "probe.txt", "content": "hello" })
    );
    assert_eq!(
        permission["detail"],
        json!({ "type": "write", "filePath": "probe.txt", "content": "hello" })
    );
    assert_eq!(
        permission["suggestions"],
        json!([{ "type": "setMode", "mode": "acceptEdits", "destination": "session" }])
    );
    assert_eq!(permission["metadata"], json!({ "toolUseId": "tool-1" }));

    // The agent is held on the question, and says so on every snapshot.
    let agent = fetch_agent(&mut ws, &agent_id).await;
    assert_eq!(agent["status"], "running");
    assert_eq!(agent["pendingPermissions"], json!([permission.clone()]));
    assert_eq!(agent["requiresAttention"], true);
    assert_eq!(agent["attentionReason"], "permission");
}

#[tokio::test]
async fn an_allow_goes_back_to_claude_with_the_original_input_and_resolves_everywhere() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let mut other = connect(&fixture).await;
    let (agent_id, permission) = ask(&mut ws, &fixture, "!ask").await;
    let id = permission["id"].as_str().expect("id").to_string();
    // A socket that never subscribed hears the question too: that is the legacy event feed.
    let heard = next_message(&mut other, "agent_permission_request").await;
    assert_eq!(heard["payload"]["request"]["id"], id.as_str());

    answer(
        &mut ws,
        &agent_id,
        &id,
        json!({ "behavior": "allow", "selectedActionId": "accept" }),
    )
    .await;

    let resolved = next_message(&mut ws, "agent_permission_resolved").await;
    assert_eq!(resolved["payload"]["agentId"], agent_id.as_str());
    assert_eq!(resolved["payload"]["requestId"], id.as_str());
    assert_eq!(
        resolved["payload"]["resolution"],
        json!({ "behavior": "allow", "selectedActionId": "accept" })
    );
    let seen_elsewhere = next_message(&mut other, "agent_permission_resolved").await;
    assert_eq!(seen_elsewhere["payload"]["requestId"], id.as_str());

    let idle = wait_for_status(&mut ws, &agent_id, "idle").await;
    assert_eq!(idle["pendingPermissions"], json!([]));
    let report = last_assistant_text(&mut ws, &agent_id).await;
    assert!(
        report.starts_with("permission: allow request_id=req-1"),
        "report = {report}"
    );
    assert!(
        report.contains("probe.txt"),
        "the original input goes back: {report}"
    );
}

#[tokio::test]
async fn an_allow_can_change_the_input_and_save_what_the_app_suggested() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let (agent_id, permission) = ask(&mut ws, &fixture, "!ask").await;
    let id = permission["id"].as_str().expect("id").to_string();

    answer(
        &mut ws,
        &agent_id,
        &id,
        json!({ "behavior": "allow",
                "updatedInput": { "file_path": "other.txt", "content": "edited" },
                "updatedPermissions": permission["suggestions"].clone() }),
    )
    .await;
    wait_for_status(&mut ws, &agent_id, "idle").await;

    let report = last_assistant_text(&mut ws, &agent_id).await;
    assert!(
        report.contains("other.txt") && report.contains("edited"),
        "report = {report}"
    );
    assert!(
        report.contains("updatedPermissions=[{"),
        "report = {report}"
    );
    assert!(report.contains("acceptEdits"), "report = {report}");
}

#[tokio::test]
async fn a_deny_goes_back_with_its_message_and_defaults_to_a_plain_refusal() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;

    let (agent_id, permission) = ask(&mut ws, &fixture, "!ask").await;
    let id = permission["id"].as_str().expect("id").to_string();
    answer(
        &mut ws,
        &agent_id,
        &id,
        json!({ "behavior": "deny", "message": "no thanks", "interrupt": true }),
    )
    .await;
    wait_for_status(&mut ws, &agent_id, "idle").await;
    assert_eq!(
        last_assistant_text(&mut ws, &agent_id).await,
        "permission: deny request_id=req-1 message=no thanks interrupt=true"
    );

    let (second, permission) = ask(&mut ws, &fixture, "!ask").await;
    let id = permission["id"].as_str().expect("id").to_string();
    answer(&mut ws, &second, &id, json!({ "behavior": "deny" })).await;
    wait_for_status(&mut ws, &second, "idle").await;
    assert_eq!(
        last_assistant_text(&mut ws, &second).await,
        "permission: deny request_id=req-1 message=Denied by user interrupt=false"
    );
}

#[tokio::test]
async fn a_second_answer_and_an_unknown_one_are_ignored() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let (agent_id, permission) = ask(&mut ws, &fixture, "!ask").await;
    let id = permission["id"].as_str().expect("id").to_string();

    answer(
        &mut ws,
        &agent_id,
        "permission-unknown",
        json!({ "behavior": "allow" }),
    )
    .await;
    answer(&mut ws, &agent_id, &id, json!({ "behavior": "allow" })).await;
    answer(&mut ws, &agent_id, &id, json!({ "behavior": "deny" })).await;
    wait_for_status(&mut ws, &agent_id, "idle").await;

    let report = last_assistant_text(&mut ws, &agent_id).await;
    assert!(
        report.starts_with("permission: allow"),
        "the first answer wins: {report}"
    );
}

#[tokio::test]
async fn the_bypass_mode_is_never_asked() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create_agent(&mut ws, &fixture, "bypassPermissions").await;

    send_prompt(&mut ws, &agent_id, "!ask").await;
    wait_for_status(&mut ws, &agent_id, "idle").await;

    assert_eq!(
        last_assistant_text(&mut ws, &agent_id).await,
        "no permission asked"
    );
}

#[tokio::test]
async fn cancelling_a_turn_that_is_waiting_clears_the_question() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let (agent_id, permission) = ask(&mut ws, &fixture, "!askhang").await;
    let id = permission["id"].as_str().expect("id").to_string();

    ws.send(json!({ "type": "session", "message": {
        "type": "cancel_agent_request", "requestId": "c1", "agentId": agent_id
    } }))
    .await;

    let resolved = next_message(&mut ws, "agent_permission_resolved").await;
    assert_eq!(resolved["payload"]["requestId"], id.as_str());
    assert_eq!(resolved["payload"]["resolution"]["behavior"], "deny");
    assert_eq!(
        resolved["payload"]["resolution"]["message"],
        "Permission request canceled"
    );
    let agent = wait_for_status(&mut ws, &agent_id, "idle").await;
    assert_eq!(agent["pendingPermissions"], json!([]));
    assert_eq!(agent["requiresAttention"], false, "agent = {agent}");
}

#[tokio::test]
async fn a_socket_watching_the_agent_also_gets_the_stream_events() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create_agent(&mut ws, &fixture, "default").await;
    let sub = request(
        &mut ws,
        json!({ "type": "agent.timeline.set_subscription.request", "requestId": "sub",
                "agentIds": [agent_id] }),
        "agent.timeline.set_subscription.response",
    )
    .await;
    assert_eq!(sub["payload"]["requestId"], "sub");
    send_prompt(&mut ws, &agent_id, "!ask").await;

    let requested = next_event(&mut ws, "permission_requested").await;
    assert_eq!(requested["agentId"], agent_id.as_str());
    let id = requested["event"]["request"]["id"]
        .as_str()
        .expect("id")
        .to_string();
    assert_eq!(requested["event"]["provider"], "claude");
    assert!(
        requested.get("seq").is_none(),
        "not a timeline row: {requested}"
    );

    answer(&mut ws, &agent_id, &id, json!({ "behavior": "allow" })).await;
    let resolved = next_event(&mut ws, "permission_resolved").await;
    assert_eq!(resolved["event"]["requestId"], id.as_str());
    assert_eq!(
        resolved["event"]["resolution"],
        json!({ "behavior": "allow" })
    );
}

#[tokio::test]
async fn a_plan_reaches_the_app_with_its_actions_and_plan_text() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;

    let (agent_id, permission) = ask(&mut ws, &fixture, "!askplan").await;

    assert_eq!(permission["name"], "ExitPlanMode");
    assert_eq!(permission["kind"], "plan");
    assert_eq!(permission["description"], "ship the plan");
    assert_eq!(permission["input"], json!({ "plan": "add a file" }));
    assert_eq!(
        permission["metadata"],
        json!({ "toolUseId": "tool-1", "planText": "add a file" })
    );
    assert_eq!(
        permission["actions"],
        json!([
            {
                "id": "reject", "label": "Reject", "behavior": "deny",
                "variant": "danger", "intent": "dismiss"
            },
            {
                "id": "implement", "label": "Implement", "behavior": "allow",
                "variant": "primary", "intent": "implement"
            }
        ]),
        "the plan offers exactly two actions: {permission}"
    );
    assert!(
        permission.get("title").is_none(),
        "the app synthesizes the plan title: {permission}"
    );

    let agent = fetch_agent(&mut ws, &agent_id).await;
    assert_eq!(agent["pendingPermissions"], json!([permission.clone()]));
}

#[tokio::test]
async fn a_question_reaches_the_app_with_a_title_and_the_option_labels() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;

    let (_, permission) = ask(&mut ws, &fixture, "!askq").await;

    assert_eq!(permission["name"], "AskUserQuestion");
    assert_eq!(permission["kind"], "question");
    assert_eq!(permission["title"], "Which provider should I use?");
    assert_eq!(permission["description"], "Claude / Codex");
    assert!(
        permission.get("actions").is_none(),
        "the app renders the form instead: {permission}"
    );
    let questions = permission["input"]["questions"]
        .as_array()
        .expect("the questions arrive");
    assert_eq!(questions.len(), 1, "questions = {questions:?}");
    assert_eq!(questions[0]["question"], "Which provider should I use?");
    assert_eq!(questions[0]["header"], "Provider");
    assert_eq!(questions[0]["options"][0]["label"], "Claude");
    assert_eq!(
        questions[0]["allowOther"], true,
        "the app shows its freeform field only for this: {questions:?}"
    );
}

#[tokio::test]
async fn a_question_answer_reaches_claude_keyed_by_the_full_question_text() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let (agent_id, permission) = ask(&mut ws, &fixture, "!askq").await;
    let id = permission["id"].as_str().expect("id").to_string();

    // The form the app shows writes its answers by header, and only for an option it rendered.
    answer(
        &mut ws,
        &agent_id,
        &id,
        json!({ "behavior": "allow", "updatedInput": { "answers": { "Provider": "Claude" } } }),
    )
    .await;
    wait_for_status(&mut ws, &agent_id, "idle").await;

    let report = last_assistant_text(&mut ws, &agent_id).await;
    assert!(
        report.contains(r#""answers":{"Which provider should I use?":"Claude"}"#),
        "the answer is keyed by the full question text: {report}"
    );
    assert!(
        report.contains(r#""header":"Provider""#),
        "the question itself goes back untouched: {report}"
    );
    assert!(
        !report.contains("allowOther"),
        "the app's freeform flag never reaches the tool: {report}"
    );
}

#[tokio::test]
async fn an_answer_that_delivers_nothing_leaves_the_question_answerable() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let (agent_id, permission) = ask(&mut ws, &fixture, "!askq").await;
    let id = permission["id"].as_str().expect("id").to_string();

    answer(
        &mut ws,
        &agent_id,
        &id,
        json!({ "behavior": "allow", "updatedInput": { "answers": {} } }),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let agent = fetch_agent(&mut ws, &agent_id).await;
    assert_eq!(
        agent["status"], "running",
        "the question still holds: {agent}"
    );
    assert_eq!(agent["pendingPermissions"], json!([permission.clone()]));

    // The same request id answers again, so nothing was consumed for nothing.
    answer(
        &mut ws,
        &agent_id,
        &id,
        json!({ "behavior": "allow", "updatedInput": { "answers": { "Which provider should I use?": "Codex" } } }),
    )
    .await;
    wait_for_status(&mut ws, &agent_id, "idle").await;
    let report = last_assistant_text(&mut ws, &agent_id).await;
    assert!(
        report.contains(r#""answers":{"Which provider should I use?":"Codex"}"#),
        "a full-text answer is delivered as it comes: {report}"
    );
}

/// The agent record as the daemon wrote it to disk.
fn record_of(fixture: &Fixture, agent_id: &str) -> Value {
    fn find(dir: &std::path::Path, name: &str) -> Option<PathBuf> {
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
    let file = find(
        &fixture.harness.home.agents_path(),
        &format!("{agent_id}.json"),
    )
    .expect("the agent record exists");
    let text = fs::read_to_string(file).expect("read the record");
    serde_json::from_str(&text).expect("parse the record")
}

#[tokio::test]
async fn an_approved_plan_moves_the_record_and_the_live_turn_to_accept_edits() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create_agent(&mut ws, &fixture, "plan").await;
    send_prompt(&mut ws, &agent_id, "!askplan").await;
    let permission =
        next_message(&mut ws, "agent_permission_request").await["payload"]["request"].clone();
    let id = permission["id"].as_str().expect("id").to_string();

    answer(
        &mut ws,
        &agent_id,
        &id,
        json!({ "behavior": "allow", "selectedActionId": "implement" }),
    )
    .await;
    wait_for_status(&mut ws, &agent_id, "idle").await;

    let report = last_assistant_text(&mut ws, &agent_id).await;
    assert!(
        report.starts_with("permission: allow request_id=req-1"),
        "report = {report}"
    );
    assert!(
        report.contains("control_request=set_permission_mode:acceptEdits"),
        "the live turn was told to leave plan mode: {report}"
    );

    let agent = fetch_agent(&mut ws, &agent_id).await;
    assert_eq!(agent["currentModeId"], "acceptEdits", "agent = {agent}");
    let record = record_of(&fixture, &agent_id);
    assert_eq!(record["lastModeId"], "acceptEdits", "record = {record}");
    assert_eq!(
        record["config"]["modeId"], "acceptEdits",
        "record = {record}"
    );

    // The next turn is launched in the mode the record now holds.
    send_prompt(&mut ws, &agent_id, "!args").await;
    wait_for_status(&mut ws, &agent_id, "idle").await;
    let args = last_assistant_text(&mut ws, &agent_id).await;
    assert!(
        args.contains("--permission-mode=acceptEdits"),
        "args = {args}"
    );
}

#[tokio::test]
async fn a_rejected_plan_leaves_the_mode_alone() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create_agent(&mut ws, &fixture, "plan").await;
    send_prompt(&mut ws, &agent_id, "!askplan").await;
    let permission =
        next_message(&mut ws, "agent_permission_request").await["payload"]["request"].clone();
    let id = permission["id"].as_str().expect("id").to_string();

    answer(
        &mut ws,
        &agent_id,
        &id,
        json!({ "behavior": "deny", "selectedActionId": "reject", "message": "not yet" }),
    )
    .await;
    wait_for_status(&mut ws, &agent_id, "idle").await;

    let report = last_assistant_text(&mut ws, &agent_id).await;
    assert!(
        !report.contains("control_request="),
        "a rejected plan asks for no mode change: {report}"
    );
    let agent = fetch_agent(&mut ws, &agent_id).await;
    assert_eq!(agent["currentModeId"], "plan", "agent = {agent}");
    let record = record_of(&fixture, &agent_id);
    assert_eq!(record["lastModeId"], "plan", "record = {record}");
    assert_eq!(record["config"]["modeId"], "plan", "record = {record}");
}
