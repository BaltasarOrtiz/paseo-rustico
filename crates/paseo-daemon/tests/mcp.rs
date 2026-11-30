//! End-to-end checks for /mcp/agents over a real TCP listener.
//!
//! Each check drives the daemon the way an MCP client does: one HTTP/1.1 request carrying one
//! JSON-RPC frame, answered by the real router against a real `DaemonState` seeded in memory. No
//! real provider, no network beyond the loopback listener this file binds, and only `fake-claude`
//! where a `create_agent` caller-default check spawns a turn.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use paseo_daemon::DaemonState;
use paseo_model::agent::{AgentStatus, StoredAgent};
use paseo_model::project::Project;
use paseo_model::workspace::Workspace;
use paseo_store::{DaemonConfig, PaseoHome, ProviderConfig, ProviderPaseoToolsPolicy};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Fixed timestamp for seeded records.
const STAMP: &str = "2026-11-29T00:00:00Z";

/// The project, workspace and agent every seeded test shares.
const PROJECT_ID: &str = "prj_e2e";
const WORKSPACE_ID: &str = "wks_e2e";
const AGENT_ID: &str = "agt_e2e";

/// The sixteen tools the daemon serves, in upstream's registration order.
const CATALOG: [&str; 16] = [
    "create_workspace",
    "list_workspaces",
    "archive_workspace",
    "create_agent",
    "send_agent_prompt",
    "get_agent_status",
    "list_agents",
    "cancel_agent",
    "archive_agent",
    "list_providers",
    "list_models",
    "inspect_provider",
    "get_agent_activity",
    "set_agent_mode",
    "list_pending_permissions",
    "respond_to_permission",
];

/// Tools this daemon has no backend for: they must be absent, never registered and refused.
const DEFERRED: [&str; 11] = [
    "speak",
    "list_hosts",
    "rename_workspace",
    "kill_agent",
    "update_agent",
    "list_profiles",
    "list_terminals",
    "create_terminal",
    "create_schedule",
    "create_heartbeat",
    "subscribe_change_request",
];

/// A daemon serving on loopback, with the scratch home it owns and the token of this run.
struct Daemon {
    /// The state the route reads, so a test can seed it before calling.
    state: Arc<DaemonState>,
    /// The http://host:port address the listener actually bound.
    base: String,
    /// The per-run capability token.
    token: String,
    /// The scratch home, removed when the test ends.
    root: PathBuf,
    /// The serving task, aborted when the test ends.
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// One HTTP answer, as the minimal client below reads it.
struct Answer {
    /// The status line's code.
    status: u16,
    /// Header names lowercased, with their values.
    headers: Vec<(String, String)>,
    /// Everything after the blank line, as UTF-8.
    body: String,
}

impl Answer {
    /// The value of one header, by lowercase name.
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.as_str() == name)
            .map(|(_, value)| value.as_str())
    }

    /// The body as JSON. A body that is not JSON is a test failure, never a silent default.
    fn json(&self) -> Value {
        serde_json::from_str(&self.body)
            .unwrap_or_else(|error| panic!("expected a JSON body, got {error}: {:?}", self.body))
    }
}

/// Starts a daemon on a scratch home with the chosen configuration and optional Claude binary.
async fn start_configured(config: DaemonConfig, claude_binary: Option<PathBuf>) -> Daemon {
    let root = std::env::temp_dir().join(format!("paseo-mcp-it-{}", uuid::Uuid::new_v4()));
    let home = PaseoHome::at(&root);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("the bound address");
    let state = DaemonState::new(
        home,
        config,
        addr.to_string(),
        None,
        Some(root.clone()),
        claude_binary,
    );
    let token = state.mcp_token().to_string();
    let task = tokio::spawn({
        let state = Arc::clone(&state);
        async move {
            if let Err(error) = paseo_daemon::server::serve(listener, state).await {
                eprintln!("mcp test daemon stopped: {error:#}");
            }
        }
    });
    Daemon {
        state,
        base: format!("http://{addr}"),
        token,
        root,
        task,
    }
}

/// Starts a daemon on a scratch home under the system temp directory.
async fn start(enabled: bool) -> Daemon {
    let mut config = DaemonConfig::default();
    config.mcp.enabled = enabled;
    start_configured(config, None).await
}

/// A scratch directory under the system temp directory, removed when dropped.
struct ScratchDir {
    root: PathBuf,
}

impl ScratchDir {
    /// Creates an empty scratch directory.
    fn new(label: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "paseo-mcp-{label}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).expect("create scratch directory");
        Self { root }
    }

