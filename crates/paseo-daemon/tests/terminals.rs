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
