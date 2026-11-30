//! The MCP transport served on `/mcp/agents`.
//!
//! JSON-RPC 2.0 over HTTP, stateless: every request carries everything it needs, no session id is
//! ever issued and nothing is remembered between requests. Upstream serves the same route through
//! `createMcpHandler(..., { legacy: "stateless" })` (`bootstrap.ts:1678-1701`), which is why no
//! `Mcp-Session-Id` appears here.
//!
//! This module is pure by design: it owns no socket, spawns nothing, and reads no clock. `serve`
//! adds the two HTTP gates and the method gate around it, so both the protocol and the gates are
//! unit-testable without a listener.

use std::pin::Pin;
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use serde_json::{json, Map, Value};

use crate::state::DaemonState;

/// The `initialize` protocol versions upstream's SDK negotiates.
const SUPPORTED_PROTOCOL_VERSIONS: [&str; 5] = [
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
    "2024-10-07",
];

/// What a client that asks for anything else is answered with.
const DEFAULT_PROTOCOL_VERSION: &str = "2025-03-26";

/// The `serverInfo` this server reports, as upstream's `agent/mcp-server.ts:32-35` sets it.
const SERVER_NAME: &str = "agent-mcp";
/// The `serverInfo.version` this server reports.
const SERVER_VERSION: &str = "2.0.0";

/// The only content type this module produces.
const JSON: &str = "application/json";

/// One tool as an MCP client sees it.
pub struct ToolDef {
    /// The name a `tools/call` must carry.
    pub name: String,
    /// The human title, shown before the description.
    pub title: String,
    /// What the tool does, in the words the model reads.
    pub description: String,
    /// The JSON schema of `arguments`.
    pub input_schema: Value,
}

/// What a tool answered.
pub enum ToolOutcome {
    /// The tool succeeded; `structured_content` is what the client receives.
    Ok {
        /// The value the client reads as `structuredContent`.
        structured_content: Value,
    },
    /// The tool refused with a message the client sees as `isError: true`.
    Failed(String),
}

/// Why a call never reached the tool.
#[derive(Debug)]
pub enum CallError {
    /// No tool of that name is registered.
    UnknownTool,
    /// The arguments do not satisfy the tool's schema.
    InvalidArguments(String),
}

/// The catalog one request runs against. T3 implements this.
pub trait ToolCatalog: Send + Sync {
    /// The tools this catalog serves, in the order `tools/list` reports them.
    fn definitions(&self) -> Vec<ToolDef>;

    /// Runs one tool. A refusal is a failed outcome; an unreachable tool is a call error.
    fn call<'a>(
        &'a self,
        name: &'a str,
        arguments: Value,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<ToolOutcome, CallError>> + Send + 'a>>;
}

/// One HTTP answer, so status codes are unit-testable without a server.
pub struct Reply {
    /// The status line's code.
    pub status: StatusCode,
    /// The `Content-Type` to send, or `None` for a bodyless answer, which upstream sends without
    /// one (`new Response(null, { status: 202 })`).
    pub content_type: Option<&'static str>,
    /// The bytes to send.
    pub body: Vec<u8>,
}

/// Answers one JSON-RPC frame.
///
/// `state` is part of the signature because the route hands the same handle to every layer; this
/// function itself reads nothing from it, and must not: the transport keeps no daemon state.
pub async fn handle(_state: &Arc<DaemonState>, catalog: &dyn ToolCatalog, body: &[u8]) -> Reply {
    let Ok(frame) = serde_json::from_slice::<Value>(body) else {
        return json_reply(&error_frame(&Value::Null, -32700, "Parse error"));
    };
    let Some(object) = frame.as_object() else {
        return invalid_request(&Value::Null);
    };
    let Some(method) = object.get("method").and_then(Value::as_str) else {
        return invalid_request(object.get("id").unwrap_or(&Value::Null));
    };
    let Some(id) = object.get("id").cloned() else {
        // A notification: no id means no answer, whatever it asked for.
        return Reply {
            status: StatusCode::ACCEPTED,
            content_type: None,
            body: Vec::new(),
        };
    };
    let params = object.get("params").and_then(Value::as_object);

    match method {
        "initialize" => json_reply(&success(&id, &initialize_result(params))),
        "ping" => json_reply(&success(&id, &json!({}))),
        "tools/list" => json_reply(&success(&id, &json!({ "tools": tool_entries(catalog) }))),
        "tools/call" => call_tool(catalog, params, &id).await,
        other => json_reply(&error_frame(
            &id,
            -32601,
            &format!("Method not found: {other}"),
        )),
    }
}

