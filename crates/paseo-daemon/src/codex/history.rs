//! Codex thread history, read over the app-server protocol.
//!
//! Upstream replays a Codex thread's persisted items into the timeline when an agent loads
//! (`codex-app-server-agent.ts:2323-2416`). This module does the same, read-only: it asks the
//! app-server for the thread's items, maps them onto the timeline rows this daemon already serves,
//! and keeps the result until the agent runs another turn or rewinds.

use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use paseo_model::agent::StoredAgent;
use paseo_proto::timeline::{TimelineItem, ToolCall, ToolCallStatus};
use serde_json::{json, Value};

use crate::history::{extends, projection::project, SourceRow, TimelineSnapshot};
use crate::providers::CODEX;
use crate::state::{CachedCodexHistory, DaemonState};

use super::session;
use super::transport::{CodexTransport, TransportError};

/// How long one history request may take before the read is abandoned.
const HISTORY_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// How many items one page asks for (`thread-history.ts:6`).
const HISTORY_PAGE_SIZE: u64 = 100;
/// How many pages one read may follow before the rest is dropped.
const HISTORY_MAX_PAGES: usize = 64;
/// How long a failed read is remembered: watchers poll once a second, so a wedged child costs one
/// read per window instead of one per watcher per tick.
const HISTORY_RETRY_BACKOFF: Duration = Duration::from_secs(5);

/// One item of a thread, with the turn it belongs to and the timestamps history rows fall back to.
pub(crate) struct HistoryItem {
    /// The item object. Its `type` is `PascalCase` or `camelCase`, as the provider sent it.
    pub(crate) item: Value,
    /// The thread's own id for the turn that holds it.
    pub(crate) turn_id: Option<String>,
    /// When the turn started, ISO-8601.
    pub(crate) started_at: Option<String>,
    /// When the turn ended, ISO-8601.
    pub(crate) completed_at: Option<String>,
}

/// The conversation of one Codex agent, read from its thread.
///
/// A cached reading is served until the agent runs another turn or rewinds. Agents with no
/// thread, a missing binary or a failed read get an empty timeline (or the last reading they had),
/// never an error: the agent still opens.
/// The reading this daemon already holds for one agent, without touching the child.
///
/// A socket's poll must never wait for a provider read: a cold cache answers `None` and the caller
/// skips that tick, while the next `fetch_agent_timeline_request` populates the cache.
#[must_use]
pub fn cached_snapshot(state: &DaemonState, agent_id: &str) -> Option<Arc<TimelineSnapshot>> {
    state
        .codex_timelines
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(agent_id)
        .map(|cached| Arc::clone(&cached.snapshot))
}

pub async fn snapshot_for(state: &Arc<DaemonState>, agent: &StoredAgent) -> Arc<TimelineSnapshot> {
    let previous = state
        .codex_timelines
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&agent.id)
        .map(|cached| {
            (
                Arc::clone(&cached.snapshot),
                cached.stale,
                cached.retry_after,
            )
        });
    if let Some((snapshot, false, _)) = &previous {
        return Arc::clone(snapshot);
    }
    // A read that just failed is not retried on every watcher tick: inside the window the previous
    // reading is served again without touching the child.
    if let Some((snapshot, _, Some(until))) = &previous {
        if *until > Instant::now() {
            return Arc::clone(snapshot);
        }
    }
    let previous = previous.map(|(snapshot, _, _)| snapshot);
    let rows = match read_rows(state, agent).await {
        Ok(rows) => rows,
        // A failed read keeps what the daemon already had; an empty thread is a reading too, and
        // it must replace a longer one (a rewind to the first message leaves no rows).
        Err(error) => {
            tracing::warn!(%error, agent_id = %agent.id, "codex history: read failed");
            let snapshot = previous.unwrap_or_else(|| {
                Arc::new(TimelineSnapshot::empty(state.timeline_epoch.clone(), CODEX))
            });
            state
                .codex_timelines
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(
                    agent.id.clone(),
                    CachedCodexHistory {
                        snapshot: Arc::clone(&snapshot),
                        stale: true,
                        retry_after: Some(Instant::now() + HISTORY_RETRY_BACKOFF),
                    },
                );
            return snapshot;
        }
    };
    let epoch = match &previous {
        Some(cached) if extends(&cached.rows, &rows) => cached.epoch.clone(),
        Some(_) => uuid::Uuid::new_v4().to_string(),
        None => state.timeline_epoch.clone(),
    };
    let snapshot = Arc::new(TimelineSnapshot {
        epoch,
        projection: project(CODEX, &rows),
        rows,
    });
    state
        .codex_timelines
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(
            agent.id.clone(),
            CachedCodexHistory {
                snapshot: Arc::clone(&snapshot),
                stale: false,
                retry_after: None,
            },
        );
    snapshot
}