    /// Creates a scratch git repository on `main` with one initial commit.
    fn git_repo(label: &str) -> Self {
        let dir = Self::new(label);
        dir.git(&["init", "-q", "-b", "main"]);
        dir.git(&["config", "user.name", "Paseo Tests"]);
        dir.git(&["config", "user.email", "tests@example.com"]);
        dir.git(&["config", "commit.gpgsign", "false"]);
        std::fs::write(dir.root.join("README.md"), "hello\n").expect("write seed file");
        dir.git(&["add", "-A"]);
        dir.git(&["commit", "-qm", "init"]);
        dir
    }

    fn git(&self, args: &[&str]) {
        let output = Command::new("git")
            .args(args)
            .current_dir(&self.root)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// Path formatted with forward slashes, matching how the daemon stores workspace paths.
    fn slash(&self) -> String {
        self.root.to_string_lossy().replace('\\', "/")
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Builds an enabled MCP config with a `paseoTools` policy for one provider.
fn config_with_provider_policy(provider: &str, policy: ProviderPaseoToolsPolicy) -> DaemonConfig {
    let mut config = DaemonConfig::default();
    config.mcp.enabled = true;
    config.providers.insert(
        provider.to_string(),
        ProviderConfig {
            paseo_tools: Some(policy),
        },
    );
    config
}

/// Builds a stored agent with optional `config` JSON.
fn make_agent(
    id: &str,
    provider: &str,
    cwd: &str,
    workspace_id: Option<&str>,
    config: Option<Value>,
) -> StoredAgent {
    let mut record = json!({
        "id": id,
        "provider": provider,
        "cwd": cwd,
        "workspaceId": workspace_id,
        "createdAt": STAMP,
        "updatedAt": STAMP,
        "lastStatus": "idle",
    });
    if let Some(config) = config {
        record["config"] = config;
    }
    serde_json::from_value(record).expect("an agent record")
}

/// Builds a project and local-checkout workspace pair anchored at `cwd`.
fn make_workspace(project_id: &str, workspace_id: &str, cwd: &str) -> (Project, Workspace) {
    let project: Project = serde_json::from_value(json!({
        "projectId": project_id,
        "rootPath": cwd,
        "kind": "git",
        "displayName": workspace_id,
        "createdAt": STAMP,
        "updatedAt": STAMP,
        "archivedAt": null,
    }))
    .expect("a project record");
    let workspace: Workspace = serde_json::from_value(json!({
        "workspaceId": workspace_id,
        "projectId": project_id,
        "cwd": cwd,
        "kind": "local_checkout",
        "displayName": workspace_id,
        "title": null,
        "branch": "main",
        "createdAt": STAMP,
        "updatedAt": STAMP,
        "archivedAt": null,
    }))
    .expect("a workspace record");
    (project, workspace)
}

/// Calls `tools/list` on `path` and returns the listed tool names in order.
async fn listed_tool_names(daemon: &Daemon, path: &str) -> Vec<String> {
    let answer = rpc(
        daemon,
        path,
        &json!({"jsonrpc": "2.0", "id": "list", "method": "tools/list"}),
    )
    .await;
    assert_eq!(answer.status, 200);
    answer.json()["result"]["tools"]
        .as_array()
        .expect("a tool array")
        .iter()
        .map(|tool| tool["name"].as_str().expect("a tool name").to_string())
        .collect()
}

/// Waits for a spawned agent turn to finish and be reaped so no child process outlives the test.
async fn wait_for_turn_finish(state: &DaemonState, agent_id: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let active = state
            .turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(agent_id);
        let settled = state
            .agents
            .read()
            .await
            .iter()
            .find(|agent| agent.id == agent_id)
            .is_some_and(|agent| agent.last_status == AgentStatus::Idle);
        if !active && settled {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "agent {agent_id} did not finish its turn before timeout"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Seeds one project, one workspace and one idle agent, exactly as the registries hold them.
async fn seed(daemon: &Daemon) {
    let cwd = std::env::temp_dir().to_string_lossy().to_string();
    let stamp = "2026-11-29T00:00:00Z";
    let project: Project = serde_json::from_value(json!({
        "projectId": PROJECT_ID,
        "rootPath": cwd,
        "kind": "git",
        "displayName": "e2e",
        "createdAt": stamp,
        "updatedAt": stamp,
        "archivedAt": null,
    }))
    .expect("a project record");
    let workspace: Workspace = serde_json::from_value(json!({
        "workspaceId": WORKSPACE_ID,
        "projectId": PROJECT_ID,
        "cwd": cwd,
        "kind": "directory",
        "displayName": "e2e",
        "title": null,
        "createdAt": stamp,
        "updatedAt": stamp,
        "archivedAt": null,
    }))
    .expect("a workspace record");
    let agent: StoredAgent = serde_json::from_value(json!({
        "id": AGENT_ID,
        "provider": "claude",
        "cwd": cwd,
        "workspaceId": WORKSPACE_ID,
        "createdAt": stamp,
        "updatedAt": stamp,
        "lastStatus": "idle",
    }))
    .expect("an agent record");
    daemon.state.projects.write().await.push(project);
    daemon.state.workspaces.write().await.push(workspace);
    daemon.state.agents.write().await.push(agent);
}

/// One HTTP/1.1 request, read to EOF.
///
/// Deliberately minimal: one request per connection, no chunk decoding, no keep-alive. A response
/// without Content-Length fails loudly here, because a chunked answer would be a server bug rather
/// than something this helper should learn to parse.
async fn request(
    base: &str,
    method: &str,
    path: &str,
    authorization: Option<&str>,
    body: Option<&Value>,
) -> Answer {
    let addr = base.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let payload = body.map(Value::to_string).unwrap_or_default();
    let auth = authorization
        .map(|value| format!("Authorization: {value}\r\n"))
        .unwrap_or_default();
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\n{auth}Content-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    stream
        .write_all(format!("{head}{payload}").as_bytes())
        .await
        .expect("write the request");
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.expect("read to EOF");
    parse_answer(&raw)
}

/// Splits one raw HTTP/1.1 answer into its status, headers and body.
fn parse_answer(raw: &str) -> Answer {
    let (head, body) = raw
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("an incomplete HTTP answer: {raw:?}"));
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .unwrap_or_else(|| panic!("no status code in {head:?}"));
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
        .collect();
    assert!(
        headers.iter().any(|(name, _)| name == "content-length"),
        "the server answered without a Content-Length, so it is not the framing this test reads: {head:?}"
    );
    Answer {
        status,
        headers,
        body: body.to_string(),
    }
}

/// One JSON-RPC frame through the route, authorized with this run's token.
async fn rpc(daemon: &Daemon, path: &str, frame: &Value) -> Answer {
    let bearer = format!("Bearer {}", daemon.token);
    request(&daemon.base, "POST", path, Some(&bearer), Some(frame)).await
}

/// One JSON-RPC frame with no Authorization header at all.
async fn anonymous(daemon: &Daemon, frame: &Value) -> Answer {
    request(&daemon.base, "POST", "/mcp/agents", None, Some(frame)).await
}

/// One tools/call frame for a named tool.
fn call_frame(name: &str, arguments: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": format!("call-{name}"),
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    })
}

/// A successful result carries no isError key, or an explicit false; nothing else is a success.
fn not_an_error(result: &Value) -> bool {
    result
        .get("isError")
        .is_none_or(|value| *value == Value::Bool(false))
}

#[tokio::test]
async fn a_call_without_a_token_is_unauthorized() {
    let daemon = start(true).await;

    let answer = anonymous(
        &daemon,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}),
    )
    .await;

