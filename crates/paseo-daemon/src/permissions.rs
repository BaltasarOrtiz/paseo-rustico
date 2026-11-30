//! Tool permission prompts between Claude Code and the app.
//!
//! With `--permission-prompt-tool=stdio` Claude Code stops at a tool that needs permission and
//! sends a `can_use_tool` control request on stdout. The question is held here, shown to the app,
//! and the app's answer is written back to Claude Code's stdin as a `control_response`.

use std::sync::Arc;

use paseo_model::agent::AttentionReason;
use paseo_proto::permissions::{
    AgentPermissionRequestMessage, AgentPermissionRequestPayload, AgentPermissionResolvedMessage,
    AgentPermissionResolvedPayload, AgentPermissionResponseMessage, PermissionAction,
    PermissionActionBehavior, PermissionActionVariant, PermissionKind, PermissionRequest,
    PermissionResponse,
};
use paseo_proto::session::{KnownMessage, SessionMessage};
use paseo_proto::timeline::AgentStreamEvent;
use serde_json::{json, Map, Value};
use tokio::io::AsyncWriteExt;
use tokio::process::ChildStdin;
use tokio::sync::{oneshot, Mutex};

use crate::history::claude::tool_detail;
use crate::providers::CLAUDE;
use crate::records::update_agent;
use crate::state::{now_rfc3339, AgentNotice, DaemonState, PendingPermission, PermissionDecision};

/// A turn's stdin, shared with the tasks that answer questions. `None` once the turn is over.
pub type StdinHandle = Arc<Mutex<Option<ChildStdin>>>;

/// What the model is told when a question is withdrawn instead of answered.
const CANCELED: &str = "Permission request canceled";

/// What the model is told when the user refuses without saying why.
const DENIED_BY_USER: &str = "Denied by user";

/// Whether Claude Code is asking about a tool, a plan to approve or a question to answer.
fn kind_of(tool: &str, input: &Value) -> PermissionKind {
    match tool {
        "ExitPlanMode" => PermissionKind::Plan,
        "AskUserQuestion" if input.get("questions").is_some_and(Value::is_array) => {
            PermissionKind::Question
        }
        _ => PermissionKind::Tool,
    }
}

/// The label of one option of a question, trimmed. Claude Code sends objects; a plain string is
/// taken as the label itself.
fn option_label(option: &Value) -> Option<&str> {
    option
        .as_str()
        .or_else(|| option.get("label").and_then(Value::as_str))
        .map(str::trim)
        .filter(|label| !label.is_empty())
}

/// The headline and option summary the app shows for a question, from its first question.
///
/// Both are what the app puts in a notification preview, so a question without text gets neither
/// and the app falls back to rendering the form.
fn question_summary(input: &Value) -> (Option<String>, Option<String>) {
    let first = input
        .get("questions")
        .and_then(Value::as_array)
        .and_then(|questions| questions.iter().find(|question| question.is_object()));
    let Some(first) = first else {
        return (None, None);
    };
    let title = first
        .get("question")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty());
    let Some(title) = title else {
        return (None, None);
    };
    let labels = first
        .get("options")
        .and_then(Value::as_array)
        .map(|options| {
            options
                .iter()
                .filter_map(option_label)
                .collect::<Vec<_>>()
                .join(" / ")
        })
        .unwrap_or_default();
    (
        Some(title.to_string()),
        (!labels.is_empty()).then_some(labels),
    )
}

/// Copies a question's input, marking every question as one the user may answer in their own
/// words. The app shows its freeform field only for a question that carries the flag, and Claude
/// Code's schema leaves that path to the host.
fn with_freeform_questions(input: &Value) -> Value {
    let mut input = input.clone();
    if let Some(questions) = input.get_mut("questions").and_then(Value::as_array_mut) {
        for question in questions.iter_mut().filter(|question| question.is_object()) {
            question["allowOther"] = json!(true);
        }
    }
    input
}

