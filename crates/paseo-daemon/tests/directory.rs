//! The agent directory snapshot.
//!
//! `fetch_agents_request` is what the app's directory sync waits on after connecting. The daemon
//! serves an empty, valid snapshot until a real agent store exists.

mod common;

use std::fs;

use paseo_store::PaseoHome;
use serde_json::json;

use common::{handshake, hello, Harness, Ws};

const CLIENT_SUBSCRIPTION: &str = "legacy:11111111-1111-1111-1111-111111111111";
const WORKSPACE_SUBSCRIPTION: &str = "legacy:22222222-2222-2222-2222-222222222222";

/// One upstream record, exactly as `PersistedProjectRecord` persists it. Written without a BOM.
const REGISTRY: &str = r#"[{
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
}]"#;

/// Three upstream project records; the third one is archived. Written without a BOM.
const DIRECTORY_PROJECTS: &str = r#"[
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
    "projectId": "prj_parity0002",
    "rootPath": "H:/GitHub Projects/other-project",
    "kind": "git",
    "displayName": "other-project",
    "projectKey": null,
    "customName": null,
    "customIconRevision": null,
    "createdAt": "2026-11-27T00:00:00Z",
    "updatedAt": "2026-11-27T00:00:00Z",
    "archivedAt": null
  },
  {
    "projectId": "prj_parity0003",
    "rootPath": "H:/GitHub Projects/archived-project",
    "kind": "git",
    "displayName": "archived-project",
    "projectKey": null,
    "customName": null,
    "customIconRevision": null,
    "createdAt": "2026-11-27T00:00:00Z",
    "updatedAt": "2026-11-27T00:00:00Z",
    "archivedAt": "2026-11-27T12:00:00Z"
  }
]"#;

/// Six upstream workspace records: two visible, one background, three hidden.
const DIRECTORY_WORKSPACES: &str = r#"[
  {
    "workspaceId": "ws_active",
    "projectId": "prj_parity0001",
    "cwd": "H:/GitHub Projects/paseo-rustico",
    "kind": "local_checkout",
    "displayName": "paseo-rustico",
    "title": null,
    "createdAt": "2026-11-27T09:00:00Z",
    "updatedAt": "2026-11-27T10:00:00Z",
    "archivedAt": null
  },
  {
    "workspaceId": "ws_worktree",
    "projectId": "prj_parity0001",
    "cwd": "H:/GitHub Projects/paseo-rustico/.worktrees/feature",
    "kind": "worktree",
    "displayName": "feature-branch",
    "title": null,
    "createdAt": "2026-11-27T09:30:00Z",
    "updatedAt": "2026-11-27T14:00:00Z",
    "archivedAt": null
  },
  {
    "workspaceId": "ws_background",
    "projectId": "prj_parity0001",
    "cwd": "H:/GitHub Projects/paseo-rustico/.worktrees/background",
    "kind": "worktree",
    "displayName": "background",
    "title": null,
    "createdAt": "2026-11-27T09:45:00Z",
    "updatedAt": "2026-11-27T13:00:00Z",
    "archivedAt": null,
    "background": true
  },
  {
    "workspaceId": "ws_archived",
    "projectId": "prj_parity0001",
    "cwd": "H:/GitHub Projects/paseo-rustico/.worktrees/old",
    "kind": "worktree",
    "displayName": "old",
    "title": null,
    "createdAt": "2026-11-27T08:00:00Z",
    "updatedAt": "2026-11-27T11:00:00Z",
    "archivedAt": "2026-11-27T11:00:00Z"
  },
  {
    "workspaceId": "ws_other_archived",
    "projectId": "prj_parity0002",
    "cwd": "H:/GitHub Projects/other-project",
    "kind": "local_checkout",
    "displayName": "other-project",
    "title": null,
    "createdAt": "2026-11-27T08:00:00Z",
    "updatedAt": "2026-11-27T12:00:00Z",
    "archivedAt": "2026-11-27T12:00:00Z"
  },
  {
    "workspaceId": "ws_archived_project",
    "projectId": "prj_parity0003",
    "cwd": "H:/GitHub Projects/archived-project",
    "kind": "local_checkout",
    "displayName": "archived-project",
    "title": null,
    "createdAt": "2026-11-27T08:00:00Z",
    "updatedAt": "2026-11-27T12:30:00Z",
    "archivedAt": null
  }
]"#;