    assert_eq!(answer.status, 401);
    assert_eq!(answer.json(), json!({"error": "Unauthorized"}));
    assert!(
        !answer.body.contains(&daemon.token),
        "the refusal must never echo the token: {}",
        answer.body
    );
}

#[tokio::test]
async fn a_wrong_token_is_unauthorized() {
    let daemon = start(true).await;
    let wrong = "Bearer 00000000-0000-4000-8000-000000000000";

    let answer = request(
        &daemon.base,
        "POST",
        "/mcp/agents",
        Some(wrong),
        Some(&json!({"jsonrpc": "2.0", "id": 2, "method": "ping"})),
    )
    .await;

    assert_eq!(answer.status, 401);
    assert_eq!(answer.json(), json!({"error": "Unauthorized"}));
}

#[tokio::test]
async fn initialize_reports_the_server_and_echoes_the_protocol() {
    let daemon = start(true).await;

    let answer = rpc(
        &daemon,
        "/mcp/agents",
        &json!({
            "jsonrpc": "2.0",
            "id": "init",
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "e2e", "version": "1.0.0"},
            },
        }),
    )
    .await;

    assert_eq!(answer.status, 200);
    let value = answer.json();
    assert_eq!(value["result"]["serverInfo"]["name"], "agent-mcp");
    assert_eq!(value["result"]["serverInfo"]["version"], "2.0.0");
    assert_eq!(value["result"]["protocolVersion"], "2025-06-18");
    assert!(
        value["result"]["capabilities"].get("tools").is_some(),
        "capabilities must report tools: {}",
        value["result"]
    );
    // Upstream serves this route statelessly, so it never issues a session.
    assert_eq!(answer.header("mcp-session-id"), None);
}

#[tokio::test]
async fn the_initialized_notification_has_no_envelope() {
    let daemon = start(true).await;

    let answer = rpc(
        &daemon,
        "/mcp/agents",
        &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    )
    .await;

    assert_eq!(answer.status, 202);
    assert!(
        answer.body.is_empty(),
        "a notification must answer no envelope: {:?}",
        answer.body
    );
}