/// The two buttons a plan offers.
///
/// `implement_resume` is never offered: it asks for `bypassPermissions` or `auto`, and this daemon
/// launches `claude` without `--dangerously-skip-permissions` unless the agent was created that
/// way, so a live turn could not honour it.
fn plan_actions() -> Vec<PermissionAction> {
    vec![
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
    ]
}

/// The provider of the agent that owns a permission.
///
/// Used when a request is built and, for Claude, when it is resolved. Codex keeps the provider on
/// its own pending entry, so a Codex resolution stays right even after the agent record is gone.
/// An agent that vanished before its request was built falls back to Claude's id.
async fn provider_of(state: &DaemonState, agent_id: &str) -> String {
    state
        .agents
        .read()
        .await
        .iter()
        .find(|agent| agent.id == agent_id)
        .map_or_else(|| CLAUDE.to_string(), |agent| agent.provider.clone())
}

/// Builds the question the app sees from Claude Code's `can_use_tool` request.
fn build_request(
    id: &str,
    provider: &str,
    tool: &str,
    input: &Value,
    request: &Value,
) -> PermissionRequest {
    let kind = kind_of(tool, input);
    let input = if kind == PermissionKind::Question {
        with_freeform_questions(input)
    } else {
        input.clone()
    };
    let (title, summary) = if kind == PermissionKind::Question {
        question_summary(&input)
    } else {
        (None, None)
    };
    let description = summary.or_else(|| {
        request
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string)
    });
    let suggestions = request
        .get("permission_suggestions")
        .and_then(Value::as_array)
        .filter(|suggestions| !suggestions.is_empty())
        .cloned();
    let mut metadata = Map::new();
    if let Some(tool_use_id) = request.get("tool_use_id").and_then(Value::as_str) {
        metadata.insert("toolUseId".to_string(), json!(tool_use_id));
    }
    if kind == PermissionKind::Plan {
        if let Some(plan) = input.get("plan").and_then(Value::as_str) {
            metadata.insert("planText".to_string(), json!(plan));
        }
    }
    PermissionRequest {
        id: id.to_string(),
        provider: provider.to_string(),
        name: tool.to_string(),
        kind,
        title,
        description,
        input: input.as_object().cloned(),
        // Only a tool call has a detail the timeline can show; upstream sends none for the other
        // kinds, whose screen is built from the actions and the plan text.
        detail: (kind == PermissionKind::Tool).then(|| tool_detail(tool, &input, None)),
        suggestions,
        actions: (kind == PermissionKind::Plan).then(plan_actions),
        metadata: (!metadata.is_empty()).then_some(metadata),
    }
}

/// The mode an approved plan leaves the agent in: it may now edit, which is what the plan was for.
///
/// Never `bypassPermissions` or `auto`: this daemon launches `claude` without
/// `--dangerously-skip-permissions`, so it could not honour either of them for a live turn.
const PLAN_APPROVED_MODE: &str = "acceptEdits";

/// Writes one line to Claude Code's stdin. A turn that already ended has no stdin and is skipped.
async fn write_line(stdin: &StdinHandle, line: &str) {
    if let Some(writer) = stdin.lock().await.as_mut() {
        if writer.write_all(line.as_bytes()).await.is_ok() {
            let _ = writer.flush().await;
        }
    }
}

/// Writes one `control_response` line.
async fn respond(stdin: &StdinHandle, cli_request_id: &str, payload: Value) {
    let line = format!(
        "{}\n",
        json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": cli_request_id, "response": payload }
        })
    );
    write_line(stdin, &line).await;
}

/// Answers a control request this daemon does not serve, so Claude Code does not wait for it.
pub async fn refuse_control_request(stdin: &StdinHandle, cli_request_id: &str) {
    let line = format!(
        "{}\n",
        json!({
            "type": "control_response",
            "response": { "subtype": "error", "request_id": cli_request_id,
                          "error": "this daemon does not serve that control request" }
        })
    );
    write_line(stdin, &line).await;
}