fn scratch_home_with_directory() -> PaseoHome {
    let home = Harness::scratch_home();
    let projects = home.projects_path();
    fs::create_dir_all(projects.parent().expect("projects path has a parent"))
        .expect("create the projects directory");
    fs::write(&projects, DIRECTORY_PROJECTS).expect("write the projects registry");
    fs::write(home.workspaces_path(), DIRECTORY_WORKSPACES).expect("write the workspaces registry");
    home
}

/// The directory's projects and workspaces, plus one listed agent per `(id, updatedAt)`.
fn scratch_home_with_agents(agents: &[(&str, &str)]) -> PaseoHome {
    let home = scratch_home_with_directory();
    let dir = home.agents_path().join("paseo-rustico-agents");
    fs::create_dir_all(&dir).expect("create the agent record directory");
    for (id, updated_at) in agents {
        let record = json!({
            "id": id,
            "provider": "claude",
            "cwd": "H:/GitHub Projects/paseo-rustico",
            "workspaceId": "ws_active",
            "createdAt": "2026-11-27T09:00:00Z",
            "updatedAt": updated_at,
            "title": id,
            "lastStatus": "idle",
            "config": {}
        });
        fs::write(dir.join(format!("{id}.json")), record.to_string())
            .expect("write an agent record");
    }
    home
}

/// Asks for the directory and returns the ids it served, in order.
async fn served_ids(ws: &mut Ws, request_id: &str) -> Vec<String> {
    ws.send(json!({
        "type": "session",
        "message": { "type": "fetch_agents_request", "requestId": request_id }
    }))
    .await;
    let frame = ws.next_json().await;
    assert_eq!(
        frame["message"]["type"], "fetch_agents_response",
        "frame = {frame}"
    );
    frame["message"]["payload"]["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|entry| {
            entry["agent"]["id"]
                .as_str()
                .expect("an entry carries its agent")
                .to_string()
        })
        .collect()
}

#[tokio::test]
async fn the_directory_orders_its_agents_by_the_moment_each_instant_names() {
    let harness = Harness::start_in(
        scratch_home_with_agents(&[
            // The same second, once with a fraction and once without.
            ("agt_plain", "2026-11-27T10:00:00Z"),
            ("agt_fraction", "2026-11-27T10:00:00.500Z"),
            // An hour and a half later than either, written in another offset, which sorts
            // below both of them as text.
            ("agt_offset", "2026-11-27T09:30:00-02:00"),
        ]),
        None,
    )
    .await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    assert_eq!(
        served_ids(&mut ws, "agents-order").await,
        vec!["agt_offset", "agt_fraction", "agt_plain"]
    );
}

#[tokio::test]
async fn an_unreadable_timestamp_still_gets_a_deterministic_order() {
    let harness = Harness::start_in(
        scratch_home_with_agents(&[
            ("agt_broken", "yesterday"),
            ("agt_later", "later"),
            ("agt_plain", "2026-11-27T10:00:00Z"),
        ]),
        None,
    )
    .await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let first = served_ids(&mut ws, "agents-broken-1").await;
    let second = served_ids(&mut ws, "agents-broken-2").await;
    assert_eq!(first.len(), 3, "entries = {first:?}");
    assert_eq!(first, second);
}

fn scratch_home_with_project() -> PaseoHome {
    let home = Harness::scratch_home();
    let path = home.projects_path();
    fs::create_dir_all(path.parent().expect("projects path has a parent"))
        .expect("create the projects directory");
    fs::write(&path, REGISTRY).expect("write the upstream registry");
    home
}

#[tokio::test]
async fn fetch_agents_request_answers_an_empty_snapshot() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": {
            "type": "fetch_agents_request",
            "requestId": "agents-1",
            "sort": [{ "key": "updated_at", "direction": "desc" }],
            "page": { "limit": 200 },
            "subscribe": { "subscriptionId": CLIENT_SUBSCRIPTION }
        }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "fetch_agents_response");
    let payload = &frame["message"]["payload"];
    assert_eq!(payload["requestId"], "agents-1");
    assert_eq!(payload["subscriptionId"], CLIENT_SUBSCRIPTION);
    assert_eq!(payload["entries"], json!([]));
    assert_eq!(
        payload["pageInfo"],
        json!({ "nextCursor": null, "prevCursor": null, "hasMore": false })
    );
}

