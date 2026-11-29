//! End-to-end checks for /mcp/agents over a real TCP listener.
//!
//! Each check drives the daemon the way an MCP client does: one HTTP/1.1 request carrying one
//! JSON-RPC frame, answered by the real router against a real `DaemonState` seeded in memory. No
//! provider, no claude binary, and no network beyond the loopback listener this file binds.

use std::path::PathBuf;
use std::sync::Arc;

use paseo_daemon::DaemonState;
use paseo_model::agent::StoredAgent;
use paseo_model::project::Project;
use paseo_model::workspace::Workspace;
use paseo_store::{DaemonConfig, PaseoHome};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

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

/// Starts a daemon on a scratch home under the system temp directory.
async fn start(enabled: bool) -> Daemon {
    let root = std::env::temp_dir().join(format!("paseo-mcp-it-{}", uuid::Uuid::new_v4()));
    let home = PaseoHome::at(&root);
    let mut config = DaemonConfig::default();
    config.mcp.enabled = enabled;
    let state = DaemonState::new(
        home,
        config,
        "127.0.0.1:0".to_string(),
        None,
        Some(root.clone()),
        None,
    );
    let token = state.mcp_token().to_string();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("the bound address");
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
async fn every_answer_echoes_the_id_verbatim() {
    let daemon = start(true).await;

    for id in [json!("a-string"), json!(42), Value::Null] {
        let frame = json!({"jsonrpc": "2.0", "id": id.clone(), "method": "ping"});
        let answer = rpc(&daemon, "/mcp/agents", &frame).await;
        assert_eq!(answer.status, 200);
        assert_eq!(answer.json()["id"], id, "the id was not echoed verbatim");
    }
}
