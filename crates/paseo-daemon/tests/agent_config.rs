//! `set_agent_mode_request` and `set_agent_model_request`: what the app changes from the composer.
//!
//! The daemon writes the change to the record and the next turn's `claude` process carries it.
//! These tests launch the fake `claude` (`tests/fixtures/fake_claude.rs`), whose `!args` prompt
//! reports the command line it was started with, so no API call is made.

mod common;

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use paseo_store::PaseoHome;
use serde_json::{json, Value};

use common::{handshake, Harness, Ws};

const PROJECTS: &str = r#"[
  {
    "projectId": "prj_cfg",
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
        "workspaceId": "ws_cfg",
        "projectId": "prj_cfg",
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
    cwd: String,
}

async fn start() -> Fixture {
    let home = Harness::scratch_home();
    let cwd = std::env::temp_dir().join(format!("paseo-config-cwd-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&cwd).expect("create the agent directory");
    let cwd = cwd.to_string_lossy().into_owned();

    let projects = home.projects_path();
    fs::create_dir_all(projects.parent().expect("projects path has a parent"))
        .expect("create the projects directory");
    fs::write(&projects, PROJECTS).expect("write the projects registry");
    fs::write(home.workspaces_path(), workspaces(&cwd)).expect("write the workspaces registry");

    let claude = std::env::temp_dir().join(format!("paseo-claude-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&claude).expect("create the claude directory");

    let binary = PathBuf::from(env!("CARGO_BIN_EXE_fake-claude"));
    let harness = Harness::start_full(home.clone(), None, Some(claude), Some(binary)).await;
    Fixture { harness, home, cwd }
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

/// Creates an idle agent and returns its id.
async fn create(ws: &mut Ws, fixture: &Fixture) -> String {
    let reply = ask(
        ws,
        json!({
            "type": "create_agent_request",
            "requestId": "create-1",
            "workspaceId": "ws_cfg",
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

async fn fetch_agent(ws: &mut Ws, agent_id: &str) -> Value {
    let reply = ask(
        ws,
        json!({ "type": "fetch_agent_request", "requestId": "fa", "agentId": agent_id }),
    )
    .await;
    assert_eq!(reply["type"], "fetch_agent_response", "reply = {reply}");
    reply["payload"]["agent"].clone()
}

async fn subscribe(ws: &mut Ws) {
    ws.send(json!({ "type": "session", "message": {
        "type": "fetch_agents_request",
        "requestId": "sub-1",
        "subscribe": { "subscriptionId": "sub-cfg" }
    } }))
    .await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "fetch_agents_response");
}

async fn next_update(ws: &mut Ws) -> Value {
    let frame = ws.next_json().await;
    assert_eq!(frame["type"], "session", "frame = {frame}");
    assert_eq!(frame["message"]["type"], "agent_update", "frame = {frame}");
    frame["message"]["payload"].clone()
}

/// The record as the daemon wrote it to disk.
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
    let file = find(&fixture.home.agents_path(), &format!("{agent_id}.json"))
        .expect("the agent record exists");
    let text = fs::read_to_string(file).expect("read the record");
    serde_json::from_str(&text).expect("parse the record")
}

async fn set_mode(ws: &mut Ws, agent_id: &str, mode_id: &str) -> Value {
    ask(
        ws,
        json!({
            "type": "set_agent_mode_request",
            "requestId": "mode-1",
            "agentId": agent_id,
            "modeId": mode_id
        }),
    )
    .await
}

#[tokio::test]
async fn set_agent_mode_updates_the_record_and_the_snapshot() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create(&mut ws, &fixture).await;

    let reply = set_mode(&mut ws, &agent_id, "acceptEdits").await;

    assert_eq!(reply["type"], "set_agent_mode_response", "reply = {reply}");
    assert_eq!(reply["payload"]["requestId"], "mode-1");
    assert_eq!(reply["payload"]["agentId"], agent_id.as_str());
    assert_eq!(reply["payload"]["accepted"], true, "reply = {reply}");
    assert_eq!(reply["payload"]["error"], Value::Null, "reply = {reply}");

    let agent = fetch_agent(&mut ws, &agent_id).await;
    assert_eq!(agent["currentModeId"], "acceptEdits", "agent = {agent}");

    let record = record_of(&fixture, &agent_id);
    assert_eq!(record["lastModeId"], "acceptEdits", "record = {record}");
    assert_eq!(
        record["config"]["modeId"], "acceptEdits",
        "record = {record}"
    );
}

#[tokio::test]
async fn set_agent_mode_announces_the_agent_to_directory_subscribers() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create(&mut ws, &fixture).await;
    subscribe(&mut ws).await;

    let reply = set_mode(&mut ws, &agent_id, "plan").await;
    assert_eq!(reply["payload"]["accepted"], true, "reply = {reply}");

    let update = next_update(&mut ws).await;
    assert_eq!(update["kind"], "upsert", "update = {update}");
    let agent = &update["agent"];
    assert_eq!(agent["id"], agent_id.as_str(), "agent = {agent}");
    assert_eq!(agent["currentModeId"], "plan", "agent = {agent}");
}

#[tokio::test]
async fn an_unknown_mode_is_rejected_and_changes_nothing() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create(&mut ws, &fixture).await;

    let reply = set_mode(&mut ws, &agent_id, "definitely-not-a-mode").await;

    assert_eq!(reply["type"], "set_agent_mode_response", "reply = {reply}");
    assert_eq!(reply["payload"]["accepted"], false, "reply = {reply}");
    let error = reply["payload"]["error"].as_str().unwrap_or_default();
    assert!(
        error.contains("Invalid mode 'definitely-not-a-mode'"),
        "reply = {reply}"
    );
    assert!(error.contains("Valid modes"), "reply = {reply}");

    let agent = fetch_agent(&mut ws, &agent_id).await;
    assert_eq!(agent["currentModeId"], "default", "agent = {agent}");
    let record = record_of(&fixture, &agent_id);
    assert_eq!(record["lastModeId"], "default", "record = {record}");
}

#[tokio::test]
async fn set_agent_model_sets_and_clears_the_model() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create(&mut ws, &fixture).await;

    let reply = ask(
        &mut ws,
        json!({
            "type": "set_agent_model_request",
            "requestId": "model-1",
            "agentId": agent_id,
            "modelId": "claude-opus-5-5"
        }),
    )
    .await;
    assert_eq!(reply["type"], "set_agent_model_response", "reply = {reply}");
    assert_eq!(reply["payload"]["requestId"], "model-1");
    assert_eq!(reply["payload"]["accepted"], true, "reply = {reply}");
    assert_eq!(reply["payload"]["error"], Value::Null, "reply = {reply}");

    let agent = fetch_agent(&mut ws, &agent_id).await;
    assert_eq!(agent["model"], "claude-opus-5-5", "agent = {agent}");
    let record = record_of(&fixture, &agent_id);
    assert_eq!(
        record["config"]["model"], "claude-opus-5-5",
        "record = {record}"
    );

    let reply = ask(
        &mut ws,
        json!({
            "type": "set_agent_model_request",
            "requestId": "model-2",
            "agentId": agent_id,
            "modelId": null
        }),
    )
    .await;
    assert_eq!(reply["payload"]["accepted"], true, "reply = {reply}");

    let agent = fetch_agent(&mut ws, &agent_id).await;
    assert_eq!(agent["model"], Value::Null, "agent = {agent}");
    let record = record_of(&fixture, &agent_id);
    assert_eq!(record["config"].get("model"), None, "record = {record}");
}

#[tokio::test]
async fn an_unknown_agent_is_rejected() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;

    let reply = set_mode(&mut ws, "agt_missing", "plan").await;

    assert_eq!(reply["payload"]["accepted"], false, "reply = {reply}");
    let error = reply["payload"]["error"].as_str().unwrap_or_default();
    assert_eq!(error, "Agent not found: agt_missing", "reply = {reply}");
}

#[tokio::test]
async fn the_next_turn_runs_with_the_new_mode_and_model() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create(&mut ws, &fixture).await;

    assert_eq!(
        set_mode(&mut ws, &agent_id, "acceptEdits").await["payload"]["accepted"],
        true
    );
    let reply = ask(
        &mut ws,
        json!({
            "type": "set_agent_model_request",
            "requestId": "model-1",
            "agentId": agent_id,
            "modelId": "claude-opus-5-5"
        }),
    )
    .await;
    assert_eq!(reply["payload"]["accepted"], true, "reply = {reply}");

    let sent = ask(
        &mut ws,
        json!({
            "type": "send_agent_message_request",
            "requestId": "send-1",
            "agentId": agent_id,
            "text": "!args"
        }),
    )
    .await;
    assert_eq!(sent["payload"]["accepted"], true, "reply = {sent}");

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let reply = ask(
            &mut ws,
            json!({ "type": "fetch_agent_timeline_request", "requestId": "tl",
                    "agentId": agent_id, "direction": "tail", "limit": 0 }),
        )
        .await;
        let texts: Vec<String> = reply["payload"]["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .filter(|entry| entry["item"]["type"] == "assistant_message")
            .map(|entry| {
                entry["item"]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string()
            })
            .collect();
        if let Some(args) = texts.iter().find(|text| text.starts_with("args: ")) {
            assert!(
                args.contains("--permission-mode=acceptEdits"),
                "args = {args}"
            );
            assert!(args.contains("--model=claude-opus-5-5"), "args = {args}");
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the turn never answered: {texts:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn claude_agents_advertise_the_modes_the_composer_offers() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create(&mut ws, &fixture).await;

    let agent = fetch_agent(&mut ws, &agent_id).await;
    let modes: Vec<String> = agent["availableModes"]
        .as_array()
        .expect("availableModes")
        .iter()
        .map(|mode| mode["id"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(
        modes,
        vec![
            "plan",
            "default",
            "acceptEdits",
            "auto",
            "bypassPermissions"
        ],
        "agent = {agent}"
    );

    let snapshot = ask(
        &mut ws,
        json!({ "type": "get_providers_snapshot_request", "requestId": "ps-1" }),
    )
    .await;
    let offered: Vec<String> = snapshot["payload"]["entries"][0]["modes"]
        .as_array()
        .expect("modes")
        .iter()
        .map(|mode| mode["id"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(modes, offered, "the two catalogs are one");

    let directory = ask(
        &mut ws,
        json!({ "type": "fetch_agents_request", "requestId": "dir-1" }),
    )
    .await;
    let listed: Vec<String> = directory["payload"]["entries"][0]["agent"]["availableModes"]
        .as_array()
        .expect("availableModes")
        .iter()
        .map(|mode| mode["id"].as_str().unwrap_or_default().to_string())
        .collect();
    assert_eq!(modes, listed, "directory = {directory}");
}

async fn set_thinking(ws: &mut Ws, agent_id: &str, thinking_option_id: Value) -> Value {
    ask(
        ws,
        json!({
            "type": "set_agent_thinking_request",
            "requestId": "think-1",
            "agentId": agent_id,
            "thinkingOptionId": thinking_option_id
        }),
    )
    .await
}

/// Starts a turn and waits for the command line it ran with, the `expected` one of the transcript.
async fn next_turn_args(ws: &mut Ws, agent_id: &str, expected: usize) -> String {
    let sent = ask(
        ws,
        json!({
            "type": "send_agent_message_request",
            "requestId": "send-1",
            "agentId": agent_id,
            "text": "!args"
        }),
    )
    .await;
    assert_eq!(sent["payload"]["accepted"], true, "reply = {sent}");

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let reply = ask(
            ws,
            json!({ "type": "fetch_agent_timeline_request", "requestId": "tl",
                    "agentId": agent_id, "direction": "tail", "limit": 0 }),
        )
        .await;
        let texts: Vec<String> = reply["payload"]["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .filter(|entry| entry["item"]["type"] == "assistant_message")
            .map(|entry| {
                entry["item"]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string()
            })
            .collect();
        let reported: Vec<&str> = texts
            .iter()
            .map(String::as_str)
            .filter(|text| text.starts_with("args: "))
            .collect();
        if let Some(args) = reported.get(expected - 1) {
            return (*args).to_string();
        }
        assert!(
            Instant::now() < deadline,
            "the turn never answered: {texts:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn set_agent_thinking_updates_the_record_and_the_snapshot() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create(&mut ws, &fixture).await;

    let reply = set_thinking(&mut ws, &agent_id, json!("high")).await;

    assert_eq!(
        reply["type"], "set_agent_thinking_response",
        "reply = {reply}"
    );
    assert_eq!(reply["payload"]["requestId"], "think-1");
    assert_eq!(reply["payload"]["agentId"], agent_id.as_str());
    assert_eq!(reply["payload"]["accepted"], true, "reply = {reply}");
    assert_eq!(reply["payload"]["error"], Value::Null, "reply = {reply}");
    assert!(
        reply["payload"].get("notice").is_none(),
        "no turn is running, so there is nothing to defer: {reply}"
    );

    let agent = fetch_agent(&mut ws, &agent_id).await;
    assert_eq!(agent["thinkingOptionId"], "high", "agent = {agent}");
    let record = record_of(&fixture, &agent_id);
    assert_eq!(
        record["config"]["thinkingOptionId"], "high",
        "record = {record}"
    );
}

#[tokio::test]
async fn set_agent_thinking_with_null_clears_the_option() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create(&mut ws, &fixture).await;

    assert_eq!(
        set_thinking(&mut ws, &agent_id, json!("max")).await["payload"]["accepted"],
        true
    );
    let reply = set_thinking(&mut ws, &agent_id, Value::Null).await;
    assert_eq!(reply["payload"]["accepted"], true, "reply = {reply}");
    assert_eq!(reply["payload"]["error"], Value::Null, "reply = {reply}");

    let agent = fetch_agent(&mut ws, &agent_id).await;
    assert_eq!(agent["thinkingOptionId"], Value::Null, "agent = {agent}");
    let record = record_of(&fixture, &agent_id);
    assert_eq!(
        record["config"].get("thinkingOptionId"),
        None,
        "record = {record}"
    );
}

#[tokio::test]
async fn an_unknown_thinking_option_is_rejected_and_changes_nothing() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create(&mut ws, &fixture).await;

    let reply = set_thinking(&mut ws, &agent_id, json!("extreme")).await;

    assert_eq!(
        reply["type"], "set_agent_thinking_response",
        "reply = {reply}"
    );
    assert_eq!(reply["payload"]["accepted"], false, "reply = {reply}");
    assert_eq!(
        reply["payload"]["error"],
        "Invalid thinking option 'extreme' for Claude provider. Valid options: low, medium, high, \
         xhigh, max",
        "reply = {reply}"
    );

    let agent = fetch_agent(&mut ws, &agent_id).await;
    assert_eq!(agent["thinkingOptionId"], Value::Null, "agent = {agent}");
    let record = record_of(&fixture, &agent_id);
    assert_eq!(
        record["config"].get("thinkingOptionId"),
        None,
        "record = {record}"
    );
}

#[tokio::test]
async fn a_thinking_change_during_a_turn_says_it_applies_next_turn() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create(&mut ws, &fixture).await;

    let sent = ask(
        &mut ws,
        json!({
            "type": "send_agent_message_request",
            "requestId": "send-1",
            "agentId": agent_id,
            "text": "!slow"
        }),
    )
    .await;
    assert_eq!(sent["payload"]["accepted"], true, "reply = {sent}");

    let reply = set_thinking(&mut ws, &agent_id, json!("high")).await;
    assert_eq!(reply["payload"]["accepted"], true, "reply = {reply}");
    assert_eq!(
        reply["payload"]["notice"],
        json!({ "type": "warning", "message": "Thinking level applies next turn" }),
        "reply = {reply}"
    );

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
}

#[tokio::test]
async fn the_next_turn_runs_with_the_chosen_effort() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create(&mut ws, &fixture).await;

    assert_eq!(
        set_thinking(&mut ws, &agent_id, json!("high")).await["payload"]["accepted"],
        true
    );

    let args = next_turn_args(&mut ws, &agent_id, 1).await;
    assert!(args.contains("--effort=high"), "args = {args}");

    // A cleared option leaves Claude Code's own default alone.
    assert_eq!(
        set_thinking(&mut ws, &agent_id, Value::Null).await["payload"]["accepted"],
        true
    );
    let args = next_turn_args(&mut ws, &agent_id, 2).await;
    assert!(!args.contains("--effort"), "args = {args}");
}

async fn apply_config(ws: &mut Ws, agent_id: &str, config: Value) -> Value {
    ask(
        ws,
        json!({
            "type": "agent.config.apply.request",
            "requestId": "apply-1",
            "agentId": agent_id,
            "config": config
        }),
    )
    .await
}

#[tokio::test]
async fn a_config_bundle_applies_model_mode_and_thinking_at_once() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create(&mut ws, &fixture).await;

    let reply = apply_config(
        &mut ws,
        &agent_id,
        json!({
            "modelId": "claude-opus-5-5",
            "modeId": "plan",
            "thinkingOptionId": "max"
        }),
    )
    .await;

    assert_eq!(
        reply["type"], "agent.config.apply.response",
        "reply = {reply}"
    );
    assert_eq!(reply["payload"]["requestId"], "apply-1");
    assert_eq!(reply["payload"]["agentId"], agent_id.as_str());
    assert_eq!(reply["payload"]["accepted"], true, "reply = {reply}");
    assert_eq!(reply["payload"]["error"], Value::Null, "reply = {reply}");
    assert!(
        reply["payload"].get("notice").is_none(),
        "no turn is running: {reply}"
    );

    let agent = fetch_agent(&mut ws, &agent_id).await;
    assert_eq!(agent["model"], "claude-opus-5-5", "agent = {agent}");
    assert_eq!(agent["currentModeId"], "plan", "agent = {agent}");
    assert_eq!(agent["thinkingOptionId"], "max", "agent = {agent}");

    let record = record_of(&fixture, &agent_id);
    assert_eq!(
        record["config"]["model"], "claude-opus-5-5",
        "record = {record}"
    );
    assert_eq!(record["lastModeId"], "plan", "record = {record}");
    assert_eq!(record["config"]["modeId"], "plan", "record = {record}");
    assert_eq!(
        record["config"]["thinkingOptionId"], "max",
        "record = {record}"
    );
}

#[tokio::test]
async fn a_bundle_with_a_bad_mode_applies_nothing() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create(&mut ws, &fixture).await;

    // What the agent holds before the refused bundle.
    assert_eq!(
        ask(
            &mut ws,
            json!({ "type": "set_agent_model_request", "requestId": "model-1",
                    "agentId": agent_id, "modelId": "claude-opus-5-5" }),
        )
        .await["payload"]["accepted"],
        true
    );
    assert_eq!(
        set_thinking(&mut ws, &agent_id, json!("low")).await["payload"]["accepted"],
        true
    );

    let reply = apply_config(
        &mut ws,
        &agent_id,
        json!({
            "modelId": "claude-haiku-4-5",
            "modeId": "definitely-not-a-mode",
            "thinkingOptionId": "max"
        }),
    )
    .await;

    assert_eq!(
        reply["type"], "agent.config.apply.response",
        "reply = {reply}"
    );
    assert_eq!(reply["payload"]["accepted"], false, "reply = {reply}");
    let error = reply["payload"]["error"].as_str().unwrap_or_default();
    assert!(
        error.contains("Invalid mode 'definitely-not-a-mode'"),
        "reply = {reply}"
    );

    let agent = fetch_agent(&mut ws, &agent_id).await;
    assert_eq!(agent["model"], "claude-opus-5-5", "agent = {agent}");
    assert_eq!(agent["thinkingOptionId"], "low", "agent = {agent}");
    assert_eq!(agent["currentModeId"], "default", "agent = {agent}");

    let record = record_of(&fixture, &agent_id);
    assert_eq!(
        record["config"]["model"], "claude-opus-5-5",
        "record = {record}"
    );
    assert_eq!(
        record["config"]["thinkingOptionId"], "low",
        "record = {record}"
    );
    assert_eq!(record["lastModeId"], "default", "record = {record}");
}

#[tokio::test]
async fn a_bundle_that_patches_provider_options_is_refused() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create(&mut ws, &fixture).await;

    let reply = apply_config(
        &mut ws,
        &agent_id,
        json!({
            "modelId": "claude-opus-5-5",
            "options": { "temperature": 0.2 }
        }),
    )
    .await;
    assert_eq!(
        reply["type"], "agent.config.apply.response",
        "reply = {reply}"
    );
    assert_eq!(reply["payload"]["accepted"], false, "reply = {reply}");
    assert_eq!(
        reply["payload"]["error"], "Provider options are not supported by this daemon",
        "reply = {reply}"
    );

    let legacy = apply_config(
        &mut ws,
        &agent_id,
        json!({ "featureValues": { "fast_mode": true } }),
    )
    .await;
    assert_eq!(legacy["payload"]["accepted"], false, "reply = {legacy}");
    assert_eq!(
        legacy["payload"]["error"], "Provider options are not supported by this daemon",
        "reply = {legacy}"
    );

    let agent = fetch_agent(&mut ws, &agent_id).await;
    assert_eq!(agent["model"], Value::Null, "agent = {agent}");
    let record = record_of(&fixture, &agent_id);
    assert_eq!(record["config"].get("model"), None, "record = {record}");
}

async fn set_feature(ws: &mut Ws, agent_id: &str, feature_id: &str, value: Value) -> Value {
    ask(
        ws,
        json!({
            "type": "set_agent_feature_request",
            "requestId": "feat-1",
            "agentId": agent_id,
            "featureId": feature_id,
            "value": value
        }),
    )
    .await
}

#[tokio::test]
async fn set_agent_feature_is_answered_with_a_refusal() {
    let fixture = start().await;
    let mut ws = connect(&fixture).await;
    let agent_id = create(&mut ws, &fixture).await;

    let reply = set_feature(&mut ws, &agent_id, "fast_mode", json!(true)).await;

    // An answer, not a failure: the client waits for this message by request id.
    assert_eq!(
        reply["type"], "set_agent_feature_response",
        "reply = {reply}"
    );
    assert_eq!(reply["payload"]["requestId"], "feat-1");
    assert_eq!(reply["payload"]["agentId"], agent_id.as_str());
    assert_eq!(reply["payload"]["accepted"], false, "reply = {reply}");
    assert_eq!(
        reply["payload"]["error"], "Feature 'fast_mode' is not supported by this daemon",
        "reply = {reply}"
    );

    // Nothing was stored: no feature reaches this daemon's records.
    let record = record_of(&fixture, &agent_id);
    assert_eq!(record.get("features"), None, "record = {record}");

    // The agent checks come first, as they do for the rest of the family.
    let missing = set_feature(&mut ws, "agt_missing", "fast_mode", json!(true)).await;
    assert_eq!(missing["payload"]["accepted"], false, "reply = {missing}");
    assert_eq!(
        missing["payload"]["error"], "Agent not found: agt_missing",
        "reply = {missing}"
    );

    // The socket is still served after a refusal.
    let agent = fetch_agent(&mut ws, &agent_id).await;
    assert_eq!(agent["id"], agent_id.as_str(), "agent = {agent}");
}
