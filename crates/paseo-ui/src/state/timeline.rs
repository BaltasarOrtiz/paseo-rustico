//! Projected timeline types and stream/page reducers.

use paseo_proto::timeline::{
    AgentStreamEvent, AgentStreamPayload, FetchAgentTimelinePayload, TimelineCursor,
    TimelineDirection, TimelineEntry, TimelineItem, TodoItem, ToolCall, ToolCallStatus,
};

use crate::data::client::ClientCommand;
use crate::state::DEFAULT_TIMELINE_LIMIT;

/// Active streaming chunk at the tip of an agent's projected timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamingHead {
    /// Contiguous streaming assistant response chunks.
    AssistantMessage {
        /// Optional provider message id.
        message_id: Option<String>,
        /// Accumulated streaming text.
        text: String,
        /// Timestamp of the stream start/update.
        timestamp: String,
        /// First source sequence folded into this head.
        seq_start: Option<u64>,
        /// Latest source sequence folded into this head.
        seq_end: Option<u64>,
    },
    /// Contiguous streaming reasoning chunks.
    Reasoning {
        /// Accumulated reasoning text.
        text: String,
        /// Timestamp of the stream start/update.
        timestamp: String,
        /// First source sequence folded into this head.
        seq_start: Option<u64>,
        /// Latest source sequence folded into this head.
        seq_end: Option<u64>,
    },
}

/// Discriminated payload of a committed [`TimelineRow`].
#[derive(Debug, Clone, PartialEq)]
pub enum TimelineRowKind {
    /// User prompt (local optimistic or daemon-confirmed).
    UserMessage {
        /// Prompt text.
        text: String,
        /// Correlation id used to reconcile optimistic rows with daemon echoes.
        client_message_id: Option<String>,
        /// True until confirmed by a matching daemon echo or timeline page.
        optimistic: bool,
    },
    /// Committed assistant response.
    AssistantMessage {
        /// Markdown response text.
        text: String,
        /// Optional provider message id.
        message_id: Option<String>,
    },
    /// Committed assistant reasoning block.
    Reasoning {
        /// Reasoning text.
        text: String,
    },
    /// Tool invocation updated in-place across its lifecycle.
    ToolCall {
        /// Stable call id.
        call_id: String,
        /// Tool name.
        name: String,
        /// Lifecycle status (`running`, `completed`, `failed`, `canceled`).
        status: String,
        /// Structured detail payload.
        detail: serde_json::Value,
        /// Optional failure payload.
        error: Option<serde_json::Value>,
    },
    /// Task list snapshot.
    Todo {
        /// Ordered todo items.
        items: Vec<TodoItem>,
    },
    /// Provider or turn notification banner.
    Notification {
        /// Severity level (`info`, `warning`, `error`).
        level: String,
        /// Notification text.
        message: String,
    },
    /// Context compaction marker.
    Compaction {
        /// Compaction status (`loading`, `completed`).
        status: String,
        /// Compaction trigger (`auto`, `manual`).
        trigger: Option<String>,
    },
}

/// One committed row in an agent's projected timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineRow {
    /// Stable element key for Rune rendering.
    pub id: String,
    /// ISO-8601 timestamp (empty for unconfirmed optimistic rows).
    pub timestamp: String,
    /// First source sequence covered by this row, if known.
    pub seq_start: Option<u64>,
    /// Last source sequence covered by this row, if known.
    pub seq_end: Option<u64>,
    /// Row content.
    pub kind: TimelineRowKind,
}

/// Load/invalidation state of an agent's projected timeline.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TimelineFreshness {
    /// No initial `tail` page has been loaded yet.
    #[default]
    Unloaded,
    /// Current epoch's `tail` has been loaded.
    Fresh,
    /// Timeline was invalidated (e.g. `TimelineReplacement`) and requires a `tail` reload.
    Stale,
}

