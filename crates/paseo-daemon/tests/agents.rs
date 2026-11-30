//! The agent directory snapshot.
//!
//! Agents are persisted one file per record under `<home>/agents/<dir>/<id>.json`. The directory
//! lists the stored records with their project placement, never live provider state.

mod common;

use std::fs;

use paseo_store::PaseoHome;
use serde_json::{json, Value};

use common::{handshake, Harness, Ws};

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
    "workspaceId": "ws_active",
    "projectId": "prj_parity0001",
    "cwd": "H:/GitHub Projects/paseo-rustico",
    "kind": "local_checkout",
    "displayName": "main",
    "title": null,
    "branch": "main",
    "isPaseoOwnedWorktree": false,
    "createdAt": "2026-11-27T00:00:00Z",
    "updatedAt": "2026-11-27T00:00:00Z",
    "archivedAt": null
  },
  {
    "workspaceId": "ws_background_workspace",
    "projectId": "prj_parity0001",
    "cwd": "H:/GitHub Projects/paseo-rustico/.worktrees/background",
    "kind": "worktree",
    "displayName": "background-workspace",
    "title": null,
    "branch": "background",
    "isPaseoOwnedWorktree": false,
    "background": true,
    "createdAt": "2026-11-27T00:00:00Z",
    "updatedAt": "2026-11-27T00:00:00Z",
    "archivedAt": null
  }
]"#;

fn agent_record(id: &str, updated_at: &str, extra: &Value) -> String {
    let mut base = json!({
        "id": id,
        "provider": "claude",
        "cwd": "H:/GitHub Projects/paseo-rustico",
        "workspaceId": "ws_active",
        "createdAt": "2026-11-27T09:00:00Z",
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

fn scratch_home_with_agents() -> PaseoHome {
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
            "agt_1.json",
            agent_record(
                "agt_1",
                "2026-11-27T10:00:00Z",
                &json!({
                    "lastActivityAt": "2026-11-27T12:00:00Z",
                    "lastUserMessageAt": null,
                    "title": "Fix login",
                    "labels": { "team": "core" },
                    "lastStatus": "idle",
                    "lastModeId": "default",
                    "config": { "model": "claude-sonnet-4-5" },
                    "persistence": { "provider": "claude", "sessionId": "sess-1" },
                    "archivedAt": null
                }),
            ),
        ),
        (
            "agt_old.json",
            agent_record("agt_old", "2026-11-27T08:00:00Z", &json!({})),
        ),
        (
            "agt_internal.json",
            agent_record(
                "agt_internal",
                "2026-11-27T11:00:00Z",
                &json!({ "internal": true }),
            ),
        ),
        (
            "agt_archived.json",
            agent_record(
                "agt_archived",
                "2026-11-27T11:30:00Z",
                &json!({ "archivedAt": "2026-11-27T11:30:00Z" }),
            ),
        ),
        (
            "agt_background.json",
            agent_record(
                "agt_background",
                "2026-11-27T13:00:00Z",
                &json!({ "background": true }),
            ),
        ),
        (
            "agt_orphan.json",
            agent_record(
                "agt_orphan",
                "2026-11-27T14:00:00Z",
                &json!({ "workspaceId": "ws_missing" }),
            ),
        ),
        (
            "agt_workspace_background.json",
            agent_record(
                "agt_workspace_background",
                "2026-11-27T15:00:00Z",
                &json!({ "workspaceId": "ws_background_workspace" }),
            ),
        ),
    ];
    for (name, contents) in agents {
        fs::write(record_dir.join(name), contents).expect("write an agent record");
    }
    home
}

async fn fetch_agents(ws: &mut Ws, request_id: &str, extra: &Value) -> Value {
    let mut message = json!({
        "type": "fetch_agents_request",
        "requestId": request_id,
        "subscribe": {}
    });
    if let (Some(message), Some(extra)) = (message.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            message.insert(key.clone(), value.clone());
        }
    }
    ws.send(json!({ "type": "session", "message": message }))
        .await;

    let frame = ws.next_json().await;
    assert_eq!(frame["message"]["type"], "fetch_agents_response");
    frame["message"]["payload"].clone()
}

