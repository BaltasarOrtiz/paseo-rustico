//! `get_providers_snapshot_request`: what the app's composer lists as selectable.

mod common;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use paseo_store::PaseoHome;
use serde_json::{json, Value};

use common::{handshake, Harness, Ws};

fn fake_claude() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fake-claude"))
}

/// A path where no claude binary exists, so the entry is unavailable.
fn missing_claude() -> PathBuf {
    std::env::temp_dir().join(format!(
        "paseo-it-claude-missing-{}",
        uuid::Uuid::new_v4().simple()
    ))
}

/// A path where no codex binary exists, so the entry is unavailable and nothing is probed.
fn missing_codex() -> PathBuf {
    std::env::temp_dir().join(format!(
        "paseo-it-codex-missing-{}",
        uuid::Uuid::new_v4().simple()
    ))
}

/// A real file that is not a codex app-server: the probe must fail its bounded fallback.
fn stub_codex() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "paseo-it-codex-stub-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::write(&path, b"not an app-server").expect("write the stub");
    path
}

async fn snapshot_both(claude: PathBuf, codex: PathBuf) -> (Harness, Value) {
    let home: PaseoHome = Harness::scratch_home();
    let harness = Harness::start_full_with_codex(home, None, None, Some(claude), Some(codex)).await;
    let mut ws: Ws = harness.connect().await;
    handshake(&mut ws).await;
    ws.send(json!({ "type": "session", "message": {
        "type": "get_providers_snapshot_request", "requestId": "ps-1"
    } }))
    .await;
    let frame = ws.next_json().await;
    assert_eq!(
        frame["message"]["type"], "get_providers_snapshot_response",
        "frame = {frame}"
    );
    let payload = frame["message"]["payload"].clone();
    (harness, payload)
}

async fn snapshot_with(codex: PathBuf) -> (Harness, Value) {
    snapshot_both(fake_claude(), codex).await
}

async fn snapshot(binary: PathBuf) -> (Harness, Value) {
    snapshot_both(binary, missing_codex()).await
}

#[tokio::test]
async fn claude_is_ready_when_the_binary_exists() {
    let (_harness, payload) = snapshot(fake_claude()).await;

    assert_eq!(payload["requestId"], "ps-1");
    assert!(payload["generatedAt"].is_string(), "payload = {payload}");
    let entries = payload["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 2);

    let claude = &entries[0];
    assert_eq!(claude["provider"], "claude");
    assert_eq!(claude["status"], "ready");
    assert_eq!(claude["enabled"], true);
    assert_eq!(claude["label"], "Claude");
    assert_eq!(claude["defaultModeId"], "default");
    let offered = claude["modes"].as_array().expect("modes");
    let modes: Vec<&str> = offered
        .iter()
        .map(|mode| mode["id"].as_str().expect("mode id"))
        .collect();
    assert_eq!(
        modes,
        vec![
            "plan",
            "default",
            "acceptEdits",
            "auto",
            "bypassPermissions"
        ]
    );
    // `auto` sits where upstream puts it and carries upstream's wording.
    let auto = offered
        .iter()
        .find(|mode| mode["id"] == "auto")
        .unwrap_or_else(|| panic!("the catalog offers no auto mode: {claude}"));
    assert_eq!(auto["label"], "Auto mode", "auto = {auto}");
    assert_eq!(
        auto["description"], "Uses a model classifier to review permission prompts automatically",
        "auto = {auto}"
    );

    let catalog = claude["models"].as_array().expect("models");
    assert_ne!(catalog.len(), 0);
    assert_eq!(
        catalog
            .iter()
            .filter(|model| model["isDefault"] == true)
            .count(),
        1,
        "exactly one default model: {catalog:?}"
    );
    for model in catalog {
        assert_eq!(model["provider"], "claude");
        assert!(model["id"].is_string() && model["label"].is_string());
        assert!(model["thinkingOptions"].is_array(), "model = {model}");
    }
}

#[tokio::test]
async fn the_snapshot_lists_codex_second_with_the_manifest_modes() {
    let (_harness, payload) = snapshot(fake_claude()).await;

    let entries = payload["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 2, "payload = {payload}");
    let codex = &entries[1];
    assert_eq!(codex["provider"], "codex");
    assert_eq!(codex["label"], "Codex");
    assert_eq!(codex["defaultModeId"], "auto-review");
    let modes: Vec<&str> = codex["modes"]
        .as_array()
        .expect("modes")
        .iter()
        .map(|mode| mode["id"].as_str().expect("mode id"))
        .collect();
    assert_eq!(modes, vec!["auto", "auto-review", "full-access"]);
    assert!(
        !modes.contains(&"read-only"),
        "the manifest offers no read-only mode"
    );
}

#[tokio::test]
async fn codex_is_unavailable_when_the_binary_is_missing() {
    let (_harness, payload) = snapshot_with(missing_codex()).await;

    let codex = &payload["entries"][1];
    assert_eq!(codex["provider"], "codex");
    assert_eq!(codex["status"], "unavailable");
    assert!(
        codex["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty()),
        "codex = {codex}"
    );
}

#[tokio::test]
async fn claude_is_unavailable_when_the_binary_is_missing() {
    let (_harness, payload) = snapshot(missing_claude()).await;

    let claude = &payload["entries"][0];
    assert_eq!(claude["provider"], "claude");
    assert_eq!(claude["status"], "unavailable");
    assert!(
        claude["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty()),
        "claude = {claude}"
    );
}

#[tokio::test]
async fn codex_is_ready_with_an_empty_catalog_when_the_probe_cannot_start() {
    let started = Instant::now();
    let (_harness, payload) = snapshot_with(stub_codex()).await;
    let elapsed = started.elapsed();

    let codex = &payload["entries"][1];
    assert_eq!(codex["provider"], "codex");
    assert_eq!(codex["status"], "ready", "codex = {codex}");
    assert!(codex.get("error").is_none(), "codex = {codex}");
    assert_eq!(
        codex["models"],
        json!([]),
        "a failed probe keeps an empty catalog"
    );
    assert!(
        elapsed < Duration::from_secs(10),
        "the probe must stay bounded, took {elapsed:?}"
    );
}

#[tokio::test]
async fn the_snapshot_never_asks_the_client_for_a_compact_cache() {
    let (_harness, payload) = snapshot(fake_claude()).await;

    // A hash without the compact body makes the client fetch again and can fail.
    assert!(payload.get("snapshotHash").is_none(), "payload = {payload}");
    assert!(
        payload.get("compactSnapshot").is_none(),
        "payload = {payload}"
    );
}

#[tokio::test]
async fn the_server_claims_the_snapshot_it_serves() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    ws.send(common::hello(1)).await;
    let frame = ws.next_json().await;

    assert_eq!(
        frame["message"]["payload"]["features"]["providersSnapshot"], true,
        "frame = {frame}"
    );
}
