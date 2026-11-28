//! Workspace status derived from the stored agents.
//!
//! A workspace bucket is the highest-priority bucket of its non-background agents:
//! `needs_input`, `failed`, `running`, `attention`, `done`. Two of those cannot come from a record a
//! restart reads: a busy status settles on load, and permission attention with no question left to
//! answer settles with it. Their priority is exercised by the unit test in `ws.rs`, and the fixtures
//! below show what the store is worth after a restart.

mod common;

use std::fs;

use paseo_store::PaseoHome;
use serde_json::{json, Value};

use common::{handshake, Harness};

const PROJECTS: &str = r#"[
  {
    "projectId": "prj_parity0001",
    "rootPath": "H:/GitHub Projects/paseo-rustico",
    "kind": "git",
    "displayName": "paseo-rustico",
    "projectKey": null,
    "customName": null,
    "customIconRevision": null,
    "createdAt": "2026-11-27T00:00:00Z",
    "updatedAt": "2026-11-27T00:00:00Z",
    "archivedAt": null
  }
]"#;

const WORKSPACES: &str = r#"[
  {
    "workspaceId": "ws_done",
    "projectId": "prj_parity0001",
    "cwd": "H:/GitHub Projects/paseo-rustico",
    "kind": "local_checkout",
    "displayName": "done-ws",
    "title": null,
    "branch": "main",
    "createdAt": "2026-11-27T00:00:00Z",
    "updatedAt": "2026-11-27T00:00:00Z",
    "archivedAt": null
  },
  {
    "workspaceId": "ws_running",
    "projectId": "prj_parity0001",
    "cwd": "H:/GitHub Projects/paseo-rustico",
    "kind": "local_checkout",
    "displayName": "running-ws",
    "title": null,
    "branch": "main",
    "createdAt": "2026-11-27T00:00:00Z",
    "updatedAt": "2026-11-27T00:00:00Z",
    "archivedAt": null
  },
  {
    "workspaceId": "ws_failed",
    "projectId": "prj_parity0001",
    "cwd": "H:/GitHub Projects/paseo-rustico",
    "kind": "local_checkout",
    "displayName": "failed-ws",
    "title": null,
    "branch": "main",
    "createdAt": "2026-11-27T00:00:00Z",
    "updatedAt": "2026-11-27T00:00:00Z",
    "archivedAt": null
  },
  {
    "workspaceId": "ws_input",
    "projectId": "prj_parity0001",
    "cwd": "H:/GitHub Projects/paseo-rustico",
    "kind": "local_checkout",
    "displayName": "input-ws",
    "title": null,
    "branch": "main",
    "createdAt": "2026-11-27T00:00:00Z",
    "updatedAt": "2026-11-27T00:00:00Z",
    "archivedAt": null
  },
  {
    "workspaceId": "ws_background",
    "projectId": "prj_parity0001",
    "cwd": "H:/GitHub Projects/paseo-rustico",
    "kind": "local_checkout",
    "displayName": "background-ws",
    "title": null,
    "branch": "main",
    "createdAt": "2026-11-27T00:00:00Z",
    "updatedAt": "2026-11-27T00:00:00Z",
    "archivedAt": null
  },
  {
    "workspaceId": "ws_internal",
    "projectId": "prj_parity0001",
    "cwd": "H:/GitHub Projects/paseo-rustico",
    "kind": "local_checkout",
    "displayName": "internal-ws",
    "title": null,
    "branch": "main",
    "createdAt": "2026-11-27T00:00:00Z",
    "updatedAt": "2026-11-27T00:00:00Z",
    "archivedAt": null
  },
  {
    "workspaceId": "ws_projected",
    "projectId": "prj_parity0001",
    "cwd": "H:/GitHub Projects/paseo-rustico",
    "kind": "local_checkout",
    "displayName": "projected-ws",
    "title": null,
    "branch": "main",
    "createdAt": "2026-11-27T00:00:00Z",
    "updatedAt": "2026-11-27T00:00:00Z",
    "archivedAt": null
  }
]"#;

fn agent_record(id: &str, workspace_id: &str, updated_at: &str, extra: &Value) -> String {
    let mut base = json!({
        "id": id,
        "provider": "claude",
        "cwd": "H:/GitHub Projects/paseo-rustico",
        "workspaceId": workspace_id,
        "createdAt": "2026-11-27T08:00:00Z",
        "updatedAt": updated_at,
        "lastStatus": "closed",
        "config": {}
    });
    if let (Some(base), Some(extra)) = (base.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            base.insert(key.clone(), value.clone());
        }
    }
    base.to_string()
}

