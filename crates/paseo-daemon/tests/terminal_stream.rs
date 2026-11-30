//! Terminal streams: attach, bytes, restore and exit.
//!
//! Every test drives a real shell through a real PTY, so the assertions are on the bytes the
//! socket receives, not on an internal buffer.

mod common;

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use paseo_proto::binary::{TerminalFrame, TerminalOpcode};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;

use common::{git_repo::register_workspace, handshake, handshake_with, Harness, Ws};

enum Frame {
    Json(Value),
    Binary(Vec<u8>),
}

fn workspace_dir() -> std::path::PathBuf {
    let cwd = std::env::temp_dir().join(format!("paseo-stream-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&cwd).expect("create the workspace directory");
    cwd
}

fn forwarded(path: &std::path::Path) -> String {
    path.to_string_lossy().into_owned()
}

async fn next_frame(ws: &mut Ws) -> Frame {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), ws.socket.next())
            .await
            .expect("timed out waiting for a frame")
            .expect("socket closed")
            .expect("frame error");
        match message {
            Message::Text(text) => return Frame::Json(serde_json::from_str(&text).expect("json")),
            Message::Binary(bytes) => return Frame::Binary(bytes.to_vec()),
            Message::Ping(_) | Message::Pong(_) => {}
            other => panic!("unexpected frame: {other:?}"),
        }
    }
}

/// Reads until an answer of one type arrives, skipping pushes and binary frames.
async fn next_answer(ws: &mut Ws, wanted: &str) -> Value {
    loop {
        if let Frame::Json(frame) = next_frame(ws).await {
            if frame["message"]["type"] == wanted {
                return frame["message"].clone();
            }
        }
    }
}

/// Reads until a binary terminal frame arrives.
async fn next_terminal_frame(ws: &mut Ws) -> TerminalFrame {
    loop {
        if let Frame::Binary(bytes) = next_frame(ws).await {
            return TerminalFrame::decode(&bytes).expect("terminal frame");
        }
    }
}

async fn ask(ws: &mut Ws, message: Value, wanted: &str) -> Value {
    ws.send(json!({ "type": "session", "message": message }))
        .await;
    next_answer(ws, wanted).await
}

async fn create_shell(ws: &mut Ws, cwd: &str) -> String {
    let answer = ask(
        ws,
        json!({ "type": "create_terminal_request", "requestId": "c-1", "cwd": cwd }),
        "create_terminal_response",
    )
    .await;
    answer["payload"]["terminal"]["id"]
        .as_str()
        .expect("terminal id")
        .to_string()
}

async fn attach(ws: &mut Ws, terminal_id: &str, restore: &str) -> Value {
    ask(
        ws,
        json!({
            "type": "subscribe_terminal_request",
            "requestId": "s-1",
            "terminalId": terminal_id,
            "restore": { "mode": restore }
        }),
        "subscribe_terminal_response",
    )
    .await["payload"]
        .clone()
}

async fn send_input(ws: &mut Ws, slot: u8, data: &str) {
    ws.socket
        .send(Message::Binary(
            TerminalFrame::input(slot, data.as_bytes().to_vec())
                .encode()
                .to_vec()
                .into(),
        ))
        .await
        .expect("send input");
}