/// Per-agent projected timeline state (`tail` committed rows + `head` active stream).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentTimelineState {
    /// Current timeline epoch.
    pub epoch: Option<String>,
    /// Oldest sequence loaded in `tail`.
    pub start_seq: Option<u64>,
    /// Newest sequence observed in `tail` or `head`.
    pub end_seq: Option<u64>,
    /// Whether older pages exist before `start_seq`.
    pub has_older: bool,
    /// Load/invalidation status for the current epoch.
    pub freshness: TimelineFreshness,
    /// Whether an initial `tail` fetch is in flight.
    pub loading_initial: bool,
    /// Whether a `before` pagination fetch is in flight.
    pub loading_older: bool,
    /// Last timeline fetch error, if any.
    pub error: Option<String>,
    /// Committed timeline rows in chronological order.
    pub tail: Vec<TimelineRow>,
    /// Active streaming chunk at the end of the timeline.
    pub head: Option<StreamingHead>,
    pub(crate) next_local_id: u64,
}

impl AgentTimelineState {
    /// Commits any active [`StreamingHead`] to the end of [`Self::tail`].
    pub fn flush_head(&mut self) {
        let Some(head) = self.head.take() else {
            return;
        };
        let row = match head {
            StreamingHead::AssistantMessage {
                message_id,
                text,
                timestamp,
                seq_start,
                seq_end,
            } => {
                let id = self.make_row_id("assistant", seq_start, message_id.as_deref());
                TimelineRow {
                    id,
                    timestamp,
                    seq_start,
                    seq_end,
                    kind: TimelineRowKind::AssistantMessage { text, message_id },
                }
            }
            StreamingHead::Reasoning {
                text,
                timestamp,
                seq_start,
                seq_end,
            } => {
                let id = self.make_row_id("reasoning", seq_start, None);
                TimelineRow {
                    id,
                    timestamp,
                    seq_start,
                    seq_end,
                    kind: TimelineRowKind::Reasoning { text },
                }
            }
        };
        self.tail.push(row);
    }

    /// Appends a local optimistic user message row after flushing any active head.
    pub fn push_optimistic_user_message(&mut self, text: String, client_message_id: String) {
        self.flush_head();
        self.tail.push(TimelineRow {
            id: format!("user:cmid:{client_message_id}"),
            timestamp: String::new(),
            seq_start: None,
            seq_end: None,
            kind: TimelineRowKind::UserMessage {
                text,
                client_message_id: Some(client_message_id),
                optimistic: true,
            },
        });
    }

    /// Removes an optimistic user message row by `client_message_id` on send rejection.
    pub fn remove_optimistic_user_message(&mut self, client_message_id: &str) {
        self.tail.retain(|row| {
            !matches!(
                &row.kind,
                TimelineRowKind::UserMessage {
                    client_message_id: Some(cmid),
                    optimistic: true,
                    ..
                } if cmid == client_message_id
            )
        });
    }

    /// Applies a `fetch_agent_timeline_response` page.
    pub(crate) fn apply_loaded_page(
        &mut self,
        payload: FetchAgentTimelinePayload,
    ) -> Vec<ClientCommand> {
        self.loading_initial = false;
        if payload.direction == TimelineDirection::Before {
            self.loading_older = false;
        }
        if let Some(err) = payload.error {
            self.error = Some(err);
            return Vec::new();
        }
        self.error = None;

        if payload.direction == TimelineDirection::Tail || payload.reset {
            self.apply_tail_page(payload);
            return Vec::new();
        }
        match payload.direction {
            TimelineDirection::Before => {
                self.apply_before_page(payload);
                Vec::new()
            }
            TimelineDirection::After => self.apply_after_page(payload),
            TimelineDirection::Tail => Vec::new(),
        }
    }

    fn apply_tail_page(&mut self, payload: FetchAgentTimelinePayload) {
        let surviving_optimistic: Vec<TimelineRow> = self
            .tail
            .drain(..)
            .filter(|row| {
                matches!(
                    row.kind,
                    TimelineRowKind::UserMessage {
                        optimistic: true,
                        ..
                    }
                )
            })
            .collect();

        self.head = None;
        for entry in payload.entries {
            self.apply_entry_row(entry);
        }

        for opt in surviving_optimistic {
            let echoed = match &opt.kind {
                TimelineRowKind::UserMessage {
                    client_message_id: Some(cmid),
                    ..
                } => self.has_user_message_id(cmid),
                _ => false,
            };
            if !echoed {
                self.tail.push(opt);
            }
        }

        if !payload.epoch.is_empty() {
            self.epoch = Some(payload.epoch);
        }
        self.start_seq = payload
            .start_cursor
            .map(|c| c.seq)
            .or_else(|| self.tail.iter().find_map(|r| r.seq_start));
        self.end_seq = payload
            .end_cursor
            .map(|c| c.seq)
            .or_else(|| self.tail.iter().rev().find_map(|r| r.seq_end));
        self.has_older = payload.has_older;
        self.freshness = TimelineFreshness::Fresh;
    }