fn scratch_home_with_status_agents() -> PaseoHome {
    let home = Harness::scratch_home();
    let projects = home.projects_path();
    fs::create_dir_all(projects.parent().expect("projects path has a parent"))
        .expect("create the projects directory");
    fs::write(&projects, PROJECTS).expect("write the projects registry");
    fs::write(home.workspaces_path(), WORKSPACES).expect("write the workspaces registry");

    let record_dir = home.agents_path().join("paseo-rustico-abc123");
    fs::create_dir_all(&record_dir).expect("create the agent record directory");

    let agents = [
        (
            "agt_done.json",
            agent_record(
                "agt_done",
                "ws_done",
                "2026-11-27T09:00:00Z",
                &json!({ "lastStatus": "idle" }),
            ),
        ),
        (
            "agt_running.json",
            agent_record(
                "agt_running",
                "ws_running",
                "2026-11-27T09:10:00Z",
                &json!({ "lastStatus": "running" }),
            ),
        ),
        (
            "agt_failed.json",
            agent_record(
                "agt_failed",
                "ws_failed",
                "2026-11-27T11:00:00Z",
                &json!({
                    "lastStatus": "error",
                    "requiresAttention": true,
                    "attentionReason": "error",
                    "attentionTimestamp": "2026-11-27T12:00:00Z"
                }),
            ),
        ),
        (
            "agt_input.json",
            agent_record(
                "agt_input",
                "ws_input",
                "2026-11-27T09:20:00Z",
                &json!({
                    "lastStatus": "idle",
                    "requiresAttention": true,
                    "attentionReason": "permission"
                }),
            ),
        ),
        (
            "agt_background.json",
            agent_record(
                "agt_background",
                "ws_background",
                "2026-11-27T09:30:00Z",
                &json!({ "lastStatus": "running", "background": true }),
            ),
        ),
        (
            "agt_internal.json",
            agent_record(
                "agt_internal",
                "ws_internal",
                "2026-11-27T09:40:00Z",
                &json!({ "lastStatus": "running", "internal": true }),
            ),
        ),
        (
            "agt_projected.json",
            agent_record(
                "agt_projected",
                "ws_projected",
                "2026-11-27T09:00:00Z",
                &json!({
                    "lastStatus": "error",
                    "lastActivityAt": "2026-11-27T12:00:00Z",
                    "requiresAttention": true,
                    "attentionReason": "error"
                }),
            ),
        ),
    ];
    for (name, contents) in agents {
        fs::write(record_dir.join(name), contents).expect("write an agent record");
    }
    home
}

/// Asks for the workspace directory and returns the entries.
async fn workspaces_of(home: PaseoHome) -> (Harness, Vec<serde_json::Value>) {
    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": {
            "type": "fetch_workspaces_request",
            "requestId": "ws-status"
        }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "fetch_workspaces_response");
    let entries = frame["message"]["payload"]["entries"]
        .as_array()
        .expect("entries must be an array")
        .clone();
    (harness, entries)
}

#[tokio::test]
async fn a_done_workspace_reports_a_status_time() {
    let (harness, entries) = workspaces_of(scratch_home_with_status_agents()).await;
    let done = entries
        .iter()
        .find(|entry| entry["id"] == "ws_done")
        .unwrap_or_else(|| panic!("missing ws_done: {entries:?}"));

    assert_eq!(done["status"], "done");
    // An idle agent still says when it last did anything; a bucket with nothing to name keeps null.
    assert_eq!(
        done["statusEnteredAt"], "2026-11-27T09:00:00Z",
        "entry = {done:?}"
    );

    drop(harness);
}

#[tokio::test]
async fn a_done_workspace_with_no_contributing_agents_keeps_a_null_status_time() {
    let (harness, entries) = workspaces_of(scratch_home_with_status_agents()).await;
    let background = entries
        .iter()
        .find(|entry| entry["id"] == "ws_background")
        .unwrap_or_else(|| panic!("missing ws_background: {entries:?}"));

    assert_eq!(background["status"], "done");
    assert_eq!(background["statusEnteredAt"], Value::Null);

    drop(harness);
}

#[tokio::test]
async fn workspace_status_is_derived_from_agent_buckets() {
    let harness = Harness::start_in(scratch_home_with_status_agents(), None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": {
            "type": "fetch_workspaces_request",
            "requestId": "ws-status-1"
        }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "fetch_workspaces_response");
    let payload = &frame["message"]["payload"];
    let entries = payload["entries"]
        .as_array()
        .expect("entries must be an array");
    assert_eq!(entries.len(), 7, "entries = {entries:?}");

    let by_id = |id: &str| {
        entries
            .iter()
            .find(|entry| entry["id"] == id)
            .unwrap_or_else(|| panic!("missing {id}: {entries:?}"))
    };

    assert_eq!(by_id("ws_done")["status"], "done");
    // No turn survives a restart, so a record that says `running` reads as settled.
    assert_eq!(by_id("ws_running")["status"], "done");
    let failed = by_id("ws_failed");
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["statusEnteredAt"], "2026-11-27T12:00:00Z");
    // The question a `permission` attention was waiting on died with the previous process.
    assert_eq!(by_id("ws_input")["status"], "done");
    assert_eq!(by_id("ws_background")["status"], "done");
    // An internal agent never contributes to its workspace bucket.
    assert_eq!(by_id("ws_internal")["status"], "done");
    // The status time uses the projected updated time, so lastActivityAt wins.
    let projected = by_id("ws_projected");
    assert_eq!(projected["status"], "failed");
    assert_eq!(projected["statusEnteredAt"], "2026-11-27T12:00:00Z");

    for entry in entries {
        assert_eq!(entry["activityAt"], json!(null), "entry = {entry:?}");
    }
}
