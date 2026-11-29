//! File transfer: download tokens and the HTTP route, binary reads, and uploads.
//!
//! The download route is the only place this daemon hands a file to a request that is not a socket message,
//! so the tests pin its statuses and headers as well as the token's single use. Every test builds its own
//! directory and its own home.

mod common;

use std::path::{Path, PathBuf};

use common::git_repo::{register_workspace, Repo};
use common::{handshake, Harness, Ws};
use serde_json::{json, Value};

const OUTSIDE: &str = "Access outside of workspace is not allowed";

async fn daemon_over(cwd: &Path) -> (Harness, Ws) {
    let home = Harness::scratch_home();
    register_workspace(&home, cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    (harness, ws)
}

async fn ask(ws: &mut Ws, message: Value, expect: &str) -> Value {
    ws.send(json!({ "type": "session", "message": message }))
        .await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], expect, "got {frame}");
    frame["message"]["payload"].clone()
}

async fn token(ws: &mut Ws, cwd: &str, path: &str) -> Value {
    ask(
        ws,
        json!({ "type": "file_download_token_request", "requestId": "d-1",
                "cwd": cwd, "path": path }),
        "file_download_token_response",
    )
    .await
}

/// A plain HTTP/1.1 GET, read to the end: the daemon streams the body and closes.
async fn http_get(addr: &str, target: &str) -> (u16, Vec<(String, String)>, Vec<u8>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let request = format!("GET {target} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.expect("write");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read");

    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("headers end");
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let body = raw[split + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .expect("status line");
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_lowercase(), value.trim().to_string()))
        .collect();
    (status, headers, body)
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

// ------------------------------------------------------------------ download token

#[tokio::test]
async fn a_token_names_the_file_it_downloads() {
    let repo = Repo::new("download-token");
    repo.write("docs/report.txt", "hello");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = token(&mut ws, &repo.root().to_string_lossy(), "docs/report.txt").await;
    assert_eq!(answer["error"], Value::Null, "answer = {answer}");
    assert_eq!(answer["path"], "docs/report.txt");
    assert_eq!(answer["fileName"], "report.txt");
    assert_eq!(answer["mimeType"], "text/plain");
    assert_eq!(answer["size"], 5);
    assert_eq!(answer["requestId"], "d-1");
    assert!(
        answer["token"]
            .as_str()
            .is_some_and(|value| !value.is_empty()),
        "answer = {answer}"
    );
}

#[tokio::test]
async fn a_blank_cwd_is_refused() {
    let repo = Repo::new("download-blank");
    repo.write("a.txt", "a");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = token(&mut ws, "   ", "a.txt").await;
    assert_eq!(answer["error"], "cwd is required");
    assert_eq!(answer["token"], Value::Null);
    assert_eq!(answer["fileName"], Value::Null);
}

#[tokio::test]
async fn a_download_cannot_leave_the_workspace() {
    let repo = Repo::new("download-escape");
    repo.write("a.txt", "a");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = token(&mut ws, &repo.root().to_string_lossy(), "../secret.txt").await;
    assert_eq!(answer["error"], OUTSIDE);
    assert_eq!(answer["token"], Value::Null);
}

#[tokio::test]
async fn a_directory_and_a_missing_file_are_refused() {
    let repo = Repo::new("download-refusals");
    repo.write("docs/a.txt", "a");
    let (_harness, mut ws) = daemon_over(repo.root()).await;
    let cwd = repo.root().to_string_lossy().to_string();

    let directory = token(&mut ws, &cwd, "docs").await;
    assert_eq!(directory["error"], "Requested path is not a file");
    assert_eq!(directory["token"], Value::Null);

    let missing = token(&mut ws, &cwd, "nope.txt").await;
    assert!(
        missing["error"]
            .as_str()
            .is_some_and(|value| !value.is_empty()),
        "answer = {missing}"
    );
    assert_eq!(missing["token"], Value::Null);
}

// ------------------------------------------------------------------ the HTTP route

