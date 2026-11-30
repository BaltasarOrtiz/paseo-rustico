//! Permission prompts between `codex app-server` and the app.
//!
//! The child asks its client before it runs a command, applies a file change, asks the user a
//! question or opens an MCP elicitation. Each one is a JSON-RPC request from the child, so it is
//! held in this module's own registry — never Claude's stdin registry — and answered with the
//! literal shape its method expects.

use std::sync::{Arc, LazyLock, Mutex};

use paseo_proto::permissions::{PermissionKind, PermissionRequest, PermissionResponse};
use paseo_proto::timeline::{TimelineItem, ToolCall, ToolCallStatus};
use serde_json::{json, Map, Value};
use tokio::sync::oneshot;

use crate::codex::transport::{request_handler, CodexTransport};
use crate::providers::CODEX;
use crate::state::DaemonState;

/// The child asks to run a command.
pub const COMMAND_APPROVAL: &str = "item/commandExecution/requestApproval";

/// The child asks to apply a file change.
pub const FILE_CHANGE_APPROVAL: &str = "item/fileChange/requestApproval";

/// The child asks the user a question.
pub const USER_INPUT: &str = "item/tool/requestUserInput";

/// The same question under the name older builds send.
pub const LEGACY_USER_INPUT: &str = "tool/requestUserInput";

/// The child asks to open an MCP elicitation.
pub const ELICITATION: &str = "mcpServer/elicitation/request";

/// Every method a child asks through (`codex-app-server-agent.ts:4416-4430`).
pub const METHODS: [&str; 5] = [
    COMMAND_APPROVAL,
    FILE_CHANGE_APPROVAL,
    USER_INPUT,
    LEGACY_USER_INPUT,
    ELICITATION,
];

/// What a pending Codex request must be answered with.
#[derive(Debug, Clone)]
pub enum PendingKind {
    /// A command or a file change: `{ "decision": ... }`.
    Tool,
    /// A user-input form: `{ "answers": ... }`, keyed by question id.
    Question {
        /// The questions the app was shown, already normalized.
        questions: Vec<Value>,
    },
    /// An MCP elicitation: `{ "action": ..., "content": ..., "_meta": null }`.
    Elicitation,
}

/// One child request waiting for the app.
pub struct PendingCodexPermission {
    /// The agent that asks.
    pub agent_id: String,
    /// The provider that asks, recorded at request time so a resolution keeps its provider even
    /// after the agent record is gone.
    pub provider: String,
    /// The child's numeric JSON-RPC id, which is what `serverRequest/resolved` names.
    pub request_id: u64,
    /// The question the app was shown, which is what a denied request's timeline row repeats.
    pub request: PermissionRequest,
    /// How the answer is written.
    pub kind: PendingKind,
    /// Hands the JSON-RPC result to the task that answers the child.
    pub decide: oneshot::Sender<Value>,
}

/// A resolution the child sent before its handler registered the request it names.
///
/// The transport answers every child request in a task of its own, so a `serverRequest/resolved`
/// written right after its elicitation can reach the turn loop before that task has inserted the
/// pending entry. Numeric ids never repeat within one child, so an entry can only ever match the
/// request it names. The daemon instance is part of the key because this buffer is process-wide,
/// and `install` and `clear_agent` drop one instance's entries.
static EARLY_RESOLUTIONS: LazyLock<Mutex<Vec<(String, String, u64)>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

/// How many early resolutions are held; a child resolves far fewer before its handlers run.
const EARLY_RESOLUTION_LIMIT: usize = 32;

fn early_resolutions() -> std::sync::MutexGuard<'static, Vec<(String, String, u64)>> {
    EARLY_RESOLUTIONS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Keeps a resolution that found nothing yet, so the request it names is canceled when it arrives.
fn remember_early_resolution(state: &DaemonState, agent_id: &str, request_id: u64) {
    let mut early = early_resolutions();
    let daemon = state.timeline_epoch.as_str();
    early.retain(|(instance, agent, id)| {
        !(instance == daemon && agent == agent_id && *id == request_id)
    });
    if early.len() >= EARLY_RESOLUTION_LIMIT {
        early.remove(0);
    }
    early.push((daemon.to_string(), agent_id.to_string(), request_id));
}

/// Takes the resolution the child sent for `request_id` before the request was registered.
fn take_early_resolution(state: &DaemonState, agent_id: &str, request_id: u64) -> bool {
    let mut early = early_resolutions();
    let daemon = state.timeline_epoch.as_str();
    let found = early.iter().position(|(instance, agent, id)| {
        instance == daemon && agent == agent_id && *id == request_id
    });
    found.map(|index| early.remove(index)).is_some()
}

fn forget_early_resolutions(state: &DaemonState, agent_id: &str) {
    let daemon = state.timeline_epoch.as_str();
    early_resolutions().retain(|(instance, agent, _)| !(instance == daemon && agent == agent_id));
}

/// Whether any pending request of the agent carries the child's numeric id.
fn request_is_pending(state: &DaemonState, agent_id: &str, request_id: u64) -> bool {
    registry(state)
        .values()
        .any(|entry| entry.agent_id == agent_id && entry.request_id == request_id)
}

