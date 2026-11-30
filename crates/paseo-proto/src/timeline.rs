//! The agent timeline: the subscription and the paged fetch.
//!
//! Upstream rebuilds a timeline from the provider's own history and keeps it in memory, so a
//! row has no on-disk shape here. Until that history is read, every page is empty.

use serde::{Deserialize, Serialize};

use serde_json::Value;

use crate::agents::AgentSnapshot;
use crate::permissions::{PermissionRequest, PermissionResponse};

/// A position in one timeline: the epoch it was read in and a row sequence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineCursor {
    /// Identifies one load of the timeline. A cursor from another epoch is stale.
    pub epoch: String,
    /// The row sequence.
    pub seq: u64,
}

/// Which way a page reads from its cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimelineDirection {
    /// The newest rows.
    Tail,
    /// Rows older than the cursor.
    Before,
    /// Rows newer than the cursor.
    After,
}

/// `agent.timeline.set_subscription.request`.
///
/// `cursors` is only sent when `timelineFreshnessCheck` is claimed, which it is not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetTimelineSubscriptionRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The agents whose live stream the socket wants.
    pub agent_ids: Vec<String>,
}

/// `agent.timeline.set_subscription.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetTimelineSubscriptionResponse {
    /// The response body.
    pub payload: SetTimelineSubscriptionPayload,
}

/// The body of the subscription answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetTimelineSubscriptionPayload {
    /// The agents now subscribed.
    pub agent_ids: Vec<String>,
    /// Echo of the request id.
    pub request_id: String,
    /// The id the host named this subscription, on an owned socket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
}

impl SetTimelineSubscriptionResponse {
    /// Echoes a subscription request.
    #[must_use]
    pub fn echo(request: &SetTimelineSubscriptionRequest, subscription_id: Option<String>) -> Self {
        Self {
            payload: SetTimelineSubscriptionPayload {
                agent_ids: request.agent_ids.clone(),
                request_id: request.request_id.clone(),
                subscription_id,
            },
        }
    }
}

/// `fetch_agent_timeline_request`. Fields the daemon does not act on are tolerated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchAgentTimelineRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The agent whose timeline is wanted.
    pub agent_id: String,
    /// Defaults to `after` with a cursor and `tail` without.
    #[serde(default)]
    pub direction: Option<TimelineDirection>,
    /// Where the page starts, when paging.
    #[serde(default)]
    pub cursor: Option<TimelineCursor>,
    /// How many entries to serve; 0 means all. Defaults to 200.
    #[serde(default)]
    pub limit: Option<u64>,
    /// Keep a turn whole at the page edges. Only sent when `wholeTurnTimeline` is claimed.
    #[serde(default)]
    pub whole_turns: Option<bool>,
    /// Echoed back when the request set it.
    #[serde(default)]
    pub merge_window: Option<bool>,
}

/// The row-sequence window of a timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineWindow {
    /// First sequence held, 0 when empty.
    pub min_seq: u64,
    /// Last sequence held, 0 when empty.
    pub max_seq: u64,
    /// The sequence the next row takes.
    pub next_seq: u64,
}

/// `fetch_agent_timeline_response`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FetchAgentTimelineResponse {
    /// The response body.
    pub payload: FetchAgentTimelinePayload,
}

/// The body of a `fetch_agent_timeline_response`. Every field but `mergeWindow` is required.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // the wire shape is fixed by the upstream schema
pub struct FetchAgentTimelinePayload {
    /// Echo of the request id.
    pub request_id: String,
    /// Echo of the agent id.
    pub agent_id: String,
    /// The agent, `null` when it is unknown.
    pub agent: Option<Box<AgentSnapshot>>,
    /// The direction actually served.
    pub direction: TimelineDirection,
    /// Always `projected`.
    pub projection: String,
    /// Identifies this load of the timeline. Empty on failure.
    pub epoch: String,
    /// The client must drop what it holds and use this page.
    pub reset: bool,
    /// The request cursor belonged to another epoch.
    pub stale_cursor: bool,
    /// The request cursor fell behind the rows still held.
    pub gap: bool,
    /// The sequence window.
    pub window: TimelineWindow,
    /// Where this page starts, `null` when it is empty.
    pub start_cursor: Option<TimelineCursor>,
    /// Where this page ends, `null` when it is empty.
    pub end_cursor: Option<TimelineCursor>,
    /// Rows exist before this page.
    pub has_older: bool,
    /// Rows exist after this page.
    pub has_newer: bool,
    /// Echo of the request's `mergeWindow`, omitted when it was not set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_window: Option<bool>,
    /// The rows of this page.
    pub entries: Vec<TimelineEntry>,
    /// A failure message, `null` on success.
    pub error: Option<String>,
}

