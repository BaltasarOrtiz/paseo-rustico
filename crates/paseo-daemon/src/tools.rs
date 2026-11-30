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

impl CallerState {
    fn agent(&self) -> Option<&StoredAgent> {
        match self {
            Self::Known(agent) => Some(agent),
            Self::TopLevel | Self::Unknown(_) => None,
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
fn definitions() -> Vec<ToolDef> {
    let mut all = Vec::new();
    all.extend(workspace::definitions());
    all.extend(agents::definitions());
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
        definitions()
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
        DaemonState::new(home, config, "127.0.0.1:0".to_string(), None, None, None)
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
}