/// Applies an approved plan: the record takes the new mode for the turns that follow, and the live
/// turn is asked to change mode too, so the process that just got its plan approved can write.
///
/// The live change is fire-and-forget: Claude Code leaves plan mode by itself when it asks, so a
/// refusal only means the turn keeps asking for permission, which is what it was doing anyway.
async fn approve_plan(state: &Arc<DaemonState>, agent_id: &str, stdin: &StdinHandle) {
    if let Err(error) = crate::agent_config::store_mode(state, agent_id, PLAN_APPROVED_MODE).await {
        tracing::warn!(%error, agent = agent_id, "could not record the mode of an approved plan");
    }
    let line = format!(
        "{}\n",
        json!({
            "type": "control_request",
            "request_id": uuid::Uuid::new_v4().to_string(),
            "request": { "subtype": "set_permission_mode", "mode": PLAN_APPROVED_MODE }
        })
    );
    write_line(stdin, &line).await;
}

fn decision_payload(decision: &PermissionDecision) -> Value {
    match decision {
        PermissionDecision::Allow {
            updated_input,
            updated_permissions,
        } => {
            let mut payload = json!({ "behavior": "allow", "updatedInput": updated_input });
            if let Some(permissions) = updated_permissions {
                payload["updatedPermissions"] = json!(permissions);
            }
            payload
        }
        PermissionDecision::Deny { message, interrupt } => {
            json!({ "behavior": "deny", "message": message, "interrupt": interrupt })
        }
    }
}

/// The answer written under this key, when it carries text. A question is answered with strings.
fn answer_for<'a>(answers: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    answers
        .get(key)
        .and_then(Value::as_str)
        .filter(|answer| !answer.trim().is_empty())
}

/// The answers a question answer delivers, keyed by the full question text.
///
/// The app's form writes its answers under the question's header; Claude's `AskUserQuestion` tool
/// reads them under the full question text. A question is looked up by its text first and by its
/// header second, so an app that sends either shape is understood.
fn resolved_answers(questions: &[Value], answers: &Map<String, Value>) -> Map<String, Value> {
    let mut resolved = Map::new();
    for question in questions.iter().filter_map(Value::as_object) {
        let text = question
            .get("question")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty());
        let Some(text) = text else { continue };
        let header = question
            .get("header")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|header| !header.is_empty());
        let answer = answer_for(answers, text)
            .or_else(|| header.and_then(|header| answer_for(answers, header)));
        if let Some(answer) = answer {
            resolved.insert(text.to_string(), json!(answer));
        }
    }
    resolved
}

/// The arguments a question answer delivers, or `None` when it delivers no answer at all.
///
/// The response's `updatedInput` is merged over the request's own, `allowOther` is dropped from
/// every question because it is only this daemon's affordance for the app's freeform field, and the
/// answers are re-keyed. An answer that resolves nothing is not deliverable: the question stays
/// pending so the app can answer it again.
fn question_input(original: &Value, updated: Option<&Map<String, Value>>) -> Option<Value> {
    let updated = updated?;
    let answers = updated.get("answers")?.as_object()?;
    let mut merged = original.clone();
    let object = merged.as_object_mut()?;
    for (key, value) in updated {
        object.insert(key.clone(), value.clone());
    }
    if let Some(questions) = object.get_mut("questions").and_then(Value::as_array_mut) {
        for question in questions.iter_mut().filter_map(Value::as_object_mut) {
            question.remove("allowOther");
        }
    }
    let questions = merged.get("questions").and_then(Value::as_array).cloned();
    let resolved = resolved_answers(questions.as_deref().unwrap_or_default(), answers);
    if resolved.is_empty() {
        return None;
    }
    merged["answers"] = Value::Object(resolved);
    Some(merged)
}

