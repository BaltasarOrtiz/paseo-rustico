//! The permission tool family: the questions this daemon holds for an agent.
//!
//! Both handlers read and answer the same state the ws protocol does: the questions are the ones
//! the agent record carries (`pending_permissions`) and the answer goes through
//! `permissions::resolve`, which is what the app's own `agent_permission_response` reaches.
//! Nothing here keeps a second copy of a question or invents a second translation of an answer.

use std::sync::Arc;

use paseo_model::agent::StoredAgent;
use paseo_proto::permissions::AgentPermissionResponseMessage;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use crate::mcp::{CallError, ToolDef, ToolOutcome};
use crate::state::DaemonState;

/// The tools this family registers, in upstream's order.
#[must_use]
pub(crate) fn definitions() -> Vec<ToolDef> {
    vec![list_pending_permissions_def(), respond_to_permission_def()]
}

/// Answers a call this family owns, or `None` when the name belongs to another family.
pub(crate) async fn call(
    state: &Arc<DaemonState>,
    _caller: Option<&StoredAgent>,
    name: &str,
    arguments: Value,
) -> Option<Result<ToolOutcome, CallError>> {
    match name {
        "list_pending_permissions" => Some(list(state, &arguments).await),
        "respond_to_permission" => Some(respond(state, arguments).await),
        _ => None,
    }
}

/// `list_pending_permissions`, as upstream registers it (`paseo-tools.ts:3374-3407`).
fn list_pending_permissions_def() -> ToolDef {
    ToolDef {
        name: "list_pending_permissions".to_string(),
        title: "List pending permissions".to_string(),
        description:
            "Return all pending permission requests across all agents with the normalized payloads."
                .to_string(),
        input_schema: json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object",
            "properties": {},
        }),
    }
}

/// `respond_to_permission`, as upstream registers it (`paseo-tools.ts:3408-3436`).
fn respond_to_permission_def() -> ToolDef {
    ToolDef {
        name: "respond_to_permission".to_string(),
        title: "Respond to permission".to_string(),
        description: "Approve or deny a pending permission request with an AgentManager-compatible response payload."
            .to_string(),
        input_schema: json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object",
            "properties": {
                "agentId": {"type": "string"},
                "requestId": {"type": "string"},
                "response": {
                    "oneOf": [
                        {
                            "type": "object",
                            "properties": {
                                "behavior": {"type": "string", "const": "allow"},
                                "selectedActionId": {"type": "string"},
                                "updatedInput": {
                                    "type": "object",
                                    "propertyNames": {"type": "string"},
                                    "additionalProperties": {}
                                },
                                "updatedPermissions": {
                                    "type": "array",
                                    "items": {
                                        "type": "object",
                                        "propertyNames": {"type": "string"},
                                        "additionalProperties": {}
                                    }
                                }
                            },
                            "required": ["behavior"]
                        },
                        {
                            "type": "object",
                            "properties": {
                                "behavior": {"type": "string", "const": "deny"},
                                "selectedActionId": {"type": "string"},
                                "message": {"type": "string"},
                                "interrupt": {"type": "boolean"}
                            },
                            "required": ["behavior"]
                        }
                    ]
                }
            },
            "required": ["agentId", "requestId", "response"],
        }),
    }
}

/// Deserializes a call's arguments into the tool's own request type.
fn parse<T: DeserializeOwned>(arguments: Value) -> Result<T, CallError> {
    serde_json::from_value(arguments)
        .map_err(|error| CallError::InvalidArguments(error.to_string()))
}

/// Rejects arguments that are not the object both empty schemas describe.
fn expect_object(arguments: &Value) -> Result<(), CallError> {
    if arguments.is_object() {
        return Ok(());
    }
    Err(CallError::InvalidArguments(
        "arguments must be an object".to_string(),
    ))
}

