//! File transfer: download tokens and the HTTP route, binary reads, and uploads.
//!
//! The download route is the only place this daemon hands a file to a request that is not a socket message,
//! so the tests pin its statuses and headers as well as the token's single use. Every test builds its own
//! directory and its own home.

mod common;

use std::path::Path;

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