/// Answers a request to `/mcp/agents`, applying the disabled gate, the token gate and the method
/// gate.
///
/// The order is upstream's, and it matters: a disabled endpoint answers `404` even to an
/// unauthenticated caller, so a probe cannot tell a wrong token from a feature that is off.
pub async fn serve(
    state: &Arc<DaemonState>,
    method: &Method,
    authorization: Option<&str>,
    query_caller_agent_id: Option<&str>,
    body: &[u8],
) -> Reply {
    let mcp_enabled = state.config.read().await.mcp.enabled;
    if !mcp_enabled {
        return status_reply(
            StatusCode::NOT_FOUND,
            &json!({"error": "Agent MCP endpoint disabled"}),
        );
    }
    if !state.authorizes_mcp(bearer_token_from(authorization)) {
        return status_reply(StatusCode::UNAUTHORIZED, &json!({"error": "Unauthorized"}));
    }
    if *method != Method::POST {
        return status_reply(
            StatusCode::METHOD_NOT_ALLOWED,
            &error_frame(&Value::Null, -32000, "Method not allowed"),
        );
    }
    let catalog = crate::tools::catalog(state, query_caller_agent_id).await;
    handle(state, &catalog, body).await
}

/// The result envelope for one request.
fn success(id: &Value, result: &Value) -> Value {
    json!({"jsonrpc": "2.0", "result": result, "id": id})
}

/// One JSON-RPC error, with the request's own `id` echoed back.
fn error_frame(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "error": {"code": code, "message": message}, "id": id})
}

fn invalid_request(id: &Value) -> Reply {
    json_reply(&error_frame(id, -32600, "Invalid request"))
}

/// The `initialize` result: the version this server will speak, and who it is.
fn initialize_result(params: Option<&Map<String, Value>>) -> Value {
    let requested = params
        .and_then(|params| params.get("protocolVersion"))
        .and_then(Value::as_str);
    let version = requested
        .filter(|requested| SUPPORTED_PROTOCOL_VERSIONS.contains(requested))
        .unwrap_or(DEFAULT_PROTOCOL_VERSION);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {}},
        "serverInfo": {"name": SERVER_NAME, "version": SERVER_VERSION},
    })
}

/// The `tools/list` entries. A definition carries exactly what upstream registers: never an
/// `outputSchema`, which this daemon does not declare.
fn tool_entries(catalog: &dyn ToolCatalog) -> Vec<Value> {
    catalog
        .definitions()
        .into_iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "title": tool.title,
                "description": tool.description,
                "inputSchema": tool.input_schema,
            })
        })
        .collect()
}

