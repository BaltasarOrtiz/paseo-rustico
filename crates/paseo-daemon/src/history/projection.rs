//! Projection of source rows into timeline entries, and paging over them.
//!
//! Mirrors upstream's `timeline-projection.ts`: a tool call's start and result collapse into the
//! position of the start, contiguous assistant and reasoning chunks merge, and a page is chosen
//! by walking the projected entries or the source sequences they cover.

use std::collections::HashMap;

use paseo_proto::timeline::{
    Collapsed, SeqRange, TimelineDirection, TimelineEntry, TimelineItem, ToolCall,
};
use serde_json::Value;

use super::SourceRow;
use crate::state::SentMessage;

/// A conversation folded into the entries the app shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Projection {
    /// The entries, in display order.
    pub entries: Vec<TimelineEntry>,
    /// First source sequence held, 0 when empty.
    pub min_seq: u64,
    /// Last source sequence held, 0 when empty.
    pub max_seq: u64,
    /// The sequence the next row would take.
    pub next_seq: u64,
}

/// Which page of a projection to serve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageRequest {
    /// The direction to read from the cursor.
    pub direction: TimelineDirection,
    /// The source sequence the client holds, when paging.
    pub cursor_seq: Option<u64>,
    /// How many entries; 0 means all.
    pub limit: u64,
    /// Keep a turn whole at the page edges.
    pub whole_turns: bool,
}

/// One served page.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    /// The entries, in display order.
    pub entries: Vec<TimelineEntry>,
    /// Where the page starts, `None` when it is empty.
    pub start_seq: Option<u64>,
    /// Where the page ends, `None` when it is empty.
    pub end_seq: Option<u64>,
    /// Entries exist before the page.
    pub has_older: bool,
    /// Entries exist after the page.
    pub has_newer: bool,
}

impl Page {
    fn empty(has_older: bool, has_newer: bool) -> Self {
        Self {
            entries: Vec::new(),
            start_seq: None,
            end_seq: None,
            has_older,
            has_newer,
        }
    }
}

/// Folds source rows into entries.
///
/// Rows carry no turn id, so only adjacency and call ids decide what merges.
#[must_use]
pub fn project(provider: &str, rows: &[SourceRow]) -> Projection {
    let mut entries: Vec<TimelineEntry> = Vec::new();
    for row in rows {
        append(&mut entries, provider, row);
    }
    Projection {
        min_seq: entries.first().map_or(0, |entry| entry.seq_start),
        max_seq: rows.last().map_or(0, |row| row.seq),
        next_seq: rows.last().map_or(1, |row| row.seq + 1),
        entries,
    }
}

fn append(entries: &mut Vec<TimelineEntry>, provider: &str, row: &SourceRow) {
    if let TimelineItem::ToolCall(incoming) = &row.item {
        let existing = entries.iter_mut().find(|entry| {
            matches!(&entry.item, TimelineItem::ToolCall(call) if call.call_id == incoming.call_id)
        });
        if let Some(entry) = existing {
            merge_tool_call(entry, incoming, row);
            return;
        }
    }

    if let Some(last) = entries.last_mut() {
        if last.seq_end + 1 == row.seq && merge_chunk(last, row) {
            return;
        }
    }

    entries.push(TimelineEntry {
        provider: provider.to_string(),
        item: row.item.clone(),
        timestamp: row.timestamp.clone(),
        seq_start: row.seq,
        seq_end: row.seq,
        source_seq_ranges: vec![SeqRange {
            start_seq: row.seq,
            end_seq: row.seq,
        }],
        collapsed: Vec::new(),
    });
}

/// Folds a tool call's later row into the entry that holds its start.
fn merge_tool_call(entry: &mut TimelineEntry, incoming: &ToolCall, row: &SourceRow) {
    if let TimelineItem::ToolCall(existing) = &mut entry.item {
        // The result may know less than the start did; keep the richer detail.
        let incoming_is_unknown = incoming.detail.get("type") == Some(&Value::from("unknown"));
        let existing_is_unknown = existing.detail.get("type") == Some(&Value::from("unknown"));
        if !incoming_is_unknown || existing_is_unknown {
            existing.detail = incoming.detail.clone();
        }
        existing.name.clone_from(&incoming.name);
        existing.status = incoming.status;
        existing.error.clone_from(&incoming.error);
    }
    entry.timestamp.clone_from(&row.timestamp);
    cover(entry, row.seq);
    if !entry.collapsed.contains(&Collapsed::ToolLifecycle) {
        entry.collapsed.push(Collapsed::ToolLifecycle);
    }
}

