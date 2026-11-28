//! The persisted project registry.
//!
//! Upstream writes `<home>/projects/projects.json` as a bare array of
//! `PersistedProjectRecord` objects. The daemon must read that shape, not an object wrapper.

mod common;

use std::fs;

use serde_json::json;

use common::{handshake, Harness};

/// One upstream record, exactly as `PersistedProjectRecord` persists it. Written without a BOM.
const REGISTRY: &str = r#"[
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

#[tokio::test]
async fn project_list_reads_the_upstream_registry_shape() {
    let home = Harness::scratch_home();
    let path = home.projects_path();
    fs::create_dir_all(path.parent().expect("projects path has a parent"))
        .expect("create the projects directory");
    fs::write(&path, REGISTRY).expect("write the upstream registry");

    let harness = Harness::start_in(home, None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": { "type": "project.list.request", "requestId": "req-projects" }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "project.list.response");
    assert_eq!(frame["message"]["payload"]["requestId"], "req-projects");
    let projects = frame["message"]["payload"]["projects"]
        .as_array()
        .expect("projects must be an array");
    assert_eq!(
        projects.len(),
        1,
        "expected the upstream project, got {projects:?}"
    );
}