#[tokio::test]
async fn tools_list_reports_the_sixteen_tool_catalog() {
    let daemon = start(true).await;

    let answer = rpc(
        &daemon,
        "/mcp/agents",
        &json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}),
    )
    .await;

    assert_eq!(answer.status, 200);
    let tools = answer.json()["result"]["tools"]
        .as_array()
        .expect("a tool array")
        .clone();
    let names: Vec<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().expect("a tool name"))
        .collect();
    assert_eq!(names.len(), CATALOG.len(), "the catalog is exactly sixteen");
    for name in CATALOG {
        assert!(names.contains(&name), "missing tool {name}");
    }
    for name in DEFERRED {
        assert!(
            !names.contains(&name),
            "deferred tool {name} was registered"
        );
    }
    for tool in &tools {
        assert!(
            tool["name"].as_str().is_some_and(|name| !name.is_empty()),
            "a tool has no name: {tool}"
        );
        assert!(
            tool["title"]
                .as_str()
                .is_some_and(|title| !title.is_empty()),
            "{} has no title",
            tool["name"]
        );
        assert!(
            tool["description"]
                .as_str()
                .is_some_and(|text| !text.is_empty()),
            "{} has no description",
            tool["name"]
        );
        assert_eq!(
            tool["inputSchema"]["type"], "object",
            "{} does not describe an object input",
            tool["name"]
        );
        assert!(
            tool.get("outputSchema").is_none(),
            "{} declares an output schema",
            tool["name"]
        );
    }
}

#[tokio::test]
async fn list_workspaces_mentions_the_seeded_workspace() {
    let daemon = start(true).await;
    seed(&daemon).await;

    let answer = rpc(
        &daemon,
        "/mcp/agents",
        &call_frame("list_workspaces", &json!({})),
    )
    .await;

    assert_eq!(answer.status, 200);
    let value = answer.json();
    let result = &value["result"];
    assert!(not_an_error(result), "list_workspaces failed: {value}");
    let structured = result["structuredContent"].to_string();
    assert!(
        structured.contains(WORKSPACE_ID),
        "the seeded workspace is missing: {structured}"
    );
}

#[tokio::test]
async fn get_agent_status_mentions_the_seeded_agent() {
    let daemon = start(true).await;
    seed(&daemon).await;

    let answer = rpc(
        &daemon,
        "/mcp/agents",
        &call_frame("get_agent_status", &json!({"agentId": AGENT_ID})),
    )
    .await;

    assert_eq!(answer.status, 200);
    let value = answer.json();
    let result = &value["result"];
    assert!(not_an_error(result), "get_agent_status failed: {value}");
    assert!(
        result.to_string().contains(AGENT_ID),
        "the seeded agent is missing: {result}"
    );
}

#[tokio::test]
async fn a_refused_permission_call_is_an_error_result() {
    let daemon = start(true).await;
    seed(&daemon).await;

    let answer = rpc(
        &daemon,
        "/mcp/agents",
        &call_frame(
            "respond_to_permission",
            &json!({
                "agentId": AGENT_ID,
                "requestId": "perm_missing",
                "response": {"behavior": "deny", "message": "no"},
            }),
        ),
    )
    .await;

    assert_eq!(answer.status, 200);
    let value = answer.json();
    let result = &value["result"];
    assert_eq!(
        result["isError"], true,
        "the refusal is not an error: {value}"
    );
    let content = result["content"].as_array().expect("a content array");
    assert_eq!(content.len(), 1, "one text part: {content:?}");
    assert_eq!(content[0]["type"], "text");
    assert!(
        content[0]["text"]
            .as_str()
            .is_some_and(|text| text.contains("perm_missing")),
        "the message names no request: {}",
        content[0]
    );
}