#[tokio::test]
async fn fetch_agents_request_serves_the_stored_directory() {
    let harness = Harness::start_in(scratch_home_with_agents(), None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let payload = fetch_agents(&mut ws, "agents-1", &json!({})).await;
    assert_eq!(payload["requestId"], "agents-1");
    assert!(
        payload["subscriptionId"]
            .as_str()
            .is_some_and(|id| id.starts_with("legacy:")),
        "payload = {payload}"
    );

    let entries = payload["entries"]
        .as_array()
        .expect("entries must be an array");
    let ids: Vec<&str> = entries
        .iter()
        .map(|entry| entry["agent"]["id"].as_str().expect("agent id"))
        .collect();
    assert_eq!(ids, vec!["agt_1", "agt_old"], "entries = {entries:?}");
    // An agent in a background workspace stays hidden even when its own flag is false.
    assert!(
        !ids.contains(&"agt_workspace_background"),
        "entries = {entries:?}"
    );

    let entry = &entries[0];
    let agent = &entry["agent"];
    assert_eq!(agent["id"], "agt_1");
    assert_eq!(agent["provider"], "claude");
    assert_eq!(agent["cwd"], "H:/GitHub Projects/paseo-rustico");
    assert_eq!(agent["status"], "idle");
    assert_eq!(agent["updatedAt"], "2026-11-27T12:00:00Z");
    assert_eq!(agent["model"], "claude-sonnet-4-5");
    assert_eq!(agent["currentModeId"], "default");
    assert_eq!(agent["title"], "Fix login");
    assert_eq!(agent["labels"], json!({ "team": "core" }));
    assert_eq!(agent["persistence"]["sessionId"], "sess-1");
    assert_eq!(
        agent["capabilities"]["supportsToolInvocations"],
        json!(true)
    );
    assert_eq!(
        agent["capabilities"]["supportsSessionPersistence"],
        json!(true)
    );
    // A Claude agent carries the modes the composer offers, so its mode control exists.
    let modes: Vec<&str> = agent["availableModes"]
        .as_array()
        .expect("availableModes")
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
        ],
        "agent = {agent}"
    );
    assert_eq!(agent["pendingPermissions"], json!([]));
    assert_eq!(agent["lastUserMessageAt"], json!(null));

    let project = &entry["project"];
    assert_eq!(project["projectKey"], "prj_parity0001");
    assert_eq!(project["projectName"], "paseo-rustico");
    assert_eq!(project["workspaceName"], "main");
    assert_eq!(
        project["checkout"]["cwd"],
        "H:/GitHub Projects/paseo-rustico"
    );
    assert_eq!(project["checkout"]["isGit"], json!(true));
    assert_eq!(project["checkout"]["currentBranch"], "main");
    assert_eq!(project["checkout"]["remoteUrl"], json!(null));
    assert_eq!(project["checkout"]["isPaseoOwnedWorktree"], json!(false));
    assert_eq!(project["checkout"]["mainRepoRoot"], json!(null));
}