/// Merges a contiguous assistant or reasoning chunk into the entry before it.
fn merge_chunk(last: &mut TimelineEntry, row: &SourceRow) -> bool {
    match (&mut last.item, &row.item) {
        (
            TimelineItem::AssistantMessage {
                text,
                message_id: last_id,
            },
            TimelineItem::AssistantMessage {
                text: more,
                message_id,
            },
        ) => {
            if message_id.is_some() && message_id != last_id {
                return false;
            }
            text.push_str(more);
            last.collapsed.push(Collapsed::AssistantMerge);
        }
        // `reasoning_merge` is only announced to clients that declared they understand it, and
        // this daemon never learns that, so the text merges and the marker is left out.
        (TimelineItem::Reasoning { text }, TimelineItem::Reasoning { text: more }) => {
            text.push_str(more);
        }
        _ => return false,
    }
    last.timestamp.clone_from(&row.timestamp);
    cover(last, row.seq);
    last.collapsed.dedup();
    true
}

/// Extends an entry to cover one more source sequence, joining adjacent ranges.
fn cover(entry: &mut TimelineEntry, seq: u64) {
    entry.seq_end = entry.seq_end.max(seq);
    match entry.source_seq_ranges.last_mut() {
        Some(range) if range.end_seq + 1 == seq => range.end_seq = seq,
        _ => entry.source_seq_ranges.push(SeqRange {
            start_seq: seq,
            end_seq: seq,
        }),
    }
}

impl Projection {
    /// Serves one page.
    #[must_use]
    pub fn page(&self, request: &PageRequest) -> Page {
        PageView {
            entries: &self.entries,
            excluded: &[],
            min_seq: self.min_seq,
            max_seq: self.max_seq,
        }
        .page(request)
    }

    /// Serves one page over only the entries matching `include`, without cloning the projection.
    ///
    /// Only the entries placed in the returned [`Page`] are cloned. `min_seq` and `max_seq` are
    /// derived from the matching entries so cursors and `has_older`/`has_newer` reflect the
    /// filtered view, while excluded entries' sequence ranges still bridge gaps in `After` paging.
    #[must_use]
    pub fn page_where(
        &self,
        request: &PageRequest,
        include: impl Fn(&TimelineEntry) -> bool,
    ) -> Page {
        let mut entries: Vec<&TimelineEntry> = Vec::new();
        let mut excluded: Vec<&TimelineEntry> = Vec::new();
        let track_excluded = request.direction == TimelineDirection::After;
        for entry in &self.entries {
            if include(entry) {
                entries.push(entry);
            } else if track_excluded {
                excluded.push(entry);
            }
        }
        let Some(first) = entries.first() else {
            return Page::empty(false, false);
        };
        let min_seq = first.seq_start;
        let max_seq = entries
            .iter()
            .map(|entry| entry.seq_end)
            .max()
            .unwrap_or(min_seq);
        PageView {
            entries: &entries,
            excluded: &excluded,
            min_seq,
            max_seq,
        }
        .page(request)
    }
}

trait EntryRef {
    fn as_entry(&self) -> &TimelineEntry;
}

impl EntryRef for TimelineEntry {
    fn as_entry(&self) -> &TimelineEntry {
        self
    }
}

impl EntryRef for &TimelineEntry {
    fn as_entry(&self) -> &TimelineEntry {
        self
    }
}

struct PageView<'a, E: EntryRef> {
    entries: &'a [E],
    excluded: &'a [&'a TimelineEntry],
    min_seq: u64,
    max_seq: u64,
}