/// A daemon whose home registers the workspace that owns the test's directory.
async fn daemon_with_workspace() -> (Harness, Ws, String) {
    let cwd = workspace_dir();
    let home = Harness::scratch_home();
    register_workspace(&home, &cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    (harness, ws, forwarded(&cwd))
}

#[tokio::test]
async fn an_attached_socket_streams_output_and_accepts_input() {
    let (_harness, mut ws, cwd) = daemon_with_workspace().await;
    let terminal_id = create_shell(&mut ws, &cwd).await;

    let attached = attach(&mut ws, &terminal_id, "live").await;
    assert_eq!(attached["error"], Value::Null, "attached = {attached}");
    let slot = u8::try_from(attached["slot"].as_u64().expect("slot")).expect("slot fits");
    assert_eq!(slot, 0);
    assert!(attached.get("subscriptionId").is_none());

    send_input(&mut ws, slot, "echo marker-one\r").await;
    let mut seen = String::new();
    for _ in 0..40 {
        let frame = next_terminal_frame(&mut ws).await;
        assert_eq!(frame.opcode, TerminalOpcode::Output);
        assert_eq!(frame.slot, slot);
        seen.push_str(&String::from_utf8_lossy(&frame.payload));
        if seen.contains("marker-one") {
            break;
        }
    }
    assert!(seen.contains("marker-one"), "output = {seen:?}");
}

#[tokio::test]
async fn a_legacy_attach_gets_one_restore_frame_with_the_screen() {
    let (_harness, mut ws, cwd) = daemon_with_workspace().await;
    let terminal_id = create_shell(&mut ws, &cwd).await;

    let attached = attach(&mut ws, &terminal_id, "live").await;
    let slot = u8::try_from(attached["slot"].as_u64().expect("slot")).expect("slot fits");
    send_input(&mut ws, slot, "echo marker-two\r").await;
    let mut seen = String::new();
    for _ in 0..40 {
        let frame = next_terminal_frame(&mut ws).await;
        seen.push_str(&String::from_utf8_lossy(&frame.payload));
        if seen.contains("marker-two") {
            break;
        }
    }

    ws.send(json!({ "type": "session", "message": {
        "type": "unsubscribe_terminal_request",
        "terminalId": terminal_id
    } }))
    .await;

    let rest = attach(&mut ws, &terminal_id, "visible-snapshot").await;
    assert_eq!(rest["slot"], json!(0), "rest = {rest}");
    let restore = next_terminal_frame(&mut ws).await;
    assert_eq!(restore.opcode, TerminalOpcode::Restore);
    assert!(
        String::from_utf8_lossy(&restore.payload).contains("marker-two"),
        "payload = {:?}",
        String::from_utf8_lossy(&restore.payload)
    );
}

#[tokio::test]
async fn a_chunked_client_gets_a_replay_stream() {
    let cwd = workspace_dir();
    let home = Harness::scratch_home();
    register_workspace(&home, &cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake_with(&mut ws, json!({ "terminal_chunked_replay": true })).await;

    let terminal_id = create_shell(&mut ws, &forwarded(&cwd)).await;
    let attached = attach(&mut ws, &terminal_id, "live").await;
    let slot = u8::try_from(attached["slot"].as_u64().expect("slot")).expect("slot fits");
    send_input(&mut ws, slot, "echo marker-three\r").await;
    let mut seen = String::new();
    for _ in 0..40 {
        let frame = next_terminal_frame(&mut ws).await;
        seen.push_str(&String::from_utf8_lossy(&frame.payload));
        if seen.contains("marker-three") {
            break;
        }
    }

    ws.send(json!({ "type": "session", "message": {
        "type": "unsubscribe_terminal_request",
        "terminalId": terminal_id
    } }))
    .await;
    let rest = attach(&mut ws, &terminal_id, "full-snapshot").await;
    assert_eq!(rest["slot"], json!(0), "rest = {rest}");
    let begin = next_terminal_frame(&mut ws).await;
    assert_eq!(begin.opcode, TerminalOpcode::ReplayBegin);
    let metadata: Value = serde_json::from_slice(&begin.payload).expect("metadata");
    assert!(metadata["rows"].as_u64().unwrap() > 0);
    assert_eq!(metadata["retainedHistoryLines"], 0);

    let mut replay = String::new();
    loop {
        let frame = next_terminal_frame(&mut ws).await;
        if frame.opcode == TerminalOpcode::ReplayData {
            replay.push_str(&String::from_utf8_lossy(&frame.payload));
            continue;
        }
        assert_eq!(frame.opcode, TerminalOpcode::ReplayEnd);
        break;
    }
    assert!(replay.contains("marker-three"), "replay = {replay:?}");
}

#[tokio::test]
async fn a_terminal_that_exits_ends_its_stream() {
    let (_harness, mut ws, cwd) = daemon_with_workspace().await;
    let answer = ask(
        &mut ws,
        json!({
            "type": "create_terminal_request",
            "requestId": "c-1",
            "cwd": cwd,
            "command": if cfg!(windows) { "ping.exe" } else { "/bin/sh" },
            "args": if cfg!(windows) {
                json!(["-n", "5", "127.0.0.1"])
            } else {
                json!(["-c", "sleep 3"])
            }
        }),
        "create_terminal_response",
    )
    .await;
    let terminal_id = answer["payload"]["terminal"]["id"]
        .as_str()
        .expect("terminal id")
        .to_string();

    let attached = attach(&mut ws, &terminal_id, "live").await;
    assert_eq!(attached["error"], Value::Null, "attached = {attached}");

    let exit = next_answer(&mut ws, "terminal_stream_exit").await;
    assert_eq!(exit["payload"]["terminalId"], json!(terminal_id));
    assert!(exit["payload"].get("error").is_none(), "exit = {exit}");
}

#[tokio::test]
async fn an_owned_stream_tags_its_exit() {
    let cwd = workspace_dir();
    let home = Harness::scratch_home();
    register_workspace(&home, &cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake_with(&mut ws, json!({ "owned_subscriptions": true })).await;

    let answer = ask(
        &mut ws,
        json!({
            "type": "create_terminal_request",
            "requestId": "c-1",
            "cwd": forwarded(&cwd),
            "command": if cfg!(windows) { "ping.exe" } else { "/bin/sh" },
            "args": if cfg!(windows) {
                json!(["-n", "5", "127.0.0.1"])
            } else {
                json!(["-c", "sleep 3"])
            }
        }),
        "create_terminal_response",
    )
    .await;
    let terminal_id = answer["payload"]["terminal"]["id"]
        .as_str()
        .expect("terminal id")
        .to_string();
    let attached = attach(&mut ws, &terminal_id, "live").await;
    let subscription_id = attached["subscriptionId"]
        .as_str()
        .expect("owned id")
        .to_string();

    let exit = next_answer(&mut ws, "terminal_stream_exit").await;
    assert_eq!(exit["payload"]["subscriptionId"], json!(subscription_id));
    assert_eq!(exit["payload"]["terminalId"], json!(terminal_id));
}

#[tokio::test]
async fn an_owned_release_detaches_the_terminal_stream() {
    let cwd = workspace_dir();
    let home = Harness::scratch_home();
    register_workspace(&home, &cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake_with(&mut ws, json!({ "owned_subscriptions": true })).await;

    let answer = ask(
        &mut ws,
        json!({ "type": "create_terminal_request", "requestId": "c-1", "cwd": forwarded(&cwd) }),
        "create_terminal_response",
    )
    .await;
    let terminal_id = answer["payload"]["terminal"]["id"]
        .as_str()
        .expect("terminal id")
        .to_string();
    let attached = attach(&mut ws, &terminal_id, "live").await;
    let subscription_id = attached["subscriptionId"]
        .as_str()
        .expect("owned id")
        .to_string();
    let slot = u8::try_from(attached["slot"].as_u64().expect("slot")).expect("slot fits");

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

    send_input(&mut ws, slot, "echo after-release\r").await;
    let mut seen = String::new();
    while let Some(item) = next_binary_or_timeout(&mut ws, Duration::from_millis(600)).await {
        seen.push_str(&String::from_utf8_lossy(&item.payload));
    }
    assert!(
        !seen.contains("after-release"),
        "the released stream still received output: {seen:?}"
    );
    ask(
        &mut ws,
        json!({ "type": "kill_terminal_request", "requestId": "k-1", "terminalId": terminal_id }),
        "kill_terminal_response",
    )
    .await;
}

/// The next binary terminal frame within the window, or `None`.
async fn next_binary_or_timeout(ws: &mut Ws, wait: Duration) -> Option<TerminalFrame> {
    let deadline = std::time::Instant::now() + wait;
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return None;
        }
        let message = tokio::time::timeout(left, ws.socket.next()).await.ok()??;
        if let Message::Binary(bytes) = message.ok()? {
            return TerminalFrame::decode(&bytes).ok();
        }
    }
}