    fn apply_before_page(&mut self, payload: FetchAgentTimelinePayload) {
        let existing_start = self.start_seq;
        let mut prepended = Vec::new();
        for entry in payload.entries {
            if let Some(bound) = existing_start
                && entry.seq_end >= bound
            {
                continue;
            }
            if let TimelineItem::ToolCall(ref call) = entry.item
                && self.has_tool_call(&call.call_id)
            {
                continue;
            }
            let row = self.entry_to_row(entry);
            prepended.push(row);
        }

        let new_start = payload
            .start_cursor
            .map(|c| c.seq)
            .or_else(|| prepended.first().and_then(|r| r.seq_start));

        if !prepended.is_empty() {
            prepended.append(&mut self.tail);
            self.tail = prepended;
        }
        if let Some(candidate) = new_start {
            self.start_seq = Some(self.start_seq.map_or(candidate, |cur| cur.min(candidate)));
        }
        if self.epoch.is_none() && !payload.epoch.is_empty() {
            self.epoch = Some(payload.epoch);
        }
        self.has_older = payload.has_older;
    }

    fn apply_after_page(&mut self, payload: FetchAgentTimelinePayload) -> Vec<ClientCommand> {
        if payload.stale_cursor || payload.gap {
            self.freshness = TimelineFreshness::Stale;
            self.loading_initial = true;
            return vec![ClientCommand::FetchTimeline {
                agent_id: payload.agent_id,
                direction: TimelineDirection::Tail,
                cursor: None,
                limit: Some(DEFAULT_TIMELINE_LIMIT),
            }];
        }

        if !payload.entries.is_empty() {
            self.flush_head();
        }
        let prev_end = self.end_seq;
        for entry in payload.entries {
            if let Some(end) = prev_end
                && entry.seq_end <= end
            {
                continue;
            }
            self.apply_entry_row(entry);
        }

        let new_end = payload
            .end_cursor
            .map(|c| c.seq)
            .or_else(|| self.tail.iter().rev().find_map(|r| r.seq_end));
        if let Some(candidate) = new_end {
            self.end_seq = Some(self.end_seq.map_or(candidate, |cur| cur.max(candidate)));
        }
        if self.start_seq.is_none() {
            self.start_seq = payload
                .start_cursor
                .map(|c| c.seq)
                .or_else(|| self.tail.iter().find_map(|r| r.seq_start));
        }
        if self.epoch.is_none() && !payload.epoch.is_empty() {
            self.epoch = Some(payload.epoch);
        }
        self.freshness = TimelineFreshness::Fresh;
        Vec::new()
    }

    /// Applies one live `agent_stream` event, returning any catch-up commands needed.
    pub(crate) fn apply_stream_event(
        &mut self,
        payload: AgentStreamPayload,
        is_selected: bool,
    ) -> Vec<ClientCommand> {
        if let Some(cmds) = self.check_stream_sequence(
            &payload.agent_id,
            payload.seq,
            payload.epoch.as_deref(),
            is_selected,
        ) {
            return cmds;
        }

        let seq = payload.seq;
        let timestamp = payload.timestamp;
        match payload.event {
            AgentStreamEvent::Timeline { item, .. } => {
                self.apply_stream_item(item, timestamp, seq);
            }
            AgentStreamEvent::TurnStarted { .. }
            | AgentStreamEvent::TurnCompleted { .. }
            | AgentStreamEvent::TurnCanceled { .. }
            | AgentStreamEvent::PermissionRequested { .. } => {
                self.flush_head();
            }
            AgentStreamEvent::TurnFailed { error, .. } => {
                self.flush_head();
                let id = self.make_row_id("notification", seq, None);
                self.tail.push(TimelineRow {
                    id,
                    timestamp,
                    seq_start: seq,
                    seq_end: seq,
                    kind: TimelineRowKind::Notification {
                        level: "error".to_string(),
                        message: error,
                    },
                });
            }
            AgentStreamEvent::PermissionResolved { .. } | AgentStreamEvent::UsageUpdated { .. } => {
            }
        }
        Vec::new()
    }

