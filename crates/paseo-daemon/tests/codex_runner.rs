//! Codex agents end to end: provider snapshot, turns, threads, approvals, MCP and cancel.
//!
//! The daemon launches `fake-codex` instead of a real `codex app-server`, so nothing here talks to
//! the hosted service and no credentials are involved. The fake appends what the daemon sent to the file named
//! by `FAKE_CODEX_CAPTURE`, which is how a test asserts the exact wire content.

mod common;

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use paseo_store::{DaemonConfig, McpConfig, PaseoHome};
use serde_json::{json, Value};
use tokio::sync::Mutex;

use common::{handshake, handshake_with, read_codex_capture, Harness, Ws};

const PROJECTS: &str = r#"[
  {
    "projectId": "prj_codex",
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

/// The fake reads its capture path from the process environment, which every test in this binary
/// shares, so one test at a time runs.
static CAPTURE: Mutex<()> = Mutex::const_new(());

struct Fixture {
    harness: Harness,
    cwd: String,
    capture: PathBuf,
    /// Held until the fixture is dropped, keeping the shared capture environment stable.
    _serialized: tokio::sync::MutexGuard<'static, ()>,
}

impl Fixture {
    /// The captured events of one kind, in order.
    fn events(&self, kind: &str) -> Vec<Value> {
        read_codex_capture(&self.capture)
            .into_iter()
            .filter(|row| row["event"] == kind)
            .collect()
    }

    /// The first captured event of one kind.
    fn first(&self, kind: &str) -> Value {
        self.events(kind)
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("no {kind} event was captured"))
    }
}

async fn start(config: DaemonConfig) -> Fixture {
    start_with_history(config, None).await
}