#[tokio::test]
async fn the_token_downloads_the_file_exactly_once() {
    let repo = Repo::new("download-once");
    repo.write("docs/report.txt", "hello");
    let (harness, mut ws) = daemon_over(repo.root()).await;

    let answer = token(&mut ws, &repo.root().to_string_lossy(), "docs/report.txt").await;
    let value = answer["token"].as_str().expect("token").to_string();
    let target = format!("/api/files/download?token={value}");

    let (status, headers, body) = http_get(&harness.addr, &target).await;
    assert_eq!(status, 200);
    assert_eq!(body, b"hello");
    assert_eq!(header(&headers, "content-type"), Some("text/plain"));
    assert_eq!(header(&headers, "content-length"), Some("5"));
    assert_eq!(
        header(&headers, "content-disposition"),
        Some("attachment; filename=\"report.txt\"")
    );

    let (status, _, body) = http_get(&harness.addr, &target).await;
    assert_eq!(status, 403);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["error"],
        "Invalid or expired token"
    );
}

#[tokio::test]
async fn a_non_ascii_name_gets_the_extended_disposition() {
    let repo = Repo::new("download-non-ascii");
    repo.write("informe año.txt", "hola");
    let (harness, mut ws) = daemon_over(repo.root()).await;

    let answer = token(&mut ws, &repo.root().to_string_lossy(), "informe año.txt").await;
    let value = answer["token"].as_str().expect("token").to_string();
    let (status, headers, _) =
        http_get(&harness.addr, &format!("/api/files/download?token={value}")).await;

    assert_eq!(status, 200);
    let disposition = header(&headers, "content-disposition").expect("disposition");
    assert_eq!(
        disposition,
        "attachment; filename=\"informe a?o.txt\"; filename*=UTF-8''informe%20a%C3%B1o.txt"
    );
}

#[tokio::test]
async fn a_missing_or_unknown_token_is_refused() {
    let repo = Repo::new("download-bad-token");
    repo.write("a.txt", "a");
    let (harness, _ws) = daemon_over(repo.root()).await;

    let (status, _, body) = http_get(&harness.addr, "/api/files/download").await;
    assert_eq!(status, 400);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["error"],
        "Missing download token"
    );

    let (status, _, body) = http_get(&harness.addr, "/api/files/download?token=unknown").await;
    assert_eq!(status, 403);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["error"],
        "Invalid or expired token"
    );
}

#[tokio::test]
async fn a_file_deleted_after_its_token_is_not_found() {
    let repo = Repo::new("download-gone");
    repo.write("a.txt", "a");
    let (harness, mut ws) = daemon_over(repo.root()).await;

    let answer = token(&mut ws, &repo.root().to_string_lossy(), "a.txt").await;
    let value = answer["token"].as_str().expect("token").to_string();
    std::fs::remove_file(repo.root().join("a.txt")).unwrap();

    let (status, _, body) =
        http_get(&harness.addr, &format!("/api/files/download?token={value}")).await;
    assert_eq!(status, 404);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["error"],
        "File not found"
    );
}

// ------------------------------------------------------------------ binary reads

/// One decoded file-transfer frame.
#[derive(Debug)]
enum Frame {
    Begin {
        request_id: String,
        metadata: Value,
    },
    Chunk {
        request_id: String,
        payload: Vec<u8>,
    },
    End {
        request_id: String,
    },
}

fn decode_frame(bytes: &[u8]) -> Frame {
    let opcode = bytes[0];
    let id_len = usize::from(bytes[1]);
    let id = String::from_utf8(bytes[2..2 + id_len].to_vec()).unwrap();
    let body = &bytes[2 + id_len..];
    match opcode {
        0x10 => {
            let len = usize::from(u16::from_be_bytes([body[0], body[1]]));
            assert_eq!(len, body.len() - 2, "metadata length");
            let metadata = serde_json::from_slice(&body[2..]).expect("metadata json");
            Frame::Begin {
                request_id: id,
                metadata,
            }
        }
        0x11 => Frame::Chunk {
            request_id: id,
            payload: body.to_vec(),
        },
        0x12 => {
            assert!(body.is_empty(), "an end frame carries no payload");
            Frame::End { request_id: id }
        }
        other => panic!("unexpected opcode 0x{other:02x}"),
    }
}