#[tokio::test]
async fn an_absent_tool_is_invalid_params() {
    let daemon = start(true).await;

    let answer = rpc(&daemon, "/mcp/agents", &call_frame("speak", &json!({}))).await;

    assert_eq!(answer.status, 200);
    let value = answer.json();
    assert_eq!(value["error"]["code"], -32602, "{value}");
    assert!(
        value.get("result").is_none(),
        "an absent tool answered a result: {value}"
    );
    assert!(
        value["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("speak")),
        "{value}"
    );
}

#[tokio::test]
async fn an_unsupported_method_is_method_not_found() {
    let daemon = start(true).await;

    let answer = rpc(
        &daemon,
        "/mcp/agents",
        &json!({"jsonrpc": "2.0", "id": 4, "method": "resources/list"}),
    )
    .await;

    assert_eq!(answer.status, 200);
    assert_eq!(answer.json()["error"]["code"], -32601);
}

#[tokio::test]
async fn a_get_is_method_not_allowed() {
    let daemon = start(true).await;
    let bearer = format!("Bearer {}", daemon.token);

    let answer = request(&daemon.base, "GET", "/mcp/agents", Some(&bearer), None).await;

    assert_eq!(answer.status, 405);
    assert_eq!(
        answer.json(),
        json!({
            "jsonrpc": "2.0",
            "error": {"code": -32000, "message": "Method not allowed"},
            "id": null,
        })
    );
}

#[tokio::test]
async fn a_disabled_endpoint_is_not_found() {
    let daemon = start(false).await;
    let bearer = format!("Bearer {}", daemon.token);

    let answer = request(
        &daemon.base,
        "POST",
        "/mcp/agents",
        Some(&bearer),
        Some(&json!({"jsonrpc": "2.0", "id": 5, "method": "ping"})),
    )
    .await;

    assert_eq!(answer.status, 404);
    assert_eq!(
        answer.json(),
        json!({"error": "Agent MCP endpoint disabled"})
    );
}

#[tokio::test]
async fn an_unknown_caller_agent_is_refused() {
    let daemon = start(true).await;
    seed(&daemon).await;
    let frame = call_frame("list_workspaces", &json!({}));

    let unknown = rpc(&daemon, "/mcp/agents?callerAgentId=not-an-agent", &frame).await;
    assert_eq!(unknown.status, 200);
    let value = unknown.json();
    assert_eq!(value["error"]["code"], -32602, "{value}");
    assert!(
        value["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("not-an-agent")),
        "the refusal does not name the caller: {value}"
    );
    assert!(value.get("result").is_none());

    let path = format!("/mcp/agents?callerAgentId={AGENT_ID}");
    let known = rpc(&daemon, &path, &frame).await;
    assert_eq!(known.status, 200);
    let value = known.json();
    assert!(not_an_error(&value["result"]), "{value}");
    assert!(
        value["result"]["structuredContent"]
            .to_string()
            .contains(WORKSPACE_ID),
        "{value}"
    );
}

#[tokio::test]
async fn an_unknown_caller_agent_lists_no_tools() {
    let default_daemon = start(true).await;
    seed(&default_daemon).await;
    let listed = listed_tool_names(&default_daemon, "/mcp/agents?callerAgentId=not-an-agent").await;
    assert!(
        listed.is_empty(),
        "unknown caller must receive empty tools/list with default config: {listed:?}"
    );

    let restricted_config = config_with_provider_policy(
        "claude",
        ProviderPaseoToolsPolicy {
            enabled: Some(true),
            disabled_tools: Some(vec!["archive_agent".to_string()]),
        },
    );
    let restricted_daemon = start_configured(restricted_config, None).await;
    seed(&restricted_daemon).await;
    let listed_restricted =
        listed_tool_names(&restricted_daemon, "/mcp/agents?callerAgentId=not-an-agent").await;
    assert!(
        listed_restricted.is_empty(),
        "unknown caller must receive empty tools/list under provider policy: {listed_restricted:?}"
    );

    let call = rpc(
        &restricted_daemon,
        "/mcp/agents?callerAgentId=not-an-agent",
        &call_frame("list_workspaces", &json!({})),
    )
    .await;
    assert_eq!(call.status, 200);
    let body = call.json();
    assert_eq!(body["error"]["code"], -32602, "{body}");
    assert!(body.get("result").is_none());
}

#[tokio::test]
async fn every_answer_echoes_the_id_verbatim() {
    let daemon = start(true).await;

    for id in [json!("a-string"), json!(42), Value::Null] {
        let frame = json!({"jsonrpc": "2.0", "id": id.clone(), "method": "ping"});
        let answer = rpc(&daemon, "/mcp/agents", &frame).await;
        assert_eq!(answer.status, 200);
        assert_eq!(answer.json()["id"], id, "the id was not echoed verbatim");
    }
}

#[tokio::test]
async fn provider_disabled_tools_hides_tools_per_caller_provider() {
    let config = config_with_provider_policy(
        "claude",
        ProviderPaseoToolsPolicy {
            enabled: None,
            disabled_tools: Some(vec![
                "archive_agent".to_string(),
                "cancel_agent".to_string(),
            ]),
        },
    );
    let daemon = start_configured(config, None).await;
    let dir = ScratchDir::new("disabled-tools");
    let cwd = dir.slash();
    let (project, workspace) = make_workspace("prj_policy", "wks_policy", &cwd);
    daemon.state.projects.write().await.push(project);
    daemon.state.workspaces.write().await.push(workspace);
    daemon.state.agents.write().await.extend([
        make_agent("agt_claude", "claude", &cwd, Some("wks_policy"), None),
        make_agent("agt_other", "codex", &cwd, Some("wks_policy"), None),
    ]);

    let claude_tools = listed_tool_names(&daemon, "/mcp/agents?callerAgentId=agt_claude").await;
    assert_eq!(claude_tools.len(), CATALOG.len() - 2, "{claude_tools:?}");
    assert!(!claude_tools.iter().any(|name| name == "archive_agent"));
    assert!(!claude_tools.iter().any(|name| name == "cancel_agent"));

    let call = rpc(
        &daemon,
        "/mcp/agents?callerAgentId=agt_claude",
        &call_frame("archive_agent", &json!({"agentId": "agt_claude"})),
    )
    .await;
    assert_eq!(call.status, 200);
    let body = call.json();
    assert_eq!(body["error"]["code"], -32602, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("Unknown tool: archive_agent")),
        "expected Unknown tool message: {body}"
    );
    assert!(
        body.get("result").is_none(),
        "must not return result: {body}"
    );
    assert!(
        body.get("isError").is_none(),
        "must not set isError: {body}"
    );

    let other_tools = listed_tool_names(&daemon, "/mcp/agents?callerAgentId=agt_other").await;
    let toplevel_tools = listed_tool_names(&daemon, "/mcp/agents").await;
    assert_eq!(other_tools.len(), CATALOG.len());
    assert_eq!(toplevel_tools.len(), CATALOG.len());
    assert!(other_tools.iter().any(|name| name == "archive_agent"));
    assert!(other_tools.iter().any(|name| name == "cancel_agent"));
    assert!(claude_tools.len() < other_tools.len());
    assert!(claude_tools.len() < toplevel_tools.len());
}

#[tokio::test]
async fn provider_paseo_tools_disabled_empties_catalog_for_that_provider() {
    let config = config_with_provider_policy(
        "claude",
        ProviderPaseoToolsPolicy {
            enabled: Some(false),
            disabled_tools: None,
        },
    );
    let daemon = start_configured(config, None).await;
    let dir = ScratchDir::new("policy-off");
    let cwd = dir.slash();
    let (project, workspace) = make_workspace("prj_off", "wks_off", &cwd);
    daemon.state.projects.write().await.push(project);
    daemon.state.workspaces.write().await.push(workspace);
    daemon.state.agents.write().await.push(make_agent(
        "agt_claude",
        "claude",
        &cwd,
        Some("wks_off"),
        None,
    ));

    let claude_tools = listed_tool_names(&daemon, "/mcp/agents?callerAgentId=agt_claude").await;
    assert!(
        claude_tools.is_empty(),
        "expected empty catalog: {claude_tools:?}"
    );

    let call = rpc(
        &daemon,
        "/mcp/agents?callerAgentId=agt_claude",
        &call_frame("list_workspaces", &json!({})),
    )
    .await;
    assert_eq!(call.status, 200);
    let body = call.json();
    assert_eq!(body["error"]["code"], -32602, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("Unknown tool: list_workspaces")),
        "expected Unknown tool message: {body}"
    );
    assert!(
        body.get("result").is_none(),
        "must not return result: {body}"
    );
    assert!(
        body.get("isError").is_none(),
        "must not set isError: {body}"
    );

    let toplevel_tools = listed_tool_names(&daemon, "/mcp/agents").await;
    assert_eq!(toplevel_tools.len(), CATALOG.len());
}