/// Marks the agent's reading as out of date, so the next look reads the thread again.
pub fn invalidate(state: &DaemonState, agent_id: &str) {
    if let Some(cached) = state
        .codex_timelines
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_mut(agent_id)
    {
        cached.stale = true;
        // A settled turn forces a read even when the last one failed.
        cached.retry_after = None;
    }
}

/// Drops the agent's reading.
pub fn forget(state: &DaemonState, agent_id: &str) {
    state
        .codex_timelines
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(agent_id);
}

/// Every item of the agent's thread, in order, for a caller that needs the turn they belong to.
///
/// # Errors
/// Fails when the thread id is missing, no child can be started, or the read is refused.
pub(crate) async fn read_thread_items(
    state: &Arc<DaemonState>,
    agent: &StoredAgent,
) -> Result<Vec<HistoryItem>, String> {
    let thread_id =
        thread_id_of(agent).ok_or_else(|| "Codex thread is not ready for rewind".to_string())?;
    let session = session::acquire(state, agent)
        .await
        .map_err(|error| error.to_string())?;
    read_items(&session.transport(), &thread_id).await
}

async fn read_rows(
    state: &Arc<DaemonState>,
    agent: &StoredAgent,
) -> Result<Vec<SourceRow>, String> {
    // An agent with no thread yet has an empty conversation, which is not a failure.
    let Some(thread_id) = thread_id_of(agent) else {
        return Ok(Vec::new());
    };
    let session = session::acquire(state, agent)
        .await
        .map_err(|error| error.to_string())?;
    let items = read_items(&session.transport(), &thread_id).await?;
    Ok(items
        .iter()
        .zip(1_u64..)
        .filter_map(|(item, seq)| {
            let timeline = history_row(item)?;
            Some(SourceRow {
                seq,
                timestamp: timestamp_for(&item.item, item, &timeline),
                item: timeline,
            })
        })
        .collect())
}

/// The thread an agent persists, when its handle belongs to Codex.
#[must_use]
pub fn thread_id_of(agent: &StoredAgent) -> Option<String> {
    agent
        .persistence
        .as_ref()
        .filter(|handle| handle.provider == CODEX)
        .map(|handle| handle.session_id.clone())
        .filter(|thread_id| !thread_id.trim().is_empty())
}

async fn read_items(
    transport: &CodexTransport,
    thread_id: &str,
) -> Result<Vec<HistoryItem>, String> {
    let meta = request(
        transport,
        "thread/read",
        json!({ "threadId": thread_id, "includeTurns": false }),
    )
    .await?;
    let paginated =
        meta.pointer("/thread/historyMode").and_then(Value::as_str) == Some("paginated");
    if paginated {
        paginated_items(transport, thread_id).await
    } else {
        legacy_items(transport, thread_id).await
    }
}

/// The whole thread in one reply, the shape a legacy thread serves (`thread-history.ts:47-67`).
async fn legacy_items(
    transport: &CodexTransport,
    thread_id: &str,
) -> Result<Vec<HistoryItem>, String> {
    let body = request(
        transport,
        "thread/read",
        json!({ "threadId": thread_id, "includeTurns": true }),
    )
    .await?;
    let mut items = Vec::new();
    for turn in body
        .pointer("/thread/turns")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let started_at = text_at(&turn, "startedAt");
        let completed_at = text_at(&turn, "completedAt");
        let turn_id = text_at(&turn, "id");
        for item in turn
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
        {
            items.push(HistoryItem {
                item,
                turn_id: turn_id.clone(),
                started_at: started_at.clone(),
                completed_at: completed_at.clone(),
            });
        }
    }
    Ok(items)
}