    fn check_stream_sequence(
        &mut self,
        agent_id: &str,
        seq: Option<u64>,
        epoch: Option<&str>,
        is_selected: bool,
    ) -> Option<Vec<ClientCommand>> {
        let seq = seq?;

        if let Some(ev_epoch) = epoch {
            match self.epoch.as_deref() {
                Some(cur) if cur != ev_epoch => {
                    self.epoch = Some(ev_epoch.to_string());
                    self.freshness = TimelineFreshness::Stale;
                    if is_selected {
                        self.loading_initial = true;
                        return Some(vec![ClientCommand::FetchTimeline {
                            agent_id: agent_id.to_string(),
                            direction: TimelineDirection::Tail,
                            cursor: None,
                            limit: Some(DEFAULT_TIMELINE_LIMIT),
                        }]);
                    }
                    return Some(Vec::new());
                }
                None => self.epoch = Some(ev_epoch.to_string()),
                Some(_) => {}
            }
        }

        if let Some(end_seq) = self.end_seq {
            if seq <= end_seq {
                return Some(Vec::new());
            }
            if seq > end_seq.saturating_add(1) {
                let cmd = if let Some(ep) = self.epoch.clone().or_else(|| epoch.map(str::to_owned))
                {
                    ClientCommand::FetchTimeline {
                        agent_id: agent_id.to_string(),
                        direction: TimelineDirection::After,
                        cursor: Some(TimelineCursor {
                            epoch: ep,
                            seq: end_seq,
                        }),
                        limit: Some(DEFAULT_TIMELINE_LIMIT),
                    }
                } else {
                    ClientCommand::FetchTimeline {
                        agent_id: agent_id.to_string(),
                        direction: TimelineDirection::Tail,
                        cursor: None,
                        limit: Some(DEFAULT_TIMELINE_LIMIT),
                    }
                };
                return Some(vec![cmd]);
            }
            self.end_seq = Some(seq);
        } else {
            self.start_seq = Some(seq);
            self.end_seq = Some(seq);
        }
        None
    }

    fn apply_stream_item(&mut self, item: TimelineItem, timestamp: String, seq: Option<u64>) {
        match item {
            TimelineItem::UserMessage {
                text,
                message_id,
                client_message_id,
            } => {
                self.flush_head();
                self.reconcile_or_push_user_message(
                    text,
                    message_id,
                    client_message_id,
                    timestamp,
                    seq,
                    seq,
                );
            }
            TimelineItem::AssistantMessage { text, message_id } => {
                if let Some(StreamingHead::AssistantMessage {
                    message_id: head_mid,
                    text: head_text,
                    seq_end,
                    ..
                }) = &mut self.head
                    && *head_mid == message_id
                {
                    head_text.push_str(&text);
                    if seq.is_some() {
                        *seq_end = seq;
                    }
                    return;
                }
                self.flush_head();
                self.head = Some(StreamingHead::AssistantMessage {
                    message_id,
                    text,
                    timestamp,
                    seq_start: seq,
                    seq_end: seq,
                });
            }
            TimelineItem::Reasoning { text } => {
                if let Some(StreamingHead::Reasoning {
                    text: head_text,
                    seq_end,
                    ..
                }) = &mut self.head
                {
                    head_text.push_str(&text);
                    if seq.is_some() {
                        *seq_end = seq;
                    }
                    return;
                }
                self.flush_head();
                self.head = Some(StreamingHead::Reasoning {
                    text,
                    timestamp,
                    seq_start: seq,
                    seq_end: seq,
                });
            }
            TimelineItem::ToolCall(call) => {
                self.flush_head();
                self.upsert_tool_call(call, timestamp, seq, seq);
            }
            TimelineItem::Todo { items } => {
                self.flush_head();
                self.upsert_todo(items, timestamp, seq, seq);
            }
            TimelineItem::Notification { level, message } => {
                self.flush_head();
                let id = self.make_row_id("notification", seq, None);
                self.tail.push(TimelineRow {
                    id,
                    timestamp,
                    seq_start: seq,
                    seq_end: seq,
                    kind: TimelineRowKind::Notification { level, message },
                });
            }
            TimelineItem::Compaction {
                status, trigger, ..
            } => {
                self.flush_head();
                let id = self.make_row_id("compaction", seq, None);
                self.tail.push(TimelineRow {
                    id,
                    timestamp,
                    seq_start: seq,
                    seq_end: seq,
                    kind: TimelineRowKind::Compaction { status, trigger },
                });
            }
        }
    }