#[tokio::test]
async fn agent_tool_policy_preapproved_does_not_filter_mcp_tools_list() {
    let daemon = start(true).await;
    let dir = ScratchDir::new("preapproved");
    let cwd = dir.slash();
    let (project, workspace) = make_workspace("prj_pre", "wks_pre", &cwd);
    daemon.state.projects.write().await.push(project);
    daemon.state.workspaces.write().await.push(workspace);
    let agent = make_agent(
        "agt_pre",
        "claude",
        &cwd,
        Some("wks_pre"),
        Some(json!({
            "toolPolicy": {
                "preapproved": [
                    { "kind": "mcp", "server": "paseo", "tool": "list_workspaces" }
                ]
            }
        })),
    );
    assert_eq!(
        agent
            .config
            .tool_policy
            .as_ref()
            .map(|policy| policy.preapproved.len()),
        Some(1)
    );
    daemon.state.agents.write().await.push(agent);

    let tools = listed_tool_names(&daemon, "/mcp/agents?callerAgentId=agt_pre").await;
    assert_eq!(tools.len(), CATALOG.len(), "{tools:?}");
    for expected in CATALOG {
        assert!(
            tools.iter().any(|name| name == expected),
            "missing {expected}"
        );
    }

    let call = rpc(
        &daemon,
        "/mcp/agents?callerAgentId=agt_pre",
        &call_frame("list_providers", &json!({})),
    )
    .await;
    assert_eq!(call.status, 200);
    let body = call.json();
    assert!(
        not_an_error(&body["result"]),
        "non-preapproved tool must still work: {body}"
    );
}

