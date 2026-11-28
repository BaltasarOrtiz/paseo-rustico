//! Creating a Claude agent, sending it messages and cancelling its turn.
//!
//! The daemon launches the `claude` executable once per turn. These tests launch a fake one
//! (`tests/fixtures/fake_claude.rs`) that speaks the same stream-json lines, so no API call is
//! made and no credentials are involved.

mod common;

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use paseo_store::PaseoHome;
use serde_json::{json, Value};

use common::{handshake, Harness, Ws};

const PROJECTS: &str = r#"[
  {
    "projectId": "prj_run",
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

fn workspaces(cwd: &str) -> String {
    json!([{
        "workspaceId": "ws_run",
        "projectId": "prj_run",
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
    .to_string()
}

struct Fixture {
    harness: Harness,
    home: PaseoHome,
    /// A real directory the agents run in.
    cwd: String,
}

async fn start_with(binary: PathBuf) -> Fixture {
    let home = Harness::scratch_home();
    let cwd = std::env::temp_dir().join(format!("paseo-agent-cwd-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&cwd).expect("create the agent directory");
    let cwd = cwd.to_string_lossy().into_owned();

    let projects = home.projects_path();
    fs::create_dir_all(projects.parent().expect("projects path has a parent"))
        .expect("create the projects directory");
    fs::write(&projects, PROJECTS).expect("write the projects registry");
    fs::write(home.workspaces_path(), workspaces(&cwd)).expect("write the workspaces registry");

    let claude = std::env::temp_dir().join(format!("paseo-claude-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&claude).expect("create the claude directory");

    let harness = Harness::start_full(home.clone(), None, Some(claude), Some(binary)).await;
    Fixture { harness, home, cwd }
}

async fn start() -> Fixture {
    start_with(PathBuf::from(env!("CARGO_BIN_EXE_fake-claude"))).await
}

async fn connect(fixture: &Fixture) -> Ws {
    let mut ws = fixture.harness.connect().await;
    handshake(&mut ws).await;
    ws
}

/// Sends `message` and returns the next answer.
///
/// The attention announcements the daemon pushes to every socket while a turn runs are skipped: an
/// event is not an answer to anything.
async fn ask(ws: &mut Ws, message: Value) -> Value {
    ws.send(json!({ "type": "session", "message": message }))
        .await;
    loop {
        let answer = ws.next_json().await["message"].clone();
        if answer["type"] != "agent_attention_required" {
            return answer;
        }
    }
}

async fn create(ws: &mut Ws, fixture: &Fixture, extra: &Value) -> Value {
    let mut config = json!({ "provider": "claude", "cwd": fixture.cwd });
    let mut message = json!({
        "type": "create_agent_request",
        "requestId": "create-1",
        "workspaceId": "ws_run"
    });
    for (target, source) in [(&mut config, &extra["config"]), (&mut message, extra)] {
        if let (Some(target), Some(source)) = (target.as_object_mut(), source.as_object()) {
            for (key, value) in source {
                if key != "config" {
                    target.insert(key.clone(), value.clone());
                }
            }
        }
    }
    message["config"] = config;
    ask(ws, message).await
}

fn created_agent(reply: &Value) -> Value {
    assert_eq!(reply["type"], "status", "reply = {reply}");
    assert_eq!(
        reply["payload"]["status"], "agent_created",
        "reply = {reply}"
    );
    reply["payload"]["agent"].clone()
}

async fn fetch_agent(ws: &mut Ws, agent_id: &str) -> Value {
    let reply = ask(
        ws,
        json!({ "type": "fetch_agent_request", "requestId": "fa", "agentId": agent_id }),
    )
    .await;
    assert_eq!(reply["type"], "fetch_agent_response", "reply = {reply}");
    reply["payload"]["agent"].clone()
}

/// Polls until the agent reports `status`, returning its snapshot.
async fn wait_for_status(ws: &mut Ws, agent_id: &str, status: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let agent = fetch_agent(ws, agent_id).await;
        if agent["status"] == status {
            return agent;
        }
        assert!(
            Instant::now() < deadline,
            "{agent_id} never reached {status}: {agent}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn send(ws: &mut Ws, agent_id: &str, text: &str, extra: &Value) -> Value {
    let mut message = json!({
        "type": "send_agent_message_request",
        "requestId": "send-1",
        "agentId": agent_id,
        "text": text
    });
    if let (Some(target), Some(source)) = (message.as_object_mut(), extra.as_object()) {
        for (key, value) in source {
            target.insert(key.clone(), value.clone());
        }
    }
    let reply = ask(ws, message).await;
    assert_eq!(
        reply["type"], "send_agent_message_response",
        "reply = {reply}"
    );
    reply["payload"].clone()
}

/// Every text the assistant said in the agent's conversation, oldest first.
async fn assistant_texts(ws: &mut Ws, agent_id: &str) -> Vec<String> {
    let reply = ask(
        ws,
        json!({ "type": "fetch_agent_timeline_request", "requestId": "tl", "agentId": agent_id,
                "direction": "tail", "limit": 0 }),
    )
    .await;
    assert_eq!(
        reply["type"], "fetch_agent_timeline_response",
        "reply = {reply}"
    );
    reply["payload"]["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .filter(|entry| entry["item"]["type"] == "assistant_message")
        .map(|entry| entry["item"]["text"].as_str().expect("text").to_string())
        .collect()
}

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
    let path = find(&fixture.home.agents_path(), &format!("{agent_id}.json"))
        .expect("the agent record must be on disk");
    serde_json::from_str(&fs::read_to_string(path).expect("read the record"))
        .expect("the record is JSON")
}

#[tokio::test]
async fn an_agent_created_without_a_prompt_is_idle_and_stored() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;

    let reply = create(&mut ws, &fixture, &json!({})).await;
    let agent = created_agent(&reply);

    assert_eq!(reply["payload"]["requestId"], "create-1");
    assert_eq!(reply["payload"]["agentId"], agent["id"]);
    assert_eq!(agent["provider"], "claude");
    assert_eq!(agent["status"], "idle");
    assert!(agent["activeTurn"].is_null(), "agent = {agent}");
    assert!(agent["persistence"].is_null(), "agent = {agent}");
    assert_eq!(agent["currentModeId"], "default");
    assert!(agent["title"].is_null(), "agent = {agent}");
    let id = agent["id"].as_str().expect("id");
    assert_eq!(id.len(), 36, "agent ids are UUIDs: {id}");

    let record = record_of(&fixture, id);
    assert_eq!(record["id"], id);
    assert_eq!(record["workspaceId"], "ws_run");
    assert_eq!(record["lastStatus"], "idle");
    assert_eq!(record["lastModeId"], "default");
    assert_eq!(record["config"]["modeId"], "default");
    assert!(record.get("activeTurn").is_none(), "record = {record}");

    // The directory lists it without a restart.
    let listed = ask(
        &mut ws,
        json!({ "type": "fetch_agents_request", "requestId": "list" }),
    )
    .await;
    assert_eq!(listed["payload"]["entries"][0]["agent"]["id"], id);
}

#[tokio::test]
async fn an_initial_prompt_starts_the_first_turn_before_the_answer() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;

    let reply = create(
        &mut ws,
        &fixture,
        &json!({ "initialPrompt": "  hello   there\nsecond line  " }),
    )
    .await;
    let agent = created_agent(&reply);

    assert_eq!(agent["status"], "running");
    assert!(
        agent["activeTurn"]["turnId"]
            .as_str()
            .is_some_and(|turn| !turn.is_empty()),
        "agent = {agent}"
    );
    assert_eq!(agent["title"], "hello there");

    let id = agent["id"].as_str().expect("id");
    let idle = wait_for_status(&mut ws, id, "idle").await;
    assert!(idle["activeTurn"].is_null(), "agent = {idle}");
    // Claude Code reported its session, and the record keeps it.
    let session = idle["persistence"]["sessionId"]
        .as_str()
        .expect("the session is stored once init arrives")
        .to_string();
    assert_eq!(idle["persistence"]["provider"], "claude");
    let record = record_of(&fixture, id);
    assert_eq!(record["persistence"]["sessionId"], session.as_str());
    assert_eq!(record["lastStatus"], "idle");
    assert!(record["lastUserMessageAt"].is_string(), "record = {record}");

    // The conversation the fake wrote is in the timeline.
    let texts = assistant_texts(&mut ws, id).await;
    assert_eq!(texts, vec!["echo: hello   there\nsecond line"]);
}

#[tokio::test]
async fn a_long_prompt_title_is_cut_to_sixty_characters() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;

    let reply = create(
        &mut ws,
        &fixture,
        &json!({ "initialPrompt": "x".repeat(100) }),
    )
    .await;

    let title = created_agent(&reply)["title"]
        .as_str()
        .expect("title")
        .to_string();
    assert_eq!(title.chars().count(), 60);
}

#[tokio::test]
async fn creating_an_agent_that_cannot_run_fails_and_stores_nothing() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;

    let cases = [
        (json!({ "config": { "provider": "codex" } }), "provider"),
        (
            json!({ "config": { "cwd": "/no/such/dir/anywhere" } }),
            "directory",
        ),
        (json!({ "workspaceId": "ws_missing" }), "orkspace"),
        (json!({ "config": { "modeId": "yolo" } }), "mode"),
    ];
    for (extra, expected) in cases {
        let reply = create(&mut ws, &fixture, &extra).await;
        assert_eq!(reply["type"], "status", "reply = {reply}");
        assert_eq!(
            reply["payload"]["status"], "agent_create_failed",
            "{extra}: {reply}"
        );
        assert_eq!(reply["payload"]["requestId"], "create-1");
        let error = reply["payload"]["error"].as_str().expect("error");
        assert!(error.contains(expected), "{extra}: error = {error}");
    }

    let listed = ask(
        &mut ws,
        json!({ "type": "fetch_agents_request", "requestId": "list" }),
    )
    .await;
    assert_eq!(listed["payload"]["entries"], json!([]));
    assert!(
        !fixture.home.agents_path().exists()
            || fs::read_dir(fixture.home.agents_path())
                .map_or(true, |mut dir| dir.next().is_none())
    );
}

#[tokio::test]
async fn creating_an_agent_without_the_claude_executable_fails() {
    let fixture = start_with(PathBuf::from("/definitely/not/a/claude/binary")).await;
    let mut ws = connect(&fixture).await;

    let reply = create(&mut ws, &fixture, &json!({})).await;

    assert_eq!(
        reply["payload"]["status"], "agent_create_failed",
        "reply = {reply}"
    );
    assert!(
        reply["payload"]["error"]
            .as_str()
            .is_some_and(|error| error.contains("claude")),
        "reply = {reply}"
    );
}

#[tokio::test]
async fn a_message_resumes_the_session_and_the_mode_decides_the_flags() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent =
        created_agent(&create(&mut ws, &fixture, &json!({ "initialPrompt": "first" })).await);
    let id = agent["id"].as_str().expect("id").to_string();
    let idle = wait_for_status(&mut ws, &id, "idle").await;
    let session = idle["persistence"]["sessionId"]
        .as_str()
        .expect("session")
        .to_string();

    let accepted = send(&mut ws, &id, "!args", &json!({ "messageId": "m-args" })).await;
    assert_eq!(accepted["accepted"], true, "payload = {accepted}");
    assert!(accepted["error"].is_null());
    wait_for_status(&mut ws, &id, "idle").await;

    let texts = assistant_texts(&mut ws, &id).await;
    assert_eq!(texts.len(), 2, "texts = {texts:?}");
    let args = &texts[1];
    assert!(
        args.contains(&format!("--resume={session}")),
        "args = {args}"
    );
    assert!(args.contains("--permission-mode=default"), "args = {args}");
    assert!(
        args.contains("--output-format=stream-json"),
        "args = {args}"
    );
    assert!(args.contains("--input-format=stream-json"), "args = {args}");
    // Only the bypass mode earns the flag that lifts every permission check.
    assert!(!args.contains("dangerously"), "args = {args}");
}

#[tokio::test]
async fn the_bypass_flag_is_passed_only_for_the_bypass_mode() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent = created_agent(
        &create(
            &mut ws,
            &fixture,
            &json!({ "config": { "modeId": "bypassPermissions", "model": "claude-opus-5-5" },
                     "initialPrompt": "!args" }),
        )
        .await,
    );
    let id = agent["id"].as_str().expect("id").to_string();
    wait_for_status(&mut ws, &id, "idle").await;

    let texts = assistant_texts(&mut ws, &id).await;
    let args = &texts[0];
    assert!(
        args.contains("--permission-mode=bypassPermissions"),
        "args = {args}"
    );
    assert!(
        args.contains("--allow-dangerously-skip-permissions"),
        "args = {args}"
    );
    assert!(args.contains("--model=claude-opus-5-5"), "args = {args}");
}

#[tokio::test]
async fn a_message_id_is_accepted_once() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent = created_agent(&create(&mut ws, &fixture, &json!({})).await);
    let id = agent["id"].as_str().expect("id").to_string();

    let first = send(&mut ws, &id, "once", &json!({ "messageId": "m1" })).await;
    assert_eq!(first["accepted"], true);
    wait_for_status(&mut ws, &id, "idle").await;
    let again = send(&mut ws, &id, "once", &json!({ "messageId": "m1" })).await;
    assert_eq!(again["accepted"], true, "a repeat is acknowledged: {again}");

    tokio::time::sleep(Duration::from_millis(600)).await;
    let agent = fetch_agent(&mut ws, &id).await;
    assert_eq!(agent["status"], "idle", "the repeat must not start a turn");
    assert_eq!(assistant_texts(&mut ws, &id).await, vec!["echo: once"]);
}

#[tokio::test]
async fn an_unknown_agent_does_not_accept_a_message() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;

    let reply = send(&mut ws, "agt_missing", "hello", &json!({})).await;

    assert_eq!(reply["accepted"], false);
    assert!(reply["error"]
        .as_str()
        .is_some_and(|error| error.contains("not found")));
}

#[tokio::test]
async fn a_running_agent_refuses_a_second_message_and_cancel_ends_the_turn() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent = created_agent(&create(&mut ws, &fixture, &json!({})).await);
    let id = agent["id"].as_str().expect("id").to_string();

    let started = send(&mut ws, &id, "!slow", &json!({})).await;
    assert_eq!(started["accepted"], true);
    let running = wait_for_status(&mut ws, &id, "running").await;
    assert!(running["activeTurn"]["turnId"].is_string());

    let refused = send(&mut ws, &id, "second", &json!({})).await;
    assert_eq!(refused["accepted"], false, "payload = {refused}");
    assert!(
        refused["error"]
            .as_str()
            .is_some_and(|error| error.contains("running")),
        "payload = {refused}"
    );

    let cancelled = ask(
        &mut ws,
        json!({ "type": "cancel_agent_request", "requestId": "c1", "agentId": id }),
    )
    .await;
    assert_eq!(
        cancelled["type"], "cancel_agent_response",
        "reply = {cancelled}"
    );
    let payload = &cancelled["payload"];
    assert_eq!(payload["agentId"], id.as_str());
    assert_eq!(payload["agent"]["status"], "idle", "payload = {payload}");
    assert!(payload["agent"]["activeTurn"].is_null());
    assert!(payload.get("error").is_none() || payload["error"].is_null());

    // The agent takes the next message after a cancel.
    let next = send(&mut ws, &id, "after the cancel", &json!({})).await;
    assert_eq!(next["accepted"], true, "payload = {next}");
    wait_for_status(&mut ws, &id, "idle").await;
}