/// Reads a whole transfer, and asserts that nothing answered it as text.
async fn read_transfer(ws: &mut Ws, id: &str) -> (Value, Vec<u8>) {
    let first = decode_frame(&binary(ws).await);
    let Frame::Begin {
        request_id,
        metadata,
    } = first
    else {
        panic!("first frame is not a begin: {first:?}");
    };
    assert_eq!(request_id, id);
    let mut bytes = Vec::new();
    loop {
        let frame = decode_frame(&binary(ws).await);
        match frame {
            Frame::Chunk {
                request_id,
                payload,
            } => {
                assert_eq!(request_id, id, "a chunk carries its transfer's id");
                assert!(!payload.is_empty(), "a chunk carries bytes");
                bytes.extend_from_slice(&payload);
            }
            Frame::End { request_id } => {
                assert_eq!(request_id, id);
                break;
            }
            Frame::Begin { .. } => panic!("a second begin"),
        }
    }
    // A ping proves no text answer was queued behind the frames.
    ws.send(json!({ "type": "session", "message": {
        "type": "ping", "requestId": "p-1", "clientSentAt": 1_730_000_000_000_i64 } }))
        .await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "pong", "got {frame}");
    (metadata, bytes)
}

async fn binary(ws: &mut Ws) -> Vec<u8> {
    use tokio_tungstenite::tungstenite::Message;
    loop {
        match ws.next_raw().await {
            Message::Binary(bytes) => return bytes.to_vec(),
            Message::Ping(_) | Message::Pong(_) => {}
            other => panic!("expected a binary frame, got {other:?}"),
        }
    }
}

/// Sends a binary-capable read without waiting for an answer: its frames are not a JSON message.
async fn send_explorer(ws: &mut Ws, cwd: &Path, path: &str, request_id: &str) {
    ws.send(json!({ "type": "session", "message": {
        "type": "file_explorer_request", "requestId": request_id,
        "cwd": cwd.to_string_lossy(), "path": path,
        "mode": "file", "acceptBinary": true } }))
        .await;
}

async fn read_file(ws: &mut Ws, cwd: &Path, path: &str, max_bytes: Option<u64>) -> Value {
    let mut message = json!({ "type": "file_explorer_request", "requestId": "b-1",
        "cwd": cwd.to_string_lossy(), "path": path, "mode": "file", "acceptBinary": true });
    if let Some(limit) = max_bytes {
        message["maxBytes"] = json!(limit);
    }
    ask(ws, message, "file_explorer_response").await
}

#[tokio::test]
async fn a_binary_read_sends_the_file_as_frames() {
    let repo = Repo::new("binary-read");
    repo.write("docs/notes.txt", "hello world");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    send_explorer(&mut ws, repo.root(), "docs/notes.txt", "b-1").await;

    let (metadata, bytes) = read_transfer(&mut ws, "b-1").await;
    assert_eq!(bytes, b"hello world");
    assert_eq!(metadata["mime"], "text/plain");
    assert_eq!(metadata["size"], 11);
    assert_eq!(metadata["encoding"], "utf-8");
    assert!(
        metadata["modifiedAt"]
            .as_str()
            .is_some_and(|value| !value.is_empty()),
        "metadata = {metadata}"
    );
    assert!(
        metadata["revision"]
            .as_str()
            .is_some_and(|value| value.starts_with("11:")),
        "metadata = {metadata}"
    );
}

#[tokio::test]
async fn a_large_file_arrives_in_several_chunks() {
    let repo = Repo::new("binary-large");
    let body = "x".repeat(600 * 1024);
    repo.write("big.txt", &body);
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    send_explorer(&mut ws, repo.root(), "big.txt", "b-2").await;

    let first = decode_frame(&binary(&mut ws).await);
    let Frame::Begin { metadata, .. } = first else {
        panic!("not a begin");
    };
    let mut bytes = Vec::new();
    let mut chunks = 0;
    loop {
        let frame = decode_frame(&binary(&mut ws).await);
        match frame {
            Frame::Chunk {
                request_id,
                payload,
            } => {
                assert_eq!(request_id, "b-2");
                chunks += 1;
                bytes.extend_from_slice(&payload);
            }
            Frame::End { .. } => break,
            Frame::Begin { .. } => panic!("a second begin"),
        }
    }
    assert!(chunks >= 2, "600 KiB should not fit one chunk");
    assert_eq!(bytes.len(), body.len());
    assert_eq!(bytes, body.as_bytes());
    assert_eq!(metadata["size"], body.len());
}

#[tokio::test]
async fn a_binary_read_over_the_limit_falls_back_to_the_error_answer() {
    let repo = Repo::new("binary-limit");
    repo.write("a.txt", &"y".repeat(100));
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = read_file(&mut ws, repo.root(), "a.txt", Some(10)).await;
    assert_eq!(answer["error"], "File is too large to display");
    assert_eq!(answer["file"], Value::Null);
}