/// Starts the fixture with the fake's thread history served in one of the two shapes.
async fn start_with_history(config: DaemonConfig, history: Option<&str>) -> Fixture {
    let serialized = CAPTURE.lock().await;
    match history {
        Some("images") => {
            std::env::set_var("FAKE_CODEX_HISTORY_IMAGES", "1");
            std::env::remove_var("FAKE_CODEX_HISTORY_MODE");
            std::env::remove_var("FAKE_CODEX_HISTORY_SUBAGENTS");
        }
        Some("subagents") => {
            std::env::set_var("FAKE_CODEX_HISTORY_SUBAGENTS", "1");
            std::env::remove_var("FAKE_CODEX_HISTORY_MODE");
            std::env::remove_var("FAKE_CODEX_HISTORY_IMAGES");
        }
        Some(mode) => {
            std::env::set_var("FAKE_CODEX_HISTORY_MODE", mode);
            std::env::remove_var("FAKE_CODEX_HISTORY_IMAGES");
            std::env::remove_var("FAKE_CODEX_HISTORY_SUBAGENTS");
        }
        None => {
            std::env::remove_var("FAKE_CODEX_HISTORY_MODE");
            std::env::remove_var("FAKE_CODEX_HISTORY_IMAGES");
            std::env::remove_var("FAKE_CODEX_HISTORY_SUBAGENTS");
        }
    }
    std::env::remove_var("FAKE_CODEX_EMPTY_FORK");
    std::env::remove_var("FAKE_CODEX_HOLD_HISTORY");
    let capture = std::env::temp_dir().join(format!(
        "paseo-codex-capture-{}.jsonl",
        uuid::Uuid::new_v4()
    ));
    std::env::set_var("FAKE_CODEX_CAPTURE", &capture);
    let home = Harness::scratch_home();
    let cwd = std::env::temp_dir().join(format!("paseo-codex-cwd-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&cwd).expect("create the agent directory");
    let cwd = cwd.to_string_lossy().into_owned();
    seed(&home, &cwd);
    let harness = Harness::start_with_codex(
        home,
        PathBuf::from(env!("CARGO_BIN_EXE_fake-codex")),
        config,
    )
    .await;
    Fixture {
        harness,
        cwd,
        capture,
        _serialized: serialized,
    }
}

fn seed(home: &PaseoHome, cwd: &str) {
    let projects = home.projects_path();
    fs::create_dir_all(projects.parent().expect("the projects path has a parent"))
        .expect("create the projects directory");
    fs::write(&projects, PROJECTS).expect("write the projects registry");
    fs::write(home.workspaces_path(), workspaces(cwd)).expect("write the workspaces registry");
}

fn workspaces(cwd: &str) -> String {
    json!([{
        "workspaceId": "ws_codex",
        "projectId": "prj_codex",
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

fn mcp_config() -> DaemonConfig {
    DaemonConfig {
        mcp: McpConfig {
            enabled: true,
            inject_into_agents: true,
        },
        ..DaemonConfig::default()
    }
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
        let message = ws.next_json().await["message"].clone();
        if message["type"] == wanted {
            return message;
        }
    }
}

async fn request(ws: &mut Ws, message: Value, wanted: &str) -> Value {
    ws.send(json!({ "type": "session", "message": message }))
        .await;
    next_message(ws, wanted).await
}

async fn create_codex(ws: &mut Ws, fixture: &Fixture, config: &Value) -> String {
    let mut base = serde_json::Map::new();
    base.insert("provider".to_string(), json!("codex"));
    base.insert("cwd".to_string(), json!(fixture.cwd));
    if let Some(extra) = config.as_object() {
        for (key, value) in extra {
            base.insert(key.clone(), value.clone());
        }
    }
    let reply = request(
        ws,
        json!({
            "type": "create_agent_request",
            "requestId": "create-1",
            "workspaceId": "ws_codex",
            "config": Value::Object(base)
        }),
        "status",
    )
    .await;
    assert_eq!(
        reply["payload"]["status"], "agent_created",
        "reply = {reply}"
    );
    reply["payload"]["agentId"]
        .as_str()
        .expect("an agent id")
        .to_string()
}

async fn subscribe(ws: &mut Ws, agent_id: &str) {
    let reply = request(
        ws,
        json!({
            "type": "agent.timeline.set_subscription.request",
            "requestId": "sub",
            "agentIds": [agent_id]
        }),
        "agent.timeline.set_subscription.response",
    )
    .await;
    assert_eq!(reply["payload"]["agentIds"], json!([agent_id]));
}

async fn send_prompt(ws: &mut Ws, agent_id: &str, text: &str) -> Value {
    request(
        ws,
        json!({
            "type": "send_agent_message_request",
            "requestId": "send-1",
            "agentId": agent_id,
            "text": text
        }),
        "send_agent_message_response",
    )
    .await["payload"]
        .clone()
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

async fn fetch_timeline(ws: &mut Ws, agent_id: &str) -> Value {
    request(
        ws,
        json!({
            "type": "fetch_agent_timeline_request",
            "requestId": "ft",
            "agentId": agent_id
        }),
        "fetch_agent_timeline_response",
    )
    .await["payload"]
        .clone()
}

/// The named row types of a timeline page, in order.
fn row_types(payload: &Value) -> Vec<String> {
    payload["entries"]
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| entry["item"]["type"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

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

/// Every `agent_stream` of this agent up to the event that ends the turn.
async fn collect_until_settled(ws: &mut Ws, agent_id: &str) -> Vec<Value> {
    let mut events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(
            Instant::now() < deadline,
            "the turn never settled: {events:?}"
        );
        let message = ws.next_json().await["message"].clone();
        if message["type"] != "agent_stream" || message["payload"]["agentId"] != agent_id {
            continue;
        }
        let event = message["payload"]["event"].clone();
        let settled = matches!(
            event["type"].as_str(),
            Some("turn_completed" | "turn_failed" | "turn_canceled")
        );
        events.push(event);
        if settled {
            return events;
        }
    }
}

/// The stream events and provider-subagent updates of one turn, up to its settlement.
///
/// The agent stream and the provider-subagent updates travel on separate broadcast channels, so an
/// update sent before the settlement can still be queued behind it; the drain after the settlement
/// keeps the test from sampling a half-delivered turn.
async fn collect_turn(ws: &mut Ws, agent_id: &str) -> (Vec<Value>, Vec<Value>) {
    let mut events = Vec::new();
    let mut updates = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(
            Instant::now() < deadline,
            "the turn never settled: {events:?}"
        );
        let message = ws.next_json().await["message"].clone();
        if absorb(&message, agent_id, &mut events, &mut updates) {
            break;
        }
    }
    while let Some(frame) = ws.try_next_json(Duration::from_millis(300)).await {
        absorb(&frame["message"], agent_id, &mut events, &mut updates);
    }
    (events, updates)
}

/// Folds one frame into what a turn collected; answers whether the turn settled.
fn absorb(
    message: &Value,
    agent_id: &str,
    events: &mut Vec<Value>,
    updates: &mut Vec<Value>,
) -> bool {
    if message["type"] == "agent.provider_subagents.update" {
        updates.push(message["payload"].clone());
        return false;
    }
    if message["type"] != "agent_stream" || message["payload"]["agentId"] != agent_id {
        return false;
    }
    let event = message["payload"]["event"].clone();
    let settled = matches!(
        event["type"].as_str(),
        Some("turn_completed" | "turn_failed" | "turn_canceled")
    );
    events.push(event);
    settled
}

/// The last descriptor the capable socket heard about one child.
fn last_upsert(updates: &[Value], id: &str) -> Value {
    updates
        .iter()
        .rev()
        .find(|update| update["kind"] == "upsert" && update["subagent"]["id"] == id)
        .map_or_else(
            || panic!("no upsert for {id}: {updates:?}"),
            |update| update["subagent"].clone(),
        )
}

/// Proves a socket that never advertised the capability hears no provider-subagent update.
///
/// The turn itself is the positive control: the socket must see it settle, so a silent socket
/// cannot pass the test by having stopped reading.
async fn assert_no_provider_updates(ws: &mut Ws, agent_id: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(
            Instant::now() < deadline,
            "the plain socket never saw the turn settle"
        );
        let message = ws.next_json().await["message"].clone();
        assert_ne!(
            message["type"], "agent.provider_subagents.update",
            "the plain socket heard a provider subagent update: {message}"
        );
        let settled = message["type"] == "agent_stream"
            && message["payload"]["agentId"] == agent_id
            && matches!(
                message["payload"]["event"]["type"].as_str(),
                Some("turn_completed" | "turn_failed" | "turn_canceled")
            );
        if settled {
            break;
        }
    }
    // Anything pushed before the settlement but still queued up must be seen too.
    while let Some(frame) = ws.try_next_json(Duration::from_millis(300)).await {
        assert_ne!(
            frame["message"]["type"], "agent.provider_subagents.update",
            "the plain socket heard a provider subagent update: {frame}"
        );
    }
}

fn assistant_text(events: &[Value]) -> String {
    events
        .iter()
        .filter(|event| event["type"] == "timeline" && event["item"]["type"] == "assistant_message")
        .filter_map(|event| event["item"]["text"].as_str())
        .collect()
}

async fn answer(ws: &mut Ws, agent_id: &str, permission_id: &str, response: Value) {
    ws.send(json!({ "type": "session", "message": {
        "type": "agent_permission_response",
        "agentId": agent_id,
        "requestId": permission_id,
        "response": response
    } }))
    .await;
}

#[tokio::test]
async fn the_snapshot_serves_the_codex_models_from_model_list() {
    let fixture = start(DaemonConfig::default()).await;
    let mut ws = connect(&fixture).await;

    let reply = request(
        &mut ws,
        json!({ "type": "get_providers_snapshot_request", "requestId": "ps-1" }),
        "get_providers_snapshot_response",
    )
    .await;

    let codex = &reply["payload"]["entries"][1];
    assert_eq!(codex["provider"], "codex");
    assert_eq!(codex["status"], "ready", "codex = {codex}");
    assert_eq!(codex["defaultModeId"], "auto-review");
    let model = &codex["models"][0];
    assert_eq!(model["id"], "gpt-5.4");
    assert_eq!(model["label"], "GPT-5.4");
    assert_eq!(model["isDefault"], true);
    assert_eq!(model["defaultThinkingOptionId"], "high");
    let thinking: Vec<&str> = model["thinkingOptions"]
        .as_array()
        .expect("thinking options")
        .iter()
        .map(|option| option["id"].as_str().expect("an option id"))
        .collect();
    assert_eq!(thinking, ["low", "high"]);
}

#[tokio::test]
async fn a_codex_turn_streams_text_and_persists_the_thread() {
    let fixture = start(DaemonConfig::default()).await;
    let mut ws = connect(&fixture).await;
    let agent_id = create_codex(
        &mut ws,
        &fixture,
        &json!({ "model": "gpt-5.4", "thinkingOptionId": "high" }),
    )
    .await;
    subscribe(&mut ws, &agent_id).await;

    let accepted = send_prompt(&mut ws, &agent_id, "hello codex").await;
    assert_eq!(accepted["accepted"], true, "payload = {accepted}");
    let events = collect_until_settled(&mut ws, &agent_id).await;

    let started = events
        .iter()
        .find(|event| event["type"] == "turn_started")
        .expect("a turn_started event");
    assert_eq!(started["provider"], "codex");
    assert_eq!(assistant_text(&events), "Hello world");
    let completed = events
        .iter()
        .find(|event| event["type"] == "turn_completed")
        .expect("a completed turn");
    assert_eq!(completed["provider"], "codex");

    let idle = wait_for_status(&mut ws, &agent_id, "idle").await;
    assert!(idle["activeTurn"].is_null(), "agent = {idle}");
    assert_eq!(idle["persistence"]["provider"], "codex");
    assert_eq!(idle["persistence"]["sessionId"], "thread-1");

    let turn_start = fixture.first("turn_start");
    assert_eq!(turn_start["params"]["threadId"], "thread-1");
    assert_eq!(turn_start["params"]["model"], "gpt-5.4");
    assert_eq!(turn_start["params"]["effort"], "high");
}

#[tokio::test]
async fn a_second_prompt_reuses_the_thread() {
    let fixture = start(DaemonConfig::default()).await;
    let mut ws = connect(&fixture).await;
    let agent_id = create_codex(&mut ws, &fixture, &json!({})).await;

    send_prompt(&mut ws, &agent_id, "first").await;
    wait_for_status(&mut ws, &agent_id, "idle").await;
    send_prompt(&mut ws, &agent_id, "second").await;
    wait_for_status(&mut ws, &agent_id, "idle").await;

    assert_eq!(
        fixture.events("thread_start").len(),
        1,
        "the thread is started once and reused"
    );
    assert_eq!(fixture.events("turn_start").len(), 2);
}

#[tokio::test]
async fn a_command_approval_round_trips_and_the_turn_completes() {
    let fixture = start(DaemonConfig::default()).await;
    let mut ws = connect(&fixture).await;
    let agent_id = create_codex(&mut ws, &fixture, &json!({})).await;

    send_prompt(&mut ws, &agent_id, "!approve please").await;

    let message = next_message(&mut ws, "agent_permission_request").await;
    assert_eq!(message["payload"]["agentId"], agent_id.as_str());
    let permission = &message["payload"]["request"];
    assert_eq!(permission["provider"], "codex");
    assert_eq!(permission["name"], "CodexBash");
    assert_eq!(permission["kind"], "tool");
    assert_eq!(permission["input"]["command"], "rm -rf build");
    assert_eq!(permission["description"], "clear the build directory");
    let permission_id = permission["id"]
        .as_str()
        .expect("a permission id")
        .to_string();

    answer(
        &mut ws,
        &agent_id,
        &permission_id,
        json!({ "behavior": "allow" }),
    )
    .await;
    let idle = wait_for_status(&mut ws, &agent_id, "idle").await;
    assert!(idle["activeTurn"].is_null(), "agent = {idle}");

    let decisions = fixture.events("decision");
    assert_eq!(decisions.len(), 1, "decisions = {decisions:?}");
    assert_eq!(decisions[0]["result"], json!({ "decision": "accept" }));
}

#[tokio::test]
async fn mcp_injection_carries_the_server_and_preapproval_without_the_token_in_argv() {
    let fixture = start(mcp_config()).await;
    let mut ws = connect(&fixture).await;
    let agent_id = create_codex(
        &mut ws,
        &fixture,
        &json!({
            "modeId": "auto",
            "toolPolicy": {
                "preapproved": [
                    { "kind": "mcp", "server": "paseo", "tool": "list_workspaces" }
                ]
            }
        }),
    )
    .await;
    send_prompt(&mut ws, &agent_id, "hello").await;
    wait_for_status(&mut ws, &agent_id, "idle").await;

    let start = fixture.first("thread_start");
    let params = &start["params"];
    assert_eq!(params["approvalPolicy"], "on-request");
    let server = &params["config"]["mcp_servers"]["paseo"];
    let url = server["url"].as_str().expect("an injected url");
    assert!(
        url.contains(&format!("/mcp/agents?callerAgentId={agent_id}")),
        "url = {url}"
    );
    let authorization = server["http_headers"]["Authorization"]
        .as_str()
        .expect("a bearer header");
    let token = authorization
        .strip_prefix("Bearer ")
        .expect("a bearer token");
    assert_eq!(server["enabled_tools"], json!(["list_workspaces"]));
    assert_eq!(server["default_tools_approval_mode"], "prompt");
    assert_eq!(
        server["tools"]["list_workspaces"]["approval_mode"],
        "approve"
    );

    let argv = fixture.events("argv");
    assert_eq!(argv.len(), 1, "one child, one argv: {argv:?}");
    assert_eq!(argv[0]["args"], json!(["app-server"]));
    assert!(
        !argv[0].to_string().contains(token),
        "the capability token must never reach argv: {}",
        argv[0]
    );
}

#[tokio::test]
async fn cancel_interrupts_the_turn_and_settles_it_canceled() {
    let fixture = start(DaemonConfig::default()).await;
    let mut ws = connect(&fixture).await;
    let agent_id = create_codex(&mut ws, &fixture, &json!({})).await;
    subscribe(&mut ws, &agent_id).await;
    send_prompt(&mut ws, &agent_id, "!slow").await;
    wait_for_status(&mut ws, &agent_id, "running").await;
    // A cancel that lands during thread setup closes the child before the turn exists, so the
    // interrupt assertion below only means something once the child has accepted the turn.
    let accepted = Instant::now() + Duration::from_secs(10);
    while fixture.events("turn_start").is_empty() {
        assert!(Instant::now() < accepted, "the turn was never accepted");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    ws.send(json!({ "type": "session", "message": {
        "type": "cancel_agent_request", "requestId": "c1", "agentId": agent_id
    } }))
    .await;

    let mut events: Vec<Value> = Vec::new();
    let mut answered = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !(answered && events.iter().any(|event| event["type"] == "turn_canceled")) {
        assert!(
            Instant::now() < deadline,
            "the cancel never settled: {events:?}"
        );
        let message = ws.next_json().await["message"].clone();
        match message["type"].as_str() {
            Some("cancel_agent_response") => {
                assert_eq!(message["payload"]["agent"]["status"], "idle");
                answered = true;
            }
            Some("agent_stream") => events.push(message["payload"]["event"].clone()),
            _ => {}
        }
    }

    let interrupt = fixture.first("interrupt");
    assert_eq!(interrupt["params"]["threadId"], "thread-1");
    assert_eq!(interrupt["params"]["turnId"], "turn-1");
}

#[tokio::test]
async fn a_codex_thread_serves_its_history_rows() {
    let fixture = start(DaemonConfig::default()).await;
    let mut ws = connect(&fixture).await;
    let agent_id = create_codex(&mut ws, &fixture, &json!({})).await;
    subscribe(&mut ws, &agent_id).await;
    send_prompt(&mut ws, &agent_id, "a prompt").await;
    collect_until_settled(&mut ws, &agent_id).await;

    let payload = fetch_timeline(&mut ws, &agent_id).await;
    assert_eq!(payload["agentId"], json!(agent_id));
    assert_eq!(
        row_types(&payload),
        vec![
            "user_message",
            "reasoning",
            "tool_call",
            "assistant_message"
        ],
        "payload = {payload}"
    );
    let entries = payload["entries"].as_array().expect("entries");
    assert_eq!(entries[0]["item"]["text"], "first prompt");
    assert_eq!(entries[0]["provider"], "codex");
    assert_eq!(entries[1]["item"]["text"], "thinking");
    assert_eq!(entries[2]["item"]["name"], "shell");
    assert_eq!(entries[2]["item"]["callId"], "call-h1");
    assert_eq!(entries[3]["item"]["text"], "first answer");
    assert_eq!(entries[3]["item"]["messageId"], "msg-h1");
    let seqs: Vec<u64> = entries
        .iter()
        .filter_map(|entry| entry["seqStart"].as_u64())
        .collect();
    assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]), "{seqs:?}");
    let probes = fixture.events("thread_read");
    assert_eq!(
        probes[0]["params"]["includeTurns"], false,
        "probes = {probes:?}"
    );
    assert!(
        probes
            .iter()
            .any(|row| row["params"]["includeTurns"] == true),
        "probes = {probes:?}"
    );
}

#[tokio::test]
async fn a_paginated_codex_thread_is_read_page_by_page() {
    let fixture = start_with_history(DaemonConfig::default(), Some("paginated")).await;
    let mut ws = connect(&fixture).await;
    let agent_id = create_codex(&mut ws, &fixture, &json!({})).await;
    subscribe(&mut ws, &agent_id).await;
    send_prompt(&mut ws, &agent_id, "a prompt").await;
    collect_until_settled(&mut ws, &agent_id).await;

    let payload = fetch_timeline(&mut ws, &agent_id).await;
    assert_eq!(
        row_types(&payload),
        vec![
            "user_message",
            "reasoning",
            "tool_call",
            "assistant_message"
        ],
        "payload = {payload}"
    );
    let pages = fixture.events("thread_items_list");
    assert_eq!(pages.len(), 2, "pages = {pages:?}");
    assert_eq!(pages[0]["params"]["sortDirection"], "asc");
    assert_eq!(pages[0]["params"]["limit"], 100);
    assert!(pages[0]["params"].get("cursor").is_none());
    assert_eq!(pages[1]["params"]["cursor"], "page-2");
    let probe = fixture.first("thread_read");
    assert_eq!(probe["params"]["includeTurns"], false);
}

#[tokio::test]
async fn a_compaction_is_shown_once_for_both_channels() {
    let fixture = start(DaemonConfig::default()).await;
    let mut ws = connect(&fixture).await;
    let agent_id = create_codex(&mut ws, &fixture, &json!({})).await;
    subscribe(&mut ws, &agent_id).await;
    send_prompt(&mut ws, &agent_id, "!compact").await;

    let events = collect_until_settled(&mut ws, &agent_id).await;
    let compactions: Vec<&Value> = events
        .iter()
        .filter(|event| event["type"] == "timeline" && event["item"]["type"] == "compaction")
        .collect();
    assert_eq!(compactions.len(), 1, "events = {events:?}");
    assert_eq!(compactions[0]["item"]["status"], "completed");
}

#[tokio::test]
async fn a_notification_row_reaches_only_a_capable_socket() {
    use common::Ws as Socket;

    let fixture = start(DaemonConfig::default()).await;
    let mut legacy: Socket = fixture.harness.connect().await;
    handshake(&mut legacy).await;
    let mut modern = fixture.harness.connect().await;
    modern
        .send(json!({
            "type": "hello",
            "clientId": "it-notifications",
            "clientType": "cli",
            "protocolVersion": 1,
            "capabilities": { "timeline_notifications": true }
        }))
        .await;
    assert_eq!(
        modern.next_json().await["message"]["payload"]["status"],
        "server_info"
    );

    let agent_id = create_codex(&mut legacy, &fixture, &json!({})).await;
    subscribe(&mut legacy, &agent_id).await;
    subscribe(&mut modern, &agent_id).await;

    send_prompt(&mut legacy, &agent_id, "!warn").await;

    let capable = collect_until_settled(&mut modern, &agent_id).await;
    assert!(
        capable.iter().any(|event| event["type"] == "timeline"
            && event["item"]["type"] == "notification"
            && event["item"]["message"] == "careful"),
        "events = {capable:?}"
    );

    let plain = collect_until_settled(&mut legacy, &agent_id).await;
    assert!(
        !plain
            .iter()
            .any(|event| event["type"] == "timeline" && event["item"]["type"] == "notification"),
        "events = {plain:?}"
    );
}

#[tokio::test]
async fn archiving_a_codex_agent_archives_its_thread_and_a_later_turn_restores_it() {
    let fixture = start(DaemonConfig::default()).await;
    let mut ws = connect(&fixture).await;
    let agent_id = create_codex(&mut ws, &fixture, &json!({})).await;
    subscribe(&mut ws, &agent_id).await;
    send_prompt(&mut ws, &agent_id, "a prompt").await;
    collect_until_settled(&mut ws, &agent_id).await;

    let archived = request(
        &mut ws,
        json!({ "type": "archive_agent_request", "requestId": "arch", "agentId": agent_id }),
        "agent_archived",
    )
    .await;
    assert_eq!(archived["payload"]["agentId"], json!(agent_id));

    let archive = fixture.first("thread_archive");
    assert_eq!(archive["method"], "thread/archive", "archive = {archive}");
    assert_eq!(archive["params"]["threadId"], "thread-1");

    // The archived thread refuses a resume, so the daemon restores it and tries again.
    send_prompt(&mut ws, &agent_id, "another prompt").await;
    let events = collect_until_settled(&mut ws, &agent_id).await;
    assert!(
        events.iter().any(|event| event["type"] == "turn_completed"),
        "events = {events:?}"
    );
    let calls: Vec<String> = fixture
        .events("thread_archive")
        .iter()
        .filter_map(|row| row["method"].as_str().map(str::to_string))
        .collect();
    assert_eq!(
        calls,
        vec!["thread/archive".to_string(), "thread/unarchive".to_string()],
        "calls = {calls:?}"
    );
    assert_eq!(
        fixture.events("thread_start").len(),
        1,
        "the stored thread is reused, never restarted"
    );
}

#[tokio::test]
async fn a_conversation_rewind_forks_before_the_target_turn_and_adopts_the_fork() {
    let fixture = start(DaemonConfig::default()).await;
    let mut ws = connect(&fixture).await;
    let agent_id = create_codex(&mut ws, &fixture, &json!({})).await;
    subscribe(&mut ws, &agent_id).await;
    send_prompt(&mut ws, &agent_id, "a prompt").await;
    collect_until_settled(&mut ws, &agent_id).await;
    let before = fetch_timeline(&mut ws, &agent_id).await;
    assert_eq!(row_types(&before).len(), 4, "before = {before}");

    let reply = request(
        &mut ws,
        json!({
            "type": "agent.rewind.request",
            "requestId": "rw",
            "agentId": agent_id,
            "messageId": "user-h1",
            "mode": "conversation"
        }),
        "agent.rewind.response",
    )
    .await;
    assert_eq!(reply["payload"]["ok"], true, "reply = {reply}");
    assert!(reply["payload"]["error"].is_null());

    let fork = fixture.first("thread_fork");
    assert_eq!(fork["params"]["threadId"], "thread-1", "fork = {fork}");
    assert_eq!(fork["params"]["beforeTurnId"], "turn-h1");
    assert_eq!(fork["params"]["excludeTurns"], true);
    assert_eq!(fork["params"]["persistExtendedHistory"], true);
    assert_eq!(fork["params"]["cwd"], fixture.cwd);

    let agent = fetch_agent(&mut ws, &agent_id).await;
    assert_eq!(
        agent["persistence"]["sessionId"], "thread-2",
        "agent = {agent}"
    );
    assert_eq!(agent["capabilities"]["supportsRewindConversation"], true);

    let after = fetch_timeline(&mut ws, &agent_id).await;
    assert_ne!(after["epoch"], before["epoch"], "the timeline was replaced");
    assert_eq!(row_types(&after), vec!["user_message", "reasoning"]);
}

#[tokio::test]
async fn a_files_rewind_is_refused_on_codex() {
    let fixture = start(DaemonConfig::default()).await;
    let mut ws = connect(&fixture).await;
    let agent_id = create_codex(&mut ws, &fixture, &json!({})).await;
    subscribe(&mut ws, &agent_id).await;
    send_prompt(&mut ws, &agent_id, "a prompt").await;
    collect_until_settled(&mut ws, &agent_id).await;

    let reply = request(
        &mut ws,
        json!({
            "type": "agent.rewind.request",
            "requestId": "rw",
            "agentId": agent_id,
            "messageId": "user-h1",
            "mode": "files"
        }),
        "agent.rewind.response",
    )
    .await;
    assert_eq!(reply["payload"]["ok"], false, "reply = {reply}");
    assert_eq!(
        reply["payload"]["error"],
        "Rewind mode files is not supported"
    );
    assert_eq!(
        fixture.events("thread_fork"),
        Vec::<Value>::new(),
        "a refused rewind never forks"
    );
}

#[tokio::test]
async fn rewinding_to_the_first_message_replaces_the_timeline_with_an_empty_one() {
    let fixture = start(DaemonConfig::default()).await;
    // The forked thread of this test legitimately holds no rows.
    std::env::set_var("FAKE_CODEX_EMPTY_FORK", "1");
    let mut ws = connect(&fixture).await;
    let agent_id = create_codex(&mut ws, &fixture, &json!({})).await;
    subscribe(&mut ws, &agent_id).await;
    send_prompt(&mut ws, &agent_id, "a prompt").await;
    collect_until_settled(&mut ws, &agent_id).await;
    let before = fetch_timeline(&mut ws, &agent_id).await;
    assert_eq!(row_types(&before).len(), 4, "before = {before}");

    let reply = request(
        &mut ws,
        json!({
            "type": "agent.rewind.request",
            "requestId": "rw",
            "agentId": agent_id,
            "messageId": "user-h1",
            "mode": "conversation"
        }),
        "agent.rewind.response",
    )
    .await;
    assert_eq!(reply["payload"]["ok"], true, "reply = {reply}");

    let after = fetch_timeline(&mut ws, &agent_id).await;
    assert_ne!(
        after["epoch"], before["epoch"],
        "the empty reading replaced it"
    );
    assert_eq!(row_types(&after), Vec::<String>::new(), "after = {after}");

    // The empty reading is cached: a second fetch must not mint another epoch.
    let again = fetch_timeline(&mut ws, &agent_id).await;
    assert_eq!(again["epoch"], after["epoch"]);
}

/// The socket must keep answering while a provider history read is in flight.
///
/// The fake holds the legacy thread body until the test writes `release`, so the only way the status
/// request is answered first is that the read runs off the socket's own task.
#[tokio::test]
async fn a_slow_history_read_does_not_hold_the_socket() {
    let fixture = start(DaemonConfig::default()).await;
    let gate = std::env::temp_dir().join(format!("paseo-hold-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&gate).expect("create the hold directory");
    // The fake reads this when it starts, so it must be set before the child is launched.
    std::env::set_var("FAKE_CODEX_HOLD_HISTORY", &gate);

    let mut ws = connect(&fixture).await;
    let agent_id = create_codex(&mut ws, &fixture, &json!({})).await;
    subscribe(&mut ws, &agent_id).await;
    send_prompt(&mut ws, &agent_id, "a prompt").await;
    collect_until_settled(&mut ws, &agent_id).await;

    // Arm the hold only now, so the subscription's own read went through untouched.
    fs::write(gate.join("arm"), b"1").expect("arm the hold");

    ws.send(json!({ "type": "session", "message": {
        "type": "fetch_agent_timeline_request",
        "requestId": "timeline-slow",
        "agentId": agent_id,
    }}))
    .await;
    // Polling the socket flushes the frame. Other pushes may arrive; the fetch must not.
    let deadline = Instant::now() + Duration::from_millis(150);
    while let Some(frame) = ws.try_next_json(Duration::from_millis(50)).await {
        assert_ne!(
            frame["message"]["type"].as_str(),
            Some("fetch_agent_timeline_response"),
            "the held fetch answered anyway: {frame}"
        );
        assert!(
            Instant::now() < deadline,
            "still receiving frames after the flush"
        );
    }
    wait_for_hold(&gate);

    ws.send(json!({ "type": "session", "message": {
        "type": "daemon.get_status.request",
        "requestId": "status-during-fetch"
    }}))
    .await;

    let mut answered = false;
    for _ in 0..30 {
        let frame = ws.next_json().await;
        match frame["message"]["type"].as_str() {
            Some("daemon.get_status.response") => {
                assert_eq!(
                    frame["message"]["payload"]["requestId"],
                    "status-during-fetch"
                );
                answered = true;
                break;
            }
            Some("fetch_agent_timeline_response") => {
                panic!("the socket answered the held fetch first: {frame}")
            }
            _ => {}
        }
    }
    assert!(
        answered,
        "the socket never answered while the provider read was held"
    );

    fs::write(gate.join("release"), b"1").expect("release the read");
    let mut timeline = None;
    for _ in 0..30 {
        let frame = ws.next_json().await;
        if frame["message"]["type"] == "fetch_agent_timeline_response" {
            timeline = Some(frame);
            break;
        }
    }
    let timeline = timeline.expect("the held fetch answers after the release");
    assert_eq!(timeline["message"]["payload"]["requestId"], "timeline-slow");
    std::env::remove_var("FAKE_CODEX_HOLD_HISTORY");
    let _ = fs::remove_dir_all(&gate);
}

/// Waits until the fake says it entered the held read.
fn wait_for_hold(gate: &std::path::Path) {
    let started = gate.join("started");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !started.exists() {
        assert!(
            Instant::now() < deadline,
            "the fake never started the held read"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[tokio::test]
async fn an_image_item_completes_into_a_markdown_row() {
    let fixture = start(DaemonConfig::default()).await;
    let mut ws = connect(&fixture).await;
    let agent_id = create_codex(&mut ws, &fixture, &json!({})).await;
    subscribe(&mut ws, &agent_id).await;
    send_prompt(&mut ws, &agent_id, "!image").await;
    let events = collect_until_settled(&mut ws, &agent_id).await;

    let image = events
        .iter()
        .find(|event| event["type"] == "timeline" && event["item"]["type"] == "assistant_message")
        .unwrap_or_else(|| panic!("no image row arrived: {events:?}"));
    assert_eq!(
        image["item"]["text"], "\n\n![Image](file:///tmp/paseo%20image.png)\n\n",
        "events = {events:?}"
    );
}

#[tokio::test]
async fn a_codex_thread_history_serves_image_rows() {
    let fixture = start_with_history(DaemonConfig::default(), Some("images")).await;
    let mut ws = connect(&fixture).await;
    let agent_id = create_codex(&mut ws, &fixture, &json!({})).await;
    subscribe(&mut ws, &agent_id).await;
    send_prompt(&mut ws, &agent_id, "a prompt").await;
    collect_until_settled(&mut ws, &agent_id).await;

    let payload = fetch_timeline(&mut ws, &agent_id).await;
    // Both rows are standalone markdown paragraphs, and adjacent ones merge into one text
    // (`provider-image-output.ts:282-285`), so the page is asserted by content, not by row count.
    let text = payload["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .filter_map(|entry| entry["item"]["text"].as_str())
        .collect::<String>();
    assert!(
        text.contains("\n\n![Image](file:///tmp/paseo%20image.png)\n\n")
            && text.contains("\n\n![Image](file:///tmp/generated.png)\n\n"),
        "payload = {payload}"
    );
}

#[tokio::test]
async fn a_codex_thread_history_serves_sub_agent_cards() {
    let fixture = start_with_history(DaemonConfig::default(), Some("subagents")).await;
    let mut ws = connect(&fixture).await;
    let agent_id = create_codex(&mut ws, &fixture, &json!({})).await;
    subscribe(&mut ws, &agent_id).await;
    send_prompt(&mut ws, &agent_id, "a prompt").await;
    collect_until_settled(&mut ws, &agent_id).await;

    let payload = fetch_timeline(&mut ws, &agent_id).await;
    let cards: Vec<&Value> = payload["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .filter(|entry| entry["item"]["name"] == "Sub-agent")
        .map(|entry| &entry["item"])
        .collect();
    // One card per child: the replayed activity folds into the card its spawn produced
    // (`codex-app-server-agent.ts:2360-2400`).
    assert_eq!(cards.len(), 1, "payload = {payload}");
    assert_eq!(cards[0]["callId"], "collab-h1");
    assert_eq!(cards[0]["detail"]["type"], "sub_agent");
    assert_eq!(cards[0]["detail"]["subAgentType"], "Research");
    assert_eq!(cards[0]["detail"]["description"], "investigate");
    assert_eq!(cards[0]["status"], "completed");
}

#[tokio::test]
async fn a_sub_agent_spawn_completes_into_a_tool_card() {
    let fixture = start(DaemonConfig::default()).await;
    let mut ws = connect(&fixture).await;
    let agent_id = create_codex(&mut ws, &fixture, &json!({})).await;
    subscribe(&mut ws, &agent_id).await;
    send_prompt(&mut ws, &agent_id, "!subagent").await;
    let events = collect_until_settled(&mut ws, &agent_id).await;

    let card = events
        .iter()
        .find(|event| event["type"] == "timeline" && event["item"]["name"] == "Sub-agent")
        .unwrap_or_else(|| panic!("no sub-agent card arrived: {events:?}"));
    assert_eq!(card["item"]["callId"], "collab-1");
    assert_eq!(card["item"]["detail"]["type"], "sub_agent");
    assert_eq!(card["item"]["detail"]["description"], "investigate");
    assert_eq!(card["item"]["status"], "completed");
}

#[tokio::test]
async fn a_routed_activity_folds_into_its_spawn_card() {
    let fixture = start(DaemonConfig::default()).await;
    let mut ws = connect(&fixture).await;
    let agent_id = create_codex(&mut ws, &fixture, &json!({})).await;
    subscribe(&mut ws, &agent_id).await;
    send_prompt(&mut ws, &agent_id, "!children").await;
    let events = collect_until_settled(&mut ws, &agent_id).await;

    // A child a spawn already announced has one card: its first activity updates that card under
    // the spawn's call id instead of rendering a second one
    // (`codex-app-server-agent.ts:6548-6618`).
    let cards: Vec<&Value> = events
        .iter()
        .filter(|event| event["type"] == "timeline" && event["item"]["name"] == "Sub-agent")
        .collect();
    assert!(
        cards
            .iter()
            .all(|card| card["item"]["callId"] == "collab-c1"),
        "events = {events:?}"
    );
    assert!(
        cards
            .iter()
            .any(|card| card["item"]["detail"]["subAgentType"] == "Research"),
        "the activity renames the card it folds into: {events:?}"
    );
}

#[tokio::test]
async fn a_codex_child_reaches_the_provider_subagent_family() {
    let fixture = start(DaemonConfig::default()).await;
    let mut capable = fixture.harness.connect().await;
    handshake_with(
        &mut capable,
        json!({ "provider_subagents": true, "projected_subagent_timeline": true }),
    )
    .await;
    let mut plain = fixture.harness.connect().await;
    handshake(&mut plain).await;

    let agent_id = create_codex(&mut capable, &fixture, &json!({})).await;
    subscribe(&mut capable, &agent_id).await;
    subscribe(&mut plain, &agent_id).await;
    send_prompt(&mut capable, &agent_id, "!children").await;
    let (events, updates) = collect_turn(&mut capable, &agent_id).await;
    assert!(
        events.iter().any(|event| event["type"] == "turn_completed"),
        "events = {events:?}"
    );

    // The spawn carries the task and the card id; the activity names the child after its path.
    let child = last_upsert(&updates, "child-1");
    assert_eq!(child["parentAgentId"], json!(agent_id));
    assert_eq!(child["provider"], "codex");
    assert_eq!(child["title"], "Research");
    assert_eq!(child["description"], "investigate the child");
    assert_eq!(child["toolCallId"], "collab-c1");
    assert_eq!(child["status"], "completed");
    assert!(child.get("parentSubagentId").is_none(), "child = {child}");

    // A spawn emitted by a child nests that child's own children under it.
    let nested = last_upsert(&updates, "child-2");
    assert_eq!(nested["parentSubagentId"], "child-1");
    assert_eq!(nested["toolCallId"], "collab-c2");
    assert_eq!(nested["description"], "deep dive");

    // The child's own rows travel on the timeline kind, never on the agent's stream.
    assert!(
        updates.iter().any(|update| update["kind"] == "timeline"
            && update["subagentId"] == "child-1"
            && update["item"]["text"] == "the child found it"),
        "updates = {updates:?}"
    );
    assert!(
        updates.iter().any(|update| update["kind"] == "timeline"
            && update["subagentId"] == "child-1"
            && update["item"]["callId"] == "collab-c2"),
        "updates = {updates:?}"
    );

    let list = request(
        &mut capable,
        json!({
            "type": "agent.provider_subagents.list.request",
            "requestId": "sub-list",
            "parentAgentId": agent_id
        }),
        "agent.provider_subagents.list.response",
    )
    .await;
    let rows = list["payload"]["subagents"].as_array().expect("subagents");
    assert_eq!(rows.len(), 2, "rows = {rows:?}");
    assert_eq!(rows[0]["id"], "child-1");
    assert_eq!(rows[0]["title"], "Research");
    assert_eq!(rows[0]["description"], "investigate the child");
    assert_eq!(rows[0]["toolCallId"], "collab-c1");
    assert_eq!(rows[1]["id"], "child-2");
    assert_eq!(rows[1]["parentSubagentId"], "child-1");

    let page = request(
        &mut capable,
        json!({
            "type": "agent.provider_subagents.timeline.get.request",
            "requestId": "sub-timeline",
            "parentAgentId": agent_id,
            "subagentId": "child-1"
        }),
        "agent.provider_subagents.timeline.get.response",
    )
    .await;
    assert_eq!(page["payload"]["error"], json!(null), "page = {page}");
    let rows = page["payload"]["rows"].as_array().expect("rows");
    assert!(
        rows.iter()
            .any(|row| row["item"]["text"] == "the child found it"),
        "rows = {rows:?}"
    );
    assert!(
        rows.iter().any(|row| row["item"]["callId"] == "collab-c2"),
        "rows = {rows:?}"
    );

    assert_no_provider_updates(&mut plain, &agent_id).await;
}

#[tokio::test]
async fn a_reloaded_agent_rebuilds_its_children_from_history() {
    // A fresh daemon starts with an empty provider-subagent store, exactly as a resumed agent
    // does: only the thread's own items can rebuild the children
    // (`codex-app-server-agent.ts:4496-4570`).
    let fixture = start_with_history(DaemonConfig::default(), Some("subagents")).await;
    let mut capable = fixture.harness.connect().await;
    handshake_with(
        &mut capable,
        json!({ "provider_subagents": true, "projected_subagent_timeline": true }),
    )
    .await;
    let agent_id = create_codex(&mut capable, &fixture, &json!({})).await;
    subscribe(&mut capable, &agent_id).await;
    send_prompt(&mut capable, &agent_id, "a prompt").await;
    collect_until_settled(&mut capable, &agent_id).await;

    // Reading the agent's history is the load a resume performs.
    let _ = fetch_timeline(&mut capable, &agent_id).await;

    let list = request(
        &mut capable,
        json!({
            "type": "agent.provider_subagents.list.request",
            "requestId": "sub-list",
            "parentAgentId": agent_id
        }),
        "agent.provider_subagents.list.response",
    )
    .await;
    let rows = list["payload"]["subagents"].as_array().expect("subagents");
    assert_eq!(rows.len(), 1, "rows = {rows:?}");
    assert_eq!(rows[0]["id"], "child-h1");
    assert_eq!(rows[0]["title"], "Research");
    assert_eq!(rows[0]["description"], "investigate");
    assert_eq!(rows[0]["toolCallId"], "collab-h1");
    assert_eq!(rows[0]["status"], "completed");

    let page = request(
        &mut capable,
        json!({
            "type": "agent.provider_subagents.timeline.get.request",
            "requestId": "sub-timeline",
            "parentAgentId": agent_id,
            "subagentId": "child-h1"
        }),
        "agent.provider_subagents.timeline.get.response",
    )
    .await;
    assert_eq!(page["payload"]["error"], json!(null), "page = {page}");
    let rows = page["payload"]["rows"].as_array().expect("rows");
    assert!(
        rows.iter()
            .any(|row| row["item"]["text"] == "the child from history"),
        "rows = {rows:?}"
    );
}

#[tokio::test]
async fn concurrent_cold_history_reads_do_not_duplicate_child_rows_or_thread_reads() {
    let fixture = start_with_history(DaemonConfig::default(), Some("subagents")).await;
    let gate = std::env::temp_dir().join(format!("paseo-hold-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&gate).expect("create the hold directory");
    std::env::set_var("FAKE_CODEX_HOLD_HISTORY", &gate);

    let mut capable = fixture.harness.connect().await;
    handshake_with(
        &mut capable,
        json!({ "provider_subagents": true, "projected_subagent_timeline": true }),
    )
    .await;
    let agent_id = create_codex(&mut capable, &fixture, &json!({})).await;
    subscribe(&mut capable, &agent_id).await;
    send_prompt(&mut capable, &agent_id, "a prompt").await;
    collect_until_settled(&mut capable, &agent_id).await;

    fs::write(gate.join("arm"), b"1").expect("arm the hold");
    capable
        .send(json!({ "type": "session", "message": {
            "type": "fetch_agent_timeline_request",
            "requestId": "cold-1",
            "agentId": agent_id,
        }}))
        .await;
    let started = gate.join("started");
    let hold_deadline = Instant::now() + Duration::from_secs(10);
    while !started.exists() {
        assert!(
            Instant::now() < hold_deadline,
            "the fake never started the held read"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Send a second cold read while the first is in flight, then flush the socket so its
    // spawned task is already running before the hold is released.
    capable
        .send(json!({ "type": "session", "message": {
            "type": "fetch_agent_timeline_request",
            "requestId": "cold-2",
            "agentId": agent_id,
        }}))
        .await;
    let _ = request(
        &mut capable,
        json!({ "type": "daemon.get_status.request", "requestId": "flush-cold-2" }),
        "daemon.get_status.response",
    )
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    fs::write(gate.join("release"), b"1").expect("release the read");

    let mut answered = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while answered.len() < 2 {
        assert!(Instant::now() < deadline, "answered = {answered:?}");
        let message = capable.next_json().await["message"].clone();
        if message["type"] == "fetch_agent_timeline_response" {
            let id = message["payload"]["requestId"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            answered.push(id);
        }
    }
    std::env::remove_var("FAKE_CODEX_HOLD_HISTORY");
    let _ = fs::remove_dir_all(&gate);

    answered.sort();
    assert_eq!(answered, vec!["cold-1", "cold-2"]);

    let page = request(
        &mut capable,
        json!({
            "type": "agent.provider_subagents.timeline.get.request",
            "requestId": "sub-timeline",
            "parentAgentId": agent_id,
            "subagentId": "child-h1"
        }),
        "agent.provider_subagents.timeline.get.response",
    )
    .await;
    assert_eq!(page["payload"]["error"], json!(null), "page = {page}");
    let rows = page["payload"]["rows"].as_array().expect("rows");
    assert_eq!(rows.len(), 1, "child rows duplicated: {rows:?}");
    assert_eq!(rows[0]["item"]["text"], "the child from history");

    let reads = fixture.events("thread_read");
    assert_eq!(reads.len(), 4, "duplicate thread/read RPCs: {reads:?}");
}