#[tokio::test]
async fn list_agents_without_cwd_defaults_to_caller_cwd_over_http() {
    let daemon = start(true).await;
    let repo_a = ScratchDir::new("list-a");
    let repo_b = ScratchDir::new("list-b");
    let cwd_a = repo_a.slash();
    let cwd_b = repo_b.slash();
    let (prj_a, wks_a) = make_workspace("prj_a", "wks_a", &cwd_a);
    let (prj_b, wks_b) = make_workspace("prj_b", "wks_b", &cwd_b);
    daemon.state.projects.write().await.extend([prj_a, prj_b]);
    daemon.state.workspaces.write().await.extend([wks_a, wks_b]);
    daemon.state.agents.write().await.extend([
        make_agent("agt_a", "claude", &cwd_a, Some("wks_a"), None),
        make_agent("agt_b", "claude", &cwd_b, Some("wks_b"), None),
    ]);

    let scoped = rpc(
        &daemon,
        "/mcp/agents?callerAgentId=agt_a",
        &call_frame("list_agents", &json!({})),
    )
    .await;
    assert_eq!(scoped.status, 200);
    let scoped_body = scoped.json();
    assert!(not_an_error(&scoped_body["result"]), "{scoped_body}");
    let scoped_ids: Vec<&str> = scoped_body["result"]["structuredContent"]["agents"]
        .as_array()
        .expect("agents array")
        .iter()
        .map(|entry| entry["id"].as_str().expect("agent id"))
        .collect();
    assert_eq!(scoped_ids, vec!["agt_a"]);

    let toplevel = rpc(
        &daemon,
        "/mcp/agents",
        &call_frame("list_agents", &json!({})),
    )
    .await;
    assert_eq!(toplevel.status, 200);
    let toplevel_body = toplevel.json();
    assert!(not_an_error(&toplevel_body["result"]), "{toplevel_body}");
    let toplevel_ids: Vec<&str> = toplevel_body["result"]["structuredContent"]["agents"]
        .as_array()
        .expect("agents array")
        .iter()
        .map(|entry| entry["id"].as_str().expect("agent id"))
        .collect();
    assert_eq!(toplevel_ids.len(), 2, "{toplevel_ids:?}");
    assert!(toplevel_ids.contains(&"agt_a"));
    assert!(toplevel_ids.contains(&"agt_b"));
}

#[tokio::test]
async fn create_workspace_without_path_or_project_defaults_to_caller_cwd_over_http() {
    let daemon = start(true).await;
    let repo = ScratchDir::git_repo("ws-default");
    let cwd = repo.slash();
    let (project, workspace) = make_workspace("prj_ws", "wks_ws", &cwd);
    daemon.state.projects.write().await.push(project);
    daemon.state.workspaces.write().await.push(workspace);
    daemon.state.agents.write().await.push(make_agent(
        "agt_a",
        "claude",
        &cwd,
        Some("wks_ws"),
        None,
    ));

    let answer = rpc(
        &daemon,
        "/mcp/agents?callerAgentId=agt_a",
        &call_frame("create_workspace", &json!({"isolation": "worktree"})),
    )
    .await;
    assert_eq!(answer.status, 200);
    let body = answer.json();
    let result = &body["result"];
    assert!(not_an_error(result), "create_workspace failed: {body}");
    let content = &result["structuredContent"];
    let created_id = content["workspaceId"].as_str().expect("workspaceId");
    assert!(!created_id.is_empty() && created_id != "wks_ws");
    assert_eq!(content["projectId"], "prj_ws");
    assert_eq!(content["kind"], "worktree");
    let created_cwd = content["cwd"].as_str().expect("worktree cwd");
    assert!(
        created_cwd.contains("/.worktrees/"),
        "expected worktree path off caller repo: {created_cwd}"
    );
    assert!(Path::new(created_cwd).is_dir(), "worktree exists on disk");

    let callerless = rpc(
        &daemon,
        "/mcp/agents",
        &call_frame("create_workspace", &json!({"isolation": "worktree"})),
    )
    .await;
    assert_eq!(callerless.status, 200);
    assert_eq!(
        callerless.json()["result"]["isError"],
        true,
        "caller-less create_workspace without path or projectId must refuse"
    );
}