/// One row of an agent's conversation, as the app renders it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TimelineItem {
    /// What the user said.
    #[serde(rename_all = "camelCase")]
    UserMessage {
        /// The message.
        text: String,
        /// The provider's id for the message.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<String>,
        /// The id the caller sent the message with, so the app can match the row against its own
        /// copy. Absent for a row no caller of this daemon wrote, and for every row after a
        /// restart, which forgets the association.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_message_id: Option<String>,
    },
    /// What the assistant answered.
    #[serde(rename_all = "camelCase")]
    AssistantMessage {
        /// The message.
        text: String,
        /// The provider's id for the message.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<String>,
    },
    /// The assistant's reasoning.
    Reasoning {
        /// The reasoning text.
        text: String,
    },
    /// A tool invocation and, once settled, its outcome.
    ToolCall(ToolCall),
    /// The assistant's task list.
    Todo {
        /// Every task, in order.
        items: Vec<TodoItem>,
    },
    /// A notice from the provider that is not part of the conversation.
    ///
    /// Upstream writes it as `{ "type": "notification", "level", "message" }`
    /// (`codex-app-server-agent.ts:7052-7064`).
    Notification {
        /// `info`, `warning` or `error`.
        level: String,
        /// What the provider said.
        message: String,
    },
    /// The provider compacted its context.
    #[serde(rename_all = "camelCase")]
    Compaction {
        /// `loading` or `completed`.
        status: String,
        /// `auto` or `manual`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        trigger: Option<String>,
        /// Tokens held before the compaction.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pre_tokens: Option<u64>,
        /// The provider's turn the compaction happened in, when it names one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn_id: Option<String>,
    },
}

/// Where a tool call stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallStatus {
    /// Started, no result yet.
    Running,
    /// Finished.
    Completed,
    /// Finished with an error.
    Failed,
    /// Stopped before it finished.
    Canceled,
}

/// A tool invocation. `error` is `null` unless the call failed, and it is always written.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCall {
    /// Pairs the start of a call with its result.
    pub call_id: String,
    /// The tool's name as the provider reports it.
    pub name: String,
    /// What the call did, discriminated on `type` (`shell`, `read`, `edit`, ...).
    pub detail: Value,
    /// Where the call stands.
    pub status: ToolCallStatus,
    /// The failure, `null` unless `status` is `failed`.
    pub error: Option<Value>,
}

/// One task of a [`TimelineItem::Todo`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoItem {
    /// What the task is.
    pub text: String,
    /// Whether it is done.
    pub completed: bool,
    /// A stable id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// `pending`, `in_progress` or `completed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// The present-tense form shown while the task runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_form: Option<String>,
}

/// A run of source sequences an entry covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeqRange {
    /// First sequence.
    pub start_seq: u64,
    /// Last sequence.
    pub end_seq: u64,
}

/// What was folded into an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Collapsed {
    /// Consecutive assistant chunks.
    AssistantMerge,
    /// Consecutive reasoning chunks.
    ReasoningMerge,
    /// A tool call's start and its result.
    ToolLifecycle,
    /// Identical rows.
    Identity,
}