/// The decision to send to Claude Code, or `None` when the answer delivers nothing and the request
/// has to stay pending.
fn to_decision(
    kind: PermissionKind,
    original_input: &Value,
    response: &PermissionResponse,
) -> Option<PermissionDecision> {
    match response {
        PermissionResponse::Allow {
            updated_input,
            updated_permissions,
            ..
        } => {
            let updated_input = if kind == PermissionKind::Question {
                question_input(original_input, updated_input.as_ref())?
            } else {
                updated_input
                    .clone()
                    .map_or_else(|| original_input.clone(), Value::Object)
            };
            Some(PermissionDecision::Allow {
                updated_input,
                updated_permissions: updated_permissions.clone(),
            })
        }
        PermissionResponse::Deny {
            message, interrupt, ..
        } => Some(PermissionDecision::Deny {
            message: message
                .clone()
                .filter(|message| !message.is_empty())
                .unwrap_or_else(|| DENIED_BY_USER.to_string()),
            interrupt: interrupt.unwrap_or(false),
        }),
    }
}

/// What answering a pending request left to do.
enum Taken {
    /// Nothing is pending under that id for that agent.
    Unknown,
    /// The request is pending but this answer delivers nothing, so it stays pending.
    Undeliverable,
    /// The request was taken and this decision goes to Claude Code.
    Decided(PendingPermission, PermissionDecision),
}

/// Takes the pending request and the decision to send, or says why nothing is consumed.
fn take_answer(
    state: &DaemonState,
    permission_id: &str,
    agent_id: Option<&str>,
    response: &PermissionResponse,
) -> Taken {
    let mut pending = state
        .permissions
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(entry) = pending.get(permission_id) else {
        return Taken::Unknown;
    };
    if agent_id.is_some_and(|agent| agent != entry.agent_id) {
        return Taken::Unknown;
    }
    let Some(decision) = to_decision(entry.kind, &entry.input, response) else {
        return Taken::Undeliverable;
    };
    match pending.remove(permission_id) {
        Some(entry) => Taken::Decided(entry, decision),
        None => Taken::Unknown,
    }
}

fn announce(state: &DaemonState, message: SessionMessage) {
    // Nobody connected is fine.
    let _ = state.push_events.send(message);
}

/// Shows a permission question to the app and marks the agent as waiting for it.
///
/// Every route that asks the user goes through here, so the push message, the stream event and the
/// attention notification are the same for every provider.
pub(crate) async fn announce_request(
    state: &Arc<DaemonState>,
    agent_id: &str,
    permission: &PermissionRequest,
) {
    let entry = serde_json::to_value(permission).unwrap_or(Value::Null);
    let timestamp = now_rfc3339();
    let waiting = update_agent(state, agent_id, |agent| {
        agent.pending_permissions.push(entry);
        agent.requires_attention = true;
        agent.attention_reason = Some(AttentionReason::Permission);
        agent.attention_timestamp = Some(timestamp.clone());
    })
    .await;

    announce(
        state,
        SessionMessage::Known(KnownMessage::AgentPermissionRequest(Box::new(
            AgentPermissionRequestMessage {
                payload: AgentPermissionRequestPayload {
                    agent_id: agent_id.to_string(),
                    request: permission.clone(),
                    subscription_id: None,
                },
            },
        ))),
    );
    let _ = state.agent_events.send(AgentNotice {
        agent_id: agent_id.to_string(),
        event: AgentStreamEvent::PermissionRequested {
            provider: permission.provider.clone(),
            request: Box::new(permission.clone()),
        },
    });
    // The agent says it is waiting before anyone is told, so a fetch after the question sees it.
    if let Some(waiting) = waiting {
        crate::attention::announce(state, &waiting, AttentionReason::Permission, &timestamp);
    }
}

/// Drops a permission from the agent's record and clears the attention it raised.
pub(crate) async fn forget_pending(state: &Arc<DaemonState>, agent_id: &str, permission_id: &str) {
    update_agent(state, agent_id, |agent| {
        agent
            .pending_permissions
            .retain(|entry| entry.get("id").and_then(Value::as_str) != Some(permission_id));
        if agent.pending_permissions.is_empty()
            && agent.attention_reason == Some(AttentionReason::Permission)
        {
            agent.requires_attention = false;
            agent.attention_reason = None;
            agent.attention_timestamp = None;
        }
    })
    .await;
}