/// Every page of a paginated thread (`thread-history.ts:204-236`).
async fn paginated_items(
    transport: &CodexTransport,
    thread_id: &str,
) -> Result<Vec<HistoryItem>, String> {
    let mut items = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..HISTORY_MAX_PAGES {
        let mut params = json!({
            "threadId": thread_id,
            "limit": HISTORY_PAGE_SIZE,
            "sortDirection": "asc"
        });
        if let Some(cursor) = &cursor {
            params["cursor"] = json!(cursor);
        }
        let page = request(transport, "thread/items/list", params).await?;
        for row in page
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
        {
            items.push(HistoryItem {
                started_at: millis_at(&row, "startedAtMs"),
                completed_at: millis_at(&row, "completedAtMs"),
                turn_id: text_at(&row, "turnId"),
                item: row.get("item").cloned().unwrap_or(Value::Null),
            });
        }
        let Some(next) = next_cursor(cursor.as_deref(), &page)? else {
            return Ok(items);
        };
        cursor = Some(next);
    }
    Err("codex history: too many pages".to_string())
}

/// The cursor of the next page, refusing one that would read the same page forever
/// (`thread-history.ts:230-236`).
fn next_cursor(current: Option<&str>, page: &Value) -> Result<Option<String>, String> {
    let Some(next) = page.get("nextCursor").and_then(Value::as_str) else {
        return Ok(None);
    };
    if current == Some(next) {
        return Err("codex history: the cursor repeated".to_string());
    }
    Ok(Some(next.to_string()))
}

async fn request(transport: &CodexTransport, method: &str, params: Value) -> Result<Value, String> {
    transport
        .request_with_timeout(method, params, HISTORY_REQUEST_TIMEOUT)
        .await
        .map_err(|error: TransportError| error.to_string())
}

/// The item's own timestamp, else the turn's.
fn timestamp_for(item: &Value, history: &HistoryItem, timeline: &TimelineItem) -> String {
    timestamp_of(item).unwrap_or_else(|| {
        let user = matches!(timeline, TimelineItem::UserMessage { .. });
        let fallback = if user {
            history
                .started_at
                .as_ref()
                .or(history.completed_at.as_ref())
        } else {
            history
                .completed_at
                .as_ref()
                .or(history.started_at.as_ref())
        };
        fallback.cloned().unwrap_or_else(crate::state::now_rfc3339)
    })
}

/// The row an item becomes, with the turn it belongs to when it is a compaction.
fn history_row(item: &HistoryItem) -> Option<TimelineItem> {
    let mut timeline = item_to_timeline(&item.item)?;
    if let TimelineItem::Compaction { turn_id, .. } = &mut timeline {
        turn_id.clone_from(&item.turn_id);
    }
    Some(timeline)
}

fn timestamp_of(item: &Value) -> Option<String> {
    ["timestamp", "createdAt", "created_at"]
        .iter()
        .find_map(|field| text_at(item, field))
}

fn text_at(value: &Value, field: &str) -> Option<String> {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|text| !text.is_empty())
}

