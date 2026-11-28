//! Tool permission prompts: what Claude Code asks and what the app answers.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// What a [`PermissionRequest`] asks for, which decides the screen the app puts in front of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PermissionKind {
    /// A tool call.
    Tool,
    /// A plan the agent wants approved before it acts on it.
    Plan,
    /// A question only the user can answer.
    Question,
    /// A change of permission mode.
    Mode,
    /// Anything else.
    Other,
}

/// What pressing a [`PermissionAction`] does: run the call, or refuse it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PermissionActionBehavior {
    /// Run the call.
    Allow,
    /// Refuse the call.
    Deny,
}

/// How prominent a [`PermissionAction`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PermissionActionVariant {
    /// The action the screen leads with.
    Primary,
    /// A lesser alternative.
    Secondary,
    /// A refusal.
    Danger,
}

/// One button the app offers for a request. The app sends the [`Self::id`] back as
/// `selectedActionId`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionAction {
    /// The id the answer carries back.
    pub id: String,
    /// What the button says.
    pub label: String,
    /// Whether it runs the call or refuses it.
    pub behavior: PermissionActionBehavior,
    /// How the button is drawn, when the app should draw it in a particular way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<PermissionActionVariant>,
    /// What the app does after sending it, such as closing the plan screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
}

/// A question about one tool call. The app shows it and answers with a [`PermissionResponse`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRequest {
    /// `permission-<uuid>`: the id the answer carries back.
    pub id: String,
    /// The provider that asks.
    pub provider: String,
    /// The tool's name.
    pub name: String,
    /// What is asked.
    pub kind: PermissionKind,
    /// A headline the app shows above the question, when the call carries none of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// A short line about the call, when Claude Code gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The arguments of the call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Map<String, Value>>,
    /// The same detail the timeline shows for this tool (`shell`, `write`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
    /// Rules Claude Code offers to remember, handed back untouched when the app accepts one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestions: Option<Vec<Value>>,
    /// The buttons the app offers, when the answer is more than allow or deny.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actions: Option<Vec<PermissionAction>>,
    /// Provider data, here the id of the tool call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Map<String, Value>>,
}

/// The answer to a [`PermissionRequest`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "behavior", rename_all = "snake_case")]
pub enum PermissionResponse {
    /// Run the tool.
    #[serde(rename_all = "camelCase")]
    Allow {
        /// The action button the user pressed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected_action_id: Option<String>,
        /// Arguments to run with instead of the original ones.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        updated_input: Option<Map<String, Value>>,
        /// Rules to remember.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        updated_permissions: Option<Vec<Value>>,
    },
    /// Refuse the tool.
    #[serde(rename_all = "camelCase")]
    Deny {
        /// The action button the user pressed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected_action_id: Option<String>,
        /// What to tell the model.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        /// Whether to stop the turn.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interrupt: Option<bool>,
    },
}

/// `agent_permission_response`, sent by the app. Its `requestId` is the permission's id, not a
/// correlation id, so it is answered with `agent_permission_resolved`, not with a response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPermissionResponseMessage {
    /// The agent the question belongs to.
    pub agent_id: String,
    /// The permission's id.
    pub request_id: String,
    /// The answer.
    pub response: PermissionResponse,
}

/// `agent_permission_request`: a question for the app.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentPermissionRequestMessage {
    /// The body.
    pub payload: AgentPermissionRequestPayload,
}

/// The body of `agent_permission_request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPermissionRequestPayload {
    /// The owned subscription this belongs to; absent for a legacy socket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// The agent that asks.
    pub agent_id: String,
    /// The question.
    pub request: PermissionRequest,
}

/// `agent_permission_resolved`: the question was answered, by the app or by cleanup.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentPermissionResolvedMessage {
    /// The body.
    pub payload: AgentPermissionResolvedPayload,
}