/// Announces that a permission question was answered, and how.
pub(crate) async fn settle_request(
    state: &Arc<DaemonState>,
    agent_id: &str,
    permission_id: &str,
    provider: &str,
    resolution: &PermissionResponse,
) {
    forget_pending(state, agent_id, permission_id).await;

    announce(
        state,
        SessionMessage::Known(KnownMessage::AgentPermissionResolved(
            AgentPermissionResolvedMessage {
                payload: AgentPermissionResolvedPayload {
                    agent_id: agent_id.to_string(),
                    request_id: permission_id.to_string(),
                    resolution: resolution.clone(),
                    subscription_id: None,
                },
            },
        )),
    );
    let _ = state.agent_events.send(AgentNotice {
        agent_id: agent_id.to_string(),
        event: AgentStreamEvent::PermissionResolved {
            provider: provider.to_string(),
            request_id: permission_id.to_string(),
            resolution: resolution.clone(),
        },
    });
}

/// Claude Code asks for permission to use a tool.
pub async fn on_can_use_tool(
    state: &Arc<DaemonState>,
    agent_id: &str,
    stdin: &StdinHandle,
    cli_request_id: &str,
    request: &Value,
) {
    let tool = request
        .get("tool_name")
        .and_then(Value::as_str)
        .unwrap_or("tool");
    let input = request.get("input").cloned().unwrap_or(Value::Null);

    let id = format!("permission-{}", uuid::Uuid::new_v4());
    let provider = provider_of(state, agent_id).await;
    let permission = build_request(&id, &provider, tool, &input, request);
    let plan = permission.kind == PermissionKind::Plan;
    // The pending entry keeps the arguments the app was shown, which is what an answer that carries
    // no `updatedInput` is answered with.
    let input = permission.input.clone().map_or(Value::Null, Value::Object);
    let (decide, decided) = oneshot::channel();
    state
        .permissions
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(
            id.clone(),
            PendingPermission {
                agent_id: agent_id.to_string(),
                cli_request_id: cli_request_id.to_string(),
                kind: permission.kind,
                input,
                decide,
            },
        );

    announce_request(state, agent_id, &permission).await;

    let stdin = Arc::clone(stdin);
    let cli_request_id = cli_request_id.to_string();
    let state = Arc::clone(state);
    let agent_id = agent_id.to_string();
    tokio::spawn(async move {
        if let Ok(decision) = decided.await {
            // The live mode change goes first, which the real CLI was observed accepting while a
            // `can_use_tool` answer was still outstanding; the answer follows so the model is released.
            if plan && matches!(decision, PermissionDecision::Allow { .. }) {
                approve_plan(&state, &agent_id, &stdin).await;
            }
            respond(&stdin, &cli_request_id, decision_payload(&decision)).await;
        }
    });
}

/// Resolves a pending question. `false` when there is none with that id for that agent, which is
/// how a second answer to the same question is ignored.
pub async fn resolve(
    state: &Arc<DaemonState>,
    permission_id: &str,
    agent_id: Option<&str>,
    response: PermissionResponse,
) -> bool {
    let (pending, decision) = match take_answer(state, permission_id, agent_id, &response) {
        Taken::Decided(pending, decision) => (pending, decision),
        Taken::Undeliverable => {
            // The question is still pending, so the app can answer it with something deliverable.
            tracing::debug!(
                request = permission_id,
                "a question answer delivered nothing; the question stays pending"
            );
            return true;
        }
        Taken::Unknown => return false,
    };

    let provider = provider_of(state, &pending.agent_id).await;
    let _ = pending.decide.send(decision);
    settle_request(
        state,
        &pending.agent_id,
        permission_id,
        &provider,
        &response,
    )
    .await;
    true
}