#[tokio::test]
async fn create_agent_without_workspace_defaults_to_caller_workspace_over_http() {
    let mut config = DaemonConfig::default();
    config.mcp.enabled = true;
    let daemon = start_configured(
        config,
        Some(PathBuf::from(env!("CARGO_BIN_EXE_fake-claude"))),
    )
    .await;
    let dir = ScratchDir::new("agent-default");
    let cwd = dir.slash();
    let (project, workspace) = make_workspace("prj_parent", "wks_parent", &cwd);
    daemon.state.projects.write().await.push(project);
    daemon.state.workspaces.write().await.push(workspace);
    daemon.state.agents.write().await.push(make_agent(
        "agt_a",
        "claude",
        &cwd,
        Some("wks_parent"),
        None,
    ));

    let answer = rpc(
        &daemon,
        "/mcp/agents?callerAgentId=agt_a",
        &call_frame(
            "create_agent",
            &json!({
                "title": "Child over HTTP",
                "provider": "claude/sonnet",
                "initialPrompt": "hello",
            }),
        ),
    )
    .await;
    assert_eq!(answer.status, 200);
    let body = answer.json();
    let result = &body["result"];
    assert!(not_an_error(result), "create_agent failed: {body}");
    let content = &result["structuredContent"];
    let child_id = content["agentId"]
        .as_str()
        .expect("child agentId")
        .to_string();
    assert_eq!(content["workspaceId"], "wks_parent");

    wait_for_turn_finish(&daemon.state, &child_id).await;

    let stored = daemon
        .state
        .agents
        .read()
        .await
        .iter()
        .find(|agent| agent.id == child_id)
        .cloned()
        .expect("child agent stored");
    assert_eq!(stored.workspace_id.as_deref(), Some("wks_parent"));
    assert_eq!(
        stored
            .labels
            .get("paseo.parent-agent-id")
            .map(String::as_str),
        Some("agt_a")
    );

    let callerless = rpc(
        &daemon,
        "/mcp/agents",
        &call_frame(
            "create_agent",
            &json!({
                "title": "Orphan over HTTP",
                "provider": "claude/sonnet",
                "initialPrompt": "hello",
            }),
        ),
    )
    .await;
    assert_eq!(callerless.status, 200);
    assert_eq!(
        callerless.json()["result"]["isError"],
        true,
        "caller-less create_agent without workspaceId must refuse"
    );
}

/// Opens a protocol socket on the same listener the MCP route answers on.
async fn connect_ws(daemon: &Daemon) -> common::Ws {
    let addr = daemon.base.trim_start_matches("http://");
    let (socket, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
        .await
        .expect("ws connect");
    let mut ws = common::Ws { socket };
    common::handshake(&mut ws).await;
    ws
}

/// Sends one live `set_daemon_config_request` and returns its answer.
///
/// The socket is also pushed the change announcement, which is not an answer to anything.
async fn patch_config(ws: &mut common::Ws, config: Value) -> Value {
    ws.send(json!({
        "type": "session",
        "message": {
            "type": "set_daemon_config_request",
            "requestId": "cfg-live",
            "config": config
        }
    }))
    .await;
    loop {
        let message = ws.next_json().await["message"].clone();
        let kind = message["type"].as_str().unwrap_or_default().to_string();
        if kind.ends_with("_response") || kind == "rpc_error" {
            return message;
        }
    }
}

#[tokio::test]
async fn a_live_patch_refilters_the_agent_catalog_without_a_restart() {
    let daemon = start(true).await;
    seed(&daemon).await;
    let path = format!("/mcp/agents?callerAgentId={AGENT_ID}");

    let before = listed_tool_names(&daemon, &path).await;
    assert_eq!(before.len(), CATALOG.len(), "{before:?}");
    assert!(before.iter().any(|name| name == "list_workspaces"));

    let mut ws = connect_ws(&daemon).await;
    let answer = patch_config(
        &mut ws,
        json!({"providers": {"claude": {"paseoTools": {"disabledTools": ["list_workspaces"]}}}}),
    )
    .await;
    assert_eq!(answer["type"], "set_daemon_config_response", "{answer}");
    assert_eq!(
        answer["payload"]["config"]["providers"]["claude"]["paseoTools"]["disabledTools"],
        json!(["list_workspaces"])
    );

    // The very next request sees the new policy: no restart, no reconnect, no cache.
    let after = listed_tool_names(&daemon, &path).await;
    assert_eq!(after.len(), CATALOG.len() - 1, "{after:?}");
    assert!(
        !after.iter().any(|name| name == "list_workspaces"),
        "{after:?}"
    );

    let call = rpc(&daemon, &path, &call_frame("list_workspaces", &json!({}))).await;
    assert_eq!(call.status, 200);
    let body = call.json();
    assert_eq!(body["error"]["code"], -32602, "{body}");
    assert!(body.get("result").is_none(), "{body}");
    assert!(
        body.get("isError").is_none(),
        "a hidden tool is invalid params, never an isError result: {body}"
    );

    let toplevel = listed_tool_names(&daemon, "/mcp/agents").await;
    assert_eq!(toplevel.len(), CATALOG.len(), "{toplevel:?}");
    assert!(toplevel.iter().any(|name| name == "list_workspaces"));
}
