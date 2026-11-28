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
  },
  {
    "projectId": "prj_archived0001",
    "rootPath": "H:/GitHub Projects/paseo-archived",
    "kind": "git",
    "displayName": "paseo-archived",
    "projectKey": null,
    "customName": null,
    "customIconRevision": null,
    "createdAt": "2026-11-27T00:00:00Z",
    "updatedAt": "2026-11-27T00:00:00Z",
    "archivedAt": "2026-11-27T12:00:00Z"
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
        "an archived project must not be listed, got {projects:?}"
    );

    assert_eq!(
        projects[0]["projectId"], "prj_parity0001",
        "the archived prj_archived0001 must be filtered out"
    );

    // The response carries the wire descriptor, not the persisted record.
    let project = &projects[0];
    assert_eq!(project["projectId"], "prj_parity0001");
    assert_eq!(project["projectDisplayName"], "paseo-rustico");
    assert_eq!(
        project["projectRootPath"],
        "H:/GitHub Projects/paseo-rustico"
    );
    assert_eq!(project["projectKind"], "git");
    assert_eq!(project["projectCustomName"], json!(null));
    assert_eq!(project["projectCustomIconRevision"], json!(null));
    for absent in [
        "projectKey",
        "projectIconRevision",
        "syncSeq",
        "id",
        "path",
        "name",
    ] {
        assert!(
            project.get(absent).is_none(),
            "{absent} must be absent, got {project:?}"
        );
    }
}