impl<E: EntryRef> PageView<'_, E> {
    fn page(&self, request: &PageRequest) -> Page {
        if self.entries.is_empty() {
            return Page::empty(false, false);
        }
        match request.direction {
            TimelineDirection::Tail => self.tail(request),
            TimelineDirection::Before => self.before(request),
            TimelineDirection::After => self.after(request),
        }
    }

    fn slice(&self, start: usize, end: usize) -> Vec<TimelineEntry> {
        self.entries[start..end]
            .iter()
            .map(|entry| entry.as_entry().clone())
            .collect()
    }

    fn tail(&self, request: &PageRequest) -> Page {
        let len = self.entries.len();
        let requested = if request.limit == 0 {
            0
        } else {
            len.saturating_sub(to_index(request.limit))
        };
        let covered = self.span_start(requested);
        let start = if request.whole_turns {
            self.whole_turn_start(covered)
        } else {
            covered
        };
        Page {
            entries: self.slice(start, len),
            start_seq: Some(self.entries[start].as_entry().seq_start),
            end_seq: Some(self.max_seq),
            has_older: start > 0,
            has_newer: false,
        }
    }

    fn before(&self, request: &PageRequest) -> Page {
        let len = self.entries.len();
        let end_seq = request.cursor_seq.map_or(self.max_seq, |cursor| {
            self.max_seq.min(cursor.saturating_sub(1))
        });
        if end_seq < self.min_seq {
            return Page::empty(false, true);
        }
        let mut low = self
            .entries
            .partition_point(|entry| entry.as_entry().seq_start <= end_seq);
        if low == 0 {
            return Page::empty(false, true);
        }
        let requested = if request.limit == 0 {
            0
        } else {
            low.saturating_sub(to_index(request.limit))
        };
        let start = if request.whole_turns {
            self.whole_turn_start(requested)
        } else {
            requested
        };
        let mut selected_end = end_seq;
        if request.whole_turns {
            while low < len
                && continues(
                    self.entries[low - 1].as_entry(),
                    self.entries[low].as_entry(),
                )
            {
                low += 1;
            }
            selected_end = if low == len {
                self.max_seq
            } else {
                self.entries[low].as_entry().seq_start.saturating_sub(1)
            };
        }
        Page {
            entries: self.slice(start, low),
            start_seq: Some(self.entries[start].as_entry().seq_start),
            end_seq: Some(selected_end),
            has_older: start > 0,
            has_newer: selected_end < self.max_seq,
        }
    }

    fn after(&self, request: &PageRequest) -> Page {
        let start_seq = match request.cursor_seq {
            Some(cursor) => {
                let Some(next) = cursor.checked_add(1) else {
                    return Page::empty(false, false);
                };
                next.max(self.min_seq)
            }
            None => self.min_seq,
        };

        // An entry is news when any sequence it covers is at or past the cursor.
        let mut candidates: Vec<(u64, usize)> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                entry
                    .as_entry()
                    .source_seq_ranges
                    .iter()
                    .find(|range| range.end_seq >= start_seq)
                    .map(|range| (range.start_seq.max(start_seq), index))
            })
            .filter(|(first, _)| *first <= self.max_seq)
            .collect();
        candidates.sort_unstable();
        if request.limit != 0 {
            candidates.truncate(to_index(request.limit));
        }
        let mut selected: Vec<usize> = candidates.into_iter().map(|(_, index)| index).collect();
        selected.sort_unstable();
        if selected.is_empty() {
            return Page::empty(false, false);
        }

        // The page ends where the sequences it covers stop being contiguous, bridging any
        // excluded entries without advancing past the selected entries themselves.
        let selected_max = selected
            .iter()
            .map(|index| self.entries[*index].as_entry().seq_end)
            .max()
            .unwrap_or(self.max_seq)
            .min(self.max_seq);
        let mut ranges: Vec<SeqRange> = selected
            .iter()
            .flat_map(|index| {
                self.entries[*index]
                    .as_entry()
                    .source_seq_ranges
                    .iter()
                    .copied()
            })
            .chain(
                self.excluded
                    .iter()
                    .flat_map(|entry| entry.source_seq_ranges.iter().copied()),
            )
            .collect();
        ranges.sort_unstable_by_key(|range| range.start_seq);
        let mut reached: Option<u64> = None;
        for range in ranges {
            if range.end_seq < start_seq {
                continue;
            }
            if reached.is_some_and(|end| range.end_seq <= end) {
                continue;
            }
            let next_needed = reached.map_or(start_seq, |end| end.saturating_add(1));
            if range.start_seq > next_needed || range.start_seq > selected_max {
                break;
            }
            let capped = range.end_seq.min(selected_max);
            if capped >= start_seq {
                reached = Some(reached.map_or(capped, |end| end.max(capped)));
            }
        }
        let end_seq = reached;
        let start = end_seq.map(|_| start_seq);

        Page {
            entries: selected
                .iter()
                .map(|index| self.entries[*index].as_entry().clone())
                .collect(),
            start_seq: start,
            end_seq,
            has_older: start.is_some_and(|start| start > self.min_seq),
            has_newer: end_seq.is_some_and(|end| end < self.max_seq),
        }
    }

    /// The first entry of the span that holds `index`. A span is a run of entries whose source
    /// ranges overlap, so a page never starts in the middle of one.
    fn span_start(&self, index: usize) -> usize {
        let mut span_start = 0;
        let mut span_end = self.entries[0].as_entry().seq_end;
        for (position, entry) in self.entries.iter().enumerate().take(index + 1).skip(1) {
            let entry = entry.as_entry();
            if entry.seq_start > span_end {
                span_start = position;
                span_end = entry.seq_end;
            } else {
                span_end = span_end.max(entry.seq_end);
            }
        }
        span_start
    }

    /// Moves `start` back until the page opens on a turn's first entry.
    fn whole_turn_start(&self, mut start: usize) -> usize {
        loop {
            while start > 0
                && continues(
                    self.entries[start - 1].as_entry(),
                    self.entries[start].as_entry(),
                )
            {
                start -= 1;
            }
            let covered = self.span_start(start);
            if covered == start {
                return start;
            }
            start = covered;
        }
    }
}

