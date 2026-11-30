//! MCP injection and preapproved-tool translation for a Codex `thread/start.config`.
//!
//! Codex takes MCP servers in the request body (`config.mcp_servers`), never in argv, so the
//! daemon's capability token travels there instead of a per-turn file. The translation mirrors
//! upstream `toCodexMcpConfig` and `applyCodexToolPolicy`
//! (`codex-app-server-agent.ts:962-987`, `providers/codex/options.ts:67-94`).
//!
//! [`thread_config`] is pure: `runner` reads the daemon's live config once and turns it into an
//! [`McpEndpoint`], so every rule below is unit-tested without a child.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use paseo_model::agent::ToolPolicy;

use crate::tools::policy::is_valid_mcp_grant_name;

/// The name of the server this daemon injects.
const PASEO_SERVER: &str = "paseo";

/// The MCP endpoint one turn injects: this agent's `/mcp/agents` URL and its capability token.
///
/// The token is a live credential, so this type redacts it from its `Debug` output.
pub struct McpEndpoint {
    url: String,
    token: String,
}

impl McpEndpoint {
    /// The endpoint of `url`, authenticated with `token`.
    #[must_use]
    pub fn new(url: String, token: &str) -> Self {
        Self {
            url,
            token: token.to_string(),
        }
    }

    /// The `mcp_servers.paseo` entry of a Codex `thread/start.config`
    /// (`codex-app-server-agent.ts:962-987`).
    fn server_entry(&self) -> Value {
        json!({
            "url": self.url,
            "http_headers": { "Authorization": format!("Bearer {}", self.token) }
        })
    }
}

impl std::fmt::Debug for McpEndpoint {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The url names this agent but carries no secret; the token is the credential.
        formatter
            .debug_struct("McpEndpoint")
            .field("url", &self.url)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// The `thread/start.config` object of a new thread.
///
/// A `None` endpoint means the gate closed this turn: no `mcp_servers` key is written at all.
/// Otherwise the `paseo` server is injected and the agent's preapprovals are applied to it.
#[must_use]
pub fn thread_config(mcp: Option<&McpEndpoint>, policy: Option<&ToolPolicy>) -> Value {
    let Some(mcp) = mcp else {
        return Value::Object(Map::new());
    };
    let mut servers = Map::new();
    servers.insert(PASEO_SERVER.to_string(), mcp.server_entry());
    apply_tool_policy(&mut servers, policy);
    json!({ "mcp_servers": Value::Object(servers) })
}

/// Applies `tool_policy.preapproved` to `servers`, exactly like upstream `applyCodexToolPolicy`
/// (`providers/codex/options.ts:67-90`).
///
/// A named server keeps every other key and takes `enabled_tools`, `default_tools_approval_mode`
/// and `tools`; servers no grant names are untouched, and an absent or empty policy changes
/// nothing. The protocol's only grant kind is `mcp`, so a grant whose server or tool name is not a
/// safe identifier is the one that cannot be an MCP pair: it is logged and skipped.
fn apply_tool_policy(servers: &mut Map<String, Value>, policy: Option<&ToolPolicy>) {
    let Some(policy) = policy else { return };
    let mut order: Vec<String> = Vec::new();
    let mut grouped: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for grant in &policy.preapproved {
        let server = grant.server.trim();
        let tool = grant.tool.trim();
        if !is_valid_mcp_grant_name(server) || !is_valid_mcp_grant_name(tool) {
            tracing::warn!(
                server = %grant.server,
                tool = %grant.tool,
                "skipping invalid toolPolicy.preapproved grant"
            );
            continue;
        }
        if !grouped.contains_key(server) {
            order.push(server.to_string());
        }
        grouped
            .entry(server.to_string())
            .or_default()
            .push(tool.to_string());
    }

    for server in order {
        let tools = grouped.get(&server).cloned().unwrap_or_default();
        let approvals: Map<String, Value> = tools
            .iter()
            .map(|tool| (tool.clone(), json!({ "approval_mode": "approve" })))
            .collect();
        let entry = servers.entry(server).or_insert_with(|| json!({}));
        let Some(entry) = entry.as_object_mut() else {
            continue;
        };
        entry.insert("enabled_tools".to_string(), json!(tools));
        entry.insert("default_tools_approval_mode".to_string(), json!("prompt"));
        entry.insert("tools".to_string(), Value::Object(approvals));
    }
}

#[cfg(test)]
mod tests {
    use paseo_model::agent::{McpToolKind, McpToolRef};

    use super::*;
    use serde_json::json;

    const TOKEN: &str = "capability-token-123";
    const URL: &str = "http://127.0.0.1:6767/mcp/agents?callerAgentId=agt_codex";

