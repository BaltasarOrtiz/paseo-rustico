//! Codex sub-agent cards, as timeline rows.
//!
//! Codex reports a spawned child and a child's activity as thread items, and upstream renders both as
//! an ordinary `tool_call` whose detail is `sub_agent`
//! (`providers/codex/tool-call-mapper.ts:1064-1134`). This module is that pure mapping.

use paseo_proto::timeline::{TimelineItem, ToolCall, ToolCallStatus};
use serde_json::{json, Value};

/// The row name and the default sub-agent type upstream writes (`tool-call-mapper.ts:1075-1078`).
const SUB_AGENT: &str = "Sub-agent";
/// The failure a failed card carries when the provider names none (`tool-call-mapper.ts:1088`).
const CARD_FAILED: &str = "Sub-agent failed";
/// The tools whose error state fails the card (`tool-call-mapper.ts:554-566`).
const FAILING_TOOLS: [&str; 2] = ["wait", "closeAgent"];
/// The statuses that mean the tool call failed at all (`tool-call-mapper-utils.ts:3-10`).
const FAILED_VOCAB: [&str; 7] = [
    "failed", "failure", "error", "errored", "rejected", "denied", "declined",
];
/// The statuses that mean it was canceled (`tool-call-mapper-utils.ts:11`).
const CANCELED_VOCAB: [&str; 4] = ["canceled", "cancelled", "interrupted", "aborted"];
/// The statuses that mean it finished (`tool-call-mapper-utils.ts:12`).
const COMPLETED_VOCAB: [&str; 5] = ["completed", "complete", "done", "success", "succeeded"];

/// Maps one normalized Codex item onto a sub-agent card, or None for every other kind.
#[must_use]
pub fn row(item: &Value) -> Option<TimelineItem> {
    match item.get("type").and_then(Value::as_str)? {
        "collabAgentToolCall" => collab_row(item),
        "subAgentActivity" => activity_row(item),
        _ => None,
    }
}

/// A spawn or an operation on children (`tool-call-mapper.ts:1064-1096`).
fn collab_row(item: &Value) -> Option<TimelineItem> {
    let call_id = item.get("id").and_then(Value::as_str)?.to_string();
    let status = collab_status(item);
    let detail = card_detail(
        SUB_AGENT,
        item.get("prompt")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty()),
    );
    let error = (status == ToolCallStatus::Failed).then(|| {
        item.get("error")
            .filter(|value| !value.is_null())
            .cloned()
            .unwrap_or_else(|| json!({ "message": CARD_FAILED }))
    });
    Some(TimelineItem::ToolCall(ToolCall {
        call_id,
        name: SUB_AGENT.to_string(),
        detail,
        status,
        error,
    }))
}