fn registry(
    state: &DaemonState,
) -> std::sync::MutexGuard<'_, std::collections::HashMap<(String, String), PendingCodexPermission>>
{
    state
        .codex_permissions
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Which request a handler serves.
#[derive(Debug, Clone, Copy)]
enum Kind {
    Command,
    FileChange,
    UserInput,
    Elicitation,
}

/// Installs the handlers a Codex child asks through on the session's transport.
///
/// Every handler holds its question in this module's registry, so Claude's stdin writer can never
/// answer a Codex request and this registry can never answer one of Claude's.
pub fn install(transport: &CodexTransport, state: &Arc<DaemonState>, agent_id: &str) {
    // A new child restarts its request ids at 1, so nothing held from a previous one may survive.
    forget_early_resolutions(state, agent_id);
    for (method, kind) in [
        (COMMAND_APPROVAL, Kind::Command),
        (FILE_CHANGE_APPROVAL, Kind::FileChange),
        (USER_INPUT, Kind::UserInput),
        (LEGACY_USER_INPUT, Kind::UserInput),
        (ELICITATION, Kind::Elicitation),
    ] {
        let state = Arc::clone(state);
        let agent = agent_id.to_string();
        transport.set_request_handler(
            method,
            request_handler(move |id, params| {
                let state = Arc::clone(&state);
                let agent = agent.clone();
                async move { handle(state, &agent, id, kind, params).await }
            }),
        );
    }
}

async fn handle(
    state: Arc<DaemonState>,
    agent_id: &str,
    request_id: u64,
    kind: Kind,
    params: Value,
) -> Result<Value, String> {
    match kind {
        Kind::Command => command_approval(&state, agent_id, request_id, &params).await,
        Kind::FileChange => file_change_approval(&state, agent_id, request_id, &params).await,
        Kind::UserInput => user_input(&state, agent_id, request_id, &params).await,
        Kind::Elicitation => elicitation(&state, agent_id, request_id, &params).await,
    }
}

/// Shows the question to the app and waits for its answer, as the JSON-RPC result.
async fn ask(
    state: &Arc<DaemonState>,
    agent_id: &str,
    request_id: u64,
    permission: PermissionRequest,
    kind: PendingKind,
) -> Result<Value, String> {
    let id = permission.id.clone();
    let provider = permission.provider.clone();
    let cancellable = matches!(kind, PendingKind::Elicitation);
    let refused = withdrawal(&kind);
    let (decide, decided) = oneshot::channel();
    registry(state).insert(
        (agent_id.to_string(), id.clone()),
        PendingCodexPermission {
            agent_id: agent_id.to_string(),
            provider: provider.clone(),
            request_id,
            request: permission.clone(),
            kind,
            decide,
        },
    );
    crate::permissions::announce_request(state, agent_id, &permission).await;
    if cancellable && take_early_resolution(state, agent_id, request_id) {
        // The child withdrew this request before this task registered it. The app has just seen
        // the request, so answering it now is the resolution the turn loop would have made.
        let _ = take_pending(state, &id, Some(agent_id));
        crate::permissions::settle_request(state, agent_id, &id, &provider, &withdrawn()).await;
        return Ok(refused);
    }
    decided
        .await
        .map_err(|_| "Codex permission request was withdrawn".to_string())
}

/// The `threadId` and `turnId` every request carries, as the app's metadata.
fn identity_metadata(params: &Value) -> Map<String, Value> {
    let mut metadata = Map::new();
    for key in ["threadId", "turnId"] {
        if let Some(value) = params.get(key).filter(|value| !value.is_null()) {
            metadata.insert(key.to_string(), value.clone());
        }
    }
    metadata
}

/// A non-empty, trimmed string field.
fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

async fn command_approval(
    state: &Arc<DaemonState>,
    agent_id: &str,
    request_id: u64,
    params: &Value,
) -> Result<Value, String> {
    let item_id = text(params, "itemId").unwrap_or_default();
    let command = text(params, "command");
    let approval_id = text(params, "approvalId").unwrap_or_else(|| item_id.clone());
    let mut input = Map::new();
    if let Some(command) = &command {
        input.insert("command".to_string(), json!(command));
    }
    if let Some(cwd) = text(params, "cwd") {
        input.insert("cwd".to_string(), json!(cwd));
    }
    let input = Value::Object(input);
    let mut metadata = identity_metadata(params);
    metadata.insert("itemId".to_string(), json!(item_id));
    let permission = PermissionRequest {
        id: format!("permission-{approval_id}"),
        provider: CODEX.to_string(),
        name: "CodexBash".to_string(),
        kind: PermissionKind::Tool,
        title: Some(command.map_or_else(
            || "Run command".to_string(),
            |command| format!("Run command: {command}"),
        )),
        description: text(params, "reason"),
        detail: Some(crate::history::claude::tool_detail("shell", &input, None)),
        input: input.as_object().cloned(),
        suggestions: None,
        actions: None,
        metadata: Some(metadata),
    };
    ask(state, agent_id, request_id, permission, PendingKind::Tool).await
}

async fn file_change_approval(
    state: &Arc<DaemonState>,
    agent_id: &str,
    request_id: u64,
    params: &Value,
) -> Result<Value, String> {
    let item_id = text(params, "itemId").unwrap_or_default();
    let reason = text(params, "reason");
    let mut metadata = identity_metadata(params);
    metadata.insert("itemId".to_string(), json!(item_id));
    // Upstream shows the pending tool call's detail; this daemon keeps none, so the reason is all
    // the app can be told without inventing a file the child never named here.
    let detail = json!({ "type": "unknown", "input": { "reason": reason }, "output": null });
    let permission = PermissionRequest {
        id: format!("permission-{item_id}"),
        provider: CODEX.to_string(),
        name: "CodexFileChange".to_string(),
        kind: PermissionKind::Tool,
        title: Some("Apply file changes".to_string()),
        description: reason,
        detail: Some(detail),
        input: None,
        suggestions: None,
        actions: None,
        metadata: Some(metadata),
    };
    ask(state, agent_id, request_id, permission, PendingKind::Tool).await
}

async fn user_input(
    state: &Arc<DaemonState>,
    agent_id: &str,
    request_id: u64,
    params: &Value,
) -> Result<Value, String> {
    let item_id = text(params, "itemId").unwrap_or_default();
    let questions = ready_questions(params.get("questions").unwrap_or(&Value::Null));
    crate::codex::session::emit(
        state,
        agent_id,
        question_call(&item_id, &questions, ToolCallStatus::Running, None, None),
    );
    let mut metadata = identity_metadata(params);
    metadata.insert("itemId".to_string(), json!(item_id));
    metadata.insert("questions".to_string(), Value::Array(questions.clone()));
    let permission = PermissionRequest {
        id: format!("permission-{item_id}"),
        provider: CODEX.to_string(),
        name: "request_user_input".to_string(),
        kind: PermissionKind::Question,
        title: Some("Question".to_string()),
        description: None,
        detail: Some(json!({
            "type": "plain_text",
            "text": formatted_questions(&questions),
            "icon": "brain",
        })),
        input: Some(Map::from_iter([(
            "questions".to_string(),
            Value::Array(questions.clone()),
        )])),
        suggestions: None,
        actions: None,
        metadata: Some(metadata),
    };
    ask(
        state,
        agent_id,
        request_id,
        permission,
        PendingKind::Question { questions },
    )
    .await
}

/// Whether an elicitation names fields the child requires an answer for.
fn has_required_fields(params: &Value) -> bool {
    params
        .get("requestedSchema")
        .and_then(|schema| schema.get("required"))
        .and_then(Value::as_array)
        .is_some_and(|required| !required.is_empty())
}

async fn elicitation(
    state: &Arc<DaemonState>,
    agent_id: &str,
    request_id: u64,
    params: &Value,
) -> Result<Value, String> {
    let mode = text(params, "mode").unwrap_or_default();
    if mode == "url" || has_required_fields(params) {
        return Ok(json!({ "action": "decline", "content": null, "_meta": null }));
    }
    let server = text(params, "serverName").unwrap_or_default();
    let mut metadata = Map::new();
    metadata.insert("threadId".to_string(), json!(text(params, "threadId")));
    metadata.insert(
        "turnId".to_string(),
        params.get("turnId").cloned().unwrap_or(Value::Null),
    );
    metadata.insert("serverName".to_string(), json!(server));
    metadata.insert(
        "elicitationId".to_string(),
        params.get("elicitationId").cloned().unwrap_or(Value::Null),
    );
    let input = json!({
        "mode": mode,
        "requestedSchema": params.get("requestedSchema").cloned().unwrap_or(Value::Null),
        "url": params.get("url").cloned().unwrap_or(Value::Null),
    });
    let permission = PermissionRequest {
        id: format!("permission-{}", uuid::Uuid::new_v4()),
        provider: CODEX.to_string(),
        name: "CodexMcpElicitation".to_string(),
        kind: PermissionKind::Tool,
        title: Some(format!("MCP approval: {server}")),
        description: text(params, "message"),
        detail: None,
        input: input.as_object().cloned(),
        suggestions: None,
        actions: None,
        metadata: Some(metadata),
    };
    ask(
        state,
        agent_id,
        request_id,
        permission,
        PendingKind::Elicitation,
    )
    .await
}

/// The questions upstream keeps: an id, a header, the question itself, and an option needs a label.
fn ready_questions(raw: &Value) -> Vec<Value> {
    raw.as_array()
        .map(|items| items.iter().filter_map(ready_question).collect())
        .unwrap_or_default()
}

fn ready_question(item: &Value) -> Option<Value> {
    let id = text(item, "id")?;
    let header = text(item, "header")?;
    let question = text(item, "question")?;
    let options: Vec<Value> = item
        .get("options")
        .and_then(Value::as_array)
        .map(|options| options.iter().filter_map(ready_option).collect())
        .unwrap_or_default();
    let mut ready = Map::new();
    ready.insert("id".to_string(), json!(id));
    ready.insert("header".to_string(), json!(header));
    ready.insert("question".to_string(), json!(question));
    ready.insert("options".to_string(), Value::Array(options));
    for flag in ["multiSelect", "isOther", "isSecret"] {
        if item.get(flag).and_then(Value::as_bool) == Some(true) {
            ready.insert(flag.to_string(), json!(true));
        }
    }
    Some(Value::Object(ready))
}

fn ready_option(option: &Value) -> Option<Value> {
    let label = text(option, "label")?;
    let mut ready = Map::from_iter([("label".to_string(), json!(label))]);
    if let Some(description) = text(option, "description") {
        ready.insert("description".to_string(), json!(description));
    }
    Some(Value::Object(ready))
}

/// The one-line-per-question text upstream shows above the form.
fn formatted_questions(questions: &[Value]) -> String {
    questions
        .iter()
        .map(|question| {
            let header = question.get("header").and_then(Value::as_str).unwrap_or("");
            let text = question
                .get("question")
                .and_then(Value::as_str)
                .unwrap_or("");
            let mut lines = vec![format!("{header}: {text}")];
            let labels: Vec<&str> = question
                .get("options")
                .and_then(Value::as_array)
                .map(|options| {
                    options
                        .iter()
                        .filter_map(|option| option.get("label").and_then(Value::as_str))
                        .collect()
                })
                .unwrap_or_default();
            if !labels.is_empty() {
                lines.push(format!("Options: {}", labels.join(", ")));
            }
            lines.join("\n")
        })
        .collect::<Vec<_>>()
        .join("\n\n")
        .trim()
        .to_string()
}

/// The `Answers:` block upstream appends to a completed question row.
fn answers_text(answers: &Map<String, Value>) -> Option<String> {
    if answers.is_empty() {
        return None;
    }
    let lines: Vec<String> = answers
        .iter()
        .map(|(id, values)| {
            let labels = values
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            format!("{id}: {labels}")
        })
        .collect();
    Some(lines.join("\n"))
}

/// The question row upstream emits for a `request_user_input` form
/// (`codex-app-server-agent.ts:1388-1444`).
fn question_call(
    call_id: &str,
    questions: &[Value],
    status: ToolCallStatus,
    answers: Option<&Map<String, Value>>,
    error: Option<Value>,
) -> TimelineItem {
    let form = formatted_questions(questions);
    let text = answers
        .filter(|_| status == ToolCallStatus::Completed)
        .and_then(answers_text)
        .map_or_else(
            || form.clone(),
            |answers| format!("{form}\n\nAnswers:\n{answers}"),
        );
    let mut detail = Map::from_iter([
        ("type".to_string(), json!("plain_text")),
        ("text".to_string(), json!(text)),
        ("icon".to_string(), json!("brain")),
        ("questions".to_string(), Value::Array(questions.to_vec())),
    ]);
    // `ToolCall` has no metadata field here, so the questions and answers upstream keeps there
    // travel in the detail the row already carries.
    if let Some(answers) = answers {
        detail.insert("answers".to_string(), Value::Object(answers.clone()));
    }
    TimelineItem::ToolCall(ToolCall {
        call_id: call_id.to_string(),
        name: "request_user_input".to_string(),
        detail: Value::Object(detail),
        status,
        error,
    })
}

/// The tool name upstream shows for a denied request (`codex-app-server-agent.ts:5455-5463`).
fn denied_name(name: &str) -> &str {
    match name {
        "CodexBash" => "shell",
        "CodexFileChange" => "apply_patch",
        other => other,
    }
}

/// The failed row upstream emits when the app refuses a tool request
/// (`codex-app-server-agent.ts:5450-5484`).
fn denied_call(request: &PermissionRequest, response: &PermissionResponse) -> TimelineItem {
    let message = match response {
        PermissionResponse::Deny { message, .. } => message
            .clone()
            .filter(|message| !message.is_empty())
            .unwrap_or_else(|| "Permission denied".to_string()),
        PermissionResponse::Allow { .. } => "Permission denied".to_string(),
    };
    let mut detail = request.detail.clone().unwrap_or_else(|| {
        json!({
            "type": "unknown",
            "input": request.input.clone().map_or(Value::Null, Value::Object),
            "output": null,
        })
    });
    if let Some(detail) = detail.as_object_mut() {
        detail.insert("permissionRequestId".to_string(), json!(request.id));
        detail.insert("denied".to_string(), json!(true));
    }
    TimelineItem::ToolCall(ToolCall {
        call_id: request.id.clone(),
        name: denied_name(&request.name).to_string(),
        detail,
        status: ToolCallStatus::Failed,
        error: Some(json!({ "message": message })),
    })
}

/// The labels each question was answered with, keyed by question id, as the row carries them.
fn answer_labels(answered: &Value) -> Map<String, Value> {
    answered
        .as_object()
        .map(|answers| {
            answers
                .iter()
                .filter_map(|(id, value)| {
                    value
                        .get("answers")
                        .map(|labels| (id.clone(), labels.clone()))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The call id upstream gives a question row: the item id the child named.
fn question_call_id(request: &PermissionRequest) -> String {
    request
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.get("itemId"))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map_or_else(|| request.id.clone(), str::to_string)
}

/// The row upstream emits when a question is answered (`codex-app-server-agent.ts:5319-5340`).
fn question_answer_call(
    request: &PermissionRequest,
    questions: &[Value],
    response: &PermissionResponse,
) -> TimelineItem {
    let call_id = question_call_id(request);
    match response {
        PermissionResponse::Allow { .. } => {
            let labels = answer_labels(&answers(questions, Some(response)));
            question_call(
                &call_id,
                questions,
                ToolCallStatus::Completed,
                Some(&labels),
                None,
            )
        }
        PermissionResponse::Deny {
            interrupt: Some(true),
            ..
        } => question_call(&call_id, questions, ToolCallStatus::Canceled, None, None),
        PermissionResponse::Deny { message, .. } => {
            let message = message
                .clone()
                .filter(|message| !message.is_empty())
                .unwrap_or_else(|| "Question dismissed".to_string());
            question_call(
                &call_id,
                questions,
                ToolCallStatus::Failed,
                None,
                Some(json!({ "message": message })),
            )
        }
    }
}

/// The timeline row a resolution adds, if any (`codex-app-server-agent.ts:5266-5270,5319-5340`).
fn answered_call(
    entry: &PendingCodexPermission,
    response: &PermissionResponse,
) -> Option<TimelineItem> {
    match &entry.kind {
        PendingKind::Tool => matches!(response, PermissionResponse::Deny { .. })
            .then(|| denied_call(&entry.request, response)),
        PendingKind::Question { questions } => {
            Some(question_answer_call(&entry.request, questions, response))
        }
        PendingKind::Elicitation => Some(denied_call(&entry.request, response)),
    }
}

/// The label one question was answered with, as the app wrote it under the header or the text.
fn chosen_labels(question: &Value, answers: &Map<String, Value>) -> Vec<String> {
    let raw = ["header", "question"].iter().find_map(|key| {
        question
            .get(*key)
            .and_then(Value::as_str)
            .and_then(|name| answers.get(name))
            .and_then(Value::as_str)
    });
    let Some(raw) = raw.map(str::trim).filter(|answer| !answer.is_empty()) else {
        return Vec::new();
    };
    if question.get("multiSelect").and_then(Value::as_bool) == Some(true) {
        return raw
            .split(',')
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(str::to_string)
            .collect();
    }
    vec![raw.to_string()]
}

fn first_option(question: &Value) -> Option<String> {
    question
        .get("options")
        .and_then(Value::as_array)
        .and_then(|options| options.first())
        .and_then(|option| option.get("label"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|label| !label.is_empty())
        .map(str::to_string)
}

/// The `answers` map a question answer delivers, keyed by question id.
fn answers(questions: &[Value], response: Option<&PermissionResponse>) -> Value {
    // A refusal delivers nothing at all, which is how upstream answers a dismissed question.
    if !matches!(response, Some(PermissionResponse::Allow { .. })) {
        return Value::Object(Map::new());
    }
    let provided = response
        .and_then(|response| match response {
            PermissionResponse::Allow { updated_input, .. } => updated_input.as_ref(),
            PermissionResponse::Deny { .. } => None,
        })
        .and_then(|input| input.get("answers"))
        .and_then(Value::as_object);
    let matched = matched_answers(questions, provided);
    // Upstream only invents an answer when nothing matched at all
    // (`codex-app-server-agent.ts:5302-5316`).
    if matched.is_empty() {
        return first_options(questions);
    }
    Value::Object(matched)
}

/// The questions the app actually answered, keyed by question id.
fn matched_answers(
    questions: &[Value],
    provided: Option<&Map<String, Value>>,
) -> Map<String, Value> {
    let mut matched = Map::new();
    for question in questions {
        let Some(id) = question.get("id").and_then(Value::as_str) else {
            continue;
        };
        let labels = provided
            .map(|answers| chosen_labels(question, answers))
            .filter(|labels| !labels.is_empty())
            .unwrap_or_default();
        if !labels.is_empty() {
            matched.insert(id.to_string(), json!({ "answers": labels }));
        }
    }
    matched
}

/// Every question's first option, which upstream falls back to when no answer matched.
fn first_options(questions: &[Value]) -> Value {
    let mut out = Map::new();
    for question in questions {
        let Some(id) = question.get("id").and_then(Value::as_str) else {
            continue;
        };
        if let Some(label) = first_option(question) {
            out.insert(id.to_string(), json!({ "answers": [label] }));
        }
    }
    Value::Object(out)
}

/// The literal decision a tool or elicitation answer maps to (`codex-app-server-agent.ts:709-715`).
fn decision(response: &PermissionResponse) -> &'static str {
    match response {
        PermissionResponse::Allow { .. } => "accept",
        PermissionResponse::Deny {
            interrupt: Some(true),
            ..
        } => "cancel",
        PermissionResponse::Deny { .. } => "decline",
    }
}

fn tool_decision(response: &PermissionResponse) -> Value {
    json!({ "decision": decision(response) })
}

fn elicitation_decision(response: &PermissionResponse) -> Value {
    let action = decision(response);
    let content = if action == "accept" {
        json!({})
    } else {
        Value::Null
    };
    json!({ "action": action, "content": content, "_meta": null })
}

/// What the child is told when its request is abandoned because the turn is gone.
fn withdrawal(kind: &PendingKind) -> Value {
    match kind {
        PendingKind::Tool => json!({ "decision": "cancel" }),
        PendingKind::Question { .. } => json!({ "answers": {} }),
        PendingKind::Elicitation => json!({ "action": "cancel", "content": null, "_meta": null }),
    }
}

/// Answers a pending Codex request with the app's response.
///
/// `false` when nothing is pending under that id for that agent, which is how a second answer and a
/// foreign agent's answer are ignored.
pub async fn resolve(
    state: &Arc<DaemonState>,
    permission_id: &str,
    agent_id: Option<&str>,
    response: &PermissionResponse,
) -> bool {
    let Some(entry) = take_pending(state, permission_id, agent_id) else {
        return false;
    };
    if let Some(item) = answered_call(&entry, response) {
        crate::codex::session::emit(state, &entry.agent_id, item);
    }
    let result = match &entry.kind {
        PendingKind::Tool => tool_decision(response),
        PendingKind::Question { questions } => {
            json!({ "answers": answers(questions, Some(response)) })
        }
        PendingKind::Elicitation => elicitation_decision(response),
    };
    let _ = entry.decide.send(result);
    crate::permissions::settle_request(
        state,
        &entry.agent_id,
        permission_id,
        &entry.provider,
        response,
    )
    .await;
    true
}

/// Takes the pending request for `permission_id` when it belongs to `agent_id`.
///
/// The permission id comes from the child's own item id, which two agents can repeat, so the agent
/// is part of the key and a foreign agent's answer finds nothing. Without an agent the request is
/// taken only when exactly one agent holds that id.
fn take_pending(
    state: &DaemonState,
    permission_id: &str,
    agent_id: Option<&str>,
) -> Option<PendingCodexPermission> {
    let mut pending = registry(state);
    let key = if let Some(agent) = agent_id {
        (agent.to_string(), permission_id.to_string())
    } else {
        let mut matches = pending
            .keys()
            .filter(|(_, id)| id == permission_id)
            .cloned();
        let key = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        key
    };
    pending.remove(&key)
}

/// Clears the agent's pending requests because its turn is over or its record is going away.
///
/// The child is answered with a refusal so it stops waiting, but the app sees no resolution: it
/// never answered, and upstream clears these without one too.
pub async fn clear_agent(state: &Arc<DaemonState>, agent_id: &str) {
    forget_early_resolutions(state, agent_id);
    let taken: Vec<((String, String), PendingCodexPermission)> = {
        let mut pending = registry(state);
        let keys: Vec<(String, String)> = pending
            .keys()
            .filter(|(agent, _)| agent == agent_id)
            .cloned()
            .collect();
        keys.iter()
            .filter_map(|key| pending.remove(key).map(|entry| (key.clone(), entry)))
            .collect()
    };
    for ((agent, id), entry) in taken {
        let _ = entry.decide.send(withdrawal(&entry.kind));
        crate::permissions::forget_pending(state, &agent, &id).await;
    }
}

/// A question the app withdraws instead of answering.
fn withdrawn() -> PermissionResponse {
    PermissionResponse::Deny {
        selected_action_id: None,
        message: None,
        interrupt: Some(true),
    }
}

/// Handles `serverRequest/resolved`: the child withdrew an MCP elicitation it asked.
///
/// The notification names the child's request id, so exactly that pending elicitation is cancelled.
/// A resolution that names nothing pending cancels nothing — never the wrong request. Only a
/// resolution without a usable id falls back to the agent's only pending elicitation, which is what
/// an older child that does not name the request needs.
pub async fn resolve_server_request(
    state: &Arc<DaemonState>,
    agent_id: &str,
    params: &Value,
) -> bool {
    let named = params.get("requestId").and_then(Value::as_u64);
    let elicitations: Vec<(String, u64)> = registry(state)
        .iter()
        .filter(|((agent, _), entry)| {
            agent == agent_id && matches!(entry.kind, PendingKind::Elicitation)
        })
        .map(|((_, id), entry)| (id.clone(), entry.request_id))
        .collect();
    let target = match named {
        Some(named) => elicitations
            .iter()
            .find(|(_, request_id)| *request_id == named)
            .map(|(id, _)| id.clone()),
        None => match elicitations.as_slice() {
            [(id, _)] => Some(id.clone()),
            _ => None,
        },
    };
    let Some(id) = target else {
        // The resolution can reach this loop before the spawned handler registered the request
        // it names, so it is kept until that request arrives and cancels itself.
        if let Some(named) = named.filter(|named| !request_is_pending(state, agent_id, *named)) {
            remember_early_resolution(state, agent_id, named);
        }
        tracing::debug!(
            ?named,
            pending = elicitations.len(),
            "codex a server request resolution matches no pending elicitation"
        );
        return false;
    };
    resolve(state, &id, Some(agent_id), &withdrawn()).await
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use paseo_model::agent::StoredAgent;
    use paseo_proto::permissions::{
        AgentPermissionResponseMessage, PermissionRequest, PermissionResponse,
    };
    use paseo_proto::session::{KnownMessage, SessionMessage};
    use paseo_proto::timeline::{AgentStreamEvent, TimelineItem, ToolCall, ToolCallStatus};
    use paseo_store::{DaemonConfig, PaseoHome};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
    use tokio::sync::{broadcast, mpsc};
    use tokio::task::JoinHandle;

    use super::*;
    use crate::codex::TransportConfig;
    use crate::state::AgentNotice;

    struct Child {
        requests: mpsc::UnboundedReceiver<Value>,
        outbound: mpsc::UnboundedSender<String>,
        reader: JoinHandle<()>,
        writer: JoinHandle<()>,
    }

    impl Child {
        fn start() -> (DuplexStream, Self) {
            let (client, server) = tokio::io::duplex(256 * 1024);
            let (requests, request_rx) = mpsc::unbounded_channel();
            let (outbound, mut outbound_rx) = mpsc::unbounded_channel::<String>();
            let (read_half, write_half) = tokio::io::split(server);
            let reader = tokio::spawn(async move {
                let mut lines = BufReader::new(read_half).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Ok(value) = serde_json::from_str::<Value>(&line) {
                        let _ = requests.send(value);
                    }
                }
            });
            let writer = tokio::spawn(async move {
                let mut writer = write_half;
                while let Some(line) = outbound_rx.recv().await {
                    if writer.write_all(line.as_bytes()).await.is_err() {
                        break;
                    }
                    let _ = writer.flush().await;
                }
            });
            (
                client,
                Self {
                    requests: request_rx,
                    outbound,
                    reader,
                    writer,
                },
            )
        }

        async fn next(&mut self) -> Value {
            tokio::time::timeout(Duration::from_secs(5), self.requests.recv())
                .await
                .expect("the child sees an answer within 5 s")
                .expect("the child sees an answer")
        }

        fn send(&self, value: &Value) {
            self.outbound
                .send(format!("{value}\n"))
                .expect("child write");
        }

        fn ask(&self, id: u64, method: &str, params: &Value) {
            self.send(&json!({ "id": id, "method": method, "params": params }));
        }
    }

    impl Drop for Child {
        fn drop(&mut self) {
            self.reader.abort();
            self.writer.abort();
        }
    }

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("paseo-codex-perm-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&path).expect("scratch directory");
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn codex_agent() -> StoredAgent {
        serde_json::from_value(json!({
            "id": "agt_codex",
            "provider": "codex",
            "cwd": "/tmp/project",
            "createdAt": "2026-11-30T00:00:00Z",
            "updatedAt": "2026-11-30T00:00:00Z",
            "config": { "modeId": "auto", "model": "gpt-5.4" }
        }))
        .expect("codex agent")
    }

    async fn child_for(
        state: &std::sync::Arc<DaemonState>,
        agent_id: &str,
    ) -> (CodexTransport, Child) {
        let (client, mut child) = Child::start();
        let (read, write) = tokio::io::split(client);
        let (transport, _events) = CodexTransport::start(read, write, TransportConfig::default());
        let handshaking = transport.clone();
        let handshake = tokio::spawn(async move { handshaking.handshake().await });
        let init = child.next().await;
        assert_eq!(init["method"], "initialize");
        child.send(&json!({ "id": init["id"], "result": {} }));
        let initialized = child.next().await;
        assert_eq!(initialized["method"], "initialized");
        handshake.await.expect("handshake task").expect("handshake");
        install(&transport, state, agent_id);
        (transport, child)
    }

    async fn fixture() -> (
        std::sync::Arc<DaemonState>,
        StoredAgent,
        Scratch,
        CodexTransport,
        Child,
    ) {
        let scratch = Scratch::new();
        let home = scratch.0.join("home");
        std::fs::create_dir_all(&home).expect("home directory");
        let state = DaemonState::new_with_codex(
            PaseoHome::at(home),
            DaemonConfig::default(),
            "127.0.0.1:0".to_string(),
            None,
            None,
            None,
            None,
        );
        let agent = codex_agent();
        state.agents.write().await.push(agent.clone());
        let (transport, child) = child_for(&state, &agent.id).await;
        (state, agent, scratch, transport, child)
    }

    async fn pending_entries(state: &std::sync::Arc<DaemonState>, agent_id: &str) -> Vec<Value> {
        state
            .agents
            .read()
            .await
            .iter()
            .find(|stored| stored.id == agent_id)
            .expect("the agent record")
            .pending_permissions
            .clone()
    }

    async fn next_event(receiver: &mut broadcast::Receiver<AgentNotice>) -> AgentStreamEvent {
        let notice = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
            .await
            .expect("event within 5 s")
            .expect("event");
        notice.event
    }

    async fn asked(receiver: &mut broadcast::Receiver<AgentNotice>) -> PermissionRequest {
        loop {
            if let AgentStreamEvent::PermissionRequested { provider, request } =
                next_event(receiver).await
            {
                assert_eq!(provider, "codex");
                return *request;
            }
        }
    }

    async fn answered(
        receiver: &mut broadcast::Receiver<AgentNotice>,
    ) -> (String, PermissionResponse) {
        loop {
            if let AgentStreamEvent::PermissionResolved {
                provider,
                request_id,
                resolution,
            } = next_event(receiver).await
            {
                assert_eq!(provider, "codex");
                return (request_id, resolution);
            }
        }
    }

    async fn tool_call(receiver: &mut broadcast::Receiver<AgentNotice>) -> ToolCall {
        loop {
            if let AgentStreamEvent::Timeline {
                item: TimelineItem::ToolCall(call),
                ..
            } = next_event(receiver).await
            {
                return call;
            }
        }
    }

    fn allow() -> PermissionResponse {
        PermissionResponse::Allow {
            selected_action_id: None,
            updated_input: None,
            updated_permissions: None,
        }
    }

    fn deny() -> PermissionResponse {
        PermissionResponse::Deny {
            selected_action_id: None,
            message: None,
            interrupt: None,
        }
    }

    fn interrupt() -> PermissionResponse {
        PermissionResponse::Deny {
            selected_action_id: None,
            message: Some("stop".to_string()),
            interrupt: Some(true),
        }
    }

    async fn answer(
        state: &std::sync::Arc<DaemonState>,
        agent_id: &str,
        request_id: &str,
        response: PermissionResponse,
    ) {
        crate::permissions::answer(
            state,
            &AgentPermissionResponseMessage {
                agent_id: agent_id.to_string(),
                request_id: request_id.to_string(),
                response,
            },
        )
        .await;
    }

    const COMMAND: &str = "item/commandExecution/requestApproval";

    fn command_params() -> Value {
        json!({
            "itemId": "item_7",
            "approvalId": "apr_2",
            "threadId": "thr_1",
            "turnId": "turn_1",
            "command": "ls -la",
            "cwd": "/tmp/project",
            "reason": "list the directory"
        })
    }

    #[tokio::test]
    async fn an_allowed_command_answers_accept() {
        let (state, agent, _scratch, _transport, mut child) = fixture().await;
        let mut notices = state.agent_events.subscribe();
        let mut pushes = state.push_events.subscribe();

        child.ask(4, COMMAND, &command_params());
        let request = asked(&mut notices).await;
        assert_eq!(request.id, "permission-apr_2");
        assert_eq!(request.name, "CodexBash");
        assert!(matches!(
            request.kind,
            paseo_proto::permissions::PermissionKind::Tool
        ));
        assert_eq!(request.title.as_deref(), Some("Run command: ls -la"));
        assert_eq!(request.description.as_deref(), Some("list the directory"));
        assert_eq!(request.input.as_ref().unwrap()["command"], "ls -la");
        assert_eq!(request.detail.as_ref().unwrap()["type"], "shell");
        assert_eq!(request.metadata.as_ref().unwrap()["itemId"], "item_7");
        match pushes.try_recv().expect("a push message") {
            SessionMessage::Known(KnownMessage::AgentPermissionRequest(message)) => {
                assert_eq!(message.payload.agent_id, "agt_codex");
                assert_eq!(message.payload.request.id, "permission-apr_2");
            }
            other => panic!("expected agent_permission_request, got {other:?}"),
        }

        answer(&state, &agent.id, "permission-apr_2", allow()).await;
        let response = child.next().await;
        assert_eq!(response["id"], 4);
        assert_eq!(response["result"], json!({ "decision": "accept" }));
        let (id, resolution) = answered(&mut notices).await;
        assert_eq!(id, "permission-apr_2");
        assert_eq!(resolution, allow());
    }

    #[tokio::test]
    async fn a_denied_command_with_interrupt_answers_cancel() {
        let (state, agent, _scratch, _transport, mut child) = fixture().await;
        let mut notices = state.agent_events.subscribe();
        child.ask(4, COMMAND, &command_params());
        assert_eq!(asked(&mut notices).await.id, "permission-apr_2");
        answer(&state, &agent.id, "permission-apr_2", interrupt()).await;
        let response = child.next().await;
        assert_eq!(response["result"], json!({ "decision": "cancel" }));
    }

    #[tokio::test]
    async fn a_plain_denied_command_answers_decline() {
        let (state, agent, _scratch, _transport, mut child) = fixture().await;
        let mut notices = state.agent_events.subscribe();
        child.ask(4, COMMAND, &command_params());
        assert_eq!(asked(&mut notices).await.id, "permission-apr_2");
        answer(&state, &agent.id, "permission-apr_2", deny()).await;
        let response = child.next().await;
        assert_eq!(response["result"], json!({ "decision": "decline" }));
    }

    #[tokio::test]
    async fn a_file_change_approval_is_a_codex_file_change() {
        let (state, agent, _scratch, _transport, mut child) = fixture().await;
        let mut notices = state.agent_events.subscribe();
        child.ask(
            5,
            "item/fileChange/requestApproval",
            &json!({ "itemId": "item_9", "threadId": "thr_1", "turnId": "turn_1", "reason": "add a file" }),
        );
        let request = asked(&mut notices).await;
        assert_eq!(request.id, "permission-item_9");
        assert_eq!(request.name, "CodexFileChange");
        assert_eq!(request.title.as_deref(), Some("Apply file changes"));
        assert_eq!(request.description.as_deref(), Some("add a file"));
        answer(&state, &agent.id, "permission-item_9", allow()).await;
        let response = child.next().await;
        assert_eq!(response["id"], 5);
        assert_eq!(response["result"], json!({ "decision": "accept" }));
    }

    fn question_params() -> Value {
        json!({
            "itemId": "item_11",
            "threadId": "thr_1",
            "turnId": "turn_1",
            "questions": [{
                "id": "q1",
                "header": "Provider",
                "question": "Which provider should I use?",
                "options": [{ "label": "Claude" }, { "label": "Codex" }]
            }]
        })
    }

    #[tokio::test]
    async fn an_allowed_question_answers_the_chosen_label() {
        let (state, agent, _scratch, _transport, mut child) = fixture().await;
        let mut notices = state.agent_events.subscribe();
        child.ask(6, "item/tool/requestUserInput", &question_params());
        let request = asked(&mut notices).await;
        assert_eq!(request.id, "permission-item_11");
        assert_eq!(request.name, "request_user_input");
        assert!(matches!(
            request.kind,
            paseo_proto::permissions::PermissionKind::Question
        ));
        assert_eq!(
            request.metadata.as_ref().unwrap()["questions"][0]["id"],
            "q1"
        );

        let allow = PermissionResponse::Allow {
            selected_action_id: None,
            updated_input: Some(Map::from_iter([(
                "answers".to_string(),
                json!({ "Provider": "Codex" }),
            )])),
            updated_permissions: None,
        };
        answer(&state, &agent.id, "permission-item_11", allow).await;
        let response = child.next().await;
        assert_eq!(
            response["result"],
            json!({ "answers": { "q1": { "answers": ["Codex"] } } })
        );
    }

    #[tokio::test]
    async fn a_denied_question_answers_an_empty_map() {
        let (state, agent, _scratch, _transport, mut child) = fixture().await;
        let mut notices = state.agent_events.subscribe();
        child.ask(6, "tool/requestUserInput", &question_params());
        assert_eq!(asked(&mut notices).await.name, "request_user_input");
        answer(&state, &agent.id, "permission-item_11", deny()).await;
        let response = child.next().await;
        assert_eq!(response["result"], json!({ "answers": {} }));
    }

    fn elicitation_params(mode: &str, schema: &Value) -> Value {
        json!({
            "threadId": "thr_1",
            "turnId": "turn_1",
            "serverName": "paseo",
            "mode": mode,
            "message": "Approve the tool",
            "requestedSchema": schema
        })
    }

    #[tokio::test]
    async fn a_url_elicitation_is_declined_without_asking() {
        let (state, agent, _scratch, _transport, mut child) = fixture().await;
        let mut notices = state.agent_events.subscribe();
        child.ask(
            7,
            "mcpServer/elicitation/request",
            &elicitation_params("url", &json!({})),
        );
        let response = child.next().await;
        assert_eq!(response["id"], 7);
        assert_eq!(
            response["result"],
            json!({ "action": "decline", "content": null, "_meta": null })
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(50), notices.recv())
                .await
                .is_err(),
            "the app must not be asked"
        );
        assert_eq!(
            pending_entries(&state, &agent.id).await,
            Vec::<Value>::new()
        );
    }

    #[tokio::test]
    async fn an_elicitation_with_required_fields_is_declined_without_asking() {
        let (_state, _agent, _scratch, _transport, mut child) = fixture().await;
        child.ask(
            8,
            "mcpServer/elicitation/request",
            &elicitation_params("form", &json!({ "required": ["token"] })),
        );
        let response = child.next().await;
        assert_eq!(
            response["result"],
            json!({ "action": "decline", "content": null, "_meta": null })
        );
    }

    #[tokio::test]
    async fn an_accepted_form_elicitation_answers_accept() {
        let (state, agent, _scratch, _transport, mut child) = fixture().await;
        let mut notices = state.agent_events.subscribe();
        child.ask(
            9,
            "mcpServer/elicitation/request",
            &elicitation_params("form", &json!({ "required": [] })),
        );
        let request = asked(&mut notices).await;
        assert!(request.id.starts_with("permission-"));
        assert_eq!(request.name, "CodexMcpElicitation");
        assert_eq!(request.title.as_deref(), Some("MCP approval: paseo"));
        answer(&state, &agent.id, &request.id, allow()).await;
        let response = child.next().await;
        assert_eq!(response["id"], 9);
        assert_eq!(
            response["result"],
            json!({ "action": "accept", "content": {}, "_meta": null })
        );
    }

    fn form_elicitation() -> Value {
        elicitation_params("form", &json!({}))
    }

    #[tokio::test]
    async fn a_resolution_cancels_only_the_elicitation_it_names() {
        let (state, agent, _scratch, _transport, mut child) = fixture().await;
        let mut notices = state.agent_events.subscribe();
        child.ask(9, "mcpServer/elicitation/request", &form_elicitation());
        let first = asked(&mut notices).await;
        child.ask(10, "mcpServer/elicitation/request", &form_elicitation());
        let second = asked(&mut notices).await;

        assert!(resolve_server_request(&state, &agent.id, &json!({ "requestId": 10 })).await);
        let response = child.next().await;
        assert_eq!(response["id"], 10);
        assert_eq!(
            response["result"],
            json!({ "action": "cancel", "content": null, "_meta": null })
        );
        assert_eq!(answered(&mut notices).await.0, second.id);
        assert_eq!(state.codex_permissions.lock().unwrap().len(), 1);
        assert!(state
            .codex_permissions
            .lock()
            .unwrap()
            .contains_key(&(agent.id.clone(), first.id.clone())));

        // The one that was not named is still the app's to answer.
        answer(&state, &agent.id, &first.id, allow()).await;
        let response = child.next().await;
        assert_eq!(response["id"], 9);
        assert_eq!(
            response["result"],
            json!({ "action": "accept", "content": {}, "_meta": null })
        );
    }

    #[tokio::test]
    async fn a_resolution_that_names_nothing_pending_cancels_nothing() {
        let (state, agent, _scratch, _transport, mut child) = fixture().await;
        let mut notices = state.agent_events.subscribe();
        child.ask(9, "mcpServer/elicitation/request", &form_elicitation());
        assert_eq!(asked(&mut notices).await.name, "CodexMcpElicitation");
        child.ask(10, "mcpServer/elicitation/request", &form_elicitation());
        assert_eq!(asked(&mut notices).await.name, "CodexMcpElicitation");

        assert!(!resolve_server_request(&state, &agent.id, &json!({ "requestId": 99 })).await);
        assert!(
            tokio::time::timeout(Duration::from_millis(50), child.requests.recv())
                .await
                .is_err(),
            "no child request may be answered"
        );
        assert_eq!(state.codex_permissions.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn an_id_less_resolution_falls_back_to_the_only_elicitation() {
        let (state, agent, _scratch, _transport, mut child) = fixture().await;
        let mut notices = state.agent_events.subscribe();
        child.ask(9, "mcpServer/elicitation/request", &form_elicitation());
        assert_eq!(asked(&mut notices).await.name, "CodexMcpElicitation");

        assert!(resolve_server_request(&state, &agent.id, &json!({})).await);
        let response = child.next().await;
        assert_eq!(response["id"], 9);
        assert_eq!(
            response["result"],
            json!({ "action": "cancel", "content": null, "_meta": null })
        );
        assert_eq!(state.codex_permissions.lock().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn a_turn_boundary_clears_pending_without_a_resolution() {
        let (state, agent, _scratch, _transport, mut child) = fixture().await;
        let mut notices = state.agent_events.subscribe();
        child.ask(4, COMMAND, &command_params());
        assert_eq!(asked(&mut notices).await.id, "permission-apr_2");

        crate::permissions::cancel_all(&state, &agent.id).await;

        let response = child.next().await;
        assert_eq!(response["result"], json!({ "decision": "cancel" }));
        assert!(
            tokio::time::timeout(Duration::from_millis(50), notices.recv())
                .await
                .is_err(),
            "an abandoned request is not a resolution the app answered"
        );
        assert_eq!(state.codex_permissions.lock().unwrap().len(), 0);
        assert_eq!(
            pending_entries(&state, &agent.id).await,
            Vec::<Value>::new()
        );
    }

    #[tokio::test]
    async fn another_agent_cannot_answer_this_permission() {
        let (state, agent, _scratch, _transport, mut child) = fixture().await;
        let mut notices = state.agent_events.subscribe();
        child.ask(4, COMMAND, &command_params());
        assert_eq!(asked(&mut notices).await.id, "permission-apr_2");

        answer(&state, "agt_other", "permission-apr_2", allow()).await;
        assert!(
            tokio::time::timeout(Duration::from_millis(50), child.requests.recv())
                .await
                .is_err(),
            "a foreign agent must not answer for the owner"
        );
        assert_eq!(
            state
                .codex_permissions
                .lock()
                .unwrap()
                .get(&(agent.id.clone(), "permission-apr_2".to_string()))
                .map(|entry| entry.agent_id.clone()),
            Some(agent.id.clone())
        );

        answer(&state, &agent.id, "permission-apr_2", allow()).await;
        assert_eq!(
            child.next().await["result"],
            json!({ "decision": "accept" })
        );
    }

    #[test]
    fn question_prompts_keep_only_well_formed_ones() {
        let ready = ready_questions(&json!([
            { "id": "q1", "header": "A", "question": "One?",
              "options": [{ "label": "x", "description": "d" }, { "label": "" }],
              "multiSelect": true, "isOther": false },
            { "id": "", "header": "B", "question": "Two?" },
            { "header": "C", "question": "Three?" }
        ]));
        assert_eq!(
            ready,
            vec![json!({
                "id": "q1", "header": "A", "question": "One?",
                "options": [{ "label": "x", "description": "d" }],
                "multiSelect": true
            })]
        );
    }

    #[test]
    fn a_multi_select_answer_splits_on_commas() {
        let questions = ready_questions(&json!([{
            "id": "q1",
            "header": "Provider",
            "question": "Which providers?",
            "options": [{ "label": "Claude" }, { "label": "Codex" }],
            "multiSelect": true
        }]));
        let allow = PermissionResponse::Allow {
            selected_action_id: None,
            updated_input: Some(Map::from_iter([(
                "answers".to_string(),
                json!({ "Which providers?": "Claude, Codex" }),
            )])),
            updated_permissions: None,
        };
        assert_eq!(
            answers(&questions, Some(&allow)),
            json!({ "q1": { "answers": ["Claude", "Codex"] } })
        );
    }

    #[test]
    fn a_decided_command_maps_allow_cancel_and_decline() {
        assert_eq!(tool_decision(&allow()), json!({ "decision": "accept" }));
        assert_eq!(tool_decision(&interrupt()), json!({ "decision": "cancel" }));
        assert_eq!(tool_decision(&deny()), json!({ "decision": "decline" }));
        assert_eq!(
            elicitation_decision(&interrupt()),
            json!({ "action": "cancel", "content": null, "_meta": null })
        );
        assert_eq!(
            elicitation_decision(&deny()),
            json!({ "action": "decline", "content": null, "_meta": null })
        );
    }

    #[tokio::test]
    async fn two_agents_with_the_same_item_id_each_answer_their_own_request() {
        let (state, agent, _scratch, _transport, mut first_child) = fixture().await;
        let second_agent = "agt_other";
        let (_second_transport, mut second_child) = child_for(&state, second_agent).await;
        let mut notices = state.agent_events.subscribe();

        first_child.ask(4, COMMAND, &command_params());
        let first = asked(&mut notices).await;
        second_child.ask(4, COMMAND, &command_params());
        let second = asked(&mut notices).await;
        assert_eq!(first.id, second.id, "both children name the same item id");
        assert_eq!(
            state.codex_permissions.lock().unwrap().len(),
            2,
            "one agent's question must not overwrite the other's"
        );

        answer(&state, &agent.id, &first.id, allow()).await;
        assert_eq!(
            first_child.next().await["result"],
            json!({ "decision": "accept" })
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(50), second_child.requests.recv())
                .await
                .is_err(),
            "the other agent's question is still pending"
        );

        answer(&state, second_agent, &second.id, allow()).await;
        assert_eq!(
            second_child.next().await["result"],
            json!({ "decision": "accept" })
        );
        assert!(state.codex_permissions.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_resolution_keeps_the_codex_provider_after_the_record_is_gone() {
        let (state, agent, _scratch, _transport, mut child) = fixture().await;
        let mut notices = state.agent_events.subscribe();
        child.ask(4, COMMAND, &command_params());
        let request = asked(&mut notices).await;
        state
            .agents
            .write()
            .await
            .retain(|stored| stored.id != agent.id);

        answer(&state, &agent.id, &request.id, allow()).await;
        assert_eq!(
            child.next().await["result"],
            json!({ "decision": "accept" })
        );
        // `answered` requires the codex provider, which the pending entry kept.
        let (id, resolution) = answered(&mut notices).await;
        assert_eq!(id, request.id);
        assert_eq!(resolution, allow());
    }

    fn three_questions() -> Vec<Value> {
        ready_questions(&json!([
            { "id": "q1", "header": "One", "question": "First?",
              "options": [{ "label": "A" }, { "label": "B" }] },
            { "id": "q2", "header": "Two", "question": "Second?",
              "options": [{ "label": "C" }, { "label": "D" }] },
            { "id": "q3", "header": "Three", "question": "Third?",
              "options": [{ "label": "E" }, { "label": "F" }] }
        ]))
    }

    fn allow_with_answers(answers: Value) -> PermissionResponse {
        PermissionResponse::Allow {
            selected_action_id: None,
            updated_input: Some(Map::from_iter([("answers".to_string(), answers)])),
            updated_permissions: None,
        }
    }

    #[test]
    fn a_partial_question_answer_delivers_only_the_matched_ones() {
        let questions = three_questions();
        let allow = allow_with_answers(json!({ "Two": "D" }));
        assert_eq!(
            answers(&questions, Some(&allow)),
            json!({ "q2": { "answers": ["D"] } }),
            "an answered question must not invent the other questions' first options"
        );
    }

    #[test]
    fn an_answer_that_matches_no_question_falls_back_to_every_first_option() {
        let questions = three_questions();
        let allow = allow_with_answers(json!({ "Nope": "x" }));
        assert_eq!(
            answers(&questions, Some(&allow)),
            json!({
                "q1": { "answers": ["A"] },
                "q2": { "answers": ["C"] },
                "q3": { "answers": ["E"] }
            })
        );
    }

    #[tokio::test]
    async fn a_question_request_runs_and_completes_a_tool_call_row() {
        let (state, agent, _scratch, _transport, child) = fixture().await;
        let mut notices = state.agent_events.subscribe();
        child.ask(6, "item/tool/requestUserInput", &question_params());
        let running = tool_call(&mut notices).await;
        assert_eq!(running.call_id, "item_11");
        assert_eq!(running.name, "request_user_input");
        assert_eq!(running.status, ToolCallStatus::Running);
        assert_eq!(running.error, None);
        assert_eq!(running.detail["type"], "plain_text");
        assert_eq!(running.detail["icon"], "brain");
        assert_eq!(
            running.detail["text"],
            "Provider: Which provider should I use?\nOptions: Claude, Codex"
        );
        assert_eq!(running.detail["questions"][0]["id"], "q1");

        let request = asked(&mut notices).await;
        answer(
            &state,
            &agent.id,
            &request.id,
            allow_with_answers(json!({ "Provider": "Codex" })),
        )
        .await;
        let completed = tool_call(&mut notices).await;
        assert_eq!(completed.call_id, "item_11");
        assert_eq!(completed.status, ToolCallStatus::Completed);
        assert_eq!(completed.error, None);
        let text = completed.detail["text"].as_str().expect("plain text");
        assert!(text.ends_with("Answers:\nq1: Codex"), "{text}");
        assert_eq!(completed.detail["answers"]["q1"][0], "Codex");
    }

    #[tokio::test]
    async fn a_dismissed_question_fails_its_tool_call_row() {
        let (state, agent, _scratch, _transport, child) = fixture().await;
        let mut notices = state.agent_events.subscribe();
        child.ask(6, "item/tool/requestUserInput", &question_params());
        let request = asked(&mut notices).await;
        answer(&state, &agent.id, &request.id, deny()).await;
        let failed = tool_call(&mut notices).await;
        assert_eq!(failed.call_id, "item_11");
        assert_eq!(failed.status, ToolCallStatus::Failed);
        assert_eq!(
            failed.error.as_ref().unwrap()["message"],
            "Question dismissed"
        );
        assert!(failed.detail.get("answers").is_none());
    }

    #[tokio::test]
    async fn an_interrupted_question_cancels_its_tool_call_row() {
        let (state, agent, _scratch, _transport, child) = fixture().await;
        let mut notices = state.agent_events.subscribe();
        child.ask(6, "item/tool/requestUserInput", &question_params());
        let request = asked(&mut notices).await;
        answer(&state, &agent.id, &request.id, interrupt()).await;
        let canceled = tool_call(&mut notices).await;
        assert_eq!(canceled.status, ToolCallStatus::Canceled);
        assert_eq!(canceled.error, None);
    }

    #[tokio::test]
    async fn a_denied_command_fails_a_shell_row() {
        let (state, agent, _scratch, _transport, child) = fixture().await;
        let mut notices = state.agent_events.subscribe();
        child.ask(4, COMMAND, &command_params());
        let request = asked(&mut notices).await;
        answer(&state, &agent.id, &request.id, deny()).await;
        let failed = tool_call(&mut notices).await;
        assert_eq!(failed.call_id, "permission-apr_2");
        assert_eq!(failed.name, "shell");
        assert_eq!(failed.status, ToolCallStatus::Failed);
        assert_eq!(
            failed.error.as_ref().unwrap()["message"],
            "Permission denied"
        );
        assert_eq!(failed.detail["type"], "shell");
        assert_eq!(failed.detail["permissionRequestId"], "permission-apr_2");
        assert_eq!(failed.detail["denied"], true);
    }

    #[tokio::test]
    async fn a_denied_file_change_fails_an_apply_patch_row() {
        let (state, agent, _scratch, _transport, child) = fixture().await;
        let mut notices = state.agent_events.subscribe();
        child.ask(
            5,
            "item/fileChange/requestApproval",
            &json!({ "itemId": "item_9", "threadId": "thr_1", "turnId": "turn_1", "reason": "add a file" }),
        );
        let request = asked(&mut notices).await;
        answer(&state, &agent.id, &request.id, deny()).await;
        let failed = tool_call(&mut notices).await;
        assert_eq!(failed.call_id, "permission-item_9");
        assert_eq!(failed.name, "apply_patch");
        assert_eq!(failed.status, ToolCallStatus::Failed);
        assert_eq!(failed.detail["type"], "unknown");
        assert_eq!(failed.detail["input"]["reason"], "add a file");
    }

    #[tokio::test]
    async fn a_resolution_that_arrives_before_registration_still_cancels() {
        let (state, agent, _scratch, _transport, mut child) = fixture().await;
        let mut notices = state.agent_events.subscribe();
        // The child withdrew the elicitation before the spawned handler task registered it.
        assert!(!resolve_server_request(&state, &agent.id, &json!({ "requestId": 11 })).await);
        child.ask(11, "mcpServer/elicitation/request", &form_elicitation());
        let request = asked(&mut notices).await;
        assert_eq!(request.name, "CodexMcpElicitation");
        let response = child.next().await;
        assert_eq!(response["id"], 11);
        assert_eq!(
            response["result"],
            json!({ "action": "cancel", "content": null, "_meta": null })
        );
        assert_eq!(answered(&mut notices).await.0, request.id);
        assert!(state.codex_permissions.lock().unwrap().is_empty());
    }
}