    fn endpoint() -> McpEndpoint {
        McpEndpoint::new(URL.to_string(), TOKEN)
    }

    fn grant(server: &str, tool: &str) -> McpToolRef {
        McpToolRef {
            kind: McpToolKind::Mcp,
            server: server.to_string(),
            tool: tool.to_string(),
        }
    }

    fn policy(grants: &[(&str, &str)]) -> ToolPolicy {
        ToolPolicy {
            preapproved: grants
                .iter()
                .map(|(server, tool)| grant(server, tool))
                .collect(),
        }
    }

    fn injected() -> Value {
        json!({
            "url": URL,
            "http_headers": { "Authorization": format!("Bearer {TOKEN}") }
        })
    }

    #[test]
    fn gate_off_writes_no_mcp_servers_key() {
        let config = thread_config(None, Some(&policy(&[("paseo", "list_agents")])));
        assert_eq!(
            config,
            json!({}),
            "gate off must not invent a server: {config}"
        );
        assert!(
            config.get("mcp_servers").is_none(),
            "no mcp_servers key: {config}"
        );
    }

    #[test]
    fn gate_on_injects_the_paseo_server_with_url_and_bearer() {
        let config = thread_config(Some(&endpoint()), None);
        assert_eq!(config, json!({ "mcp_servers": { "paseo": injected() } }));
        assert_eq!(
            config["mcp_servers"]["paseo"]["http_headers"]["Authorization"],
            format!("Bearer {TOKEN}")
        );
    }

    #[test]
    fn one_grant_preapproves_only_that_server_tool() {
        let config = thread_config(
            Some(&endpoint()),
            Some(&policy(&[("paseo", "list_agents")])),
        );
        let servers = config["mcp_servers"]
            .as_object()
            .expect("mcp_servers object");
        assert_eq!(
            servers.len(),
            1,
            "only the granted server is touched: {config}"
        );
        let paseo = &config["mcp_servers"]["paseo"];
        assert_eq!(paseo["url"], URL, "the injected url survives: {config}");
        assert_eq!(
            paseo["http_headers"],
            json!({ "Authorization": format!("Bearer {TOKEN}") })
        );
        assert_eq!(paseo["enabled_tools"], json!(["list_agents"]));
        assert_eq!(paseo["default_tools_approval_mode"], "prompt");
        assert_eq!(
            paseo["tools"],
            json!({ "list_agents": { "approval_mode": "approve" } })
        );
    }

    #[test]
    fn two_grants_on_different_servers_keep_both_entries() {
        let grants = policy(&[("paseo", "list_agents"), ("custom", "ping")]);
        let config = thread_config(Some(&endpoint()), Some(&grants));
        assert_eq!(
            config["mcp_servers"]["paseo"]["enabled_tools"],
            json!(["list_agents"])
        );
        assert_eq!(
            config["mcp_servers"]["custom"],
            json!({
                "enabled_tools": ["ping"],
                "default_tools_approval_mode": "prompt",
                "tools": { "ping": { "approval_mode": "approve" } }
            })
        );
        assert_eq!(
            config["mcp_servers"].as_object().expect("servers").len(),
            2,
            "{config}"
        );
    }

    #[test]
    fn a_grant_that_is_not_an_mcp_pair_is_ignored() {
        let grants = policy(&[
            ("paseo", "list_agents"),
            ("paseo,evil", "ping"),
            (" ", "x"),
            ("paseo", "*"),
            ("paseo", "list workspaces"),
        ]);
        let config = thread_config(Some(&endpoint()), Some(&grants));
        assert_eq!(
            config["mcp_servers"]["paseo"]["enabled_tools"],
            json!(["list_agents"]),
            "tampered grants are skipped: {config}"
        );
        let servers = config["mcp_servers"].as_object().expect("servers");
        assert_eq!(
            servers.len(),
            1,
            "no server is created from a bad grant: {config}"
        );
        assert!(servers.get("paseo,evil").is_none(), "{config}");
    }

    #[test]
    fn no_policy_and_empty_grants_leave_the_injected_server_untouched() {
        for policy in [None, Some(policy(&[]))] {
            let config = thread_config(Some(&endpoint()), policy.as_ref());
            assert_eq!(
                config["mcp_servers"]["paseo"],
                injected(),
                "an absent or empty policy must not preapprove anything: {config}"
            );
        }
    }

    #[test]
    fn endpoint_debug_redacts_the_capability_token() {
        let rendered = format!("{:?}", endpoint());
        assert!(
            !rendered.contains(TOKEN),
            "the token must never be printed: {rendered}"
        );
        assert!(
            rendered.contains(URL),
            "the url is not a secret: {rendered}"
        );
    }
}