#[tokio::test]
async fn a_binary_read_of_a_directory_or_an_escape_is_an_error_answer() {
    let repo = Repo::new("binary-refusals");
    repo.write("docs/a.txt", "a");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let directory = read_file(&mut ws, repo.root(), "docs", None).await;
    assert_eq!(directory["error"], "Requested path is not a file");

    let escape = read_file(&mut ws, repo.root(), "../outside.txt", None).await;
    assert_eq!(escape["error"], OUTSIDE);
}

#[tokio::test]
async fn a_binary_read_of_an_image_declares_binary_bytes() {
    let repo = Repo::new("binary-image");
    // A PNG header is enough for the extension-based classifier.
    repo.write_bytes(
        "logo.png",
        &[0x89, b'P', b'N', b'G', 13, 10, 26, 10, 0, 0, 0, 13],
    );
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    send_explorer(&mut ws, repo.root(), "logo.png", "b-3").await;

    let (metadata, bytes) = read_transfer(&mut ws, "b-3").await;
    assert_eq!(metadata["mime"], "image/png");
    assert_eq!(metadata["encoding"], "binary");
    assert_eq!(bytes.len(), 12);
}

// ------------------------------------------------------------------ uploads

fn upload_frame(id: &str, opcode: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![opcode, u8::try_from(id.len()).unwrap()];
    out.extend_from_slice(id.as_bytes());
    out.extend_from_slice(body);
    out
}

fn begin_frame(id: &str, size: u64, encoding: &str) -> Vec<u8> {
    let metadata = format!(
        "{{\"mime\":\"text/plain\",\"size\":{size},\"encoding\":\"{encoding}\",\
         \"modifiedAt\":\"2026-01-01T00:00:00Z\"}}"
    );
    let mut body = Vec::new();
    body.extend_from_slice(&u16::try_from(metadata.len()).unwrap().to_be_bytes());
    body.extend_from_slice(metadata.as_bytes());
    upload_frame(id, 0x10, &body)
}

async fn send_binary(ws: &mut Ws, bytes: Vec<u8>) {
    use futures_util::SinkExt;
    ws.socket
        .send(tokio_tungstenite::tungstenite::Message::Binary(
            bytes.into(),
        ))
        .await
        .expect("binary send");
}

async fn upload_request(ws: &mut Ws, id: &str, file_name: &str, size: u64) {
    ws.send(json!({ "type": "session", "message": {
        "type": "file.upload.request", "requestId": id,
        "fileName": file_name, "mimeType": "text/plain", "size": size,
        "modifiedAt": "2026-01-01T00:00:00Z" } }))
        .await;
}

async fn assert_silent(ws: &mut Ws, millis: u64) {
    use futures_util::StreamExt;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(millis);
    loop {
        match tokio::time::timeout_at(deadline, ws.socket.next()).await {
            Err(_) => return,
            Ok(Some(Ok(
                tokio_tungstenite::tungstenite::Message::Ping(_)
                | tokio_tungstenite::tungstenite::Message::Pong(_),
            ))) => {}
            other => panic!("expected no answer yet, got {other:?}"),
        }
    }
}

async fn upload_answer(ws: &mut Ws) -> Value {
    let frame = ws.next_json().await;
    assert_eq!(
        frame["message"]["type"], "file.upload.response",
        "got {frame}"
    );
    frame["message"]["payload"].clone()
}

#[tokio::test]
async fn an_upload_is_answered_only_when_it_ends() {
    let repo = Repo::new("upload-deferred");
    let (harness, mut ws) = daemon_over(repo.root()).await;
    let home = harness.home.root().to_path_buf();

    upload_request(&mut ws, "u-1", "notes.txt", 5).await;
    assert_silent(&mut ws, 300).await;

    send_binary(&mut ws, begin_frame("u-1", 5, "binary")).await;
    send_binary(&mut ws, upload_frame("u-1", 0x11, b"hel")).await;
    assert_silent(&mut ws, 300).await;
    send_binary(&mut ws, upload_frame("u-1", 0x11, b"lo")).await;
    send_binary(&mut ws, upload_frame("u-1", 0x12, b"")).await;

    let answer = upload_answer(&mut ws).await;
    assert_eq!(answer["error"], Value::Null, "answer = {answer}");
    assert_eq!(answer["requestId"], "u-1");
    let file = &answer["file"];
    assert_eq!(file["type"], "uploaded_file");
    assert_eq!(file["fileName"], "notes.txt");
    assert_eq!(file["mimeType"], "text/plain");
    assert_eq!(file["size"], 5);
    let stored = PathBuf::from(file["path"].as_str().expect("path"));
    assert!(
        stored.starts_with(home.join("uploads")),
        "path = {stored:?}"
    );
    assert_eq!(std::fs::read(&stored).unwrap(), b"hello");
    assert!(file["id"].as_str().unwrap().starts_with("upload_"));
}

