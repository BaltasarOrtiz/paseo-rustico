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

use serde_json::Value;

use crate::mcp::{CallError, ToolCatalog, ToolDef, ToolOutcome};
use crate::state::DaemonState;

pub(crate) mod agents;
pub(crate) mod permissions;
pub(crate) mod providers;
pub(crate) mod workspace;

/// The catalog one `/mcp/agents` request runs against.
pub struct CoreCatalog {
    /// The daemon the tools act on.
    state: Arc<DaemonState>,
    /// The agent the request claims to act as, when it named one.
    caller_agent_id: Option<String>,
}

/// Builds the catalog a request runs against.
#[must_use]
pub fn catalog(state: &Arc<DaemonState>, caller_agent_id: Option<&str>) -> CoreCatalog {
    CoreCatalog {
        state: Arc::clone(state),
        caller_agent_id: caller_agent_id.map(ToOwned::to_owned),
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
        definitions()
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
            if let Some(caller) = self.caller_agent_id.as_deref() {
                let known = self
                    .state
                    .agents
                    .read()
                    .await
                    .iter()
                    .any(|agent| agent.id == caller);
                if !known {
                    return Err(CallError::InvalidArguments(format!(
                        "Unknown caller agent: {caller}"
                    )));
                }
            }
            if let Some(outcome) = workspace::call(&self.state, name, arguments.clone()).await {
                return outcome;
            }
            if let Some(outcome) = agents::call(&self.state, name, arguments.clone()).await {
                return outcome;
            }
            if let Some(outcome) = permissions::call(&self.state, name, arguments.clone()).await {
                return outcome;
            }
            if let Some(outcome) = providers::call(&self.state, name, arguments.clone()).await {
                return outcome;
            }
            Err(CallError::UnknownTool)
        })
    }
}

#[cfg(test)]
mod tests {
    use paseo_store::PaseoHome;

    use super::*;

    fn state() -> Arc<DaemonState> {
        let home = PaseoHome::at(
            std::env::temp_dir().join(format!("paseo-tools-{}", uuid::Uuid::new_v4())),
        );
        DaemonState::new(
            home,
            paseo_store::DaemonConfig::default(),
            "127.0.0.1:0".to_string(),
            None,
            None,
            None,
        )
    }

    #[tokio::test]
    async fn an_unknown_caller_agent_refuses_every_call() {
        let state = state();
        let catalog = catalog(&state, Some("not an agent"));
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
    async fn a_name_no_family_claims_is_an_unknown_tool() {
        let state = state();
        let catalog = catalog(&state, None);
        assert!(matches!(
            catalog.call("speak", Value::Null).await,
            Err(CallError::UnknownTool)
        ));
    }
}