/// One child's activity, named after its path (`tool-call-mapper.ts:1098-1134`).
fn activity_row(item: &Value) -> Option<TimelineItem> {
    let call_id = item.get("id").and_then(Value::as_str)?.to_string();
    let description = activity_name(
        item.get("agentPath")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    let status = if item.get("kind").and_then(Value::as_str) == Some("interrupted") {
        ToolCallStatus::Canceled
    } else {
        ToolCallStatus::Running
    };
    Some(TimelineItem::ToolCall(ToolCall {
        call_id,
        name: SUB_AGENT.to_string(),
        detail: card_detail(&sub_agent_type(&description), Some(&description)),
        status,
        error: None,
    }))
}

/// The card detail both kinds share (`tool-call-mapper.ts:1075-1082,1128-1133`).
fn card_detail(sub_agent_type: &str, description: Option<&str>) -> Value {
    let mut detail = json!({
        "type": "sub_agent",
        "subAgentType": sub_agent_type,
        "log": "",
        "actions": []
    });
    if let Some(text) = description {
        detail["description"] = json!(text);
    }
    detail
}

/// Upstream's status resolution for a spawn card (`tool-call-mapper.ts:570-603`).
fn collab_status(item: &Value) -> ToolCallStatus {
    if item.get("error").is_some_and(|value| !value.is_null()) {
        return ToolCallStatus::Failed;
    }
    let parent = normalize_status(item.get("status").and_then(Value::as_str));
    if parent == ToolCallStatus::Failed {
        return ToolCallStatus::Failed;
    }
    let tool = item.get("tool").and_then(Value::as_str);
    // Sending input completes the submission, not the child's new turn.
    if tool == Some("sendInput") {
        return parent;
    }
    let children: Vec<ToolCallStatus> = item
        .get("agentsStates")
        .and_then(Value::as_object)
        .map(|states| {
            states
                .values()
                .filter_map(|state| state.get("status").and_then(Value::as_str))
                .map(str::trim)
                .filter(|status| !status.is_empty())
                .map(|status| child_status(status, tool))
                .collect()
        })
        .unwrap_or_default();
    if children.contains(&ToolCallStatus::Failed) {
        return ToolCallStatus::Failed;
    }
    if children.contains(&ToolCallStatus::Canceled) {
        return ToolCallStatus::Canceled;
    }
    if !children.is_empty() {
        return if children
            .iter()
            .all(|status| *status == ToolCallStatus::Completed)
        {
            ToolCallStatus::Completed
        } else {
            ToolCallStatus::Running
        };
    }
    parent
}

/// One child's own status, which fails only for the tools that observe it
/// (`tool-call-mapper.ts:549-568`).
fn child_status(status: &str, tool: Option<&str>) -> ToolCallStatus {
    let observed = tool.is_some_and(|name| FAILING_TOOLS.contains(&name));
    match status.trim().to_ascii_lowercase().as_str() {
        "error" | "errored" => {
            if observed {
                ToolCallStatus::Failed
            } else {
                ToolCallStatus::Running
            }
        }
        "running" | "pendinginit" => {
            if tool == Some("closeAgent") {
                ToolCallStatus::Canceled
            } else {
                ToolCallStatus::Running
            }
        }
        "shutdown" => ToolCallStatus::Canceled,
        "notfound" => ToolCallStatus::Failed,
        other => normalize_status(Some(other)),
    }
}

/// The shared status vocabulary, with no output to fall back on
/// (`tool-call-mapper-utils.ts:15-41`).
fn normalize_status(status: Option<&str>) -> ToolCallStatus {
    if let Some(text) = status {
        let normalized = text.trim().to_ascii_lowercase();
        if !normalized.is_empty() {
            if FAILED_VOCAB.contains(&normalized.as_str()) {
                return ToolCallStatus::Failed;
            }
            if CANCELED_VOCAB.contains(&normalized.as_str()) {
                return ToolCallStatus::Canceled;
            }
            if COMPLETED_VOCAB.contains(&normalized.as_str()) {
                return ToolCallStatus::Completed;
            }
            return ToolCallStatus::Running;
        }
    }
    ToolCallStatus::Running
}

/// The path-derived description of one activity (`tool-call-mapper.ts:1101-1110`).
fn activity_name(path: &str) -> String {
    if path == "/root" {
        return String::new();
    }
    if let Some(rest) = path.strip_prefix("/root/") {
        return rest.to_string();
    }
    if path.contains('/') || path.contains('\\') {
        return path
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .to_string();
    }
    path.to_string()
}

/// The display name built from the description (`tool-call-mapper.ts:1112-1118`).
fn sub_agent_type(description: &str) -> String {
    let words: Vec<String> = description
        .split('/')
        .map(tidy_segment)
        .filter(|segment| !segment.is_empty())
        .map(|segment| capitalised(&segment))
        .collect();
    if words.is_empty() {
        SUB_AGENT.to_string()
    } else {
        words.join(" / ")
    }
}

/// Runs of `@_`@ and `@-`@ collapse to one space, and the ends are trimmed.
fn tidy_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    let mut in_run = false;
    for character in segment.chars() {
        if character == '_' || character == '-' {
            if !in_run {
                out.push(' ');
                in_run = true;
            }
        } else {
            out.push(character);
            in_run = false;
        }
    }
    out.trim().to_string()
}