/// One entry of a timeline page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineEntry {
    /// The provider that produced it.
    pub provider: String,
    /// The row.
    pub item: TimelineItem,
    /// When it happened, ISO-8601.
    pub timestamp: String,
    /// First source sequence it covers.
    pub seq_start: u64,
    /// Last source sequence it covers.
    pub seq_end: u64,
    /// Every run of source sequences it covers.
    pub source_seq_ranges: Vec<SeqRange>,
    /// What was folded into it.
    pub collapsed: Vec<Collapsed>,
}

/// `agent_stream`: one live event of an agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentStreamMessage {
    /// The event.
    pub payload: AgentStreamPayload,
}

/// The body of an `agent_stream`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentStreamPayload {
    /// The agent it belongs to.
    pub agent_id: String,
    /// What happened.
    pub event: AgentStreamEvent,
    /// When it happened, ISO-8601.
    pub timestamp: String,
    /// The row's source sequence. Present for timeline events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    /// The timeline epoch the sequence belongs to. Present for timeline events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<String>,
    /// The owned subscription this belongs to; absent for a legacy socket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
}

/// Token usage a provider reported for a turn.
///
/// Mirrors upstream `packages/server/src/server/agent/agent-sdk-types.ts:233-240`. Every field is
/// optional: a provider reports only what it knows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUsage {
    /// Input tokens of the turn's last request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    /// The part of the input the provider served from cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_input_tokens: Option<u64>,
    /// Output tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    /// Total cost in US dollars, when the provider prices the turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_cost_usd: Option<f64>,
    /// The model's context window, in tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window_max_tokens: Option<u64>,
    /// How much of the context window is used, in tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window_used_tokens: Option<u64>,
}

/// A live event. Only timeline rows are produced: nothing here runs an agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentStreamEvent {
    /// A row was added to the conversation.
    Timeline {
        /// The provider that produced it.
        provider: String,
        /// The row.
        item: TimelineItem,
    },
    /// Claude Code asks permission for a tool call.
    PermissionRequested {
        /// The provider that asks.
        provider: String,
        /// The question.
        request: Box<PermissionRequest>,
    },
    /// A permission question was answered or withdrawn.
    #[serde(rename_all = "camelCase")]
    PermissionResolved {
        /// The provider that asked.
        provider: String,
        /// The permission's id.
        request_id: String,
        /// How it was answered.
        resolution: PermissionResponse,
    },
    /// A turn began.
    #[serde(rename_all = "camelCase")]
    TurnStarted {
        /// The provider driving the agent.
        provider: String,
        /// The turn's id.
        turn_id: String,
    },
    /// A turn finished.
    #[serde(rename_all = "camelCase")]
    TurnCompleted {
        /// The provider driving the agent.
        provider: String,
        /// The turn's id.
        turn_id: String,
        /// Token usage the provider reported for the turn, omitted when it reported none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<AgentUsage>,
    },
    /// The provider reported the turn's token usage while it runs.
    ///
    /// Upstream emits it as `{ type: "usage_updated", provider, usage }`
    /// (`codex-app-server-agent.ts:7131-7138`).
    UsageUpdated {
        /// The provider driving the agent.
        provider: String,
        /// The usage the provider just reported.
        usage: AgentUsage,
    },
    /// A turn failed.
    #[serde(rename_all = "camelCase")]
    TurnFailed {
        /// The provider driving the agent.
        provider: String,
        /// The turn's id.
        turn_id: String,
        /// What went wrong.
        error: String,
    },
    /// A turn was cancelled.
    #[serde(rename_all = "camelCase")]
    TurnCanceled {
        /// The provider driving the agent.
        provider: String,
        /// The turn's id.
        turn_id: String,
        /// Why.
        reason: String,
    },
}

impl AgentStreamMessage {
    /// This event, addressed to one owned subscription.
    #[must_use]
    pub fn tagged(mut self, subscription_id: Option<&str>) -> Self {
        self.payload.subscription_id = subscription_id.map(str::to_string);
        self
    }

    /// A turn event: it carries no sequence or epoch, because it is not a timeline row.
    #[must_use]
    pub fn turn(
        agent_id: impl Into<String>,
        event: AgentStreamEvent,
        timestamp: impl Into<String>,
    ) -> Self {
        Self {
            payload: AgentStreamPayload {
                agent_id: agent_id.into(),
                event,
                timestamp: timestamp.into(),
                seq: None,
                epoch: None,
                subscription_id: None,
            },
        }
    }