#[tokio::test]
async fn cancelling_an_idle_agent_is_not_an_error() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent = created_agent(&create(&mut ws, &fixture, &json!({})).await);
    let id = agent["id"].as_str().expect("id").to_string();

    let reply = ask(
        &mut ws,
        json!({ "type": "cancel_agent_request", "requestId": "c1", "agentId": id }),
    )
    .await;

    assert_eq!(
        reply["payload"]["agent"]["status"], "idle",
        "reply = {reply}"
    );

    let unknown = ask(
        &mut ws,
        json!({ "type": "cancel_agent_request", "requestId": "c2", "agentId": "agt_missing" }),
    )
    .await;
    assert!(unknown["payload"]["agent"].is_null());
    assert!(unknown["payload"]["error"].is_string());
}

#[tokio::test]
async fn a_failed_turn_leaves_the_agent_in_error_and_it_can_try_again() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent =
        created_agent(&create(&mut ws, &fixture, &json!({ "initialPrompt": "!fail" })).await);
    let id = agent["id"].as_str().expect("id").to_string();

    let failed = wait_for_status(&mut ws, &id, "error").await;
    assert!(failed["activeTurn"].is_null());
    assert_eq!(record_of(&fixture, &id)["lastStatus"], "error");

    let retry = send(&mut ws, &id, "try again", &json!({})).await;
    assert_eq!(
        retry["accepted"], true,
        "an agent in error takes a prompt: {retry}"
    );
    wait_for_status(&mut ws, &id, "idle").await;
}