#[tokio::test]
async fn include_background_lists_background_agents() {
    let harness = Harness::start_in(scratch_home_with_agents(), None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let payload = fetch_agents(&mut ws, "agents-2", &json!({ "includeBackground": true })).await;
    let entries = payload["entries"]
        .as_array()
        .expect("entries must be an array");
    let ids: Vec<&str> = entries
        .iter()
        .map(|entry| entry["agent"]["id"].as_str().expect("agent id"))
        .collect();
    assert_eq!(
        ids,
        vec![
            "agt_workspace_background",
            "agt_background",
            "agt_1",
            "agt_old"
        ],
        "entries = {entries:?}"
    );
}

#[tokio::test]
async fn page_limit_reports_more_entries() {
    let harness = Harness::start_in(scratch_home_with_agents(), None).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    let payload = fetch_agents(&mut ws, "agents-3", &json!({ "page": { "limit": 1 } })).await;
    let entries = payload["entries"]
        .as_array()
        .expect("entries must be an array");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["agent"]["id"], "agt_1");
    assert_eq!(payload["pageInfo"]["hasMore"], json!(true));
    assert_eq!(payload["pageInfo"]["nextCursor"], json!(null));
    assert_eq!(payload["pageInfo"]["prevCursor"], json!(null));
}

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!("paseo-{label}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&path).expect("create temporary working directory");
        Self(path)
    }

    fn slash(&self) -> String {
        self.0.to_string_lossy().replace('\\', "/")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn scratch_home_for_cwd(cwd: &str) -> PaseoHome {
    let home = Harness::scratch_home();
    let projects_path = home.projects_path();
    fs::create_dir_all(projects_path.parent().expect("projects path has a parent"))
        .expect("create the projects directory");
    fs::write(
        &projects_path,
        json!([
            {
                "projectId": "prj_policy0001",
                "rootPath": cwd,
                "kind": "directory",
                "displayName": "policy-test",
                "projectKey": null,
                "customName": null,
                "customIconRevision": null,
                "createdAt": "2026-11-27T00:00:00Z",
                "updatedAt": "2026-11-27T00:00:00Z",
                "archivedAt": null
            }
        ])
        .to_string(),
    )
    .expect("write the projects registry");
    fs::write(
        home.workspaces_path(),
        json!([
            {
                "workspaceId": "ws_active",
                "projectId": "prj_policy0001",
                "cwd": cwd,
                "kind": "directory",
                "displayName": "main",
                "title": null,
                "branch": null,
                "isPaseoOwnedWorktree": false,
                "createdAt": "2026-11-27T00:00:00Z",
                "updatedAt": "2026-11-27T00:00:00Z",
                "archivedAt": null
            }
        ])
        .to_string(),
    )
    .expect("write the workspaces registry");
    home
}

#[tokio::test]
async fn create_agent_request_persists_trimmed_tool_policy_and_rejects_blank_grants() {
    let work_dir = TempDir::new("agents-policy-cwd");
    let cwd = work_dir.slash();
    let home = scratch_home_for_cwd(&cwd);
    let fake_claude = home.root().join("fake-claude");
    fs::write(&fake_claude, b"stub").expect("write stub claude binary");
    let harness = Harness::start_full(home, None, None, Some(fake_claude)).await;
    let mut ws = harness.connect().await;
    handshake(&mut ws).await;

    ws.send(json!({
        "type": "session",
        "message": {
            "type": "create_agent_request",
            "requestId": "create-policy-1",
            "workspaceId": "ws_active",
            "config": {
                "provider": "claude",
                "cwd": cwd,
                "title": "Policy WS",
                "toolPolicy": {
                    "preapproved": [
                        { "kind": "mcp", "server": " paseo ", "tool": " list_workspaces " }
                    ]
                }
            }
        }
    }))
    .await;

    let created = ws.next_json().await;
    assert_eq!(created["message"]["type"], "status");
    assert_eq!(created["message"]["payload"]["status"], "agent_created");
    assert_eq!(
        created["message"]["payload"]["requestId"],
        "create-policy-1"
    );
    assert!(
        created["message"]["payload"]["agent"]
            .get("toolPolicy")
            .is_none(),
        "AgentSnapshot must not expose toolPolicy: {created}"
    );
    let created_id = created["message"]["payload"]["agentId"]
        .as_str()
        .expect("agentId")
        .to_string();

    let file_name = format!("{created_id}.json");
    let record_file = fs::read_dir(harness.home.agents_path())
        .expect("read agents dir")
        .flatten()
        .map(|entry| entry.path().join(&file_name))
        .find(|path| path.is_file())
        .expect("created agent record file persisted to disk");
    let stored: paseo_model::agent::StoredAgent =
        serde_json::from_str(&fs::read_to_string(&record_file).expect("read record file"))
            .expect("parse stored agent");
    let policy = stored
        .config
        .tool_policy
        .as_ref()
        .expect("toolPolicy persisted");
    assert_eq!(policy.preapproved.len(), 1);
    assert_eq!(policy.preapproved[0].server, "paseo");
    assert_eq!(policy.preapproved[0].tool, "list_workspaces");

    ws.send(json!({
        "type": "session",
        "message": {
            "type": "create_agent_request",
            "requestId": "create-policy-2",
            "workspaceId": "ws_active",
            "config": {
                "provider": "claude",
                "cwd": cwd,
                "toolPolicy": {
                    "preapproved": [
                        { "kind": "mcp", "server": "paseo", "tool": "   " }
                    ]
                }
            }
        }
    }))
    .await;

    let failed = ws.next_json().await;
    assert_eq!(failed["message"]["type"], "status");
    assert_eq!(
        failed["message"]["payload"]["status"],
        "agent_create_failed"
    );
    let error = failed["message"]["payload"]["error"]
        .as_str()
        .expect("error string");
    assert!(
        error.to_lowercase().contains("tool"),
        "error must name tool: {error}"
    );
}