/// The text block upstream shows the model when a tool answers with no content of its own.
///
/// Ported from `addModelVisibleStructuredContent` and `formatStructuredContentForModel`
/// (`agent/tools/paseo-tool-serialization.ts:14-56`). An array in the payload contributes a
/// `<key>_count=<n>` line and, when every element carries a non-empty string `id`, a
/// `<key>_ids=<a,b,c>` line; then a blank line; then the pretty-printed JSON. Upstream walks the
/// object in insertion order and this daemon walks it in sorted key order, so both the summary
/// lines and the pretty body can order keys differently (S12).
fn model_visible_content(structured: &Value) -> Vec<Value> {
    let mut text = Vec::new();
    if let Some(record) = structured.as_object() {
        let mut summary: Vec<String> = Vec::new();
        for (key, value) in record {
            let Some(items) = value.as_array() else {
                continue;
            };
            summary.push(format!("{key}_count={}", items.len()));
            let ids: Vec<&str> = items
                .iter()
                .filter_map(|item| item.get("id").and_then(Value::as_str))
                .filter(|id| !id.is_empty())
                .collect();
            if !ids.is_empty() && ids.len() == items.len() {
                summary.push(format!("{key}_ids={}", ids.join(",")));
            }
        }
        let json = pretty_json(structured);
        text.push(if summary.is_empty() {
            json
        } else {
            format!("{}\n\n{json}", summary.join("\n"))
        });
    } else {
        text.push(pretty_json(structured));
    }
    vec![json!({"type": "text", "text": text.remove(0)})]
}

fn pretty_json(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

/// Runs one `tools/call`.
///
/// A refusal is a successful HTTP answer carrying `isError`; only an unreachable tool is a
/// JSON-RPC error. The two are never mixed.
async fn call_tool(
    catalog: &dyn ToolCatalog,
    params: Option<&Map<String, Value>>,
    id: &Value,
) -> Reply {
    let Some(name) = params
        .and_then(|params| params.get("name"))
        .and_then(Value::as_str)
    else {
        return json_reply(&error_frame(
            id,
            -32602,
            "Invalid params: tools/call requires a string name",
        ));
    };
    let arguments = params
        .and_then(|params| params.get("arguments"))
        .cloned()
        .unwrap_or_else(|| json!({}));

    match catalog.call(name, arguments).await {
        Ok(ToolOutcome::Ok { structured_content }) => json_reply(&success(
            id,
            &json!({
                "content": model_visible_content(&structured_content),
                "structuredContent": structured_content,
            }),
        )),
        Ok(ToolOutcome::Failed(message)) => json_reply(&success(
            id,
            &json!({
                "content": [{"type": "text", "text": message}],
                "isError": true,
            }),
        )),
        Err(CallError::UnknownTool) => {
            json_reply(&error_frame(id, -32602, &format!("Unknown tool: {name}")))
        }
        Err(CallError::InvalidArguments(message)) => json_reply(&error_frame(id, -32602, &message)),
    }
}

/// The token of an `Authorization` header, when it uses the bearer scheme.
///
/// The scheme is case-insensitive (RFC 9110); a header that is not a well-formed bearer token is
/// simply an absent one.
fn bearer_token_from(authorization: Option<&str>) -> Option<&str> {
    let (scheme, token) = authorization?.trim().split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim())
        .filter(|token| !token.is_empty())
}

fn json_reply(value: &Value) -> Reply {
    status_reply(StatusCode::OK, value)
}