#[tokio::test]
async fn a_directory_limit_below_one_asks_for_the_default_page() {
    let harness = Harness::start_in(
        scratch_home_with_agents(&[
            ("agt_one", "2026-11-27T10:00:00Z"),
            ("agt_two", "2026-11-27T11:00:00Z"),
        ]),
        None,
    )
    .await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    // Upstream's schema is `positive()`, so zero is not a request for nothing.
    ws.send(json!({
        "type": "session",
        "message": {
            "type": "fetch_agents_request",
            "requestId": "agents-zero",
            "page": { "limit": 0 }
        }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "fetch_agents_response");
    let payload = &frame["message"]["payload"];
    let entries = payload["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 2, "payload = {payload}");
    assert_eq!(payload["pageInfo"]["hasMore"], false, "payload = {payload}");
}

#[tokio::test]
async fn subscribe_requests_without_an_id_reuse_one_socket_scoped_id() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let first = request_subscription_id(&mut ws, "agents-2").await;
    assert!(
        first.starts_with("legacy:"),
        "unexpected subscription id: {first}"
    );

    let second = request_subscription_id(&mut ws, "agents-3").await;
    assert_eq!(second, first);
}

#[tokio::test]
async fn a_request_without_subscribe_gets_no_subscription_id() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": { "type": "fetch_agents_request", "requestId": "agents-4" }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "fetch_agents_response");
    assert!(
        frame["message"]["payload"].get("subscriptionId").is_none(),
        "a request without subscribe must not receive a subscription id: {frame}"
    );
}

#[tokio::test]
async fn fetch_workspaces_request_answers_every_loaded_project_as_empty() {
    let harness = Harness::start_in(scratch_home_with_project(), None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": {
            "type": "fetch_workspaces_request",
            "requestId": "ws-1",
            "subscribe": { "subscriptionId": WORKSPACE_SUBSCRIPTION }
        }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "fetch_workspaces_response");
    let payload = &frame["message"]["payload"];
    assert_eq!(payload["requestId"], "ws-1");
    assert_eq!(payload["subscriptionId"], WORKSPACE_SUBSCRIPTION);
    assert_eq!(payload["entries"], json!([]));

    let empty_projects = payload["emptyProjects"]
        .as_array()
        .expect("emptyProjects must be an array");
    assert_eq!(empty_projects.len(), 1);
    let project = &empty_projects[0];
    assert_eq!(project["projectId"], "prj_parity0001");
    assert_eq!(project["projectDisplayName"], "paseo-rustico");
    assert_eq!(
        project["projectRootPath"],
        "H:/GitHub Projects/paseo-rustico"
    );
    assert_eq!(project["projectKind"], "git");
    assert_eq!(project["projectCustomName"], json!(null));
    assert_eq!(
        payload["pageInfo"],
        json!({ "nextCursor": null, "prevCursor": null, "hasMore": false })
    );
}

#[tokio::test]
async fn fetch_workspaces_request_serves_active_workspaces_and_filters_empty_projects() {
    let harness = Harness::start_in(scratch_home_with_directory(), None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": {
            "type": "fetch_workspaces_request",
            "requestId": "ws-3",
            "subscribe": {}
        }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "fetch_workspaces_response");
    let payload = &frame["message"]["payload"];
    assert_eq!(payload["requestId"], "ws-3");

    let entries = payload["entries"]
        .as_array()
        .expect("entries must be an array");
    assert_eq!(entries.len(), 2, "entries = {entries:?}");
    let ids: Vec<&str> = entries
        .iter()
        .filter_map(|entry| entry["id"].as_str())
        .collect();
    assert!(ids.contains(&"ws_active"), "entries = {entries:?}");
    assert!(ids.contains(&"ws_worktree"), "entries = {entries:?}");
    assert!(!ids.contains(&"ws_background"), "entries = {entries:?}");
    assert!(!ids.contains(&"ws_archived"), "entries = {entries:?}");
    assert!(!ids.contains(&"ws_other_archived"), "entries = {entries:?}");
    assert!(
        !ids.contains(&"ws_archived_project"),
        "entries = {entries:?}"
    );

    let entry = entries
        .iter()
        .find(|entry| entry["id"] == "ws_active")
        .expect("the active workspace must be an entry");
    assert_eq!(entry["projectId"], "prj_parity0001");
    assert_eq!(entry["projectDisplayName"], "paseo-rustico");
    assert_eq!(entry["projectRootPath"], "H:/GitHub Projects/paseo-rustico");
    assert_eq!(entry["projectKind"], "git");
    assert_eq!(entry["workspaceKind"], "local_checkout");
    assert_eq!(
        entry["workspaceDirectory"],
        "H:/GitHub Projects/paseo-rustico"
    );
    assert_eq!(entry["name"], "paseo-rustico");
    assert_eq!(entry["title"], json!(null));
    assert_eq!(entry["status"], "done");
    assert_eq!(entry["statusEnteredAt"], json!(null));
    // The current upstream build hardcodes activityAt to null; statusEnteredAt carries time.
    assert_eq!(entry["activityAt"], json!(null));
    assert_eq!(entry["scripts"], json!([]));

    let worktree = entries
        .iter()
        .find(|entry| entry["id"] == "ws_worktree")
        .expect("the worktree workspace must be an entry");
    assert_eq!(worktree["workspaceKind"], "worktree");
    assert_eq!(
        worktree["workspaceDirectory"],
        "H:/GitHub Projects/paseo-rustico/.worktrees/feature"
    );
    assert_eq!(worktree["projectId"], "prj_parity0001");

    // Only the project with no visible active workspaces is a project parent, and an archived
    // project is never one.
    let empty_projects = payload["emptyProjects"]
        .as_array()
        .expect("emptyProjects must be an array");
    assert_eq!(
        empty_projects.len(),
        1,
        "emptyProjects = {empty_projects:?}"
    );
    assert_eq!(empty_projects[0]["projectId"], "prj_parity0002");
    assert!(
        empty_projects
            .iter()
            .all(|project| project["projectId"] != "prj_parity0003"),
        "emptyProjects = {empty_projects:?}"
    );
}

