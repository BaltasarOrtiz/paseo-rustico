//! The project icon: the favicon a workspace already has, served inline as base64.
//!
//! Every test builds its own directory and home. The interesting cases are the search order and the two
//! refusals upstream makes: an icon over 32 KiB and one whose image is not square.

mod common;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use common::git_repo::{register_workspace, Repo};
use common::{handshake, Harness, Ws};
use serde_json::{json, Value};
use std::path::Path;

const OUTSIDE: &str = "Access outside of workspace is not allowed";

async fn daemon_over(cwd: &Path) -> (Harness, Ws) {
    let home = Harness::scratch_home();
    register_workspace(&home, cwd, None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;
    (harness, ws)
}

async fn icon(ws: &mut Ws, cwd: &str) -> Value {
    ws.send(json!({ "type": "session", "message": {
        "type": "project_icon_request", "requestId": "i-1", "cwd": cwd } }))
        .await;
    let frame = ws.next_json().await;
    assert_eq!(
        frame["message"]["type"], "project_icon_response",
        "got {frame}"
    );
    frame["message"]["payload"].clone()
}

/// A PNG header: the signature and an IHDR chunk, which is all the dimensions need.
fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    out.extend_from_slice(&[0, 0, 0, 13]);
    out.extend_from_slice(b"IHDR");
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
    out
}

fn ico_with_png_frame(frame: &[u8]) -> Vec<u8> {
    let mut out = vec![0, 0, 1, 0, 1, 0];
    out.push(16);
    out.push(16);
    out.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    out.extend_from_slice(&u32::try_from(frame.len()).unwrap().to_le_bytes());
    out.extend_from_slice(&22_u32.to_le_bytes());
    out.extend_from_slice(frame);
    out
}

#[tokio::test]
async fn a_priority_directory_wins_over_the_root() {
    let repo = Repo::new("icon-priority");
    repo.write_bytes("logo.png", &png(64, 64));
    repo.write(
        "public/favicon.svg",
        "<svg xmlns='http://www.w3.org/2000/svg'/>",
    );
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = icon(&mut ws, &repo.root().to_string_lossy()).await;
    assert_eq!(answer["error"], Value::Null, "answer = {answer}");
    assert_eq!(answer["cwd"], repo.root().to_string_lossy().as_ref());
    assert_eq!(answer["icon"]["mimeType"], "image/svg+xml");
    let data = STANDARD
        .decode(answer["icon"]["data"].as_str().expect("data"))
        .unwrap();
    assert_eq!(data, b"<svg xmlns='http://www.w3.org/2000/svg'/>");
}

#[tokio::test]
async fn a_square_png_at_the_root_is_served() {
    let repo = Repo::new("icon-root");
    repo.write_bytes("logo.png", &png(48, 48));
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = icon(&mut ws, &repo.root().to_string_lossy()).await;
    assert_eq!(answer["icon"]["mimeType"], "image/png");
}

#[tokio::test]
async fn no_icon_is_an_empty_answer() {
    let repo = Repo::new("icon-none");
    repo.write("README.md", "nothing to see");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = icon(&mut ws, &repo.root().to_string_lossy()).await;
    assert_eq!(answer["icon"], Value::Null);
    assert_eq!(answer["error"], Value::Null);
}

#[tokio::test]
async fn an_icon_over_the_cap_or_not_square_is_null() {
    let repo = Repo::new("icon-refusals");
    let mut big = png(64, 64);
    big.resize(33 * 1024, 0);
    repo.write_bytes("big/logo.png", &big);
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = icon(&mut ws, &repo.root().to_string_lossy()).await;
    assert_eq!(answer["icon"], Value::Null);

    repo.write_bytes("big/logo.png", &png(64, 32));
    let answer = icon(&mut ws, &repo.root().to_string_lossy()).await;
    assert_eq!(answer["icon"], Value::Null, "answer = {answer}");
}

#[tokio::test]
async fn an_ico_is_served_as_its_largest_png_frame() {
    let repo = Repo::new("icon-ico");
    let frame = png(32, 32);
    repo.write_bytes("public/favicon.ico", &ico_with_png_frame(&frame));
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = icon(&mut ws, &repo.root().to_string_lossy()).await;
    assert_eq!(answer["icon"]["mimeType"], "image/png");
    let data = STANDARD
        .decode(answer["icon"]["data"].as_str().expect("data"))
        .unwrap();
    assert_eq!(data, frame);
}

#[tokio::test]
async fn a_directory_outside_every_workspace_is_refused() {
    let repo = Repo::new("icon-outside");
    let (_harness, mut ws) = daemon_over(repo.root()).await;
    let elsewhere = common::git_repo::Repo::new("icon-elsewhere");

    let answer = icon(&mut ws, &elsewhere.root().to_string_lossy()).await;
    assert_eq!(answer["error"], OUTSIDE);
    assert_eq!(answer["icon"], Value::Null);

    let blank = icon(&mut ws, "   ").await;
    assert_eq!(blank["error"], OUTSIDE);
}
