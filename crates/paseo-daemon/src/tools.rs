//! The core tool catalog: every capability this daemon delivers, under upstream's names.
//!
//! The set is split by family so each file owns one domain. `definitions()` is what `tools/list`
//! reads; `call()` is what `tools/call` reads, and a name no family claims is an unknown tool,
//! never a silent success.
//!
//! Only capabilities this daemon actually delivers are registered. A family that has no backend
//! here (terminals, schedules, heartbeats, browser, speech, hosts, plugins) does not appear at all:
//! a disabled tool is absent from the catalog, not refused when called.

use std::pin::Pin;
use std::sync::Arc;

use paseo_model::agent::StoredAgent;
use paseo_store::ProviderPaseoToolsPolicy;
use serde_json::Value;

use crate::mcp::{CallError, ToolCatalog, ToolDef, ToolOutcome};
use crate::state::DaemonState;

pub(crate) mod agents;
pub(crate) mod permissions;
pub(crate) mod policy;
pub(crate) mod providers;
pub(crate) mod workspace;

/// Who is invoking one `/mcp/agents` request, resolved once against the agent store.
enum CallerState {
    /// Request carried no `callerAgentId` query parameter (unrestricted top-level caller).
    TopLevel,
    /// Request named a stored agent.
    Known(Box<StoredAgent>),
    /// Request named an agent id that does not match any stored agent.
    Unknown(String),
}

/// The schema scope one request is served, resolved once from its caller.
///
/// Upstream resolves it with `options.callerAgentId ? "agent" : "top-level"`
/// (`paseo-tools.ts:629`): two tools carry a schema variant per scope, every other tool is
/// scope-independent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolScope {
    /// The request named a stored agent: agent-scoped schemas.
    Agent,
    /// The request carried no caller id: top-level schemas.
    TopLevel,
}

impl CallerState {
    fn agent(&self) -> Option<&StoredAgent> {
        match self {
            Self::Known(agent) => Some(agent),
            Self::TopLevel | Self::Unknown(_) => None,
        }
    }

    /// The scope this caller is served.
    ///
    /// An unknown caller is refused before any schema reaches a client, so its scope is never
    /// observed; it takes the top-level value rather than inventing a third variant.
    fn scope(&self) -> ToolScope {
        match self {
            Self::Known(_) => ToolScope::Agent,
            Self::TopLevel | Self::Unknown(_) => ToolScope::TopLevel,
        }
    }
}

/// The catalog one `/mcp/agents` request runs against.
pub struct CoreCatalog {
    /// The daemon the tools act on.
    state: Arc<DaemonState>,
    /// Resolved caller identity for this request.
    caller: CallerState,
    /// Per-provider Paseo tool policy resolved for the caller, or `None` when unrestricted.
    policy: Option<ProviderPaseoToolsPolicy>,
}

/// Builds the catalog a request runs against, resolving the caller and its provider policy once.
pub async fn catalog(state: &Arc<DaemonState>, caller_agent_id: Option<&str>) -> CoreCatalog {
    let caller = match caller_agent_id {
        None => CallerState::TopLevel,
        Some(id) => {
            let found = state
                .agents
                .read()
                .await
                .iter()
                .find(|agent| agent.id == id)
                .cloned();
            match found {
                Some(agent) => CallerState::Known(Box::new(agent)),
                None => CallerState::Unknown(id.to_owned()),
            }
        }
    };
    let policy = {
        let config = state.config.read().await;
        caller.agent().and_then(|agent| {
            policy::resolve_paseo_tool_policy(&agent.provider, &config.providers).cloned()
        })
    };
    CoreCatalog {
        state: Arc::clone(state),
        caller,
        policy,
    }
}