#[tokio::test]
async fn a_short_upload_is_a_size_mismatch_and_leaves_nothing_behind() {
    let repo = Repo::new("upload-short");
    let (harness, mut ws) = daemon_over(repo.root()).await;

    upload_request(&mut ws, "u-2", "short.txt", 5).await;
    send_binary(&mut ws, begin_frame("u-2", 5, "binary")).await;
    send_binary(&mut ws, upload_frame("u-2", 0x11, b"hel")).await;
    send_binary(&mut ws, upload_frame("u-2", 0x12, b"")).await;

    let answer = upload_answer(&mut ws).await;
    assert_eq!(
        answer["error"],
        "Upload size mismatch: expected 5, received 3."
    );
    assert_eq!(answer["file"], Value::Null);
    assert!(!harness
        .home
        .root()
        .join("uploads")
        .join("upload_failed")
        .exists());
    let leftovers =
        std::fs::read_dir(harness.home.root().join("uploads")).map_or(0, std::fs::ReadDir::count);
    assert_eq!(leftovers, 0, "a failed upload removes its directory");
}

#[tokio::test]
async fn a_chunk_before_begin_is_refused() {
    let repo = Repo::new("upload-before-begin");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    upload_request(&mut ws, "u-3", "a.txt", 3).await;
    send_binary(&mut ws, upload_frame("u-3", 0x11, b"abc")).await;

    let answer = upload_answer(&mut ws).await;
    assert_eq!(answer["error"], "Upload chunks arrived before file begin.");
    assert_eq!(answer["file"], Value::Null);
}

#[tokio::test]
async fn an_upload_over_its_declared_size_is_refused() {
    let repo = Repo::new("upload-too-big");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    upload_request(&mut ws, "u-4", "a.txt", 2).await;
    send_binary(&mut ws, begin_frame("u-4", 2, "binary")).await;
    send_binary(&mut ws, upload_frame("u-4", 0x11, b"abc")).await;

    let answer = upload_answer(&mut ws).await;
    assert_eq!(
        answer["error"],
        "Upload exceeded declared size: expected 2, received 3."
    );
}

#[tokio::test]
async fn an_uploaded_name_cannot_escape_its_directory() {
    let repo = Repo::new("upload-name");
    let (harness, mut ws) = daemon_over(repo.root()).await;

    upload_request(&mut ws, "u-5", "../../evil.txt", 2).await;
    send_binary(&mut ws, begin_frame("u-5", 2, "binary")).await;
    send_binary(&mut ws, upload_frame("u-5", 0x11, b"hi")).await;
    send_binary(&mut ws, upload_frame("u-5", 0x12, b"")).await;

    let answer = upload_answer(&mut ws).await;
    assert_eq!(answer["file"]["fileName"], "evil.txt", "answer = {answer}");
    let stored = PathBuf::from(answer["file"]["path"].as_str().expect("path"));
    assert_eq!(
        stored.parent().unwrap().parent().unwrap(),
        harness.home.root().join("uploads")
    );
    assert!(!harness.home.root().join("evil.txt").exists());
    assert_eq!(std::fs::read(&stored).unwrap(), b"hi");
}

#[tokio::test]
async fn frames_for_an_unknown_upload_are_ignored() {
    let repo = Repo::new("upload-unknown");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    send_binary(&mut ws, begin_frame("nobody", 1, "binary")).await;
    send_binary(&mut ws, upload_frame("nobody", 0x12, b"")).await;
    assert_silent(&mut ws, 300).await;

    ws.send(json!({ "type": "session", "message": {
        "type": "ping", "requestId": "p-9", "clientSentAt": 1_730_000_000_000_i64 } }))
        .await;
    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "pong");
}
