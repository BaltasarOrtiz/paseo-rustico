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
        Self::start_with(None).await
    }

    async fn start_with(password: Option<&str>) -> Self {
        let password = password.map(ToOwned::to_owned);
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
                    password,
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

    async fn next_raw(&mut self) -> Message {
        tokio::time::timeout(Duration::from_secs(5), self.socket.next())
            .await
            .expect("timed out waiting for a frame")
            .expect("socket closed")
            .expect("frame error")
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

/// Sends one raw HTTP/1.1 GET and returns the status code.
async fn http_get_status(addr: &str, path: &str, bearer: Option<&str>) -> u16 {
    let authorization = bearer.map(|token| format!("Bearer {token}"));
    http_get_status_with(addr, path, authorization.as_deref()).await
}

/// Like [`http_get_status`], with a raw `Authorization` header value.
async fn http_get_status_with(addr: &str, path: &str, authorization: Option<&str>) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let auth = authorization
        .map(|value| format!("Authorization: {value}\r\n"))
        .unwrap_or_default();
    let request = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\n{auth}Connection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.expect("write");
    let mut response = String::new();
    stream.read_to_string(&mut response).await.expect("read");
    response
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .expect("status line")
}

async fn handshake(ws: &mut Ws) {
    ws.send(hello(1)).await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["payload"]["status"], "server_info");
}

async fn assert_project_list_answers(ws: &mut Ws, request_id: &str) {
    ws.send(json!({
        "type": "session",
        "message": { "type": "project.list.request", "requestId": request_id }
    }))
    .await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "project.list.response");
    assert_eq!(frame["message"]["payload"]["requestId"], request_id);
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

#[tokio::test]
async fn liveness_uses_transport_pings_not_session_messages() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    // The first liveness tick fires right after the handshake.
    match ws.next_raw().await {
        Message::Ping(_) => {}
        other => panic!("expected a transport ping, got {other:?}"),
    }
}

#[tokio::test]
async fn client_events_get_no_reply() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({ "type": "session", "message": { "type": "pong" } }))
        .await;
    // A modelled server-to-client type with a broken body is still an event, not a request.
    ws.send(json!({ "type": "session", "message": { "type": "status", "payload": 42 } }))
        .await;
    assert_project_list_answers(&mut ws, "after-events").await;
}

#[tokio::test]
async fn malformed_known_request_is_an_invalid_request() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": { "type": "project.list.request", "requestId": "bad-1", "includeArchived": "yes" }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "rpc_error");
    assert_eq!(frame["message"]["payload"]["requestId"], "bad-1");
    assert_eq!(
        frame["message"]["payload"]["requestType"],
        "project.list.request"
    );
    assert_eq!(frame["message"]["payload"]["code"], "invalid_request");
}

#[tokio::test]
async fn unparsable_frame_keeps_the_socket_open() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.socket
        .send(Message::Text("not json".into()))
        .await
        .expect("send");
    assert_project_list_answers(&mut ws, "after-garbage").await;
}

#[tokio::test]
async fn messages_up_to_the_contract_limit_are_accepted_and_larger_ones_close_1009() {
    use paseo_proto::limits::MAX_WEBSOCKET_MESSAGE_BYTES;

    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    // Above the 64 MiB transport default, below the 100 MiB contract.
    let filler = "x".repeat(70 * 1024 * 1024);
    ws.send(json!({ "type": "session", "message": { "type": "bulk.event", "data": filler } }))
        .await;
    assert_project_list_answers(&mut ws, "after-bulk").await;

    // Write only the header of a masked text frame that declares one byte over the limit. The
    // daemon rejects on the declared length; sending the whole body would race the close
    // against a TCP reset caused by unread bytes.
    {
        use tokio::io::AsyncWriteExt;
        let declared = u64::try_from(MAX_WEBSOCKET_MESSAGE_BYTES + 1).unwrap();
        let mut header = vec![0x81, 0x80 | 127];
        header.extend_from_slice(&declared.to_be_bytes());
        header.extend_from_slice(&[1, 2, 3, 4]);
        let tokio_tungstenite::MaybeTlsStream::Plain(tcp) = ws.socket.get_mut() else {
            panic!("expected a plain TCP stream");
        };
        tcp.write_all(&header).await.expect("write header");
    }
    assert_eq!(ws.close_code().await, Some(CloseCode::TooLarge as u16));
}

#[tokio::test]
async fn password_is_checked_on_the_hello() {
    let harness = Harness::start_with(Some("s3cret")).await;

    let mut ws = harness.connect().await;
    let mut wrong = hello(1);
    wrong["auth"] = json!({ "kind": "password", "password": "nope" });
    ws.send(wrong).await;
    let frame = ws.next_json().await;
    assert_eq!(frame["type"], "hello.rejected");
    assert_eq!(frame["reason"], "incorrect_password");

    let mut ws = harness.connect().await;
    let mut right = hello(1);
    right["auth"] = json!({ "kind": "password", "password": "s3cret" });
    ws.send(right).await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["payload"]["status"], "server_info");
}

#[tokio::test]
async fn status_requires_the_bearer_token_when_a_password_is_set() {
    let harness = Harness::start_with(Some("s3cret")).await;

    assert_eq!(
        http_get_status(&harness.addr, "/api/health", None).await,
        200
    );
    assert_eq!(
        http_get_status(&harness.addr, "/api/status", None).await,
        401
    );
    assert_eq!(
        http_get_status(&harness.addr, "/api/status", Some("wrong")).await,
        401
    );
    assert_eq!(
        http_get_status_with(&harness.addr, "/api/status", Some("Basic s3cret")).await,
        401
    );
    assert_eq!(
        http_get_status_with(&harness.addr, "/api/status", Some("bearer s3cret")).await,
        200
    );
    assert_eq!(
        http_get_status(&harness.addr, "/api/status", Some("s3cret")).await,
        200
    );
}

#[tokio::test]
async fn status_is_open_without_a_password_on_loopback() {
    let harness = Harness::start().await;
    assert_eq!(
        http_get_status(&harness.addr, "/api/status", None).await,
        200
    );
}

#[tokio::test]
async fn non_loopback_listen_without_a_password_is_refused() {
    let root = std::env::temp_dir().join(format!("paseo-it-{}", uuid::Uuid::new_v4()));
    let home = PaseoHome::at(&root);
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        paseo_daemon::run(paseo_daemon::RunOptions {
            home: home.clone(),
            config: DaemonConfig::default(),
            listen: Some("0.0.0.0:0".to_string()),
            password: None,
        }),
    )
    .await
    .expect("run must refuse immediately instead of serving");
    let _ = std::fs::remove_dir_all(&root);

    let error = result.expect_err("an open non-loopback daemon must not start");
    assert!(
        error.to_string().contains("PASEO_PASSWORD"),
        "unexpected error: {error:#}"
    );
    assert!(PidRecord::read(&home.pid_path()).ok().flatten().is_none());
}