#[tokio::test]
async fn a_process_that_exits_without_a_result_fails_the_turn() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent =
        created_agent(&create(&mut ws, &fixture, &json!({ "initialPrompt": "!crash" })).await);
    let id = agent["id"].as_str().expect("id").to_string();

    let failed = wait_for_status(&mut ws, &id, "error").await;

    assert!(failed["activeTurn"].is_null(), "agent = {failed}");
}

#[tokio::test]
async fn a_subscribed_socket_hears_the_turn_start_and_end() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent = created_agent(&create(&mut ws, &fixture, &json!({})).await);
    let id = agent["id"].as_str().expect("id").to_string();

    // Subscribe to the directory and to this agent's timeline.
    let listed = ask(
        &mut ws,
        json!({ "type": "fetch_agents_request", "requestId": "list", "subscribe": {} }),
    )
    .await;
    assert_eq!(listed["type"], "fetch_agents_response");
    let sub = ask(
        &mut ws,
        json!({ "type": "agent.timeline.set_subscription.request", "requestId": "s",
                "agentIds": [id] }),
    )
    .await;
    assert_eq!(sub["type"], "agent.timeline.set_subscription.response");

    send(&mut ws, &id, "hello", &json!({})).await;

    // Collect frames until the agent is idle again.
    let mut statuses = Vec::new();
    let mut turn_events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let frame = tokio::time::timeout(Duration::from_secs(5), ws.next_json())
            .await
            .expect("a frame must arrive");
        let message = &frame["message"];
        match message["type"].as_str() {
            Some("agent_update") if message["payload"]["kind"] == "upsert" => {
                let agent = &message["payload"]["agent"];
                statuses.push((
                    agent["status"].as_str().unwrap_or("").to_string(),
                    agent["activeTurn"].is_object(),
                ));
            }
            Some("agent_stream") if message["payload"]["event"]["type"] != "timeline" => {
                let event = &message["payload"]["event"];
                turn_events.push(event["type"].as_str().unwrap_or("").to_string());
                assert!(event["turnId"].is_string(), "event = {event}");
                assert!(
                    message["payload"].get("seq").is_none(),
                    "a turn event is not a timeline row: {message}"
                );
            }
            _ => {}
        }
        if turn_events.contains(&"turn_completed".to_string())
            && statuses.last().is_some_and(|(status, _)| status == "idle")
        {
            break;
        }
    }

    assert_eq!(turn_events, vec!["turn_started", "turn_completed"]);
    assert!(
        statuses.contains(&("running".to_string(), true)),
        "statuses = {statuses:?}"
    );
    assert_eq!(statuses.last(), Some(&("idle".to_string(), false)));
}
