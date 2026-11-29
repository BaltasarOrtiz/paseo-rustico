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

/// Every tool this daemon registers, in upstream's registration order.
///
/// The order is the one `paseo-tools.ts` registers them in, because an agent's cached tool list
/// reads better in it and a reordering is a needless diff for the client.
fn definitions() -> Vec<ToolDef> {
    let mut all = Vec::new();
    all.extend(workspace::definitions());
    all.extend(agents::definitions());
    all.extend(permissions::definitions());
    all.extend(providers::definitions());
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