/// Answers `list_pending_permissions`.
///
/// Upstream walks the live agents and maps each payload; here the questions are the JSON entries
/// the agent record holds, already normalized the way the app was shown them.
async fn list(state: &Arc<DaemonState>, arguments: &Value) -> Result<ToolOutcome, CallError> {
    expect_object(arguments)?;
    let mut permissions = Vec::new();
    {
        let agents = state.agents.read().await;
        for agent in agents.iter().filter(|agent| agent.archived_at.is_none()) {
            for request in &agent.pending_permissions {
                permissions.push(json!({
                    "agentId": agent.id,
                    "status": agent.last_status,
                    "request": request,
                }));
            }
        }
    }
    Ok(ToolOutcome::Ok {
        structured_content: json!({ "permissions": permissions }),
    })
}

/// Answers `respond_to_permission`.
async fn respond(state: &Arc<DaemonState>, arguments: Value) -> Result<ToolOutcome, CallError> {
    let input: AgentPermissionResponseMessage = parse(arguments)?;
    let known = state
        .agents
        .read()
        .await
        .iter()
        .any(|agent| agent.id == input.agent_id);
    if !known {
        // Upstream's own `"requireAgent"` refusal, which the tool would surface as `isError`.
        return Ok(ToolOutcome::Failed(format!(
            "Agent not found: {}",
            input.agent_id
        )));
    }
    let agent_id = input.agent_id.clone();
    let request_id = input.request_id.clone();
    let resolved =
        crate::permissions::resolve(state, &request_id, Some(&agent_id), input.response).await;
    if !resolved {
        // Upstream's Claude session throws with this exact text for an id it has no question for.
        return Ok(ToolOutcome::Failed(format!(
            "No pending permission request with id '{request_id}'"
        )));
    }
    Ok(ToolOutcome::Ok {
        structured_content: json!({ "success": true }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use paseo_proto::permissions::PermissionKind;
    use paseo_store::{DaemonConfig, PaseoHome};

    use crate::state::{PendingPermission, PermissionDecision};

    /// A daemon state on a scratch home the test owns.
    fn state() -> Arc<DaemonState> {
        let root = std::env::temp_dir().join(format!("paseo-tools-perm-{}", uuid::Uuid::new_v4()));
        DaemonState::new(
            PaseoHome::at(root),
            DaemonConfig::default(),
            "127.0.0.1:0".to_string(),
            None,
            Some(std::env::temp_dir()),
            None,
        )
    }

    /// An idle agent holding one question, as the record and the pending map hold it.
    async fn asking(
        state: &Arc<DaemonState>,
    ) -> tokio::sync::oneshot::Receiver<PermissionDecision> {
        let mut agent: StoredAgent = serde_json::from_value(json!({
            "id": "agt_1",
            "provider": "claude",
            "cwd": "/tmp",
            "createdAt": "2026-11-29T00:00:00Z",
            "updatedAt": "2026-11-29T00:00:00Z",
            "lastStatus": "idle"
        }))
        .expect("a stored agent");
        agent.pending_permissions = vec![json!({
            "id": "perm_1",
            "provider": "claude",
            "name": "Bash",
            "kind": "tool",
            "input": {"command": "ls"}
        })];
        state.agents.write().await.push(agent);

        let (decide, decided) = tokio::sync::oneshot::channel();
        state.permissions.lock().expect("the pending map").insert(
            "perm_1".to_string(),
            PendingPermission {
                agent_id: "agt_1".to_string(),
                cli_request_id: "cli_1".to_string(),
                kind: PermissionKind::Tool,
                input: json!({"command": "ls"}),
                decide,
            },
        );
        decided
    }

    fn succeeded(outcome: Result<ToolOutcome, CallError>) -> Value {
        match outcome {
            Ok(ToolOutcome::Ok { structured_content }) => structured_content,
            Ok(ToolOutcome::Failed(message)) => panic!("expected a success: {message}"),
            Err(CallError::InvalidArguments(message)) => {
                panic!("expected a success, not invalid arguments: {message}")
            }
            Err(CallError::UnknownTool) => panic!("expected a success, not an unknown tool"),
        }
    }

    fn refused(outcome: Result<ToolOutcome, CallError>) -> String {
        match outcome {
            Ok(ToolOutcome::Failed(message)) => message,
            Ok(ToolOutcome::Ok { .. }) => panic!("expected a refusal"),
            Err(CallError::InvalidArguments(message)) => {
                panic!("expected a refusal, not invalid arguments: {message}")
            }
            Err(CallError::UnknownTool) => panic!("expected a refusal, not an unknown tool"),
        }
    }

    #[tokio::test]
    async fn list_pending_permissions_is_empty_on_a_home_with_no_agent() {
        let state = state();

        let listed = succeeded(
            call(&state, None, "list_pending_permissions", json!({}))
                .await
                .expect("list_pending_permissions is a known tool"),
        );

        assert_eq!(listed, json!({"permissions": []}));
    }

    #[tokio::test]
    async fn list_pending_permissions_reports_the_agents_questions() {
        let state = state();
        let _decided = asking(&state).await;

        let listed = succeeded(
            call(&state, None, "list_pending_permissions", json!({}))
                .await
                .expect("list_pending_permissions is a known tool"),
        );

        let permissions = listed["permissions"].as_array().expect("a list");
        assert_eq!(permissions.len(), 1);
        assert_eq!(permissions[0]["agentId"], "agt_1");
        assert_eq!(permissions[0]["status"], "idle");
        assert_eq!(permissions[0]["request"]["id"], "perm_1");
        assert_eq!(permissions[0]["request"]["name"], "Bash");
    }

    #[tokio::test]
    async fn list_pending_permissions_rejects_arguments_that_are_not_an_object() {
        let state = state();

        match call(&state, None, "list_pending_permissions", json!("all")).await {
            Some(Err(CallError::InvalidArguments(message))) => {
                assert!(message.contains("object"), "{message}");
            }
            _ => panic!("a string is not these arguments"),
        }
    }

    #[tokio::test]
    async fn respond_to_permission_delivers_the_answer_and_drops_the_question() {
        let state = state();
        let decided = asking(&state).await;

        let answered = succeeded(
            call(
                &state,
                None,
                "respond_to_permission",
                json!({
                    "agentId": "agt_1",
                    "requestId": "perm_1",
                    "response": {"behavior": "deny", "message": "No"}
                }),
            )
            .await
            .expect("respond_to_permission is a known tool"),
        );

        assert_eq!(answered, json!({"success": true}));
        match decided.await.expect("a decision") {
            PermissionDecision::Deny { message, .. } => assert_eq!(message, "No"),
            PermissionDecision::Allow { .. } => panic!("expected the denial to be delivered"),
        }
        let agents = state.agents.read().await;
        let remaining = agents[0].pending_permissions.len();
        assert_eq!(remaining, 0, "the answered question left the record");
    }

    #[tokio::test]
    async fn respond_to_permission_refuses_an_unknown_agent() {
        let state = state();

        let message = refused(
            call(
                &state,
                None,
                "respond_to_permission",
                json!({
                    "agentId": "agt_missing",
                    "requestId": "perm_1",
                    "response": {"behavior": "deny"}
                }),
            )
            .await
            .expect("respond_to_permission is a known tool"),
        );

        assert_eq!(message, "Agent not found: agt_missing");
    }

    #[tokio::test]
    async fn respond_to_permission_refuses_an_id_with_no_question() {
        let state = state();
        let _decided = asking(&state).await;

        let message = refused(
            call(
                &state,
                None,
                "respond_to_permission",
                json!({
                    "agentId": "agt_1",
                    "requestId": "perm_missing",
                    "response": {"behavior": "allow"}
                }),
            )
            .await
            .expect("respond_to_permission is a known tool"),
        );

        assert_eq!(
            message,
            "No pending permission request with id 'perm_missing'"
        );
    }

    #[tokio::test]
    async fn respond_to_permission_rejects_an_answer_its_schema_forbids() {
        let state = state();
        let _decided = asking(&state).await;

        for arguments in [
            json!({"agentId": "agt_1", "requestId": "perm_1"}),
            json!({"agentId": "agt_1", "requestId": "perm_1", "response": {"behavior": "maybe"}}),
            json!({"agentId": "agt_1", "requestId": 7, "response": {"behavior": "deny"}}),
        ] {
            match call(&state, None, "respond_to_permission", arguments.clone()).await {
                Some(Err(CallError::InvalidArguments(_))) => {}
                _ => panic!("expected invalid arguments for {arguments}"),
            }
        }
        // Every rejection left the question pending.
        assert_eq!(state.permissions.lock().expect("the pending map").len(), 1);
    }
}
