//! End-to-end checks against a real daemon on a real socket.
//!
//! These are the first rows of the parity harness described in
//! `guidelines/32-parity-harness.md`: they drive the wire, not the internals.

use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use paseo_proto::limits::CloseCode;
use paseo_store::{DaemonConfig, PaseoHome, PidRecord};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;

/// A daemon running on a scratch home, reachable at `addr`.
struct Harness {
    addr: String,
    home: PaseoHome,
    server_id: String,
    task: tokio::task::JoinHandle<()>,
}

impl Harness {
    async fn start() -> Self {
        let root = std::env::temp_dir().join(format!("paseo-it-{}", uuid::Uuid::new_v4()));
        let home = PaseoHome::at(&root);
        let config = DaemonConfig::default();

        let task = tokio::spawn({
            let home = home.clone();
            let config = config.clone();
            async move {
                let options = paseo_daemon::RunOptions {
                    home,
                    config,
                    listen: Some("127.0.0.1:0".to_string()),
                };
                if let Err(error) = paseo_daemon::run(options).await {
                    eprintln!("daemon exited: {error:#}");
                }
            }
        });

        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if Instant::now() > deadline {
                task.abort();
                panic!("daemon did not publish a pid record");
            }
            if let Ok(Some(record)) = PidRecord::read(&home.pid_path()) {
                return Self {
                    addr: record.listen,
                    home,
                    server_id: record.server_id,
                    task,
                };
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    async fn connect(&self) -> Ws {
        let url = format!("ws://{}/ws", self.addr);
        let (socket, _) = tokio_tungstenite::connect_async(url)
            .await
            .expect("ws connect");
        Ws { socket }
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_dir_all(self.home.root());
    }
}

struct Ws {
    socket: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
}

impl Ws {
    async fn send(&mut self, value: Value) {
        self.socket
            .send(Message::Text(value.to_string().into()))
            .await
            .expect("send");
    }

    async fn next_json(&mut self) -> Value {
        loop {
            let message = tokio::time::timeout(Duration::from_secs(5), self.socket.next())
                .await
                .expect("timed out waiting for a frame")
                .expect("socket closed")
                .expect("frame error");
            match message {
                Message::Text(text) => return serde_json::from_str(&text).expect("json frame"),
                Message::Ping(_) | Message::Pong(_) => {}
                other => panic!("unexpected frame: {other:?}"),
            }
        }
    }

    async fn close_code(&mut self) -> Option<u16> {
        loop {
            let message = tokio::time::timeout(Duration::from_secs(5), self.socket.next())
                .await
                .expect("timed out waiting for close")?
                .expect("frame error");
            if let Message::Close(frame) = message {
                return frame.map(|frame| u16::from(frame.code));
            }
        }
    }
}

fn hello(protocol_version: u32) -> Value {
    json!({
        "type": "hello",
        "clientId": "it-client",
        "clientType": "cli",
        "protocolVersion": protocol_version
    })
}

#[tokio::test]
async fn handshake_answers_server_info() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;

    ws.send(hello(1)).await;
    let frame = ws.next_json().await;
    assert_eq!(frame["type"], "session");
    assert_eq!(frame["message"]["type"], "status");
    assert_eq!(frame["message"]["payload"]["status"], "server_info");

    let payload = &frame["message"]["payload"];
    assert_eq!(payload["serverId"], harness.server_id.as_str());
    assert_eq!(payload["protocolVersion"], 1);
    assert_eq!(payload["listen"], harness.addr.as_str());
    assert_eq!(payload["features"]["projectList"], true);

    drop(ws);
    drop(harness);
}

#[tokio::test]
async fn project_list_echoes_the_request_id() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    ws.send(hello(1)).await;
    let _ = ws.next_json().await;

    ws.send(json!({
        "type": "session",
        "message": { "type": "project.list.request", "requestId": "req-1" }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "project.list.response");
    assert_eq!(frame["message"]["payload"]["requestId"], "req-1");
    assert_eq!(frame["message"]["payload"]["projects"], json!([]));

    drop(ws);
    drop(harness);
}

#[tokio::test]
async fn unknown_request_gets_a_typed_rpc_error() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    ws.send(hello(1)).await;
    let _ = ws.next_json().await;

    ws.send(json!({
        "type": "session",
        "message": { "type": "agent.list.request", "requestId": "req-2" }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "rpc_error");
    assert_eq!(frame["message"]["payload"]["requestId"], "req-2");
    assert_eq!(
        frame["message"]["payload"]["requestType"],
        "agent.list.request"
    );
    assert_eq!(frame["message"]["payload"]["code"], "unsupported_request");

    drop(ws);
    drop(harness);
}

#[tokio::test]
async fn stale_protocol_version_is_refused() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;

    ws.send(hello(0)).await;
    let frame = ws.next_json().await;
    assert_eq!(frame["type"], "hello.rejected");
    assert_eq!(frame["reason"], "incompatible_protocol");
    assert_eq!(frame["accepts"], json!(["password"]));

    let code = ws.close_code().await;
    assert_eq!(code, Some(CloseCode::IncompatibleProtocol as u16));

    drop(harness);
}