    fn apply_entry_row(&mut self, entry: TimelineEntry) {
        let seq_start = Some(entry.seq_start);
        let seq_end = Some(entry.seq_end);
        let timestamp = entry.timestamp;
        match entry.item {
            TimelineItem::UserMessage {
                text,
                message_id,
                client_message_id,
            } => {
                self.reconcile_or_push_user_message(
                    text,
                    message_id,
                    client_message_id,
                    timestamp,
                    seq_start,
                    seq_end,
                );
            }
            TimelineItem::ToolCall(call) => {
                self.upsert_tool_call(call, timestamp, seq_start, seq_end);
            }
            TimelineItem::Todo { items } => {
                self.upsert_todo(items, timestamp, seq_start, seq_end);
            }
            other => {
                let row = self.item_to_row(other, timestamp, seq_start, seq_end);
                self.tail.push(row);
            }
        }
    }

    fn entry_to_row(&mut self, entry: TimelineEntry) -> TimelineRow {
        self.item_to_row(
            entry.item,
            entry.timestamp,
            Some(entry.seq_start),
            Some(entry.seq_end),
        )
    }

    fn item_to_row(
        &mut self,
        item: TimelineItem,
        timestamp: String,
        seq_start: Option<u64>,
        seq_end: Option<u64>,
    ) -> TimelineRow {
        match item {
            TimelineItem::UserMessage {
                text,
                message_id,
                client_message_id,
            } => {
                let corr = client_message_id.or(message_id);
                let id = corr.as_deref().map_or_else(
                    || self.make_row_id("user", seq_start, None),
                    |cmid| format!("user:cmid:{cmid}"),
                );
                TimelineRow {
                    id,
                    timestamp,
                    seq_start,
                    seq_end,
                    kind: TimelineRowKind::UserMessage {
                        text,
                        client_message_id: corr,
                        optimistic: false,
                    },
                }
            }
            TimelineItem::AssistantMessage { text, message_id } => {
                let id = self.make_row_id("assistant", seq_start, message_id.as_deref());
                TimelineRow {
                    id,
                    timestamp,
                    seq_start,
                    seq_end,
                    kind: TimelineRowKind::AssistantMessage { text, message_id },
                }
            }
            TimelineItem::Reasoning { text } => {
                let id = self.make_row_id("reasoning", seq_start, None);
                TimelineRow {
                    id,
                    timestamp,
                    seq_start,
                    seq_end,
                    kind: TimelineRowKind::Reasoning { text },
                }
            }
            TimelineItem::ToolCall(call) => TimelineRow {
                id: format!("tool:{}", call.call_id),
                timestamp,
                seq_start,
                seq_end,
                kind: TimelineRowKind::ToolCall {
                    call_id: call.call_id,
                    name: call.name,
                    status: tool_call_status_str(call.status).to_string(),
                    detail: call.detail,
                    error: call.error,
                },
            },
            TimelineItem::Todo { items } => TimelineRow {
                id: "todo:latest".to_string(),
                timestamp,
                seq_start,
                seq_end,
                kind: TimelineRowKind::Todo { items },
            },
            TimelineItem::Notification { level, message } => {
                let id = self.make_row_id("notification", seq_start, None);
                TimelineRow {
                    id,
                    timestamp,
                    seq_start,
                    seq_end,
                    kind: TimelineRowKind::Notification { level, message },
                }
            }
            TimelineItem::Compaction {
                status, trigger, ..
            } => {
                let id = self.make_row_id("compaction", seq_start, None);
                TimelineRow {
                    id,
                    timestamp,
                    seq_start,
                    seq_end,
                    kind: TimelineRowKind::Compaction { status, trigger },
                }
            }
        }
    }