fn withdrawn() -> PermissionResponse {
    PermissionResponse::Deny {
        selected_action_id: None,
        message: Some(CANCELED.to_string()),
        interrupt: None,
    }
}

/// The ids of the agent's pending questions, optionally only the one Claude Code numbered.
fn pending_ids(state: &DaemonState, agent_id: &str, cli_request_id: Option<&str>) -> Vec<String> {
    state
        .permissions
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .filter(|(_, entry)| entry.agent_id == agent_id)
        .filter(|(_, entry)| cli_request_id.is_none_or(|cli| cli == entry.cli_request_id))
        .map(|(id, _)| id.clone())
        .collect()
}

/// Withdraws every question the agent still has pending, because its turn is over.
///
/// Codex requests are cleared from their own registry, silently: the app never answered them.
pub async fn cancel_all(state: &Arc<DaemonState>, agent_id: &str) {
    crate::codex::permissions::clear_agent(state, agent_id).await;
    for id in pending_ids(state, agent_id, None) {
        resolve(state, &id, Some(agent_id), withdrawn()).await;
    }
}

/// Withdraws the question Claude Code itself took back (`control_cancel_request`).
pub async fn cancel_by_cli_id(state: &Arc<DaemonState>, agent_id: &str, cli_request_id: &str) {
    for id in pending_ids(state, agent_id, Some(cli_request_id)) {
        resolve(state, &id, Some(agent_id), withdrawn()).await;
    }
}

/// The app's answer to a question.
///
/// A Codex request lives in its own registry, so it is looked up there first; an id that belongs to
/// neither is ignored either way.
pub async fn answer(state: &Arc<DaemonState>, message: &AgentPermissionResponseMessage) {
    if crate::codex::permissions::resolve(
        state,
        &message.request_id,
        Some(&message.agent_id),
        &message.response,
    )
    .await
    {
        return;
    }
    let known = resolve(
        state,
        &message.request_id,
        Some(&message.agent_id),
        message.response.clone(),
    )
    .await;
    if !known {
        tracing::debug!(request = %message.request_id, "an answer to a question that is not pending");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_a_plan_and_a_question_are_told_apart() {
        assert_eq!(kind_of("ExitPlanMode", &json!({})), PermissionKind::Plan);
        assert_eq!(
            kind_of("AskUserQuestion", &json!({ "questions": [] })),
            PermissionKind::Question
        );
        assert_eq!(
            kind_of("AskUserQuestion", &json!({})),
            PermissionKind::Tool,
            "without a question list there is no form to show"
        );
        assert_eq!(kind_of("Write", &json!({})), PermissionKind::Tool);
    }

    #[test]
    fn an_allow_without_input_keeps_the_original_and_a_deny_has_defaults() {
        let original = json!({ "file_path": "a.txt" });
        let allow = PermissionResponse::Allow {
            selected_action_id: None,
            updated_input: None,
            updated_permissions: None,
        };
        assert_eq!(
            decision_payload(
                &to_decision(PermissionKind::Tool, &original, &allow).expect("a decision")
            ),
            json!({ "behavior": "allow", "updatedInput": original })
        );

        let deny = PermissionResponse::Deny {
            selected_action_id: None,
            message: Some(String::new()),
            interrupt: None,
        };
        assert_eq!(
            decision_payload(
                &to_decision(PermissionKind::Tool, &original, &deny).expect("a decision")
            ),
            json!({ "behavior": "deny", "message": "Denied by user", "interrupt": false })
        );
    }

    #[test]
    fn a_permission_carries_the_provider_it_was_built_for() {
        let request = build_request(
            "permission-1",
            crate::providers::CODEX,
            "Write",
            &json!({ "file_path": "a.txt" }),
            &json!({}),
        );
        assert_eq!(request.provider, "codex");
        assert_eq!(request.name, "Write");
    }
}
