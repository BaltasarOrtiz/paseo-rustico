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
    for unclaimed in [
        "directorySync",
        "ownedSubscriptions",
        "explicitEventSubscriptions",
    ] {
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
