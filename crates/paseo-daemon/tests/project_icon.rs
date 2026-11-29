//! The project icon: the favicon a workspace already has, served inline as base64.
//!
//! Every test builds its own directory and home. The interesting cases are the search order and the two
//! refusals upstream makes: an icon over 32 KiB and one whose image is not square.

mod common;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use common::git_repo::{register_workspace, Repo};
use common::{handshake, hello, Harness, Ws};
use serde_json::{json, Value};
use std::path::Path;

const OUTSIDE: &str = "Access outside of workspace is not allowed";
const PROJECT_NOT_FOUND: &str = "Project not found";
const UPDATE_FAILED: &str = "Failed to update project icon";
const ICON_TOO_LARGE: &str = "Icon must be 512 KB or smaller";
const ICON_UNSUPPORTED: &str = "Unsupported or invalid icon file";
const ICON_NOT_SQUARE: &str = "Icon must be a square image up to 1024x1024";

/// A real 1x1 PNG: the smallest file that is a valid icon by every rule.
const VALID_PNG: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D', b'R',
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0a, b'I', b'D', b'A', b'T', 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xae,
    0x42, 0x60, 0x82,
];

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

async fn set(ws: &mut Ws, project_id: &str, source: Value, request_id: &str) -> Value {
    ws.send(json!({ "type": "session", "message": {
        "type": "project.icon.set.request",
        "projectId": project_id,
        "source": source,
        "requestId": request_id } }))
        .await;
    let frame = ws.next_json().await;
    assert_eq!(
        frame["message"]["type"], "project.icon.set.response",
        "got {frame}"
    );
    frame["message"]["payload"].clone()
}

async fn get(ws: &mut Ws, project_id: &str) -> Value {
    ws.send(json!({ "type": "session", "message": {
        "type": "project.icon.get.request", "projectId": project_id, "requestId": "icon-get" } }))
        .await;
    let frame = ws.next_json().await;
    assert_eq!(
        frame["message"]["type"], "project.icon.get.response",
        "got {frame}"
    );
    frame["message"]["payload"].clone()
}

async fn upload(ws: &mut Ws, bytes: &[u8]) -> Value {
    set(
        ws,
        "prj_1",
        json!({ "type": "upload", "data": STANDARD.encode(bytes) }),
        "icon-set",
    )
    .await
}

/// The persisted record for a project, read straight off disk.
fn registry_entry(home: &paseo_store::PaseoHome, project_id: &str) -> Value {
    let raw = std::fs::read_to_string(home.projects_path()).expect("read registry");
    let records: Value = serde_json::from_str(&raw).expect("parse registry");
    records
        .as_array()
        .expect("registry array")
        .iter()
        .find(|record| record["projectId"] == project_id)
        .cloned()
        .expect("project entry")
}