#[tokio::test]
async fn include_background_lists_background_workspaces_only_on_request() {
    let harness = Harness::start_in(scratch_home_with_directory(), None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": {
            "type": "fetch_workspaces_request",
            "requestId": "ws-4",
            "includeBackground": true
        }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "fetch_workspaces_response");
    let payload = &frame["message"]["payload"];

    let entries = payload["entries"]
        .as_array()
        .expect("entries must be an array");
    assert_eq!(entries.len(), 3, "entries = {entries:?}");
    let ids: Vec<&str> = entries
        .iter()
        .filter_map(|entry| entry["id"].as_str())
        .collect();
    assert!(ids.contains(&"ws_background"), "entries = {entries:?}");
    assert!(ids.contains(&"ws_active"), "entries = {entries:?}");
    assert!(ids.contains(&"ws_worktree"), "entries = {entries:?}");
    assert!(
        !ids.contains(&"ws_archived_project"),
        "entries = {entries:?}"
    );

    let empty_projects = payload["emptyProjects"]
        .as_array()
        .expect("emptyProjects must be an array");
    assert_eq!(
        empty_projects.len(),
        1,
        "emptyProjects = {empty_projects:?}"
    );
    assert_eq!(empty_projects[0]["projectId"], "prj_parity0002");
}

#[tokio::test]
async fn a_workspaces_request_without_subscribe_gets_no_subscription_id() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": { "type": "fetch_workspaces_request", "requestId": "ws-2" }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "fetch_workspaces_response");
    assert!(
        frame["message"]["payload"].get("subscriptionId").is_none(),
        "a request without subscribe must not receive a subscription id: {frame}"
    );
}

#[tokio::test]
async fn server_info_claims_workspace_multiplicity_only() {
    let harness = Harness::start().await;
    let mut ws = harness.connect().await;
    ws.send(hello(1)).await;

    let frame = ws.next_json().await;
    let features = &frame["message"]["payload"]["features"];
    assert_eq!(features["workspaceMultiplicity"], json!(true));
    // `ownedSubscriptions` is claimed since M13; `tests/features.rs` pins it.
    for unclaimed in ["directorySync", "explicitEventSubscriptions"] {
        assert!(
            features.get(unclaimed).is_none(),
            "{unclaimed} must not be claimed: {features}"
        );
    }
}

async fn request_subscription_id(ws: &mut Ws, request_id: &str) -> String {
    ws.send(json!({
        "type": "session",
        "message": {
            "type": "fetch_agents_request",
            "requestId": request_id,
            "subscribe": {}
        }
    }))
    .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "fetch_agents_response");
    assert_eq!(frame["message"]["payload"]["requestId"], request_id);
    frame["message"]["payload"]["subscriptionId"]
        .as_str()
        .expect("subscriptionId must be a string")
        .to_string()
}