    /// A row appended to an agent's timeline.
    #[must_use]
    pub fn timeline(
        agent_id: impl Into<String>,
        provider: impl Into<String>,
        item: TimelineItem,
        timestamp: impl Into<String>,
        seq: u64,
        epoch: impl Into<String>,
    ) -> Self {
        Self {
            payload: AgentStreamPayload {
                agent_id: agent_id.into(),
                event: AgentStreamEvent::Timeline {
                    provider: provider.into(),
                    item,
                },
                timestamp: timestamp.into(),
                seq: Some(seq),
                epoch: Some(epoch.into()),
                subscription_id: None,
            },
        }
    }
}

/// `agent.timeline.replacement`: the client's copy of a timeline no longer applies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineReplacementMessage {
    /// The body.
    pub payload: TimelineReplacementPayload,
}

/// The body of a replacement notice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineReplacementPayload {
    /// The agent whose timeline was replaced.
    pub agent_id: String,
    /// The new epoch; the client fetches the timeline again.
    pub epoch: String,
    /// The owned subscription this belongs to; absent for a legacy socket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_notification_row_writes_upstreams_level_and_message() {
        let item = TimelineItem::Notification {
            level: "warning".to_string(),
            message: "missing metadata".to_string(),
        };
        let value = serde_json::to_value(&item).expect("serialize");
        assert_eq!(
            value,
            json!({ "type": "notification", "level": "warning", "message": "missing metadata" })
        );
        let back: TimelineItem = serde_json::from_value(value).expect("deserialize");
        assert_eq!(back, item);
    }

    #[test]
    fn a_usage_update_carries_the_provider_and_the_usage() {
        let usage = AgentUsage {
            input_tokens: Some(10),
            cached_input_tokens: Some(2),
            output_tokens: Some(5),
            total_cost_usd: None,
            context_window_max_tokens: Some(400_000),
            context_window_used_tokens: Some(17),
        };
        let event = AgentStreamEvent::UsageUpdated {
            provider: "codex".to_string(),
            usage: usage.clone(),
        };
        let value = serde_json::to_value(&event).expect("serialize");
        assert_eq!(value["type"], "usage_updated");
        assert_eq!(value["provider"], "codex");
        assert_eq!(value["usage"]["inputTokens"], 10);
        assert_eq!(value["usage"]["contextWindowUsedTokens"], 17);
        let back: AgentStreamEvent = serde_json::from_value(value).expect("deserialize");
        assert_eq!(back, event);
    }

    #[test]
    fn a_completed_turn_without_usage_still_omits_the_key() {
        let event = AgentStreamEvent::TurnCompleted {
            provider: "claude".to_string(),
            turn_id: "turn_1".to_string(),
            usage: None,
        };
        let value = serde_json::to_value(&event).expect("serialize");
        assert_eq!(
            value,
            json!({ "type": "turn_completed", "provider": "claude", "turnId": "turn_1" })
        );
    }

    #[test]
    fn a_compaction_row_writes_its_turn_only_when_it_names_one() {
        let item = TimelineItem::Compaction {
            status: "completed".to_string(),
            trigger: None,
            pre_tokens: None,
            turn_id: Some("turn_1".to_string()),
        };
        let value = serde_json::to_value(&item).expect("serialize");
        assert_eq!(
            value,
            json!({ "type": "compaction", "status": "completed", "turnId": "turn_1" })
        );
        let back: TimelineItem = serde_json::from_value(value).expect("deserialize");
        assert_eq!(back, item);
        let anonymous = TimelineItem::Compaction {
            status: "completed".to_string(),
            trigger: None,
            pre_tokens: None,
            turn_id: None,
        };
        let value = serde_json::to_value(&anonymous).expect("serialize");
        assert_eq!(
            value,
            json!({ "type": "compaction", "status": "completed" })
        );
    }
}
