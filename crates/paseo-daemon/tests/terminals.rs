//! Terminals: the collection RPCs and the directory subscription.
//!
//! Each test spawns a real shell through the daemon's PTY. The shell is a child of the test
//! process and dies with the harness.

mod common;

use std::time::{Duration, Instant};

use serde_json::{json, Value};

use common::{git_repo::register_workspace, handshake, handshake_owned, hello, Harness, Ws};

/// A directory registered as a workspace, so a create request can resolve it.
fn workspace_dir() -> std::path::PathBuf {
    let cwd = std::env::temp_dir().join(format!("paseo-term-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&cwd).expect("create the workspace directory");
    cwd
}

fn forwarded(path: &std::path::Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Sends one session message and reads until the named answer arrives.
async fn ask(ws: &mut Ws, message: Value, wanted: &str) -> Value {
    ws.send(json!({ "type": "session", "message": message }))
        .await;
    loop {
        let frame = ws.next_json().await;
        if frame["message"]["type"] == wanted {
            return frame["message"].clone();
        }
    }
}

/// Reads until a frame of one type arrives, or fails after the socket's own timeout.
async fn next_of(ws: &mut Ws, wanted: &str) -> Value {
    loop {
        let frame = ws.next_json().await;
        if frame["message"]["type"] == wanted {
            return frame["message"].clone();
        }
    }
}

async fn create(ws: &mut Ws, cwd: &str, extra: Value, request_id: &str) -> Value {
    let mut message = json!({
        "type": "create_terminal_request",
        "requestId": request_id,
        "cwd": cwd,
    });
    if let Some(object) = extra.as_object() {
        for (key, value) in object {
            message[key] = value.clone();
        }
    }
    ask(ws, message, "create_terminal_response").await["payload"].clone()
}

#[tokio::test]
async fn a_created_terminal_is_listed_and_close_items_kills_it() {
    let cwd = workspace_dir();
    let home = Harness::scratch_home();
    register_workspace(&home, &cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let payload = create(&mut ws, &forwarded(&cwd), json!({}), "c-1").await;
    assert_eq!(payload["error"], Value::Null, "payload = {payload}");
    let terminal = &payload["terminal"];
    let id = terminal["id"].as_str().expect("terminal id").to_string();
    assert_eq!(terminal["name"], "Terminal 1");
    assert_eq!(terminal["cwd"], forwarded(&cwd));
    assert_eq!(terminal["workspaceId"], "wks_checkout");
    assert!(terminal["createdAt"].is_string(), "payload = {payload}");

    let listed = ask(
        &mut ws,
        json!({ "type": "list_terminals_request", "requestId": "l-1", "cwd": forwarded(&cwd) }),
        "list_terminals_response",
    )
    .await;
    let terminals = listed["payload"]["terminals"]
        .as_array()
        .expect("terminals");
    assert_eq!(terminals.len(), 1, "listed = {listed}");
    assert_eq!(terminals[0]["id"], json!(id));

    let closed = ask(
        &mut ws,
        json!({ "type": "close_items_request", "requestId": "x-1", "terminalIds": [id] }),
        "close_items_response",
    )
    .await;
    assert_eq!(closed["payload"]["terminals"][0]["success"], true);

    let listed = ask(
        &mut ws,
        json!({ "type": "list_terminals_request", "requestId": "l-2", "cwd": forwarded(&cwd) }),
        "list_terminals_response",
    )
    .await;
    assert_eq!(listed["payload"]["terminals"], json!([]));
}

#[tokio::test]
async fn kill_terminal_reports_whether_the_terminal_existed() {
    let cwd = workspace_dir();
    let home = Harness::scratch_home();
    register_workspace(&home, &cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let payload = create(&mut ws, &forwarded(&cwd), json!({}), "c-1").await;
    let id = payload["terminal"]["id"].as_str().expect("id").to_string();
    let killed = ask(
        &mut ws,
        json!({ "type": "kill_terminal_request", "requestId": "k-1", "terminalId": id }),
        "kill_terminal_response",
    )
    .await;
    assert_eq!(killed["payload"]["success"], true);

    let again = ask(
        &mut ws,
        json!({ "type": "kill_terminal_request", "requestId": "k-2", "terminalId": "term_unknown" }),
        "kill_terminal_response",
    )
    .await;
    assert_eq!(again["payload"]["success"], false);
}

#[tokio::test]
async fn a_create_without_an_active_workspace_is_refused() {
    let cwd = workspace_dir();
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let payload = create(&mut ws, &forwarded(&cwd), json!({}), "c-1").await;
    assert_eq!(payload["terminal"], Value::Null);
    assert_eq!(payload["error"], "workspaceId is required");

    let unknown = create(
        &mut ws,
        &forwarded(&cwd),
        json!({ "workspaceId": "wks_nope" }),
        "c-2",
    )
    .await;
    assert_eq!(
        unknown["error"],
        "Workspace wks_nope is not active or does not exist"
    );
}

#[tokio::test]
async fn an_agent_backed_terminal_is_refused_before_the_workspace_is_resolved() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let payload = create(&mut ws, "H:/whatever", json!({ "agentId": "agt_1" }), "c-1").await;
    assert_eq!(
        payload["error"],
        "Agent-backed terminals are no longer supported for agent agt_1"
    );
}

#[tokio::test]
async fn a_relative_cwd_is_refused_once_the_workspace_resolves() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let payload = create(&mut ws, "relative/path", json!({}), "c-1").await;
    assert_eq!(payload["error"], "workspaceId is required");
}

#[tokio::test]
async fn the_directory_subscription_answers_then_pushes_every_change() {
    let cwd = workspace_dir();
    let home = Harness::scratch_home();
    register_workspace(&home, &cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let first = ask(
        &mut ws,
        json!({ "type": "subscribe_terminals_request", "requestId": "s-1", "cwd": forwarded(&cwd) }),
        "terminals_changed",
    )
    .await;
    assert_eq!(first["payload"]["requestId"], "s-1");
    assert_eq!(first["payload"]["terminals"], json!([]));
    assert!(first["payload"].get("subscriptionId").is_none());

    let payload = create(&mut ws, &forwarded(&cwd), json!({}), "c-1").await;
    let id = payload["terminal"]["id"].as_str().expect("id").to_string();
    let created = next_of(&mut ws, "terminals_changed").await;
    assert!(created["payload"].get("requestId").is_none());
    assert_eq!(created["payload"]["terminals"][0]["id"], json!(id));

    let killed = ask(
        &mut ws,
        json!({ "type": "kill_terminal_request", "requestId": "k-1", "terminalId": id }),
        "kill_terminal_response",
    )
    .await;
    assert_eq!(killed["payload"]["success"], true);
    let gone = next_of(&mut ws, "terminals_changed").await;
    assert_eq!(gone["payload"]["terminals"], json!([]));
}

#[tokio::test]
async fn an_owned_subscription_is_tagged_with_its_id() {
    let cwd = workspace_dir();
    let home = Harness::scratch_home();
    register_workspace(&home, &cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake_owned(&mut ws).await;

    let first = ask(
        &mut ws,
        json!({ "type": "subscribe_terminals_request", "requestId": "s-1", "cwd": forwarded(&cwd) }),
        "terminals_changed",
    )
    .await;
    let subscription_id = first["payload"]["subscriptionId"]
        .as_str()
        .expect("owned subscription id")
        .to_string();
    assert!(
        subscription_id.starts_with("sub-"),
        "id = {subscription_id}"
    );

    create(&mut ws, &forwarded(&cwd), json!({}), "c-1").await;
    let pushed = next_of(&mut ws, "terminals_changed").await;
    assert_eq!(pushed["payload"]["subscriptionId"], json!(subscription_id));
}

#[tokio::test]
async fn an_unsubscribed_directory_stops_receiving_pushes() {
    let cwd = workspace_dir();
    let home = Harness::scratch_home();
    register_workspace(&home, &cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ask(
        &mut ws,
        json!({ "type": "subscribe_terminals_request", "requestId": "s-1", "cwd": forwarded(&cwd) }),
        "terminals_changed",
    )
    .await;
    ws.send(json!({ "type": "session", "message": {
        "type": "unsubscribe_terminals_request",
        "cwd": forwarded(&cwd)
    } }))
    .await;

    let payload = create(&mut ws, &forwarded(&cwd), json!({}), "c-1").await;
    let id = payload["terminal"]["id"].as_str().expect("id").to_string();
    while let Some(frame) = ws.try_next_json(Duration::from_millis(300)).await {
        assert_ne!(
            frame["message"]["type"], "terminals_changed",
            "a released directory still pushed: {frame}"
        );
    }
    ask(
        &mut ws,
        json!({ "type": "kill_terminal_request", "requestId": "k-1", "terminalId": id }),
        "kill_terminal_response",
    )
    .await;
}

/// Writes to a terminal without attaching first, which upstream also allows.
async fn type_into(ws: &mut Ws, terminal_id: &str, data: &str) {
    ws.send(json!({ "type": "session", "message": {
        "type": "terminal_input",
        "terminalId": terminal_id,
        "message": { "type": "input", "data": data }
    } }))
    .await;
}

async fn capture(ws: &mut Ws, terminal_id: &str, extra: Value) -> Value {
    let mut message = json!({
        "type": "capture_terminal_request",
        "requestId": "cap-1",
        "terminalId": terminal_id
    });
    if let Some(object) = extra.as_object() {
        for (key, value) in object {
            message[key] = value.clone();
        }
    }
    ask(ws, message, "capture_terminal_response").await["payload"].clone()
}

#[tokio::test]
async fn capture_serves_the_requested_lines_and_counts_every_one() {
    let cwd = workspace_dir();
    let home = Harness::scratch_home();
    register_workspace(&home, &cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    let terminal_id = create(&mut ws, &forwarded(&cwd), json!({}), "c-1").await["terminal"]["id"]
        .as_str()
        .expect("id")
        .to_string();

    type_into(&mut ws, &terminal_id, "echo capture-marker\r").await;
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut payload = capture(&mut ws, &terminal_id, json!({})).await;
    while !payload["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .any(|line| {
            line.as_str()
                .is_some_and(|text| text.contains("capture-marker"))
        })
    {
        assert!(
            Instant::now() < deadline,
            "capture never saw the output: {payload}"
        );
        std::thread::sleep(Duration::from_millis(50));
        payload = capture(&mut ws, &terminal_id, json!({})).await;
    }
    assert!(payload["totalLines"].as_u64().expect("total") > 0);

    // The shell prints a fresh prompt after the echo, so the marker is in the last few lines.
    let tail = capture(&mut ws, &terminal_id, json!({ "start": -4, "end": -1 })).await;
    let tail_lines = tail["lines"].as_array().expect("lines");
    assert!(tail_lines.len() <= 4, "tail = {tail}");
    assert!(
        tail_lines.iter().any(|line| line
            .as_str()
            .is_some_and(|text| text.contains("capture-marker"))),
        "tail = {tail}"
    );

    let missing = capture(&mut ws, "term_unknown", json!({})).await;
    assert_eq!(missing["lines"], json!([]));
    assert_eq!(missing["totalLines"], 0);
    ask(
        &mut ws,
        json!({ "type": "kill_terminal_request", "requestId": "k-1", "terminalId": terminal_id }),
        "kill_terminal_response",
    )
    .await;
}

#[tokio::test]
async fn rename_sets_the_title_and_reports_the_refusals() {
    let cwd = workspace_dir();
    let home = Harness::scratch_home();
    register_workspace(&home, &cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    let terminal_id = create(&mut ws, &forwarded(&cwd), json!({}), "c-1").await["terminal"]["id"]
        .as_str()
        .expect("id")
        .to_string();

    let renamed = ask(
        &mut ws,
        json!({ "type": "terminal.rename.request", "requestId": "r-1",
                "terminalId": terminal_id, "title": "  Build  " }),
        "terminal.rename.response",
    )
    .await;
    assert_eq!(renamed["payload"]["success"], true, "renamed = {renamed}");
    assert_eq!(renamed["payload"]["error"], Value::Null);

    let listed = ask(
        &mut ws,
        json!({ "type": "list_terminals_request", "requestId": "l-1", "cwd": forwarded(&cwd) }),
        "list_terminals_response",
    )
    .await;
    assert_eq!(listed["payload"]["terminals"][0]["title"], "Build");

    let empty = ask(
        &mut ws,
        json!({ "type": "terminal.rename.request", "requestId": "r-2",
                "terminalId": terminal_id, "title": "   " }),
        "terminal.rename.response",
    )
    .await;
    assert_eq!(empty["payload"]["error"], "Title is required");

    let long = "x".repeat(201);
    let too_long = ask(
        &mut ws,
        json!({ "type": "terminal.rename.request", "requestId": "r-3",
                "terminalId": terminal_id, "title": long }),
        "terminal.rename.response",
    )
    .await;
    assert_eq!(too_long["payload"]["error"], "Title is too long");

    let unknown = ask(
        &mut ws,
        json!({ "type": "terminal.rename.request", "requestId": "r-4",
                "terminalId": "term_unknown", "title": "Nope" }),
        "terminal.rename.response",
    )
    .await;
    assert_eq!(unknown["payload"]["error"], "Terminal not found");
    ask(
        &mut ws,
        json!({ "type": "kill_terminal_request", "requestId": "k-1", "terminalId": terminal_id }),
        "kill_terminal_response",
    )
    .await;
}

#[tokio::test]
async fn terminal_collection_is_claimed() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    ws.send(hello(1)).await;

    let frame = ws.next_json().await;
    let features = &frame["message"]["payload"]["features"];
    // The flag gates observeTerminals and subscribe_terminals_request, both of which are served.
    assert_eq!(
        features.get("terminalCollection"),
        Some(&json!(true)),
        "features = {features}"
    );
}

#[tokio::test]
async fn an_owned_release_stops_the_directory_pushes() {
    let cwd = workspace_dir();
    let home = Harness::scratch_home();
    register_workspace(&home, &cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake_owned(&mut ws).await;

    let first = ask(
        &mut ws,
        json!({ "type": "subscribe_terminals_request", "requestId": "s-1", "cwd": forwarded(&cwd) }),
        "terminals_changed",
    )
    .await;
    let subscription_id = first["payload"]["subscriptionId"]
        .as_str()
        .expect("owned id")
        .to_string();
    let released = ask(
        &mut ws,
        json!({ "type": "subscription.release.request", "requestId": "rel-1",
                "subscriptionId": subscription_id }),
        "subscription.release.response",
    )
    .await;
    assert_eq!(
        released["payload"]["subscriptionId"],
        json!(subscription_id)
    );

    let created = create(&mut ws, &forwarded(&cwd), json!({}), "c-1").await;
    let id = created["terminal"]["id"].as_str().expect("id").to_string();
    while let Some(frame) = ws.try_next_json(Duration::from_millis(300)).await {
        assert_ne!(
            frame["message"]["type"], "terminals_changed",
            "a released directory still pushed: {frame}"
        );
    }
    ask(
        &mut ws,
        json!({ "type": "kill_terminal_request", "requestId": "k-1", "terminalId": id }),
        "kill_terminal_response",
    )
    .await;
}

/// POSTs one activity report to the daemon's HTTP listener and answers its status.
async fn post_activity(addr: &str, body: Value) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let payload = body.to_string();
    let mut stream = tokio::net::TcpStream::connect(addr)
        .await
        .expect("connect to the daemon");
    let request = format!(
        "POST /api/terminal-activity HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write the report");
    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .await
        .expect("read the answer");
    String::from_utf8_lossy(&response)
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .unwrap_or(0)
}

/// Echoes one environment variable into a live shell and returns its value.
async fn shell_variable(ws: &mut Ws, terminal_id: &str, name: &str) -> String {
    let command = if cfg!(windows) {
        format!("echo %{name}%")
    } else {
        format!("echo {}{name}", '$')
    };
    ws.send(json!({
        "type": "session",
        "message": {
            "type": "terminal_input",
            "terminalId": terminal_id,
            "message": { "type": "input", "data": format!("{command}\r") }
        }
    }))
    .await;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let captured = ask(
            ws,
            json!({
                "type": "capture_terminal_request",
                "terminalId": terminal_id,
                "requestId": "cap-env"
            }),
            "capture_terminal_response",
        )
        .await;
        let lines = captured["payload"]["lines"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        for line in lines {
            let text = line.as_str().unwrap_or_default().trim().to_string();
            let matched = match name {
                "PASEO_TERMINAL_ACTIVITY_URL" => text.starts_with("http://"),
                "PASEO_ACTIVITY_TOKEN" => {
                    text.len() == 32 && text.chars().all(|c| c.is_ascii_hexdigit())
                }
                "PASEO_HOOK_CLI" => std::env::current_exe()
                    .map(|path| path.display().to_string())
                    .is_ok_and(|expected| text == expected),
                _ => text.starts_with("term_"),
            };
            if matched {
                return text;
            }
        }
        assert!(
            Instant::now() < deadline,
            "no {name} appeared in {captured}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The activity token a created terminal carries, read from its own environment.
async fn activity_token(ws: &mut Ws, terminal_id: &str) -> String {
    shell_variable(ws, terminal_id, "PASEO_ACTIVITY_TOKEN").await
}

#[tokio::test]
async fn a_hook_that_finishes_announces_finished_attention() {
    let cwd = workspace_dir();
    let home = Harness::scratch_home();
    register_workspace(&home, &cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let payload = create(&mut ws, &forwarded(&cwd), json!({}), "c-1").await;
    let terminal = &payload["terminal"];
    let id = terminal["id"].as_str().expect("id").to_string();
    let name = terminal["name"].as_str().expect("name").to_string();
    let token = activity_token(&mut ws, &id).await;

    let running = post_activity(
        &harness.addr,
        json!({ "terminalId": id, "token": token, "state": "running" }),
    )
    .await;
    assert_eq!(running, 204);
    let idle = post_activity(
        &harness.addr,
        json!({ "terminalId": id, "token": token, "state": "idle" }),
    )
    .await;
    assert_eq!(idle, 204);

    let announced = next_of(&mut ws, "terminal_attention_required").await;
    assert_eq!(announced["payload"]["terminalId"], json!(id));
    assert_eq!(announced["payload"]["cwd"], json!(forwarded(&cwd)));
    assert_eq!(announced["payload"]["reason"], "finished");
    assert_eq!(announced["payload"]["title"], "Terminal finished");
    assert_eq!(announced["payload"]["body"], json!(name));
    assert_eq!(announced["payload"]["shouldNotify"], true);

    let listed = ask(
        &mut ws,
        json!({ "type": "list_terminals_request", "requestId": "l-1", "cwd": forwarded(&cwd) }),
        "list_terminals_response",
    )
    .await;
    let activity = &listed["payload"]["terminals"][0]["activity"];
    assert_eq!(activity["state"], "idle", "listed = {listed}");
    assert_eq!(activity["attentionReason"], "finished");
    assert!(activity["changedAt"].is_number(), "listed = {listed}");
}

#[tokio::test]
async fn a_hook_that_needs_input_announces_needs_input_attention() {
    let cwd = workspace_dir();
    let home = Harness::scratch_home();
    register_workspace(&home, &cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let payload = create(&mut ws, &forwarded(&cwd), json!({}), "c-1").await;
    let id = payload["terminal"]["id"].as_str().expect("id").to_string();
    let token = activity_token(&mut ws, &id).await;

    for state in ["running", "needs-input"] {
        let status = post_activity(
            &harness.addr,
            json!({ "terminalId": id, "token": token, "state": state }),
        )
        .await;
        assert_eq!(status, 204, "state = {state}");
    }

    let announced = next_of(&mut ws, "terminal_attention_required").await;
    assert_eq!(announced["payload"]["reason"], "needs_input");
    assert_eq!(announced["payload"]["title"], "Terminal needs input");

    let listed = ask(
        &mut ws,
        json!({ "type": "list_terminals_request", "requestId": "l-1", "cwd": forwarded(&cwd) }),
        "list_terminals_response",
    )
    .await;
    let activity = &listed["payload"]["terminals"][0]["activity"];
    assert_eq!(activity["attentionReason"], "needs_input");
}

#[tokio::test]
async fn an_interrupt_clears_working_without_announcing_attention() {
    let cwd = workspace_dir();
    let home = Harness::scratch_home();
    register_workspace(&home, &cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let payload = create(&mut ws, &forwarded(&cwd), json!({}), "c-1").await;
    let id = payload["terminal"]["id"].as_str().expect("id").to_string();
    let token = activity_token(&mut ws, &id).await;
    ask(
        &mut ws,
        json!({ "type": "subscribe_terminals_request", "requestId": "s-1", "cwd": forwarded(&cwd) }),
        "terminals_changed",
    )
    .await;
    let running = post_activity(
        &harness.addr,
        json!({ "terminalId": id, "token": token, "state": "running" }),
    )
    .await;
    assert_eq!(running, 204);

    ws.send(json!({
        "type": "session",
        "message": {
            "type": "terminal_input",
            "terminalId": id,
            "message": { "type": "input", "data": "\u{3}" }
        }
    }))
    .await;

    // Every frame is inspected here, not filtered away: an announcement published before the list
    // answer would otherwise be swallowed and the assertion below could never fail.
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut saw_directory_push = false;
    while Instant::now() < deadline {
        if let Some(frame) = ws.try_next_json(Duration::from_millis(200)).await {
            assert_ne!(
                frame["message"]["type"], "terminal_attention_required",
                "an interrupt never announces: {frame}"
            );
            if frame["message"]["type"] == "terminals_changed" {
                saw_directory_push = true;
            }
        }
    }
    // A positive control: the scan really observes the frames this interrupt produces, so the
    // absence above is not silence.
    assert!(
        saw_directory_push,
        "the interrupt's directory push went through the scan"
    );

    let listed = ask(
        &mut ws,
        json!({ "type": "list_terminals_request", "requestId": "l-1", "cwd": forwarded(&cwd) }),
        "list_terminals_response",
    )
    .await;
    let terminal = &listed["payload"]["terminals"][0];
    assert_eq!(terminal["id"], json!(id));
    assert!(
        terminal.get("activity").is_none() || terminal["activity"].is_null(),
        "an interrupt leaves no activity: {listed}"
    );
}

#[tokio::test]
async fn the_activity_route_refuses_a_foreign_token_an_unknown_terminal_and_a_bad_body() {
    let cwd = workspace_dir();
    let home = Harness::scratch_home();
    register_workspace(&home, &cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let payload = create(&mut ws, &forwarded(&cwd), json!({}), "c-1").await;
    let id = payload["terminal"]["id"].as_str().expect("id").to_string();
    let token = activity_token(&mut ws, &id).await;

    let wrong_token = post_activity(
        &harness.addr,
        json!({ "terminalId": id, "token": "not-the-token", "state": "running" }),
    )
    .await;
    assert_eq!(wrong_token, 403);

    let mut same_length = token.clone();
    let last = same_length.pop().expect("token is not empty");
    same_length.push(if last == 'x' { 'y' } else { 'x' });
    let equal_length_wrong = post_activity(
        &harness.addr,
        json!({ "terminalId": id, "token": same_length, "state": "running" }),
    )
    .await;
    assert_eq!(equal_length_wrong, 403);

    let shorter = &token[..token.len() - 1];
    let shorter_wrong = post_activity(
        &harness.addr,
        json!({ "terminalId": id, "token": shorter, "state": "running" }),
    )
    .await;
    assert_eq!(shorter_wrong, 403);

    let unknown_terminal = post_activity(
        &harness.addr,
        json!({ "terminalId": "term_unknown", "token": token, "state": "running" }),
    )
    .await;
    assert_eq!(unknown_terminal, 403);

    let bad_body = post_activity(
        &harness.addr,
        json!({ "terminalId": id, "token": token, "state": "sleeping" }),
    )
    .await;
    assert_eq!(bad_body, 400);
}

#[tokio::test]
async fn a_created_terminal_carries_the_activity_environment() {
    let cwd = workspace_dir();
    let home = Harness::scratch_home();
    register_workspace(&home, &cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let payload = create(&mut ws, &forwarded(&cwd), json!({}), "c-1").await;
    let id = payload["terminal"]["id"].as_str().expect("id").to_string();

    let url = shell_variable(&mut ws, &id, "PASEO_TERMINAL_ACTIVITY_URL").await;
    assert!(url.ends_with("/api/terminal-activity"), "url = {url}");
    assert!(url.starts_with("http://127.0.0.1:"), "url = {url}");
    let echoed_id = shell_variable(&mut ws, &id, "PASEO_TERMINAL_ID").await;
    assert_eq!(echoed_id, id);
    let hook_cli = shell_variable(&mut ws, &id, "PASEO_HOOK_CLI").await;
    assert_eq!(
        hook_cli,
        std::env::current_exe()
            .expect("the test binary")
            .display()
            .to_string()
    );
}

#[tokio::test]
async fn an_owned_socket_receives_terminal_attention_tagged_with_its_subscription() {
    let cwd = workspace_dir();
    let home = Harness::scratch_home();
    register_workspace(&home, &cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake_owned(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": {
            "type": "session.events.set_subscription.request",
            "requestId": "events-1",
            "events": ["terminal_attention_required"]
        }
    }))
    .await;
    let subscribed = next_of(&mut ws, "session.events.set_subscription.response").await;
    let subscription_id = subscribed["payload"]["subscriptionId"]
        .as_str()
        .or_else(|| subscribed["subscriptionId"].as_str())
        .expect("owned subscription id")
        .to_string();

    let payload = create(&mut ws, &forwarded(&cwd), json!({}), "c-1").await;
    let id = payload["terminal"]["id"].as_str().expect("id").to_string();
    let token = activity_token(&mut ws, &id).await;
    for state in ["running", "idle"] {
        let status = post_activity(
            &harness.addr,
            json!({ "terminalId": id, "token": token, "state": state }),
        )
        .await;
        assert_eq!(status, 204);
    }

    let announced = next_of(&mut ws, "terminal_attention_required").await;
    assert_eq!(
        announced["payload"]["subscriptionId"],
        json!(subscription_id)
    );
}

/// Registers a second workspace alongside `wks_checkout` so a sibling survives an archive.
fn add_sibling_workspace(home: &paseo_store::PaseoHome, cwd: &std::path::Path) -> String {
    let path = home.workspaces_path();
    let raw = std::fs::read_to_string(&path).expect("read the workspaces registry");
    let mut records: Value = serde_json::from_str(&raw).expect("parse the registry");
    let sibling = "wks_sibling".to_string();
    records.as_array_mut().expect("an array").push(json!({
        "workspaceId": sibling,
        "projectId": "prj_1",
        "cwd": cwd.to_string_lossy(),
        "kind": "local_checkout",
        "displayName": "sibling",
        "title": null,
        "branch": "main",
        "baseBranch": null,
        "createdAt": "2026-11-28T00:00:00Z",
        "updatedAt": "2026-11-28T00:00:00Z",
        "archivedAt": null
    }));
    std::fs::write(&path, records.to_string()).expect("write the registry");
    sibling
}

#[tokio::test]
async fn archiving_a_workspace_answers_and_kills_its_terminals() {
    let cwd = workspace_dir();
    let home = Harness::scratch_home();
    register_workspace(&home, &cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let payload = create(&mut ws, &forwarded(&cwd), json!({}), "c-1").await;
    let id = payload["terminal"]["id"].as_str().expect("id").to_string();

    let archived = ask(
        &mut ws,
        json!({
            "type": "archive_workspace_request",
            "workspaceId": "wks_checkout",
            "requestId": "a-1"
        }),
        "archive_workspace_response",
    )
    .await;
    assert_eq!(archived["payload"]["workspaceId"], "wks_checkout");
    assert_eq!(
        archived["payload"]["error"],
        Value::Null,
        "answer = {archived}"
    );
    assert!(
        archived["payload"]["archivedAt"].is_string(),
        "answer = {archived}"
    );

    let listed = ask(
        &mut ws,
        json!({ "type": "list_terminals_request", "requestId": "l-1", "cwd": forwarded(&cwd) }),
        "list_terminals_response",
    )
    .await;
    assert_eq!(
        listed["payload"]["terminals"],
        json!([]),
        "the archived workspace's terminal is gone: {listed}"
    );

    let killed = ask(
        &mut ws,
        json!({ "type": "kill_terminal_request", "requestId": "k-1", "terminalId": id }),
        "kill_terminal_response",
    )
    .await;
    assert_eq!(
        killed["payload"]["success"], false,
        "the terminal was already killed"
    );
}

#[tokio::test]
async fn archiving_an_unknown_workspace_reports_it() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let archived = ask(
        &mut ws,
        json!({
            "type": "archive_workspace_request",
            "workspaceId": "wks_nope",
            "requestId": "a-1"
        }),
        "archive_workspace_response",
    )
    .await;
    assert_eq!(
        archived["payload"]["error"], "Workspace not found: wks_nope",
        "answer = {archived}"
    );
    assert_eq!(archived["payload"]["archivedAt"], Value::Null);
}

#[tokio::test]
async fn archiving_a_workspace_leaves_a_sibling_workspace_alone() {
    let archived_dir = workspace_dir();
    let sibling_dir = workspace_dir();
    let home = Harness::scratch_home();
    register_workspace(&home, &archived_dir, None);
    let sibling = add_sibling_workspace(&home, &sibling_dir);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    create(&mut ws, &forwarded(&archived_dir), json!({}), "c-1").await;
    let sibling_payload = create(&mut ws, &forwarded(&sibling_dir), json!({}), "c-2").await;
    let sibling_terminal = sibling_payload["terminal"]["id"]
        .as_str()
        .expect("sibling terminal")
        .to_string();
    assert_eq!(
        sibling_payload["terminal"]["workspaceId"],
        json!(sibling),
        "payload = {sibling_payload}"
    );

    let archived = ask(
        &mut ws,
        json!({
            "type": "archive_workspace_request",
            "workspaceId": "wks_checkout",
            "requestId": "a-1"
        }),
        "archive_workspace_response",
    )
    .await;
    assert_eq!(
        archived["payload"]["error"],
        Value::Null,
        "answer = {archived}"
    );

    let sibling_list = ask(
        &mut ws,
        json!({
            "type": "list_terminals_request",
            "requestId": "l-1",
            "cwd": forwarded(&sibling_dir)
        }),
        "list_terminals_response",
    )
    .await;
    let kept = sibling_list["payload"]["terminals"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(
        kept.len(),
        1,
        "the sibling terminal survives: {sibling_list}"
    );
    assert_eq!(kept[0]["id"], json!(sibling_terminal));
}

#[tokio::test]
async fn archiving_a_workspace_ends_its_terminal_stream() {
    let cwd = workspace_dir();
    let home = Harness::scratch_home();
    register_workspace(&home, &cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let payload = create(&mut ws, &forwarded(&cwd), json!({}), "c-1").await;
    let id = payload["terminal"]["id"].as_str().expect("id").to_string();
    let attached = ask(
        &mut ws,
        json!({ "type": "subscribe_terminal_request", "terminalId": id, "requestId": "s-1" }),
        "subscribe_terminal_response",
    )
    .await;
    assert_eq!(
        attached["payload"]["error"],
        Value::Null,
        "attach = {attached}"
    );

    ws.send(json!({
        "type": "session",
        "message": {
            "type": "archive_workspace_request",
            "workspaceId": "wks_checkout",
            "requestId": "a-1"
        }
    }))
    .await;

    let mut answered = false;
    let mut exited = false;
    for _ in 0..32 {
        let message = ws.next_raw().await;
        let tokio_tungstenite::tungstenite::Message::Text(text) = message else {
            continue;
        };
        let frame: Value = serde_json::from_str(text.as_str()).expect("a JSON frame");
        match frame["message"]["type"].as_str().unwrap_or_default() {
            "archive_workspace_response" => answered = true,
            "terminal_stream_exit" if frame["message"]["payload"]["terminalId"] == json!(id) => {
                exited = true;
            }
            _ => {}
        }
        if answered && exited {
            break;
        }
    }
    assert!(answered, "the archive is answered");
    assert!(exited, "the attached stream learns the terminal ended");
}

#[tokio::test]
async fn a_terminal_in_a_subdirectory_belongs_to_the_workspace_that_contains_it() {
    let cwd = workspace_dir();
    let nested = cwd.join("nested").join("deeper");
    std::fs::create_dir_all(&nested).expect("create the nested directory");
    let home = Harness::scratch_home();
    register_workspace(&home, &cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let payload = create(&mut ws, &forwarded(&nested), json!({}), "c-1").await;
    assert_eq!(payload["error"], Value::Null, "payload = {payload}");
    assert_eq!(payload["terminal"]["workspaceId"], "wks_checkout");
    assert_eq!(payload["terminal"]["cwd"], forwarded(&nested));
}

/// Subscribes a dedicated socket to a terminal's live binary output stream.
async fn attach_live(ws: &mut Ws, terminal_id: &str) {
    ws.send(json!({
        "type": "session",
        "message": {
            "type": "subscribe_terminal_request",
            "requestId": "s-live",
            "terminalId": terminal_id,
            "restore": { "mode": "live" }
        }
    }))
    .await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for subscribe_terminal_response"
        );
        if let tokio_tungstenite::tungstenite::Message::Text(text) = ws.next_raw().await {
            let frame: Value = serde_json::from_str(text.as_str()).expect("json frame");
            if frame["message"]["type"] == "subscribe_terminal_response" {
                assert_eq!(
                    frame["message"]["payload"]["error"],
                    Value::Null,
                    "attach = {frame}"
                );
                return;
            }
        }
    }
}

/// Reads live binary terminal output until `needle` appears, returning the accumulated raw text.
async fn read_stream_until(ws: &mut Ws, needle: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut seen = String::new();
    while !seen.contains(needle) {
        assert!(
            Instant::now() < deadline,
            "stream never emitted {needle:?}; seen = {seen:?}"
        );
        if let tokio_tungstenite::tungstenite::Message::Binary(bytes) = ws.next_raw().await {
            let frame = paseo_proto::binary::TerminalFrame::decode(&bytes).expect("terminal frame");
            if frame.opcode == paseo_proto::binary::TerminalOpcode::Output {
                seen.push_str(&String::from_utf8_lossy(&frame.payload));
            }
        }
    }
    seen
}

#[tokio::test]
async fn capture_answers_the_same_plain_lines_for_both_strip_ansi_values() {
    let cwd = workspace_dir();
    std::fs::write(cwd.join("sgr.txt"), b"\x1b[31mstrip-marker\x1b[0m\r\n")
        .expect("write SGR fixture");
    let home = Harness::scratch_home();
    register_workspace(&home, &cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    let mut stream = harness.connect().await;
    handshake(&mut stream).await;
    let terminal_id = create(&mut ws, &forwarded(&cwd), json!({}), "c-1").await["terminal"]["id"]
        .as_str()
        .expect("id")
        .to_string();
    attach_live(&mut stream, &terminal_id).await;

    #[cfg(windows)]
    let command = "type sgr.txt\r";
    #[cfg(not(windows))]
    let command = "cat sgr.txt\r";
    type_into(&mut ws, &terminal_id, command).await;

    let stream_output = read_stream_until(&mut stream, "strip-marker").await;
    assert!(
        stream_output.contains("\x1b[31m"),
        "PTY stream must carry the real SGR sequence so capture actually exercises stripping; got {stream_output:?}"
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut ready = capture(&mut ws, &terminal_id, json!({})).await;
    while !ready["lines"].as_array().is_some_and(|lines| {
        lines.iter().any(|line| {
            line.as_str()
                .is_some_and(|text| text.contains("strip-marker"))
        })
    }) {
        assert!(
            Instant::now() < deadline,
            "capture never saw the output: {ready}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
        ready = capture(&mut ws, &terminal_id, json!({})).await;
    }

    // Pins today's contract: `ws::capture_terminal` ignores `stripAnsi` and always returns plain
    // vt100 screen cells even when real SGR bytes entered the PTY. Implementing `stripAnsi: false`
    // in `ws::capture_terminal` will fail this integration test.
    let plain = capture(&mut ws, &terminal_id, json!({ "stripAnsi": true })).await;
    let raw = capture(&mut ws, &terminal_id, json!({ "stripAnsi": false })).await;
    assert_eq!(
        plain["lines"], raw["lines"],
        "capture currently returns identical plain cells for both stripAnsi values"
    );
    for (label, response) in [("stripAnsi: true", &plain), ("stripAnsi: false", &raw)] {
        let lines = response["lines"].as_array().expect("lines");
        assert!(
            lines.iter().any(|line| {
                line.as_str()
                    .is_some_and(|text| text.contains("strip-marker"))
            }),
            "{label} missing strip-marker: {response}"
        );
        assert!(
            !lines
                .iter()
                .any(|line| line.as_str().is_some_and(|text| text.contains('\x1b'))),
            "{label} unexpectedly carried raw ANSI escapes: {response}"
        );
    }
}