/// The first character uppercased, the rest untouched.
fn capitalised(word: &str) -> String {
    let mut characters = word.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().collect::<String>() + characters.as_str(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(item: &Value) -> ToolCall {
        match row(item) {
            Some(TimelineItem::ToolCall(call)) => call,
            other => panic!("expected a tool call, got {other:?}"),
        }
    }

    #[test]
    fn a_spawn_becomes_a_sub_agent_card() {
        assert_eq!(
            call(&json!({ "type": "collabAgentToolCall", "id": "c-1", "prompt": "do it" })),
            ToolCall {
                call_id: "c-1".to_string(),
                name: "Sub-agent".to_string(),
                detail: json!({
                    "type": "sub_agent",
                    "subAgentType": "Sub-agent",
                    "description": "do it",
                    "log": "",
                    "actions": []
                }),
                status: ToolCallStatus::Running,
                error: None,
            }
        );
    }

    #[test]
    fn a_null_prompt_leaves_the_description_out() {
        let detail =
            call(&json!({ "type": "collabAgentToolCall", "id": "c-1", "prompt": null })).detail;
        assert_eq!(detail.get("description"), None, "detail = {detail}");
    }

    #[test]
    fn a_parent_error_fails_the_card() {
        let row = call(&json!({ "type": "collabAgentToolCall", "id": "c-1", "error": "boom" }));
        assert_eq!(row.status, ToolCallStatus::Failed);
        assert_eq!(row.error, Some(json!("boom")));
    }

    #[test]
    fn a_failed_status_without_an_error_names_one() {
        let row = call(&json!({ "type": "collabAgentToolCall", "id": "c-1", "status": "failed" }));
        assert_eq!(row.status, ToolCallStatus::Failed);
        assert_eq!(row.error, Some(json!({ "message": CARD_FAILED })));
    }

    #[test]
    fn child_statuses_decide_the_card() {
        let states = json!({ "a": { "status": "running" }, "b": { "status": "shutdown" } });
        assert_eq!(
            call(&json!({ "type": "collabAgentToolCall", "id": "c", "agentsStates": states }))
                .status,
            ToolCallStatus::Canceled
        );
        let done = json!({ "a": { "status": "completed" }, "b": { "status": "completed" } });
        assert_eq!(
            call(&json!({ "type": "collabAgentToolCall", "id": "c", "agentsStates": done })).status,
            ToolCallStatus::Completed
        );
        let mixed = json!({ "a": { "status": "completed" }, "b": { "status": "pendingInit" } });
        assert_eq!(
            call(&json!({ "type": "collabAgentToolCall", "id": "c", "agentsStates": mixed }))
                .status,
            ToolCallStatus::Running
        );
    }

    #[test]
    fn an_errored_child_only_fails_a_waiting_tool() {
        let states = json!({ "a": { "status": "error" } });
        assert_eq!(
            call(&json!({ "type": "collabAgentToolCall", "id": "c", "tool": "spawnAgent", "agentsStates": states }))
                .status,
            ToolCallStatus::Running
        );
        assert_eq!(
            call(&json!({ "type": "collabAgentToolCall", "id": "c", "tool": "wait", "agentsStates": states }))
                .status,
            ToolCallStatus::Failed
        );
    }

    #[test]
    fn a_running_child_is_canceled_by_close_agent() {
        let states = json!({ "a": { "status": "running" } });
        assert_eq!(
            call(&json!({ "type": "collabAgentToolCall", "id": "c", "tool": "closeAgent", "agentsStates": states }))
                .status,
            ToolCallStatus::Canceled
        );
    }

    #[test]
    fn a_missing_child_is_failed_and_send_input_keeps_the_parent_status() {
        let missing = json!({ "a": { "status": "notFound" } });
        assert_eq!(
            call(&json!({ "type": "collabAgentToolCall", "id": "c", "agentsStates": missing }))
                .status,
            ToolCallStatus::Failed
        );
        assert_eq!(
            call(&json!({
                "type": "collabAgentToolCall",
                "id": "c",
                "tool": "sendInput",
                "status": "completed",
                "agentsStates": { "a": { "status": "running" } }
            }))
            .status,
            ToolCallStatus::Completed
        );
    }

    #[test]
    fn an_activity_names_itself_from_its_path() {
        assert_eq!(
            call(&json!({
                "type": "subAgentActivity",
                "id": "a-1",
                "kind": "started",
                "agentThreadId": "t-1",
                "agentPath": "/root/research/investigator"
            })),
            ToolCall {
                call_id: "a-1".to_string(),
                name: "Sub-agent".to_string(),
                detail: json!({
                    "type": "sub_agent",
                    "subAgentType": "Research / Investigator",
                    "description": "research/investigator",
                    "log": "",
                    "actions": []
                }),
                status: ToolCallStatus::Running,
                error: None,
            }
        );
    }

    #[test]
    fn the_root_path_has_no_name() {
        let row = call(&json!({
            "type": "subAgentActivity",
            "id": "a-1",
            "kind": "interacted",
            "agentThreadId": "t-1",
            "agentPath": "/root"
        }));
        assert_eq!(row.detail["description"], "");
        assert_eq!(row.detail["subAgentType"], SUB_AGENT);
        assert_eq!(row.status, ToolCallStatus::Running);
    }

    #[test]
    fn a_windows_path_keeps_its_last_segment() {
        let row = call(&json!({
            "type": "subAgentActivity",
            "id": "a-1",
            "kind": "started",
            "agentThreadId": "t-1",
            "agentPath": "C:\\root\\code_review_agent"
        }));
        assert_eq!(row.detail["description"], "code_review_agent");
        assert_eq!(row.detail["subAgentType"], "Code review agent");
    }

    #[test]
    fn an_interrupted_activity_is_canceled() {
        let row = call(&json!({
            "type": "subAgentActivity",
            "id": "a-1",
            "kind": "interrupted",
            "agentThreadId": "t-1",
            "agentPath": "/root"
        }));
        assert_eq!(row.status, ToolCallStatus::Canceled);
    }

    #[test]
    fn another_item_kind_is_not_a_card() {
        assert_eq!(row(&json!({ "type": "agentMessage", "text": "x" })), None);
    }
}