    fn reconcile_or_push_user_message(
        &mut self,
        text: String,
        message_id: Option<String>,
        client_message_id: Option<String>,
        timestamp: String,
        seq_start: Option<u64>,
        seq_end: Option<u64>,
    ) {
        let id_match = self.tail.iter().position(|row| match &row.kind {
            TimelineRowKind::UserMessage {
                client_message_id: Some(cmid),
                ..
            } => {
                client_message_id.as_deref() == Some(cmid.as_str())
                    || message_id.as_deref() == Some(cmid.as_str())
            }
            _ => false,
        });
        // Live `agent_stream` echoes carry only the provider message id, so no correlation id
        // matches. Pair them with the oldest optimistic row carrying the same text (FIFO) instead
        // of leaving the prompt on screen twice.
        let text_match = id_match.or_else(|| {
            if client_message_id.is_some() {
                return None;
            }
            self.tail.iter().position(|row| {
                matches!(
                    &row.kind,
                    TimelineRowKind::UserMessage { text: existing, optimistic: true, .. }
                        if existing == &text
                )
            })
        });
        if let Some(index) = text_match {
            let existing = &mut self.tail[index];
            if let TimelineRowKind::UserMessage {
                text: existing_text,
                optimistic,
                ..
            } = &mut existing.kind
            {
                *existing_text = text;
                *optimistic = false;
            }
            existing.timestamp = timestamp;
            existing.seq_start = seq_start.or(existing.seq_start);
            existing.seq_end = seq_end.or(existing.seq_end);
            return;
        }

        let row = self.item_to_row(
            TimelineItem::UserMessage {
                text,
                message_id,
                client_message_id,
            },
            timestamp,
            seq_start,
            seq_end,
        );
        self.tail.push(row);
    }

    fn upsert_tool_call(
        &mut self,
        call: ToolCall,
        timestamp: String,
        seq_start: Option<u64>,
        seq_end: Option<u64>,
    ) {
        if let Some(existing) = self.tail.iter_mut().find(|row| {
            matches!(
                &row.kind,
                TimelineRowKind::ToolCall { call_id, .. } if call_id == &call.call_id
            )
        }) {
            if let TimelineRowKind::ToolCall {
                name,
                status,
                detail,
                error,
                ..
            } = &mut existing.kind
            {
                *name = call.name;
                *status = tool_call_status_str(call.status).to_string();
                *detail = call.detail;
                *error = call.error;
            }
            existing.timestamp = timestamp;
            existing.seq_end = seq_end.or(existing.seq_end);
            return;
        }

        let row = self.item_to_row(TimelineItem::ToolCall(call), timestamp, seq_start, seq_end);
        self.tail.push(row);
    }

    fn upsert_todo(
        &mut self,
        items: Vec<TodoItem>,
        timestamp: String,
        seq_start: Option<u64>,
        seq_end: Option<u64>,
    ) {
        if let Some(existing) = self
            .tail
            .iter_mut()
            .rev()
            .find(|row| matches!(row.kind, TimelineRowKind::Todo { .. }))
        {
            existing.kind = TimelineRowKind::Todo { items };
            existing.timestamp = timestamp;
            existing.seq_end = seq_end.or(existing.seq_end);
            return;
        }
        self.tail.push(TimelineRow {
            id: "todo:latest".to_string(),
            timestamp,
            seq_start,
            seq_end,
            kind: TimelineRowKind::Todo { items },
        });
    }

    fn has_user_message_id(&self, id: &str) -> bool {
        self.tail.iter().any(|row| {
            matches!(
                &row.kind,
                TimelineRowKind::UserMessage {
                    client_message_id: Some(existing),
                    ..
                } if existing == id
            )
        })
    }

    fn has_tool_call(&self, target_call_id: &str) -> bool {
        self.tail.iter().any(|row| {
            matches!(
                &row.kind,
                TimelineRowKind::ToolCall { call_id, .. } if call_id == target_call_id
            )
        })
    }

    fn make_row_id(&mut self, prefix: &str, seq: Option<u64>, extra: Option<&str>) -> String {
        let base = if let Some(s) = seq {
            format!("{prefix}:seq:{s}")
        } else if let Some(tag) = extra {
            format!("{prefix}:id:{tag}")
        } else {
            self.next_local_id = self.next_local_id.saturating_add(1);
            format!("{prefix}:local:{}", self.next_local_id)
        };
        if self.tail.iter().any(|row| row.id == base) {
            self.next_local_id = self.next_local_id.saturating_add(1);
            format!("{base}:{}", self.next_local_id)
        } else {
            base
        }
    }
}

const fn tool_call_status_str(status: ToolCallStatus) -> &'static str {
    match status {
        ToolCallStatus::Running => "running",
        ToolCallStatus::Completed => "completed",
        ToolCallStatus::Failed => "failed",
        ToolCallStatus::Canceled => "canceled",
    }
}