/// Whether `next` belongs to the same turn as `previous`. Rows carry no turn id, so a turn runs
/// from one user message to the next.
fn continues(_previous: &TimelineEntry, next: &TimelineEntry) -> bool {
    !matches!(&next.item, TimelineItem::UserMessage { .. })
}

/// Puts the ids the callers gave their messages back on the user rows of `page`.
///
/// Claude Code writes the user row itself, without the id the caller gave this daemon, so the only
/// correlation left is the text and the order it arrived in: the n-th user row saying a text takes
/// the n-th stored id for it. The mapping is built from the whole projection, not from the page, so a
/// row carries the same id wherever it is served, and it is rebuilt on every call rather than
/// consumed, so a page fetched twice answers the same ids.
pub fn with_client_message_ids(projection: &Projection, page: &mut Page, sent: &[SentMessage]) {
    let ids = client_message_ids(&projection.entries, sent);
    for entry in &mut page.entries {
        let Some(id) = ids.get(&entry.seq_start) else {
            continue;
        };
        if let TimelineItem::UserMessage {
            client_message_id, ..
        } = &mut entry.item
        {
            client_message_id.get_or_insert_with(|| id.clone());
        }
    }
}

/// The caller's id for each user row of `entries`, by the row's first sequence.
///
/// Each stored id is used at most once.
fn client_message_ids(entries: &[TimelineEntry], sent: &[SentMessage]) -> HashMap<u64, String> {
    let mut used = vec![false; sent.len()];
    let mut ids = HashMap::new();
    for entry in entries {
        let TimelineItem::UserMessage { text, .. } = &entry.item else {
            continue;
        };
        let Some(index) = sent
            .iter()
            .enumerate()
            .find(|(index, message)| !used[*index] && &message.text == text)
            .map(|(index, _)| index)
        else {
            continue;
        };
        used[index] = true;
        ids.insert(entry.seq_start, sent[index].client_message_id.clone());
    }
    ids
}