/// Upstream's registration order in `paseo-tools.ts`, for the sixteen tools this daemon serves.
///
/// The families are written independently, so the assembled list is ordered here instead. The
/// order is not semantically meaningful to a client, but matching upstream keeps a catalog diff
/// readable and costs one stable sort.
const REGISTRATION_ORDER: &[&str] = &[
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

/// Every tool this daemon registers, in upstream's registration order.
#[must_use]
fn definitions(scope: ToolScope) -> Vec<ToolDef> {
    let mut all = Vec::new();
    all.extend(workspace::definitions());
    all.extend(agents::definitions(scope));
    all.extend(permissions::definitions());
    all.extend(providers::definitions());
    // A name outside the list keeps its family order at the end instead of being dropped.
    all.sort_by_key(|tool| {
        REGISTRATION_ORDER
            .iter()
            .position(|name| *name == tool.name)
            .unwrap_or(REGISTRATION_ORDER.len())
    });
    all
}

impl ToolCatalog for CoreCatalog {
    fn definitions(&self) -> Vec<ToolDef> {
        if matches!(self.caller, CallerState::Unknown(_)) {
            return Vec::new();
        }
        let scope = self.caller.scope();
        definitions(scope)
            .into_iter()
            .filter(|tool| policy::is_paseo_tool_enabled(self.policy.as_ref(), &tool.name))
            .collect()
    }

    fn call<'a>(
        &'a self,
        name: &'a str,
        arguments: Value,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<ToolOutcome, CallError>> + Send + 'a>>
    {
        Box::pin(async move {
            // A caller id names the agent the request acts as. Upstream forwards it unchecked;
            // this daemon refuses one that names no agent, so no tool ever acts on a phantom.
            if let CallerState::Unknown(caller) = &self.caller {
                return Err(CallError::InvalidArguments(format!(
                    "Unknown caller agent: {caller}"
                )));
            }
            if !policy::is_paseo_tool_enabled(self.policy.as_ref(), name) {
                return Err(CallError::UnknownTool);
            }
            let caller = self.caller.agent();
            if let Some(outcome) =
                workspace::call(&self.state, caller, name, arguments.clone()).await
            {
                return outcome;
            }
            if let Some(outcome) = agents::call(&self.state, caller, name, arguments.clone()).await
            {
                return outcome;
            }
            if let Some(outcome) =
                permissions::call(&self.state, caller, name, arguments.clone()).await
            {
                return outcome;
            }
            if let Some(outcome) =
                providers::call(&self.state, caller, name, arguments.clone()).await
            {
                return outcome;
            }
            Err(CallError::UnknownTool)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use paseo_model::agent::StoredAgent;
    use paseo_store::{DaemonConfig, PaseoHome, ProviderConfig, ProviderPaseoToolsPolicy};
    use serde_json::json;

    use super::*;

    fn state_with_config(config: DaemonConfig) -> Arc<DaemonState> {
        let home = PaseoHome::at(
            std::env::temp_dir().join(format!("paseo-tools-{}", uuid::Uuid::new_v4())),
        );
        DaemonState::new_with_codex(
            home,
            config,
            "127.0.0.1:0".to_string(),
            None,
            None,
            None,
            Some(std::env::temp_dir().join(format!(
                "paseo-tools-absent-codex-{}",
                uuid::Uuid::new_v4().simple()
            ))),
        )
    }

    fn state() -> Arc<DaemonState> {
        state_with_config(DaemonConfig::default())
    }

    fn stored_agent(id: &str, provider: &str) -> StoredAgent {
        serde_json::from_value(json!({
            "id": id,
            "provider": provider,
            "cwd": "H:/work/app",
            "createdAt": "2026-11-29T00:00:00Z",
            "updatedAt": "2026-11-29T00:00:00Z"
        }))
        .expect("a stored agent")
    }

    fn claude_policy_config(policy: ProviderPaseoToolsPolicy) -> DaemonConfig {
        let mut providers = BTreeMap::new();
        providers.insert(
            "claude".to_string(),
            ProviderConfig {
                paseo_tools: Some(policy),
            },
        );
        DaemonConfig {
            providers,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn an_unknown_caller_agent_refuses_every_call() {
        let state = state();
        let catalog = catalog(&state, Some("not an agent")).await;
        let outcome = catalog.call("list_workspaces", Value::Null).await;
        match outcome {
            Err(CallError::InvalidArguments(message)) => {
                assert!(message.contains("not an agent"), "{message}");
            }
            Err(other) => panic!("expected a refusal, got {other:?}"),
            Ok(_) => panic!("expected a refusal, got a successful call"),
        }
    }

    #[tokio::test]
    async fn an_unknown_caller_agent_gets_empty_definitions() {
        let default_state = state();
        let default_catalog = catalog(&default_state, Some("not-an-agent")).await;
        assert!(
            default_catalog.definitions().is_empty(),
            "unknown caller must fail closed on tools/list with default config"
        );

        let restricted_state = state_with_config(claude_policy_config(ProviderPaseoToolsPolicy {
            enabled: Some(true),
            disabled_tools: Some(vec!["list_workspaces".to_string()]),
        }));
        let restricted_catalog = catalog(&restricted_state, Some("not-an-agent")).await;
        assert!(
            restricted_catalog.definitions().is_empty(),
            "unknown caller must fail closed on tools/list under provider policy"
        );
    }

    #[tokio::test]
    async fn a_name_no_family_claims_is_an_unknown_tool() {
        let state = state();
        let catalog = catalog(&state, None).await;
        assert!(matches!(
            catalog.call("speak", Value::Null).await,
            Err(CallError::UnknownTool)
        ));
    }

    #[tokio::test]
    async fn disabled_tools_are_absent_from_definitions_and_rejected_as_unknown() {
        let config = claude_policy_config(ProviderPaseoToolsPolicy {
            enabled: Some(true),
            disabled_tools: Some(vec![
                "list_workspaces".to_string(),
                "cancel_agent".to_string(),
            ]),
        });
        let state = state_with_config(config);
        state
            .agents
            .write()
            .await
            .push(stored_agent("agt-claude", "claude"));

        let catalog = catalog(&state, Some("agt-claude")).await;
        let names: Vec<String> = catalog.definitions().into_iter().map(|t| t.name).collect();
        assert_eq!(names.len(), 14);
        assert!(!names.iter().any(|name| name == "list_workspaces"));
        assert!(!names.iter().any(|name| name == "cancel_agent"));
        assert!(names.iter().any(|name| name == "list_providers"));

        assert!(matches!(
            catalog.call("list_workspaces", json!({})).await,
            Err(CallError::UnknownTool)
        ));
        assert!(matches!(
            catalog.call("list_providers", json!({})).await,
            Ok(ToolOutcome::Ok { .. })
        ));
    }

    #[tokio::test]
    async fn disabled_provider_policy_empties_definitions_and_rejects_calls() {
        let config = claude_policy_config(ProviderPaseoToolsPolicy {
            enabled: Some(false),
            disabled_tools: None,
        });
        let state = state_with_config(config);
        state
            .agents
            .write()
            .await
            .push(stored_agent("agt-claude", "claude"));

        let catalog = catalog(&state, Some("agt-claude")).await;
        assert!(catalog.definitions().is_empty());
        assert!(matches!(
            catalog.call("list_workspaces", json!({})).await,
            Err(CallError::UnknownTool)
        ));
    }

    #[tokio::test]
    async fn caller_less_catalog_keeps_all_sixteen_tools_despite_provider_policy() {
        let config = claude_policy_config(ProviderPaseoToolsPolicy {
            enabled: Some(false),
            disabled_tools: Some(vec!["list_workspaces".to_string()]),
        });
        let state = state_with_config(config);

        let catalog = catalog(&state, None).await;
        assert_eq!(catalog.definitions().len(), 16);
        assert!(matches!(
            catalog.call("list_providers", json!({})).await,
            Ok(ToolOutcome::Ok { .. })
        ));
    }

    #[tokio::test]
    async fn catalog_threads_resolved_caller_into_family_calls() {
        let state = state();
        let mut alpha = stored_agent("agt-alpha", "claude");
        alpha.cwd = "H:/work/alpha".to_string();
        let mut beta = stored_agent("agt-beta", "claude");
        beta.cwd = "H:/work/beta".to_string();
        {
            let mut agents = state.agents.write().await;
            agents.push(alpha);
            agents.push(beta);
        }

        let catalog = catalog(&state, Some("agt-alpha")).await;
        let Ok(ToolOutcome::Ok { structured_content }) =
            catalog.call("list_agents", json!({})).await
        else {
            panic!("expected list_agents to succeed");
        };
        let ids: Vec<&str> = structured_content["agents"]
            .as_array()
            .expect("agents array")
            .iter()
            .filter_map(|item| item["id"].as_str())
            .collect();
        assert_eq!(ids, vec!["agt-alpha"]);
    }

    /// The two `send_agent_prompt` tool descriptions upstream serves per scope
    /// (paseo-tools.ts:2016-2017), transcribed literally.
    const AGENT_SEND_PROMPT_DESCRIPTION: &str = "Send a message to another agent. The response returns at once. Its guidance says whether the message waits for the running turn to end, joins it, or interrupts it, and how to deliver a waiting message now. Leave activeTurnBehavior out unless the message cannot wait. The recipient reads your messages in the order you sent them. A steer the recipient has not read is lost if its turn stops or is interrupted, along with the messages it carried. Completion reports include the target’s last response by default. Paseo supplies caller identity.";
    const TOP_LEVEL_SEND_PROMPT_DESCRIPTION: &str =
        "Send a prompt to an agent. A running turn is interrupted unless activeTurnBehavior is steer.";

    /// The activeTurnBehavior description of the agent-scoped variant (paseo-tools.ts:1327-1329).
    const AGENT_ACTIVE_TURN_DESCRIPTION: &str = "Leave this out unless the message cannot wait. Default \"queue\": the message waits until the agent's running turn ends. \"steer\": the message joins the running turn; a provider that cannot steer interrupts the turn instead. \"interrupt\": the running turn stops and a new turn starts with the message. A steer or interrupt carries the messages you queued before it, in order.";

    /// The activeTurnBehavior description of the top-level variant (paseo-tools.ts:1340-1342).
    const TOP_LEVEL_ACTIVE_TURN_DESCRIPTION: &str = "Default \"interrupt\": the running turn stops and a new turn starts with the prompt. \"steer\": the prompt joins the running turn; a provider that cannot steer interrupts the turn instead.";

    /// The `workspaceId` description both `create_agent` variants share (paseo-tools.ts:1266-1271).
    const WORKSPACE_ID_DESCRIPTION: &str = "Existing workspace id. Agent-scoped calls default to the caller workspace; top-level calls create a new local workspace when omitted.";

    /// The tools/list entries one /mcp/agents request is answered with, as a client parses them.
    async fn served_tools(state: &Arc<DaemonState>, caller: Option<&str>) -> Vec<Value> {
        let catalog = catalog(state, caller).await;
        let frame = serde_json::to_vec(&json!({
            "jsonrpc": "2.0",
            "id": "list",
            "method": "tools/list"
        }))
        .expect("a JSON frame");
        let reply = crate::mcp::handle(state, &catalog, &frame).await;
        let value: Value = serde_json::from_slice(&reply.body).expect("a JSON reply");
        value["result"]["tools"]
            .as_array()
            .expect("a tool array")
            .clone()
    }

    /// One listed tool by name.
    fn listed<'a>(tools: &'a [Value], name: &str) -> &'a Value {
        tools
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap_or_else(|| panic!("{name} is not listed"))
    }

    #[tokio::test]
    async fn a_top_level_caller_is_served_the_top_level_agent_schemas() {
        let state = state();
        let tools = served_tools(&state, None).await;

        let create = listed(&tools, "create_agent");
        let notify = &create["inputSchema"]["properties"]["notifyOnFinish"];
        assert_eq!(notify["default"], json!(false));
        assert_eq!(
            notify["description"],
            "Agent-scoped only: get notified when the created agent finishes, errors, or needs permission."
        );
        assert_eq!(
            create["inputSchema"]["properties"]["workspaceId"]["description"],
            WORKSPACE_ID_DESCRIPTION
        );

        let send = listed(&tools, "send_agent_prompt");
        assert_eq!(send["description"], TOP_LEVEL_SEND_PROMPT_DESCRIPTION);
        let behavior = &send["inputSchema"]["properties"]["activeTurnBehavior"];
        assert_eq!(behavior["enum"], json!(["interrupt", "steer"]));
        assert_eq!(behavior["description"], TOP_LEVEL_ACTIVE_TURN_DESCRIPTION);
        let notify = &send["inputSchema"]["properties"]["notifyOnFinish"];
        assert_eq!(notify["default"], json!(false));
        assert_eq!(
            notify["description"],
            "Agent-scoped only: get notified when the prompted agent finishes, errors, or needs permission."
        );
    }

    #[tokio::test]
    async fn a_known_caller_is_served_the_agent_scoped_agent_schemas() {
        let state = state();
        state
            .agents
            .write()
            .await
            .push(stored_agent("agt-claude", "claude"));
        let tools = served_tools(&state, Some("agt-claude")).await;

        let create = listed(&tools, "create_agent");
        let notify = &create["inputSchema"]["properties"]["notifyOnFinish"];
        assert_eq!(notify["default"], json!(true));
        assert_eq!(
            notify["description"],
            "Get notified when the created agent finishes, errors, or needs permission. Set false for explicit reporting or no completion callback."
        );
        assert_eq!(
            create["inputSchema"]["properties"]["workspaceId"]["description"],
            WORKSPACE_ID_DESCRIPTION
        );

        let send = listed(&tools, "send_agent_prompt");
        assert_eq!(send["description"], AGENT_SEND_PROMPT_DESCRIPTION);
        let behavior = &send["inputSchema"]["properties"]["activeTurnBehavior"];
        assert_eq!(behavior["enum"], json!(["interrupt", "steer", "queue"]));
        assert_eq!(behavior["description"], AGENT_ACTIVE_TURN_DESCRIPTION);
        let notify = &send["inputSchema"]["properties"]["notifyOnFinish"];
        assert_eq!(notify["default"], json!(true));
        assert_eq!(
            notify["description"],
            "Get notified when the prompted agent finishes, errors, or needs permission. Set false for explicit reporting or no completion callback."
        );
    }

    #[tokio::test]
    async fn only_the_two_caller_scoped_tools_differ_between_the_scopes() {
        let state = state();
        state
            .agents
            .write()
            .await
            .push(stored_agent("agt-claude", "claude"));
        let top_level = served_tools(&state, None).await;
        let agent = served_tools(&state, Some("agt-claude")).await;

        assert_eq!(top_level.len(), 16);
        assert_eq!(agent.len(), 16);
        for (top, scoped) in top_level.iter().zip(agent.iter()) {
            assert_eq!(top["name"], scoped["name"]);
            let name = top["name"].as_str().unwrap_or_default();
            if matches!(name, "create_agent" | "send_agent_prompt") {
                assert_ne!(top, scoped, "{name} must be served per scope");
                continue;
            }
            assert_eq!(top, scoped, "{name} changed with the caller scope");
        }

        // The two create_agent variants differ only in notifyOnFinish.
        let mut top_properties =
            listed(&top_level, "create_agent")["inputSchema"]["properties"].clone();
        let mut agent_properties =
            listed(&agent, "create_agent")["inputSchema"]["properties"].clone();
        top_properties
            .as_object_mut()
            .expect("properties object")
            .remove("notifyOnFinish");
        agent_properties
            .as_object_mut()
            .expect("properties object")
            .remove("notifyOnFinish");
        assert_eq!(
            top_properties, agent_properties,
            "create_agent must differ only in notifyOnFinish"
        );
    }

    #[tokio::test]
    async fn an_unknown_caller_is_served_no_tools_through_the_transport() {
        let state = state();
        let tools = served_tools(&state, Some("not-an-agent")).await;
        assert!(
            tools.is_empty(),
            "an unknown caller must fail closed: {tools:?}"
        );
    }
}