/// The body of `agent_permission_resolved`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentPermissionResolvedPayload {
    /// The owned subscription this belongs to; absent for a legacy socket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// The agent that asked.
    pub agent_id: String,
    /// The permission's id.
    pub request_id: String,
    /// How it was answered.
    pub resolution: PermissionResponse,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn questions() -> Value {
        json!([{
            "question": "Which provider should I use?",
            "header": "Provider",
            "options": [{ "label": "Claude" }, { "label": "Codex" }],
            "multiSelect": false,
            "allowOther": true
        }])
    }

    fn question_input() -> Map<String, Value> {
        Map::from_iter([("questions".to_string(), questions())])
    }

    fn plan_request() -> PermissionRequest {
        PermissionRequest {
            id: "permission-2".to_string(),
            provider: "claude".to_string(),
            name: "ExitPlanMode".to_string(),
            kind: PermissionKind::Plan,
            title: None,
            description: Some("ship the plan".to_string()),
            input: Some(Map::from_iter([("plan".to_string(), json!("add a file"))])),
            detail: None,
            suggestions: None,
            actions: Some(vec![
                PermissionAction {
                    id: "reject".to_string(),
                    label: "Reject".to_string(),
                    behavior: PermissionActionBehavior::Deny,
                    variant: Some(PermissionActionVariant::Danger),
                    intent: Some("dismiss".to_string()),
                },
                PermissionAction {
                    id: "implement".to_string(),
                    label: "Implement".to_string(),
                    behavior: PermissionActionBehavior::Allow,
                    variant: Some(PermissionActionVariant::Primary),
                    intent: Some("implement".to_string()),
                },
            ]),
            metadata: Some(Map::from_iter([(
                "planText".to_string(),
                json!("add a file"),
            )])),
        }
    }

    fn question_request() -> PermissionRequest {
        PermissionRequest {
            id: "permission-3".to_string(),
            provider: "claude".to_string(),
            name: "AskUserQuestion".to_string(),
            kind: PermissionKind::Question,
            title: Some("Which provider should I use?".to_string()),
            description: Some("Claude / Codex".to_string()),
            input: Some(question_input()),
            detail: None,
            suggestions: None,
            actions: None,
            metadata: None,
        }
    }

    fn tool_request() -> PermissionRequest {
        PermissionRequest {
            id: "permission-1".to_string(),
            provider: "claude".to_string(),
            name: "Write".to_string(),
            kind: PermissionKind::Tool,
            title: None,
            description: Some("probe.txt".to_string()),
            input: Some(Map::from_iter([
                ("file_path".to_string(), json!("probe.txt")),
                ("content".to_string(), json!("hello")),
            ])),
            detail: Some(json!({ "type": "write", "filePath": "probe.txt", "content": "hello" })),
            suggestions: Some(vec![json!({ "type": "setMode", "mode": "acceptEdits" })]),
            actions: None,
            metadata: Some(Map::from_iter([("toolUseId".to_string(), json!("tool-1"))])),
        }
    }

    #[test]
    fn the_five_kinds_are_written_lowercase() {
        let written = |kind: PermissionKind| serde_json::to_value(kind).unwrap();
        assert_eq!(written(PermissionKind::Tool), json!("tool"));
        assert_eq!(written(PermissionKind::Plan), json!("plan"));
        assert_eq!(written(PermissionKind::Question), json!("question"));
        assert_eq!(written(PermissionKind::Mode), json!("mode"));
        assert_eq!(written(PermissionKind::Other), json!("other"));
    }

    #[test]
    fn a_tool_request_keeps_its_exact_json() {
        assert_eq!(
            serde_json::to_value(tool_request()).unwrap(),
            json!({
                "id": "permission-1",
                "provider": "claude",
                "name": "Write",
                "kind": "tool",
                "description": "probe.txt",
                "input": { "file_path": "probe.txt", "content": "hello" },
                "detail": { "type": "write", "filePath": "probe.txt", "content": "hello" },
                "suggestions": [{ "type": "setMode", "mode": "acceptEdits" }],
                "metadata": { "toolUseId": "tool-1" }
            })
        );
    }

    #[test]
    fn a_plan_request_carries_its_two_actions_and_the_plan_text() {
        assert_eq!(
            serde_json::to_value(plan_request()).unwrap(),
            json!({
                "id": "permission-2",
                "provider": "claude",
                "name": "ExitPlanMode",
                "kind": "plan",
                "description": "ship the plan",
                "input": { "plan": "add a file" },
                "actions": [
                    {
                        "id": "reject", "label": "Reject", "behavior": "deny",
                        "variant": "danger", "intent": "dismiss"
                    },
                    {
                        "id": "implement", "label": "Implement", "behavior": "allow",
                        "variant": "primary", "intent": "implement"
                    }
                ],
                "metadata": { "planText": "add a file" }
            })
        );
    }

    #[test]
    fn a_question_request_carries_a_title_and_no_actions() {
        assert_eq!(
            serde_json::to_value(question_request()).unwrap(),
            json!({
                "id": "permission-3",
                "provider": "claude",
                "name": "AskUserQuestion",
                "kind": "question",
                "title": "Which provider should I use?",
                "description": "Claude / Codex",
                "input": { "questions": questions() }
            })
        );
    }

    #[test]
    fn a_request_round_trips_with_its_kind_title_and_actions() {
        for request in [tool_request(), plan_request(), question_request()] {
            let json = serde_json::to_value(&request).unwrap();
            assert_eq!(
                serde_json::from_value::<PermissionRequest>(json).unwrap(),
                request
            );
        }
    }
}
