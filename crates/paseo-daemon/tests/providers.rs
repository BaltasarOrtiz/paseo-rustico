//! `get_providers_snapshot_request`: what the app's composer lists as selectable.

mod common;

use std::path::PathBuf;

use paseo_store::PaseoHome;
use serde_json::{json, Value};

use common::{handshake, Harness, Ws};

fn fake_claude() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fake-claude"))
}

async fn snapshot(binary: PathBuf) -> (Harness, Value) {
    let home: PaseoHome = Harness::scratch_home();
    let harness = Harness::start_full(home, None, None, Some(binary)).await;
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

#[tokio::test]
async fn claude_is_ready_when_the_binary_exists() {
    let (_harness, payload) = snapshot(fake_claude()).await;

    assert_eq!(payload["requestId"], "ps-1");
    assert!(payload["generatedAt"].is_string(), "payload = {payload}");
    let entries = payload["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 1);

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
async fn claude_is_unavailable_when_the_binary_is_missing() {
    let (_harness, payload) = snapshot(PathBuf::from("/definitely/not/a/claude/binary")).await;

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