fn to_index(limit: u64) -> usize {
    usize::try_from(limit).unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use paseo_proto::timeline::{Collapsed, SeqRange, ToolCall, ToolCallStatus};
    use serde_json::json;

    fn row(seq: u64, item: TimelineItem) -> SourceRow {
        SourceRow {
            seq,
            timestamp: format!("2026-11-25T00:00:{seq:02}Z"),
            item,
        }
    }

    fn user(text: &str) -> TimelineItem {
        TimelineItem::UserMessage {
            text: text.into(),
            message_id: None,
            client_message_id: None,
        }
    }

    fn said(text: &str, message_id: Option<&str>) -> TimelineItem {
        TimelineItem::AssistantMessage {
            text: text.into(),
            message_id: message_id.map(Into::into),
        }
    }

    fn thought(text: &str) -> TimelineItem {
        TimelineItem::Reasoning { text: text.into() }
    }

    fn notice(message: &str) -> TimelineItem {
        TimelineItem::Notification {
            level: "warning".into(),
            message: message.into(),
        }
    }

    fn not_notification(entry: &TimelineEntry) -> bool {
        !matches!(entry.item, TimelineItem::Notification { .. })
    }

    fn call(call_id: &str, status: ToolCallStatus, detail: serde_json::Value) -> TimelineItem {
        TimelineItem::ToolCall(ToolCall {
            call_id: call_id.into(),
            name: "Bash".into(),
            detail,
            status,
            error: None,
        })
    }

    fn rows(items: Vec<TimelineItem>) -> Vec<SourceRow> {
        items
            .into_iter()
            .enumerate()
            .map(|(index, item)| row(index as u64 + 1, item))
            .collect()
    }

    fn project_all(items: Vec<TimelineItem>) -> Projection {
        project("claude", &rows(items))
    }

    fn seqs(page: &Page) -> Vec<u64> {
        page.entries.iter().map(|entry| entry.seq_end).collect()
    }

    fn five() -> Projection {
        project_all(vec![
            user("1"),
            said("2", Some("m2")),
            user("3"),
            said("4", Some("m4")),
            user("5"),
        ])
    }

    fn request(direction: TimelineDirection, cursor: Option<u64>, limit: u64) -> PageRequest {
        PageRequest {
            direction,
            cursor_seq: cursor,
            limit,
            whole_turns: false,
        }
    }

    #[test]
    fn a_tool_calls_start_and_result_collapse_into_the_first_position() {
        let projection = project_all(vec![
            said("go", None),
            call(
                "t1",
                ToolCallStatus::Running,
                json!({ "type": "shell", "command": "ls" }),
            ),
            call(
                "t1",
                ToolCallStatus::Completed,
                json!({ "type": "shell", "command": "ls", "output": "a" }),
            ),
        ]);

        assert_eq!(projection.entries.len(), 2);
        let entry = &projection.entries[1];
        assert_eq!((entry.seq_start, entry.seq_end), (2, 3));
        assert_eq!(
            entry.source_seq_ranges,
            vec![SeqRange {
                start_seq: 2,
                end_seq: 3
            }]
        );
        assert_eq!(entry.collapsed, vec![Collapsed::ToolLifecycle]);
        assert_eq!(entry.timestamp, "2026-11-25T00:00:03Z");
        let TimelineItem::ToolCall(settled) = &entry.item else {
            panic!("entry = {entry:?}");
        };
        assert_eq!(settled.status, ToolCallStatus::Completed);
        assert_eq!(settled.detail["output"], "a");
    }

    #[test]
    fn parallel_calls_keep_their_own_position_and_split_source_ranges() {
        let running = |id: &str| call(id, ToolCallStatus::Running, json!({ "type": "unknown" }));
        let done = |id: &str| call(id, ToolCallStatus::Completed, json!({ "type": "unknown" }));
        let projection = project_all(vec![running("a"), running("b"), done("a"), done("b")]);

        assert_eq!(projection.entries.len(), 2);
        let first = &projection.entries[0];
        assert_eq!((first.seq_start, first.seq_end), (1, 3));
        assert_eq!(
            first.source_seq_ranges,
            vec![
                SeqRange {
                    start_seq: 1,
                    end_seq: 1
                },
                SeqRange {
                    start_seq: 3,
                    end_seq: 3
                }
            ]
        );
        let second = &projection.entries[1];
        assert_eq!((second.seq_start, second.seq_end), (2, 4));
    }

    #[test]
    fn a_settled_call_keeps_the_known_detail_when_the_result_only_knows_less() {
        let projection = project_all(vec![
            call(
                "t",
                ToolCallStatus::Running,
                json!({ "type": "shell", "command": "ls" }),
            ),
            call(
                "t",
                ToolCallStatus::Completed,
                json!({ "type": "unknown", "input": null, "output": null }),
            ),
        ]);

        let TimelineItem::ToolCall(merged) = &projection.entries[0].item else {
            panic!("entry = {:?}", projection.entries[0]);
        };
        assert_eq!(merged.detail["type"], "shell");
        assert_eq!(merged.status, ToolCallStatus::Completed);
    }

    #[test]
    fn contiguous_assistant_chunks_merge_unless_their_message_ids_differ() {
        let merged = project_all(vec![said("Hel", None), said("lo", None)]);
        assert_eq!(merged.entries.len(), 1);
        assert_eq!(merged.entries[0].item, said("Hello", None));
        assert_eq!(merged.entries[0].collapsed, vec![Collapsed::AssistantMerge]);
        assert_eq!(merged.entries[0].seq_end, 2);

        let kept = project_all(vec![said("a", Some("m1")), said("b", Some("m2"))]);
        assert_eq!(kept.entries.len(), 2);

        let split = project_all(vec![said("a", None), user("q"), said("b", None)]);
        assert_eq!(split.entries.len(), 3);
    }

    #[test]
    fn adjacent_reasoning_merges_without_announcing_a_merge_the_client_did_not_ask_for() {
        let projection = project_all(vec![thought("a"), thought("b")]);

        assert_eq!(projection.entries.len(), 1);
        assert_eq!(projection.entries[0].item, thought("ab"));
        assert_eq!(projection.entries[0].collapsed.len(), 0);
    }

    #[test]
    fn the_window_spans_the_flat_rows() {
        let projection = project_all(vec![user("a"), said("b", None)]);
        assert_eq!(
            (projection.min_seq, projection.max_seq, projection.next_seq),
            (1, 2, 3)
        );

        let empty = project_all(Vec::new());
        assert_eq!((empty.min_seq, empty.max_seq, empty.next_seq), (0, 0, 1));
    }

    #[test]
    fn tail_serves_the_newest_entries() {
        let page = five().page(&request(TimelineDirection::Tail, None, 2));

        assert_eq!(seqs(&page), vec![4, 5]);
        assert_eq!((page.start_seq, page.end_seq), (Some(4), Some(5)));
        assert!(page.has_older);
        assert!(!page.has_newer);
    }

    #[test]
    fn a_limit_of_zero_serves_everything() {
        let page = five().page(&request(TimelineDirection::Tail, None, 0));

        assert_eq!(seqs(&page), vec![1, 2, 3, 4, 5]);
        assert!(!page.has_older);
    }

    #[test]
    fn whole_turns_pull_the_tail_back_to_the_turns_first_message() {
        let projection = project_all(vec![
            user("q1"),
            said("a1", Some("m1")),
            call("t", ToolCallStatus::Completed, json!({ "type": "unknown" })),
            user("q2"),
            said("a2", Some("m2")),
        ]);

        let plain = projection.page(&request(TimelineDirection::Tail, None, 1));
        assert_eq!(seqs(&plain), vec![5]);

        let whole = projection.page(&PageRequest {
            whole_turns: true,
            ..request(TimelineDirection::Tail, None, 1)
        });
        assert_eq!(seqs(&whole), vec![4, 5]);
        assert!(whole.has_older);
    }

    #[test]
    fn a_tail_never_starts_inside_an_entry_that_covers_later_rows() {
        let running = |id: &str| call(id, ToolCallStatus::Running, json!({ "type": "unknown" }));
        let done = |id: &str| call(id, ToolCallStatus::Completed, json!({ "type": "unknown" }));
        let projection = project_all(vec![running("a"), running("b"), done("a"), done("b")]);

        let page = projection.page(&request(TimelineDirection::Tail, None, 1));

        assert_eq!(page.entries.len(), 2);
        assert_eq!(page.start_seq, Some(1));
    }

    #[test]
    fn before_serves_the_entries_older_than_the_cursor() {
        let page = five().page(&request(TimelineDirection::Before, Some(4), 2));

        assert_eq!(seqs(&page), vec![2, 3]);
        assert_eq!((page.start_seq, page.end_seq), (Some(2), Some(3)));
        assert!(page.has_older);
        assert!(page.has_newer);
    }

    #[test]
    fn before_the_first_entry_is_an_empty_page() {
        let page = five().page(&request(TimelineDirection::Before, Some(1), 2));

        assert_eq!(page.entries.len(), 0);
        assert_eq!((page.start_seq, page.end_seq), (None, None));
        assert!(!page.has_older);
        assert!(page.has_newer);
    }

    #[test]
    fn after_serves_the_entries_newer_than_the_cursor() {
        let page = five().page(&request(TimelineDirection::After, Some(2), 2));

        assert_eq!(seqs(&page), vec![3, 4]);
        assert_eq!((page.start_seq, page.end_seq), (Some(3), Some(4)));
        assert!(page.has_older);
        assert!(page.has_newer);
    }

    #[test]
    fn after_the_last_entry_the_client_is_current() {
        let page = five().page(&request(TimelineDirection::After, Some(5), 10));

        assert_eq!(page.entries.len(), 0);
        assert_eq!(page.end_seq, None);
        assert!(!page.has_newer);
    }

    #[test]
    fn after_picks_up_a_tool_result_that_settled_an_earlier_entry() {
        let running = call("a", ToolCallStatus::Running, json!({ "type": "unknown" }));
        let done = call("a", ToolCallStatus::Completed, json!({ "type": "unknown" }));
        let projection = project_all(vec![running, user("next"), done]);

        // The client holds rows 1 and 2; the result at 3 reaches back into entry 1.
        let page = projection.page(&request(TimelineDirection::After, Some(2), 10));

        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries[0].seq_start, 1);
        assert_eq!(page.end_seq, Some(3));
    }

    #[test]
    fn an_empty_timeline_has_nothing_before_or_after() {
        let empty = project_all(Vec::new());

        for direction in [
            TimelineDirection::Tail,
            TimelineDirection::Before,
            TimelineDirection::After,
        ] {
            let page = empty.page(&request(direction, None, 5));
            assert_eq!(page.entries.len(), 0);
            assert!(!page.has_older && !page.has_newer);
        }
    }

    #[test]
    fn page_where_accepting_all_matches_page_identically() {
        let running = |id: &str| call(id, ToolCallStatus::Running, json!({ "type": "unknown" }));
        let done = |id: &str| call(id, ToolCallStatus::Completed, json!({ "type": "unknown" }));
        let overlapping = project_all(vec![
            user("q1"),
            running("a"),
            running("b"),
            done("a"),
            done("b"),
            user("q2"),
            said("a2", Some("m2")),
        ]);

        for projection in [five(), overlapping] {
            for direction in [
                TimelineDirection::Tail,
                TimelineDirection::Before,
                TimelineDirection::After,
            ] {
                for cursor in [None, Some(1), Some(3), Some(5), Some(10)] {
                    for limit in [0, 1, 2, 10] {
                        for whole_turns in [false, true] {
                            let req = PageRequest {
                                direction,
                                cursor_seq: cursor,
                                limit,
                                whole_turns,
                            };
                            assert_eq!(
                                projection.page_where(&req, |_| true),
                                projection.page(&req),
                                "mismatch for {req:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn page_where_tail_and_whole_turns_skip_interleaved_and_edge_notifications() {
        let projection = project_all(vec![
            notice("leading"),
            user("q1"),
            notice("mid-1"),
            said("a1", Some("m1")),
            user("q2"),
            notice("mid-2"),
            said("a2", Some("m2")),
            notice("trailing"),
        ]);

        let tail =
            projection.page_where(&request(TimelineDirection::Tail, None, 1), not_notification);
        assert_eq!(seqs(&tail), vec![7]);
        assert_eq!((tail.start_seq, tail.end_seq), (Some(7), Some(7)));
        assert!(tail.has_older);
        assert!(!tail.has_newer);

        let whole = projection.page_where(
            &PageRequest {
                whole_turns: true,
                ..request(TimelineDirection::Tail, None, 1)
            },
            not_notification,
        );
        assert_eq!(seqs(&whole), vec![5, 7]);
        assert_eq!((whole.start_seq, whole.end_seq), (Some(5), Some(7)));
        assert!(whole.has_older);
        assert!(!whole.has_newer);

        let all =
            projection.page_where(&request(TimelineDirection::Tail, None, 0), not_notification);
        assert_eq!(seqs(&all), vec![2, 4, 5, 7]);
        assert_eq!((all.start_seq, all.end_seq), (Some(2), Some(7)));
        assert!(!all.has_older);
        assert!(!all.has_newer);
    }

    #[test]
    fn page_where_before_handles_leading_interleaved_and_trailing_notifications() {
        let projection = project_all(vec![
            notice("leading"),
            user("q1"),
            notice("mid"),
            said("a1", Some("m1")),
            user("q2"),
            notice("trailing"),
        ]);

        for whole_turns in [false, true] {
            let empty = projection.page_where(
                &PageRequest {
                    whole_turns,
                    ..request(TimelineDirection::Before, Some(2), 5)
                },
                not_notification,
            );
            assert_eq!(empty.entries.len(), 0);
            assert_eq!((empty.start_seq, empty.end_seq), (None, None));
            assert!(!empty.has_older);
            assert!(empty.has_newer);
        }

        let turn = projection.page_where(
            &PageRequest {
                whole_turns: true,
                ..request(TimelineDirection::Before, Some(5), 1)
            },
            not_notification,
        );
        assert_eq!(seqs(&turn), vec![2, 4]);
        assert_eq!((turn.start_seq, turn.end_seq), (Some(2), Some(4)));
        assert!(!turn.has_older);
        assert!(turn.has_newer);

        let before_trailing = projection.page_where(
            &request(TimelineDirection::Before, Some(6), 10),
            not_notification,
        );
        assert_eq!(seqs(&before_trailing), vec![2, 4, 5]);
        assert_eq!(
            (before_trailing.start_seq, before_trailing.end_seq),
            (Some(2), Some(5))
        );
        assert!(!before_trailing.has_older);
        assert!(!before_trailing.has_newer);
    }

    #[test]
    fn page_where_after_bridges_hidden_notifications_without_losing_cursors() {
        let projection = project_all(vec![
            notice("leading"),
            user("q1"),
            notice("mid"),
            said("a1", Some("m1")),
            user("q2"),
            notice("trailing"),
        ]);

        let first = projection.page_where(
            &request(TimelineDirection::After, None, 1),
            not_notification,
        );
        assert_eq!(seqs(&first), vec![2]);
        assert_eq!((first.start_seq, first.end_seq), (Some(2), Some(2)));
        assert!(!first.has_older);
        assert!(first.has_newer);

        let second = projection.page_where(
            &request(TimelineDirection::After, first.end_seq, 1),
            not_notification,
        );
        assert_eq!(seqs(&second), vec![4]);
        assert_eq!((second.start_seq, second.end_seq), (Some(3), Some(4)));
        assert!(second.has_older);
        assert!(second.has_newer);

        let third = projection.page_where(
            &request(TimelineDirection::After, second.end_seq, 1),
            not_notification,
        );
        assert_eq!(seqs(&third), vec![5]);
        assert_eq!((third.start_seq, third.end_seq), (Some(5), Some(5)));
        assert!(third.has_older);
        assert!(!third.has_newer);

        let current = projection.page_where(
            &request(TimelineDirection::After, third.end_seq, 10),
            not_notification,
        );
        assert_eq!(current.entries.len(), 0);
        assert_eq!((current.start_seq, current.end_seq), (None, None));
        assert!(!current.has_older && !current.has_newer);
    }

    #[test]
    fn page_where_after_with_parallel_tool_calls_and_hidden_notification() {
        let running = |id: &str| call(id, ToolCallStatus::Running, json!({ "type": "unknown" }));
        let done = |id: &str| call(id, ToolCallStatus::Completed, json!({ "type": "unknown" }));
        let projection = project_all(vec![
            running("a"),
            notice("mid"),
            running("b"),
            done("a"),
            done("b"),
        ]);

        let step1 = projection.page_where(
            &request(TimelineDirection::After, Some(1), 1),
            not_notification,
        );
        assert_eq!(step1.entries.len(), 1);
        assert_eq!(step1.entries[0].seq_start, 3);
        assert_eq!((step1.start_seq, step1.end_seq), (Some(2), Some(3)));
        assert!(step1.has_older);
        assert!(step1.has_newer);

        let step2 = projection.page_where(
            &request(TimelineDirection::After, step1.end_seq, 1),
            not_notification,
        );
        assert_eq!(step2.entries.len(), 1);
        assert_eq!(step2.entries[0].seq_start, 1);
        assert_eq!((step2.start_seq, step2.end_seq), (Some(4), Some(4)));
        assert!(step2.has_older);
        assert!(step2.has_newer);

        let step3 = projection.page_where(
            &request(TimelineDirection::After, step2.end_seq, 1),
            not_notification,
        );
        assert_eq!(step3.entries.len(), 1);
        assert_eq!(step3.entries[0].seq_start, 3);
        assert_eq!((step3.start_seq, step3.end_seq), (Some(5), Some(5)));
        assert!(step3.has_older);
        assert!(!step3.has_newer);
    }

    #[test]
    fn page_where_all_filtered_out_returns_empty_without_underflow() {
        let projection = project_all(vec![notice("one"), notice("two")]);

        for direction in [
            TimelineDirection::Tail,
            TimelineDirection::Before,
            TimelineDirection::After,
        ] {
            for cursor in [None, Some(0), Some(1), Some(2), Some(5)] {
                for whole_turns in [false, true] {
                    let page = projection.page_where(
                        &PageRequest {
                            direction,
                            cursor_seq: cursor,
                            limit: 5,
                            whole_turns,
                        },
                        not_notification,
                    );
                    assert_eq!(page.entries.len(), 0);
                    assert_eq!((page.start_seq, page.end_seq), (None, None));
                    assert!(!page.has_older && !page.has_newer);
                }
            }
        }
    }
}