fn status_reply(status: StatusCode, value: &Value) -> Reply {
    Reply {
        status,
        content_type: Some(JSON),
        body: serde_json::to_vec(value).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use axum::http::Method;
    use paseo_store::{DaemonConfig, PaseoHome};
    use serde_json::json;

    /// A catalog with one listed tool, so a test never needs a real one.
    struct FakeCatalog;

    impl ToolCatalog for FakeCatalog {
        fn definitions(&self) -> Vec<ToolDef> {
            vec![ToolDef {
                name: "echo".to_string(),
                title: "Echo".to_string(),
                description: "Answers with the arguments it was given.".to_string(),
                input_schema: json!({"type": "object", "properties": {}, "additionalProperties": false}),
            }]
        }

        fn call<'a>(
            &'a self,
            name: &'a str,
            _arguments: Value,
        ) -> Pin<Box<dyn std::future::Future<Output = Result<ToolOutcome, CallError>> + Send + 'a>>
        {
            Box::pin(async move {
                match name {
                    "echo" => Ok(ToolOutcome::Ok {
                        structured_content: json!({"echoed": true}),
                    }),
                    "refuse" => Ok(ToolOutcome::Failed("nope".to_string())),
                    "strict" => Err(CallError::InvalidArguments(
                        "arguments rejected".to_string(),
                    )),
                    _ => Err(CallError::UnknownTool),
                }
            })
        }
    }

    /// A daemon state on a scratch home that nothing has to create.
    fn state(enabled: bool, password: Option<&str>) -> Arc<DaemonState> {
        let mut config = DaemonConfig::default();
        config.mcp.enabled = enabled;
        let root = std::env::temp_dir().join(format!("paseo-mcp-{}", uuid::Uuid::new_v4()));
        DaemonState::new(
            PaseoHome::at(root),
            config,
            "127.0.0.1:0".to_string(),
            password.map(ToOwned::to_owned),
            Some(std::env::temp_dir()),
            None,
        )
    }

    fn raw(value: &Value) -> Vec<u8> {
        serde_json::to_vec(&value).expect("a JSON body")
    }

    fn parsed(reply: &Reply) -> Value {
        serde_json::from_slice(&reply.body).expect("a JSON reply")
    }

    async fn call_handle(body: Vec<u8>) -> Reply {
        handle(&state(true, None), &FakeCatalog, &body).await
    }

    #[tokio::test]
    async fn initialize_echoes_a_supported_protocol_version() {
        let reply = call_handle(raw(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {"protocolVersion": "2025-06-18"}
        })))
        .await;

        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.content_type, Some("application/json"));
        let value = parsed(&reply);
        assert_eq!(value["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(value["result"]["capabilities"]["tools"], json!({}));
        assert_eq!(value["result"]["serverInfo"]["name"], "agent-mcp");
        assert_eq!(value["result"]["serverInfo"]["version"], "2.0.0");
    }

    #[tokio::test]
    async fn initialize_answers_the_default_version_for_anything_else() {
        let unsupported = call_handle(raw(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "initialize",
            "params": {"protocolVersion": "1999-01-01"}
        })))
        .await;
        assert_eq!(
            parsed(&unsupported)["result"]["protocolVersion"],
            "2025-03-26"
        );

        let absent = call_handle(raw(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "initialize"
        })))
        .await;
        assert_eq!(parsed(&absent)["result"]["protocolVersion"], "2025-03-26");
    }

    #[tokio::test]
    async fn a_notification_is_accepted_with_no_body() {
        for method in ["notifications/initialized", "notifications/cancelled"] {
            let reply = call_handle(raw(&json!({"jsonrpc": "2.0", "method": method}))).await;
            assert_eq!(reply.status, StatusCode::ACCEPTED);
            assert!(reply.body.is_empty(), "{method} must answer no envelope");
        }
    }

    #[tokio::test]
    async fn ping_answers_an_empty_object() {
        let reply = call_handle(raw(&json!({
            "jsonrpc": "2.0",
            "id": "ping-1",
            "method": "ping"
        })))
        .await;

        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(parsed(&reply)["result"], json!({}));
    }

    #[tokio::test]
    async fn tools_list_reports_the_catalog_without_an_output_schema() {
        let reply = call_handle(raw(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/list"
        })))
        .await;

        let tools = parsed(&reply)["result"]["tools"].clone();
        let tools = tools.as_array().expect("a tool array");
        assert_eq!(tools.len(), 1);
        let tool = &tools[0];
        assert_eq!(tool["name"], "echo");
        assert_eq!(tool["title"], "Echo");
        assert_eq!(
            tool["description"],
            "Answers with the arguments it was given."
        );
        assert_eq!(
            tool["inputSchema"],
            json!({"type": "object", "properties": {}, "additionalProperties": false})
        );
        assert!(tool.get("outputSchema").is_none());
    }

    #[tokio::test]
    async fn a_successful_call_carries_structured_content() {
        let reply = call_handle(raw(&json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {"name": "echo", "arguments": {}}
        })))
        .await;

        assert_eq!(reply.status, StatusCode::OK);
        let result = parsed(&reply)["result"].clone();
        // Upstream never answers an empty `content`: a handler that returns none gets the
        // structured value rendered as one text block (`paseo-tool-serialization.ts:42-56`).
        assert_eq!(result["content"].as_array().map(Vec::len), Some(1));
        assert_eq!(result["content"][0]["type"], "text");
        assert_eq!(result["content"][0]["text"], "{\n  \"echoed\": true\n}");
        assert_eq!(result["structuredContent"], json!({"echoed": true}));
        // Upstream omits `isError` on success: the MCP server adds it only when a handler sets it
        // (`agent/mcp-server.ts:16-28`), and the wire codec never fills it in.
        assert!(
            result.get("isError").is_none(),
            "a successful result carries no isError: {result}"
        );
    }

    #[test]
    fn an_array_in_the_payload_gets_a_summary_block() {
        let content = model_visible_content(&json!({
            "workspaces": [{"id": "a"}, {"id": "b"}],
            "agents": [{"id": "x"}, {"noId": true}]
        }));
        assert_eq!(content.len(), 1);
        let text = content[0]["text"].as_str().expect("a text block");
        // Sorted keys put `agents` first, and only an array whose every element carries a
        // non-empty id contributes an `_ids` line.
        assert!(
            text.starts_with("agents_count=2\nworkspaces_count=2\nworkspaces_ids=a,b\n\n{"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn a_refused_call_is_a_result_with_is_error() {
        let reply = call_handle(raw(&json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {"name": "refuse"}
        })))
        .await;

        assert_eq!(reply.status, StatusCode::OK);
        let result = parsed(&reply)["result"].clone();
        assert_eq!(result["isError"], true);
        assert_eq!(result["content"][0]["type"], "text");
        assert_eq!(result["content"][0]["text"], "nope");
    }

    #[tokio::test]
    async fn an_unknown_tool_is_invalid_params() {
        let reply = call_handle(raw(&json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {"name": "missing"}
        })))
        .await;

        let value = parsed(&reply);
        assert_eq!(value["error"]["code"], -32602);
        assert!(value.get("result").is_none());
        assert!(!String::from_utf8_lossy(&reply.body).contains("isError"));
    }

    #[tokio::test]
    async fn rejected_arguments_and_a_missing_name_are_invalid_params() {
        let rejected = call_handle(raw(&json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {"name": "strict", "arguments": {"wrong": true}}
        })))
        .await;
        let value = parsed(&rejected);
        assert_eq!(value["error"]["code"], -32602);
        assert_eq!(value["error"]["message"], "arguments rejected");

        let nameless = call_handle(raw(&json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {"arguments": {}}
        })))
        .await;
        assert_eq!(parsed(&nameless)["error"]["code"], -32602);
    }

    #[tokio::test]
    async fn a_malformed_frame_is_a_parse_error() {
        for body in [&b"{"[..], &b"not json"[..], &b""[..]] {
            let reply = handle(&state(true, None), &FakeCatalog, body).await;
            assert_eq!(reply.status, StatusCode::OK);
            let value = parsed(&reply);
            assert_eq!(value["error"]["code"], -32700);
            assert_eq!(value["id"], Value::Null);
        }
    }

    #[tokio::test]
    async fn a_frame_without_a_string_method_is_an_invalid_request() {
        for body in [
            json!({"jsonrpc": "2.0", "id": 10}),
            json!({"jsonrpc": "2.0", "id": 11, "method": 7}),
            json!([{"jsonrpc": "2.0", "id": 12, "method": "ping"}]),
        ] {
            let reply = call_handle(raw(&body)).await;
            assert_eq!(parsed(&reply)["error"]["code"], -32600);
        }
    }

    #[tokio::test]
    async fn an_unsupported_method_is_method_not_found_and_names_it() {
        let reply = call_handle(raw(&json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "resources/list"
        })))
        .await;

        let value = parsed(&reply);
        assert_eq!(value["error"]["code"], -32601);
        let message = value["error"]["message"].as_str().expect("a message");
        assert!(message.contains("resources/list"), "{message}");
    }

    #[tokio::test]
    async fn every_response_echoes_the_id_verbatim() {
        for id in [json!("a-string"), json!(42), Value::Null] {
            let reply = call_handle(raw(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "ping"
            })))
            .await;
            assert_eq!(parsed(&reply)["id"], id);
        }
    }

    #[tokio::test]
    async fn a_disabled_endpoint_is_not_found() {
        let reply = serve(
            &state(false, None),
            &Method::POST,
            Some("Bearer anything"),
            None,
            b"{}",
        )
        .await;

        assert_eq!(reply.status, StatusCode::NOT_FOUND);
        assert_eq!(
            parsed(&reply),
            json!({"error": "Agent MCP endpoint disabled"})
        );
    }

    #[tokio::test]
    async fn a_missing_or_wrong_token_is_unauthorized() {
        let state = state(true, None);
        let token = state.mcp_token();

        let headers = [
            None,
            Some("Bearer not-the-token"),
            Some(token),
            Some("Basic something"),
        ];
        for header in headers {
            let reply = serve(&state, &Method::POST, header, None, b"{}").await;
            assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{header:?}");
            assert!(!String::from_utf8_lossy(&reply.body).contains(token));
        }

        // The token's own bytes uppercased are a different secret.
        let wrong_case = format!("Bearer {}", token.to_uppercase());
        let reply = serve(&state, &Method::POST, Some(&wrong_case), None, b"{}").await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn a_valid_token_passes_the_gate_in_any_scheme_case() {
        let state = state(true, None);
        let upper = format!("Bearer {}", state.mcp_token());
        let lower = format!("bearer {}", state.mcp_token());
        let body = raw(&json!({"jsonrpc": "2.0", "id": 14, "method": "ping"}));

        for header in [upper, lower] {
            let reply = serve(&state, &Method::POST, Some(&header), None, &body).await;
            assert_eq!(reply.status, StatusCode::OK);
            assert_eq!(parsed(&reply)["result"], json!({}));
        }
    }

    #[tokio::test]
    async fn a_get_with_a_valid_token_is_method_not_allowed() {
        let state = state(true, None);
        let header = format!("Bearer {}", state.mcp_token());

        let reply = serve(&state, &Method::GET, Some(&header), None, b"").await;

        assert_eq!(reply.status, StatusCode::METHOD_NOT_ALLOWED);
        let value = parsed(&reply);
        assert_eq!(value["error"]["code"], -32000);
        assert_eq!(value["error"]["message"], "Method not allowed");
        assert_eq!(value["id"], Value::Null);
    }

    #[tokio::test]
    async fn the_daemon_password_is_not_the_capability_token() {
        let state = state(true, Some("hunter2"));
        let as_password = format!("Bearer {}", "hunter2");
        let as_token = format!("Bearer {}", state.mcp_token());

        let rejected = serve(&state, &Method::POST, Some(&as_password), None, b"{}").await;
        assert_eq!(rejected.status, StatusCode::UNAUTHORIZED);

        let accepted = serve(&state, &Method::POST, Some(&as_token), None, b"{}").await;
        assert_eq!(accepted.status, StatusCode::OK);
    }

    #[test]
    fn every_run_gets_its_own_token() {
        let first = state(true, None);
        let second = state(true, None);
        assert_ne!(first.mcp_token(), "");
        assert_ne!(first.mcp_token(), second.mcp_token());
        assert!(first.authorizes_mcp(Some(first.mcp_token())));
        assert!(!first.authorizes_mcp(None));
    }
}