fn millis_at(value: &Value, field: &str) -> Option<String> {
    let millis = value.get(field).and_then(Value::as_i64)?;
    time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(millis) * 1_000_000)
        .ok()
        .and_then(|time| {
            time.format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
}

/// Maps one thread item onto the timeline, or `None` for the kinds this daemon does not serve
/// (`codex-app-server-agent.ts:2213-2253`).
#[must_use]
pub fn item_to_timeline(item: &Value) -> Option<TimelineItem> {
    let item = normalized(item);
    match item.get("type").and_then(Value::as_str)? {
        "userMessage" => Some(user_message(&item)),
        "agentMessage" => Some(assistant_message(&item)),
        "reasoning" => reasoning(&item),
        "plan" => plan_tool(&item),
        "contextCompaction" => Some(session::compaction_row(None)),
        "imageView" | "imageGeneration" => super::image_output::row(&item),
        "collabAgentToolCall" | "subAgentActivity" => super::subagent_cards::row(&item),
        "commandExecution" | "fileChange" | "mcpToolCall" | "webSearch" => tool(&item),
        _ => None,
    }
}

/// The `camelCase` name of an item type the app-server may spell in `PascalCase`
/// (`codex-app-server-agent.ts:1523-1547`).
pub(crate) fn normalized(item: &Value) -> Value {
    let Some(raw) = item.get("type").and_then(Value::as_str) else {
        return item.clone();
    };
    let mapped = match raw {
        "UserMessage" => "userMessage",
        "AgentMessage" => "agentMessage",
        "Reasoning" => "reasoning",
        "Plan" => "plan",
        "CommandExecution" => "commandExecution",
        "FileChange" => "fileChange",
        "McpToolCall" => "mcpToolCall",
        "WebSearch" => "webSearch",
        "CollabAgentToolCall" => "collabAgentToolCall",
        "SubAgentActivity" => "subAgentActivity",
        "ContextCompaction" => "contextCompaction",
        "ImageView" => "imageView",
        "ImageGeneration" => "imageGeneration",
        other => other,
    };
    if mapped == raw {
        return item.clone();
    }
    let mut item = item.clone();
    if let Value::Object(fields) = &mut item {
        fields.insert("type".to_string(), json!(mapped));
    }
    item
}

fn user_message(item: &Value) -> TimelineItem {
    let text = item
        .get("content")
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    TimelineItem::UserMessage {
        text,
        message_id: text_at(item, "id"),
        client_message_id: ["clientId", "client_id", "clientUserMessageId"]
            .iter()
            .find_map(|field| text_at(item, field)),
    }
}

fn assistant_message(item: &Value) -> TimelineItem {
    TimelineItem::AssistantMessage {
        text: item
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        message_id: text_at(item, "id"),
    }
}

fn reasoning(item: &Value) -> Option<TimelineItem> {
    let join = |field: &str| {
        item.get(field)
            .and_then(Value::as_array)
            .map(|lines| {
                lines
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    };
    let summary = join("summary");
    let text = if summary.is_empty() {
        join("content")
    } else {
        summary
    };
    (!text.trim().is_empty()).then_some(TimelineItem::Reasoning { text })
}

/// A plan item is a completed `plan` tool call upstream, not a todo row
/// (`codex-app-server-agent.ts:1207-1226, 1887-1895`).
fn plan_tool(item: &Value) -> Option<TimelineItem> {
    let text = item
        .get("text")
        .and_then(Value::as_str)
        .map(normalize_plan)
        .filter(|text| !text.is_empty())?;
    let call_id = text_at(item, "id")
        .or_else(|| text_at(item, "itemId"))
        .unwrap_or_else(|| format!("plan:{text}"));
    Some(TimelineItem::ToolCall(ToolCall {
        call_id,
        name: "plan".to_string(),
        detail: json!({ "type": "plan", "text": text }),
        status: ToolCallStatus::Completed,
        error: None,
    }))
}

fn normalize_plan(text: &str) -> String {
    text.lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

fn tool(item: &Value) -> Option<TimelineItem> {
    let call_id = text_at(item, "id")?;
    let (name, detail) = super::session::tool_parts(item, None)?;
    let status = super::session::completed_status(item.get("status"));
    let error = (status == ToolCallStatus::Failed).then(|| {
        item.get("error")
            .cloned()
            .unwrap_or_else(|| json!({ "message": "Tool call failed" }))
    });
    Some(TimelineItem::ToolCall(ToolCall {
        call_id,
        name,
        detail,
        status,
        error,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assistant_text(item: &Value) -> Option<String> {
        match item_to_timeline(item)? {
            TimelineItem::AssistantMessage { text, .. } => Some(text),
            _ => None,
        }
    }

    #[test]
    fn a_user_message_joins_its_text_parts_and_keeps_the_caller_id() {
        let item = json!({
            "type": "userMessage",
            "id": "user-1",
            "clientId": "client-1",
            "content": [{ "type": "text", "text": "first" }, { "type": "text", "text": "second" }]
        });
        assert_eq!(
            item_to_timeline(&item),
            Some(TimelineItem::UserMessage {
                text: "first\nsecond".to_string(),
                message_id: Some("user-1".to_string()),
                client_message_id: Some("client-1".to_string()),
            })
        );
    }

    #[test]
    fn an_agent_message_keeps_its_provider_id() {
        let item = json!({ "type": "agentMessage", "id": "msg-1", "text": "hello" });
        let mapped = item_to_timeline(&item).expect("a row");
        assert!(matches!(
            mapped,
            TimelineItem::AssistantMessage { ref message_id, .. }
                if message_id.as_deref() == Some("msg-1")
        ));
    }

    #[test]
    fn reasoning_prefers_the_summary_and_falls_back_to_the_content() {
        let summary = json!({ "type": "reasoning", "summary": ["a", "b"], "content": ["c"] });
        assert_eq!(
            item_to_timeline(&summary),
            Some(TimelineItem::Reasoning {
                text: "a\nb".to_string()
            })
        );
        let content = json!({ "type": "Reasoning", "summary": [], "content": ["c"] });
        assert_eq!(
            item_to_timeline(&content),
            Some(TimelineItem::Reasoning {
                text: "c".to_string()
            })
        );
        let empty = json!({ "type": "reasoning", "summary": [] });
        assert_eq!(item_to_timeline(&empty), None);
    }

    #[test]
    fn a_plan_item_is_a_completed_plan_tool_call() {
        let item = json!({ "type": "plan", "id": "plan-1", "text": "step one  \nstep two" });
        let Some(TimelineItem::ToolCall(call)) = item_to_timeline(&item) else {
            panic!("a plan tool call");
        };
        assert_eq!(call.name, "plan");
        assert_eq!(call.status, ToolCallStatus::Completed);
        assert_eq!(call.call_id, "plan-1");
        assert_eq!(
            call.detail,
            json!({ "type": "plan", "text": "step one\nstep two" })
        );
    }

    #[test]
    fn a_command_execution_becomes_the_shell_tool_call() {
        let item = json!({
            "type": "CommandExecution",
            "id": "call-1",
            "command": "ls -la",
            "status": "failed",
            "error": { "message": "boom" }
        });
        let Some(TimelineItem::ToolCall(call)) = item_to_timeline(&item) else {
            panic!("a tool call");
        };
        assert_eq!(call.name, "shell");
        assert_eq!(call.status, ToolCallStatus::Failed);
        assert_eq!(call.error, Some(json!({ "message": "boom" })));
    }

    #[test]
    fn a_compaction_item_is_a_completed_compaction_row() {
        let item = json!({ "type": "contextCompaction", "id": "cmp-1" });
        assert_eq!(
            item_to_timeline(&item),
            Some(TimelineItem::Compaction {
                status: "completed".to_string(),
                trigger: None,
                pre_tokens: None,
                turn_id: None,
            })
        );
    }

    #[test]
    fn a_repeated_cursor_is_refused() {
        assert_eq!(next_cursor(None, &json!({ "data": [] })), Ok(None));
        assert_eq!(
            next_cursor(None, &json!({ "nextCursor": "c2" })),
            Ok(Some("c2".to_string()))
        );
        assert_eq!(
            next_cursor(Some("c2"), &json!({ "nextCursor": "c2" })),
            Err("codex history: the cursor repeated".to_string())
        );
    }

    #[test]
    fn the_remaining_tool_items_become_their_tool_calls() {
        let file = json!({
            "type": "FileChange",
            "id": "fc-1",
            "status": "completed",
            "changes": [{ "path": "src/lib.rs", "diff": "diff" }]
        });
        let Some(TimelineItem::ToolCall(call)) = item_to_timeline(&file) else {
            panic!("a file change");
        };
        assert_eq!(call.name, "apply_patch");
        assert_eq!(call.call_id, "fc-1");
        assert_eq!(call.status, ToolCallStatus::Completed);

        let mcp = json!({
            "type": "mcpToolCall",
            "id": "mcp-1",
            "server": "paseo",
            "tool": "list_workspaces",
            "arguments": {}
        });
        let Some(TimelineItem::ToolCall(call)) = item_to_timeline(&mcp) else {
            panic!("an mcp call");
        };
        assert_eq!(call.name, "paseo.list_workspaces");
        assert_eq!(call.call_id, "mcp-1");

        let search = json!({ "type": "webSearch", "id": "web-1", "query": "rust" });
        let Some(TimelineItem::ToolCall(call)) = item_to_timeline(&search) else {
            panic!("a web search");
        };
        assert_eq!(call.name, "web_search");
        assert_eq!(call.call_id, "web-1");
    }

    #[test]
    fn timestamps_prefer_the_item_then_the_turn() {
        assert_eq!(
            timestamp_of(&json!({ "createdAt": "2026-01-01T00:00:01Z" })).as_deref(),
            Some("2026-01-01T00:00:01Z")
        );
        assert_eq!(
            timestamp_of(&json!({ "created_at": "2026-01-01T00:00:02Z" })).as_deref(),
            Some("2026-01-01T00:00:02Z")
        );
        assert_eq!(timestamp_of(&json!({ "timestamp": "" })), None);
        assert_eq!(
            millis_at(&json!({ "startedAtMs": 1000 }), "startedAtMs").as_deref(),
            Some("1970-01-01T00:00:01Z")
        );

        let user = HistoryItem {
            item: json!({ "type": "userMessage", "content": [] }),
            turn_id: None,
            started_at: Some("S".to_string()),
            completed_at: Some("C".to_string()),
        };
        let row = history_row(&user).expect("a user row");
        assert_eq!(timestamp_for(&user.item, &user, &row), "S");
        let assistant = HistoryItem {
            item: json!({ "type": "agentMessage", "text": "x" }),
            turn_id: None,
            started_at: Some("S".to_string()),
            completed_at: Some("C".to_string()),
        };
        let row = history_row(&assistant).expect("an assistant row");
        assert_eq!(timestamp_for(&assistant.item, &assistant, &row), "C");
        let stamped = HistoryItem {
            item: json!({ "type": "agentMessage", "text": "x", "timestamp": "T" }),
            turn_id: None,
            started_at: Some("S".to_string()),
            completed_at: Some("C".to_string()),
        };
        let row = history_row(&stamped).expect("a stamped row");
        assert_eq!(timestamp_for(&stamped.item, &stamped, &row), "T");
    }

    #[test]
    fn a_history_compaction_row_keeps_the_turn_it_belongs_to() {
        let item = HistoryItem {
            item: json!({ "type": "contextCompaction", "id": "cmp-1" }),
            turn_id: Some("turn_1".to_string()),
            started_at: None,
            completed_at: None,
        };
        assert_eq!(
            history_row(&item),
            Some(TimelineItem::Compaction {
                status: "completed".to_string(),
                trigger: None,
                pre_tokens: None,
                turn_id: Some("turn_1".to_string()),
            })
        );
    }

    #[test]
    fn unknown_and_unserved_items_are_dropped() {
        assert_eq!(item_to_timeline(&json!({ "type": "mystery" })), None);
        // Both collab kinds need an id; without one there is no card to pair.
        assert_eq!(
            item_to_timeline(&json!({ "type": "collabAgentToolCall" })),
            None
        );
        assert_eq!(
            item_to_timeline(&json!({ "type": "subAgentActivity" })),
            None
        );
        assert_eq!(
            item_to_timeline(&json!({ "type": "imageView", "path": "/tmp/a.png" })),
            Some(TimelineItem::AssistantMessage {
                text: "\n\n![Image](file:///tmp/a.png)\n\n".to_string(),
                message_id: None,
            })
        );
        assert_eq!(
            assistant_text(&json!({ "type": "agentMessage", "text": "x" })),
            Some("x".to_string())
        );
    }

    fn window_of(state: &DaemonState, agent_id: &str) -> Option<Instant> {
        state
            .codex_timelines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(agent_id)
            .and_then(|cached| cached.retry_after)
    }

    #[tokio::test]
    async fn a_failed_read_backs_off_until_the_reading_is_invalidated() {
        use paseo_store::{DaemonConfig, PaseoHome};

        let home = std::env::temp_dir().join(format!("paseo-history-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).expect("home");
        let state = DaemonState::new_with_codex(
            PaseoHome::at(home.clone()),
            DaemonConfig::default(),
            "127.0.0.1:0".to_string(),
            None,
            None,
            None,
            None,
        );
        let agent: StoredAgent = serde_json::from_value(json!({
            "id": "agt_codex",
            "provider": "codex",
            "cwd": "/tmp/project",
            "createdAt": "2026-11-30T00:00:00Z",
            "updatedAt": "2026-11-30T00:00:00Z",
            "persistence": { "provider": "codex", "sessionId": "thr_1" }
        }))
        .expect("codex agent");

        // No codex binary is configured, so every read fails.
        let first = snapshot_for(&state, &agent).await;
        assert!(first.rows.is_empty(), "an unreadable thread serves no rows");
        let recorded = window_of(&state, "agt_codex").expect("a failed read records its window");
        assert!(recorded > Instant::now());
        tokio::time::sleep(Duration::from_millis(50)).await;
        let second = snapshot_for(&state, &agent).await;
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(
            window_of(&state, "agt_codex"),
            Some(recorded),
            "the second look must not renew the window because it must not read"
        );
        invalidate(&state, "agt_codex");
        assert_eq!(
            window_of(&state, "agt_codex"),
            None,
            "a settled turn clears the backoff"
        );
        let _third = snapshot_for(&state, &agent).await;
        assert!(
            window_of(&state, "agt_codex").is_some(),
            "a read ran again and recorded a new window"
        );

        let _ = std::fs::remove_dir_all(&home);
    }
}