/// Where the daemon stores one project's custom icon.
fn icon_file(home: &paseo_store::PaseoHome, project_id: &str) -> std::path::PathBuf {
    use std::fmt::Write as _;

    let mut hex = String::with_capacity(project_id.len() * 2);
    for byte in project_id.as_bytes() {
        let _ = write!(hex, "{byte:02x}");
    }
    home.root()
        .join("projects")
        .join("icons")
        .join(format!("{hex}.bin"))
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
async fn a_valid_png_upload_is_stored_and_served() {
    let repo = Repo::new("icon-upload");
    let (harness, mut ws) = daemon_over(repo.root()).await;

    let answer = upload(&mut ws, VALID_PNG).await;
    assert_eq!(answer["accepted"], true, "answer = {answer}");
    assert_eq!(answer["error"], Value::Null, "answer = {answer}");
    assert_eq!(answer["projectId"], "prj_1");
    assert_eq!(answer["requestId"], "icon-set");

    let revision = registry_entry(&harness.home, "prj_1")["customIconRevision"].clone();
    assert!(revision.is_string(), "revision = {revision}");
    assert_eq!(
        std::fs::read(icon_file(&harness.home, "prj_1")).expect("stored icon"),
        VALID_PNG
    );

    let answer = get(&mut ws, "prj_1").await;
    assert_eq!(answer["error"], Value::Null, "answer = {answer}");
    assert_eq!(answer["icon"]["mimeType"], "image/png");
    let data = STANDARD
        .decode(answer["icon"]["data"].as_str().expect("data"))
        .unwrap();
    assert_eq!(data, VALID_PNG);
}

#[tokio::test]
async fn a_get_before_any_set_is_empty() {
    let repo = Repo::new("icon-get-empty");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = get(&mut ws, "prj_1").await;
    assert_eq!(answer["icon"], Value::Null, "answer = {answer}");
    assert_eq!(answer["error"], Value::Null, "answer = {answer}");
    assert_eq!(answer["projectId"], "prj_1");
}

#[tokio::test]
async fn automatic_clears_the_stored_icon() {
    let repo = Repo::new("icon-automatic");
    let (harness, mut ws) = daemon_over(repo.root()).await;

    let answer = upload(&mut ws, VALID_PNG).await;
    assert_eq!(answer["accepted"], true, "answer = {answer}");
    assert!(icon_file(&harness.home, "prj_1").exists());

    let answer = set(
        &mut ws,
        "prj_1",
        json!({ "type": "automatic" }),
        "icon-automatic",
    )
    .await;
    assert_eq!(answer["accepted"], true, "answer = {answer}");
    assert_eq!(answer["error"], Value::Null, "answer = {answer}");
    assert!(!icon_file(&harness.home, "prj_1").exists());
    assert_eq!(
        registry_entry(&harness.home, "prj_1")["customIconRevision"],
        Value::Null
    );

    let answer = get(&mut ws, "prj_1").await;
    assert_eq!(answer["icon"], Value::Null, "answer = {answer}");
    assert_eq!(answer["error"], Value::Null, "answer = {answer}");
}

#[tokio::test]
async fn an_oversized_icon_is_refused() {
    let repo = Repo::new("icon-oversized");
    let (harness, mut ws) = daemon_over(repo.root()).await;

    let mut big = png(16, 16);
    big.resize(513 * 1024, 0);
    let answer = upload(&mut ws, &big).await;
    assert_eq!(answer["accepted"], false, "answer = {answer}");
    assert_eq!(answer["error"], ICON_TOO_LARGE);
    assert!(!icon_file(&harness.home, "prj_1").exists());
    assert_eq!(
        registry_entry(&harness.home, "prj_1")["customIconRevision"],
        Value::Null
    );
}

#[tokio::test]
async fn a_non_image_is_refused() {
    let repo = Repo::new("icon-not-image");
    let (harness, mut ws) = daemon_over(repo.root()).await;

    let answer = upload(&mut ws, b"this is not an image").await;
    assert_eq!(answer["accepted"], false, "answer = {answer}");
    assert_eq!(answer["error"], ICON_UNSUPPORTED);
    assert!(!icon_file(&harness.home, "prj_1").exists());
}

#[tokio::test]
async fn a_non_square_png_is_refused() {
    let repo = Repo::new("icon-not-square");
    let (harness, mut ws) = daemon_over(repo.root()).await;

    let answer = upload(&mut ws, &png(64, 32)).await;
    assert_eq!(answer["accepted"], false, "answer = {answer}");
    assert_eq!(answer["error"], ICON_NOT_SQUARE);
    assert!(!icon_file(&harness.home, "prj_1").exists());
}

#[tokio::test]
async fn an_icon_over_1024_is_refused() {
    let repo = Repo::new("icon-too-wide");
    let (harness, mut ws) = daemon_over(repo.root()).await;

    let answer = upload(&mut ws, &png(2048, 2048)).await;
    assert_eq!(answer["accepted"], false, "answer = {answer}");
    assert_eq!(answer["error"], ICON_NOT_SQUARE);
    assert!(!icon_file(&harness.home, "prj_1").exists());
}

#[tokio::test]
async fn an_unknown_project_is_refused() {
    let repo = Repo::new("icon-unknown");
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = set(
        &mut ws,
        "prj_missing",
        json!({ "type": "automatic" }),
        "icon-missing",
    )
    .await;
    assert_eq!(answer["accepted"], false, "answer = {answer}");
    assert_eq!(answer["error"], PROJECT_NOT_FOUND);

    let answer = get(&mut ws, "prj_missing").await;
    assert_eq!(answer["icon"], Value::Null, "answer = {answer}");
    assert_eq!(answer["error"], PROJECT_NOT_FOUND);
}

#[tokio::test]
async fn a_corrupt_registry_is_not_overwritten() {
    let repo = Repo::new("icon-corrupt");
    let (harness, mut ws) = daemon_over(repo.root()).await;

    std::fs::write(harness.home.projects_path(), b"not a registry").expect("corrupt the registry");
    let before = std::fs::read(harness.home.projects_path()).expect("read the corrupt registry");

    let answer = upload(&mut ws, VALID_PNG).await;
    assert_eq!(answer["accepted"], false, "answer = {answer}");
    assert_eq!(answer["error"], UPDATE_FAILED);
    assert_eq!(
        std::fs::read(harness.home.projects_path()).expect("read the corrupt registry"),
        before
    );
    assert!(!icon_file(&harness.home, "prj_1").exists());
}

#[tokio::test]
async fn a_stored_revision_is_written_and_listed() {
    let repo = Repo::new("icon-reload");
    let (harness, mut ws) = daemon_over(repo.root()).await;

    let answer = upload(&mut ws, VALID_PNG).await;
    assert_eq!(answer["accepted"], true, "answer = {answer}");
    let revision = registry_entry(&harness.home, "prj_1")["customIconRevision"].clone();
    assert!(revision.is_string(), "revision = {revision}");

    // A restart reads this file again, so the listed value proves what a reload would show.
    ws.send(json!({ "type": "session", "message": {
        "type": "project.list.request", "requestId": "projects-after-icon" } }))
        .await;
    let frame = ws.next_json().await;
    assert_eq!(
        frame["message"]["type"], "project.list.response",
        "got {frame}"
    );
    let listed = frame["message"]["payload"]["projects"]
        .as_array()
        .expect("projects")
        .iter()
        .find(|project| project["projectId"] == "prj_1")
        .cloned()
        .expect("project entry");
    assert_eq!(listed["projectCustomIconRevision"], revision);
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

#[tokio::test]
async fn the_server_claims_the_project_custom_icon_feature() {
    let repo = Repo::new("icon-feature");
    let home = Harness::scratch_home();
    register_workspace(&home, repo.root(), None);
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;

    ws.send(hello(1)).await;
    let frame = ws.next_json().await;
    let features = &frame["message"]["payload"]["features"];
    assert_eq!(
        features["projectCustomIcon"],
        json!(true),
        "both project.icon.get and project.icon.set are served; features = {features}"
    );
}

#[tokio::test]
async fn a_project_without_a_custom_icon_falls_back_to_its_own_favicon() {
    let repo = Repo::new("icon-fallback");
    let favicon = png(48, 48);
    repo.write_bytes("favicon.png", &favicon);
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = get(&mut ws, "prj_1").await;
    assert_eq!(answer["error"], Value::Null, "answer = {answer}");
    assert_eq!(answer["icon"]["mimeType"], "image/png", "answer = {answer}");
    let data = STANDARD
        .decode(answer["icon"]["data"].as_str().expect("data"))
        .unwrap();
    assert_eq!(data, favicon, "answer = {answer}");

    // The legacy request the app falls back to answers the same bytes.
    let legacy = icon(&mut ws, &repo.root().to_string_lossy()).await;
    assert_eq!(legacy["icon"]["data"], answer["icon"]["data"]);
    assert_eq!(legacy["icon"]["mimeType"], answer["icon"]["mimeType"]);
}

#[tokio::test]
async fn a_custom_icon_wins_and_automatic_restores_the_favicon() {
    let repo = Repo::new("icon-fallback-custom");
    let favicon = png(32, 32);
    repo.write_bytes("favicon.png", &favicon);
    let (_harness, mut ws) = daemon_over(repo.root()).await;

    let answer = upload(&mut ws, VALID_PNG).await;
    assert_eq!(answer["accepted"], true, "answer = {answer}");
    let answer = get(&mut ws, "prj_1").await;
    let data = STANDARD
        .decode(answer["icon"]["data"].as_str().expect("data"))
        .unwrap();
    assert_eq!(data, VALID_PNG, "the custom icon wins; answer = {answer}");

    let answer = set(
        &mut ws,
        "prj_1",
        json!({ "type": "automatic" }),
        "icon-automatic",
    )
    .await;
    assert_eq!(answer["accepted"], true, "answer = {answer}");
    let answer = get(&mut ws, "prj_1").await;
    assert_eq!(answer["error"], Value::Null, "answer = {answer}");
    let data = STANDARD
        .decode(answer["icon"]["data"].as_str().expect("data"))
        .unwrap();
    assert_eq!(
        data, favicon,
        "automatic falls back to the discovered icon; answer = {answer}"
    );
}
