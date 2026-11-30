//! Codex conversation rewind.
//!
//! Upstream rewinds a Codex conversation by forking the thread before the chosen turn and adopting
//! the fork, never by destroying the parent thread (`codex/rewind.ts:51-113`). The fork is
//! chat-only: file edits stay on disk.

use std::sync::Arc;
use std::time::Duration;

use paseo_proto::lifecycle::{AgentRewindPayload, AgentRewindRequest, AgentRewindResponse};
use paseo_proto::timeline::TimelineItem;
use serde_json::{json, Value};

use crate::codex::{history, session};
use crate::providers::CODEX;
use crate::state::DaemonState;

/// How long `thread/fork` waits for its answer.
const FORK_TIMEOUT: Duration = Duration::from_secs(30);

/// Answers one `agent.rewind.request`.
pub async fn response(
    state: &Arc<DaemonState>,
    request: &AgentRewindRequest,
) -> AgentRewindResponse {
    let mode = request.mode.as_deref().unwrap_or("conversation");
    let mut payload = AgentRewindPayload {
        request_id: request.request_id.clone(),
        agent_id: request.agent_id.clone(),
        ok: false,
        error: None,
    };
    match rewind(state, &request.agent_id, &request.message_id, mode).await {
        Ok(()) => payload.ok = true,
        Err(error) => payload.error = Some(error),
    }
    AgentRewindResponse { payload }
}

async fn rewind(
    state: &Arc<DaemonState>,
    agent_id: &str,
    message_id: &str,
    mode: &str,
) -> Result<(), String> {
    let agent = state
        .agents
        .read()
        .await
        .iter()
        .find(|agent| agent.id == agent_id)
        .cloned()
        .ok_or_else(|| "Agent not found".to_string())?;
    if agent.provider != CODEX {
        return Err("Rewind is not served for this provider".to_string());
    }
    // Codex rewind is conversation-only upstream (`codex-app-server-agent.ts:291-293`).
    if mode != "conversation" {
        return Err(format!("Rewind mode {mode} is not supported"));
    }
    // A running turn has no rewound thread to adopt yet (`agent-manager.ts:4397-4399`).
    crate::runner::cancel_turn(state, agent_id).await;
    let thread_id = history::thread_id_of(&agent)
        .ok_or_else(|| "Codex thread is not ready for rewind".to_string())?;
    let items = history::read_thread_items(state, &agent).await?;
    let target_turn = resolve_target(&items, message_id)?;

    let live = session::acquire(state, &agent)
        .await
        .map_err(|error| error.to_string())?;
    let mcp = crate::runner::codex_mcp_endpoint(state, &agent).await;
    let mut params = session::thread_start_params(&agent, mcp.as_ref());
    // A fork inherits none of the parent's config, so it is re-sent (`codex/rewind.ts:72-84`).
    params["threadId"] = json!(thread_id);
    params["beforeTurnId"] = json!(target_turn);
    params["excludeTurns"] = json!(true);
    params["persistExtendedHistory"] = json!(true);
    let forked = live
        .transport()
        .request_with_timeout("thread/fork", params, FORK_TIMEOUT)
        .await
        .map_err(|error| format!("Could not fork the Codex thread: {error}"))?;
    let forked_id = forked
        .pointer("/thread/id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "Codex app-server did not return the forked thread id".to_string())?;
    session::remember_thread(state, agent_id, forked_id).await;
    // The child still serves the parent thread, and the reading from before the fork must be
    // taken again; its epoch changes because the forked thread is not an extension of it.
    session::disconnect(state, agent_id);
    history::invalidate(state, agent_id);
    Ok(())
}

/// The turn a user message belongs to (`codex/rewind.ts:60-69`).
fn resolve_target(items: &[history::HistoryItem], message_id: &str) -> Result<String, String> {
    for item in items {
        if !matches!(
            history::item_to_timeline(&item.item),
            Some(TimelineItem::UserMessage { .. })
        ) {
            continue;
        }
        if !names_message(&item.item, message_id) {
            continue;
        }
        return item.turn_id.clone().ok_or_else(|| {
            format!("Codex could not find the turn containing user message {message_id}")
        });
    }
    Err(format!(
        "Codex could not find user message {message_id} in the current thread"
    ))
}

fn names_message(item: &Value, message_id: &str) -> bool {
    ["id", "clientId", "client_id", "clientUserMessageId"]
        .iter()
        .any(|field| item.get(field).and_then(Value::as_str) == Some(message_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codex::history::HistoryItem;

    fn item(thread_item: Value, turn: &str) -> HistoryItem {
        HistoryItem {
            item: thread_item,
            turn_id: Some(turn.to_string()),
            started_at: None,
            completed_at: None,
        }
    }

    fn thread() -> Vec<HistoryItem> {
        vec![
            item(
                json!({ "type": "userMessage", "id": "user-1", "content": [{ "type": "text", "text": "one" }] }),
                "turn-1",
            ),
            item(
                json!({ "type": "agentMessage", "id": "msg-1", "text": "answer" }),
                "turn-1",
            ),
            item(
                json!({ "type": "userMessage", "id": "user-2", "clientId": "client-2", "content": [] }),
                "turn-2",
            ),
        ]
    }

    #[test]
    fn a_provider_message_id_resolves_to_its_turn() {
        assert_eq!(
            resolve_target(&thread(), "user-2").unwrap(),
            "turn-2".to_string()
        );
    }

    #[test]
    fn a_caller_message_id_resolves_too() {
        assert_eq!(
            resolve_target(&thread(), "client-2").unwrap(),
            "turn-2".to_string()
        );
    }

    #[test]
    fn an_unknown_message_is_named_in_the_error() {
        let error = resolve_target(&thread(), "missing").unwrap_err();
        assert_eq!(
            error,
            "Codex could not find user message missing in the current thread"
        );
    }

    #[test]
    fn a_user_message_without_a_turn_is_an_error() {
        let mut items = thread();
        items[0].turn_id = None;
        let error = resolve_target(&items, "user-1").unwrap_err();
        assert_eq!(
            error,
            "Codex could not find the turn containing user message user-1"
        );
    }
}
