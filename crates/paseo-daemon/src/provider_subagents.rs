//! The provider-owned subagents this daemon is observing.
//!
//! Upstream keeps them in memory, one descriptor per (parent agent, child id), and folds partial
//! upserts into the stored value: an omitted field preserves what is there and an explicit null
//! clears it (`provider-subagents/store.ts:69-132`). Each child also keeps a timeline of its own,
//! in the same store and with the same lifetime as the descriptor (`store.ts:78-90`). Nothing is
//! persisted; the provider rebuilds them.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use paseo_proto::provider_subagents::{
    ProviderSubagentDescriptor, ProviderSubagentStatus, ProviderSubagentTimelinePayload,
    ProviderSubagentTimelineRequest, ProviderSubagentTimelineRow, ProviderSubagentUpdatePayload,
};
use paseo_proto::timeline::{
    TimelineCursor, TimelineDirection, TimelineEntry, TimelineItem, TimelineWindow,
};

use crate::history::projection::{project, PageRequest};
use crate::history::SourceRow;

/// How many rows a tail or before read serves when the request names no limit
/// (`session.ts:9126`); an after read serves everything past its cursor.
const DEFAULT_LIMIT: u64 = 200;

/// One change a provider reports about its children
/// (`provider-subagents/store.ts:26-45`).
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A child appeared, or one of its fields changed.
    Upsert(Upsert),
    /// A child emitted one row of its own conversation
    /// (`provider-subagents/store.ts:47-52`).
    Timeline {
        /// The child's provider id.
        id: String,
        /// The row.
        item: TimelineItem,
        /// When it happened. Defaults to now.
        timestamp: Option<String>,
    },
    /// A child is gone.
    Remove {
        /// The child's provider id.
        id: String,
    },
}

/// The descriptor fields a provider may rewrite.
///
/// An absent field means the provider said nothing about it, so the stored value stands; an
/// explicit null inside the option means it cleared the field (`provider-subagents/store.ts:69-76`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Upsert {
    /// The child's provider id. Required.
    pub id: String,
    /// Its display name.
    pub title: Option<Option<String>>,
    /// Its task.
    pub description: Option<Option<String>>,
    /// Where it stands. An omitted status never reverts a finished child.
    pub status: Option<ProviderSubagentStatus>,
    /// The tool call the client pairs it with.
    pub tool_call_id: Option<Option<String>>,
    /// The directory it works in.
    pub cwd: Option<Option<String>>,
    /// Provider-owned display text.
    pub subtitle: Option<Option<String>>,
    /// Its own provider parent, when it is not the Paseo agent itself.
    pub parent_subagent_id: Option<Option<String>>,
    /// When the provider saw the change. Defaults to now.
    pub timestamp: Option<String>,
}

/// One child's own conversation, which upstream keeps beside its descriptor
/// (`agent-timeline-store.ts:18-25`).
struct ChildTimeline {
    /// The provider that owns the child, which every projection names.
    provider: String,
    /// Identifies this load of the conversation. A cursor from another one is stale.
    epoch: String,
    /// The sequence the next row takes, 1-based like an agent's source rows.
    next_seq: u64,
    /// The rows, in the order the provider emitted them.
    rows: Vec<SourceRow>,
}

impl ChildTimeline {
    /// An empty conversation with a fresh epoch.
    fn new(provider: &str) -> Self {
        Self {
            provider: provider.to_string(),
            epoch: uuid::Uuid::new_v4().to_string(),
            next_seq: 1,
            rows: Vec::new(),
        }
    }
}

/// The descriptors, keyed by parent agent and child id, and their conversations.
#[derive(Default)]
pub struct ProviderSubagents {
    inner: Mutex<HashMap<String, ProviderSubagentDescriptor>>,
    timelines: Mutex<HashMap<String, ChildTimeline>>,
    /// The order each child was first seen in, so a same-second `createdAt` keeps spawn order.
    order: Mutex<HashMap<String, u64>>,
    /// The next value `order` hands out.
    next_order: AtomicU64,
}

impl ProviderSubagents {
    /// Folds one change in, returning the update the sockets should hear.
    pub fn apply(
        &self,
        parent_agent_id: &str,
        provider: &str,
        event: Event,
    ) -> Option<ProviderSubagentUpdatePayload> {
        match event {
            Event::Remove { id } => {
                let stored = key(parent_agent_id, &id);
                let removed = self
                    .inner
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&stored);
                // The conversation and the creation order go with the descriptor
                // (`store.ts:85-90`).
                self.timelines
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&stored);
                self.order
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&stored);
                removed?;
                Some(ProviderSubagentUpdatePayload::Remove {
                    subscription_id: None,
                    parent_agent_id: parent_agent_id.to_string(),
                    subagent_id: id,
                })
            }
            Event::Upsert(upsert) => {
                let stored = key(parent_agent_id, &upsert.id);
                let descriptor = {
                    let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
                    let descriptor = fold(&inner, parent_agent_id, provider, upsert);
                    inner.insert(stored.clone(), descriptor.clone());
                    descriptor
                };
                self.remember_order(&stored);
                self.ensure_timeline(&stored, provider);
                Some(ProviderSubagentUpdatePayload::Upsert {
                    subscription_id: None,
                    subagent: Box::new(descriptor),
                })
            }
            Event::Timeline {
                id,
                item,
                timestamp,
            } => {
                let timestamp = timestamp.unwrap_or_else(crate::state::now_rfc3339);
                let (epoch, seq) = {
                    let mut timelines = self
                        .timelines
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    let child = timelines
                        .entry(key(parent_agent_id, &id))
                        .or_insert_with(|| ChildTimeline::new(provider));
                    let seq = child.next_seq;
                    child.next_seq += 1;
                    child.rows.push(SourceRow {
                        seq,
                        timestamp: timestamp.clone(),
                        item: item.clone(),
                    });
                    (child.epoch.clone(), seq)
                };
                Some(ProviderSubagentUpdatePayload::Timeline {
                    subscription_id: None,
                    parent_agent_id: parent_agent_id.to_string(),
                    subagent_id: id,
                    provider: provider.to_string(),
                    item,
                    timestamp,
                    seq,
                    epoch,
                })
            }
        }
    }

    /// Forgets every child of one parent, answering one `remove` per child in list order
    /// (`store.ts:156-165`).
    pub fn delete_parent(&self, parent_agent_id: &str) -> Vec<ProviderSubagentUpdatePayload> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let mut timelines = self
            .timelines
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut order = self.order.lock().unwrap_or_else(PoisonError::into_inner);
        // List order first, so the removes come out the way the sockets saw the children.
        let children = sorted_children(&inner, &order, parent_agent_id);
        // A conversation can exist without a descriptor (a row that arrived first), so the
        // parent's whole key prefix goes, not only the listed children.
        let prefix = key(parent_agent_id, "");
        inner.retain(|stored, _| !stored.starts_with(&prefix));
        timelines.retain(|stored, _| !stored.starts_with(&prefix));
        order.retain(|stored, _| !stored.starts_with(&prefix));
        children
            .into_iter()
            .map(|child| ProviderSubagentUpdatePayload::Remove {
                subscription_id: None,
                parent_agent_id: parent_agent_id.to_string(),
                subagent_id: child.id,
            })
            .collect()
    }

    /// Remembers the position a child was first seen at, so two children created in the same
    /// second still list in spawn order.
    fn remember_order(&self, key: &str) {
        let mut order = self.order.lock().unwrap_or_else(PoisonError::into_inner);
        order
            .entry(key.to_string())
            .or_insert_with(|| self.next_order.fetch_add(1, Ordering::Relaxed));
    }

    /// Gives one child a conversation of its own, the way upstream initializes it on the first
    /// event it sees (`provider-subagents/store.ts:78-83`).
    fn ensure_timeline(&self, key: &str, provider: &str) {
        self.timelines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(key.to_string())
            .or_insert_with(|| ChildTimeline::new(provider));
    }

    /// The stored descriptor of one child, when this daemon has seen it.
    fn descriptor(
        &self,
        parent_agent_id: &str,
        subagent_id: &str,
    ) -> Option<ProviderSubagentDescriptor> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key(parent_agent_id, subagent_id))
            .cloned()
    }

    /// Answers one `timeline.get` with a page of one child's own conversation.
    ///
    /// The page is the same projected one an agent timeline serves, so the window, the cursors and
    /// the stale-cursor reset mean exactly what they mean there (`agent-timeline-store.ts:113-151`).
    #[must_use]
    pub fn timeline_page(
        &self,
        request: &ProviderSubagentTimelineRequest,
    ) -> ProviderSubagentTimelinePayload {
        let direction = request.direction.unwrap_or(if request.cursor.is_some() {
            TimelineDirection::After
        } else {
            TimelineDirection::Tail
        });
        let Some(descriptor) = self.descriptor(&request.parent_agent_id, &request.subagent_id)
        else {
            return not_found(request, direction);
        };
        let limit = request.limit.map_or_else(
            || {
                if direction == TimelineDirection::After {
                    0
                } else {
                    DEFAULT_LIMIT
                }
            },
            u64::from,
        );
        let (projection, epoch) = {
            let mut timelines = self
                .timelines
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let child = timelines
                .entry(key(&request.parent_agent_id, &request.subagent_id))
                .or_insert_with(|| ChildTimeline::new(&descriptor.provider));
            (project(&child.provider, &child.rows), child.epoch.clone())
        };

        let stale_cursor = request
            .cursor
            .as_ref()
            .is_some_and(|cursor| cursor.epoch != epoch);
        // A cursor older than the oldest row still held cannot be continued from.
        let gap = !stale_cursor
            && direction == TimelineDirection::After
            && request
                .cursor
                .as_ref()
                .is_some_and(|cursor| cursor.seq + 1 < projection.min_seq);
        let reset = stale_cursor || gap;
        let page = projection.page(&PageRequest {
            // A reset serves the newest page, whatever was asked for.
            direction: if reset {
                TimelineDirection::Tail
            } else {
                direction
            },
            cursor_seq: request
                .cursor
                .as_ref()
                .filter(|_| !reset)
                .map(|cursor| cursor.seq),
            limit,
            whole_turns: false,
        });
        let cursor_at = |seq: Option<u64>| {
            seq.map(|seq| TimelineCursor {
                epoch: epoch.clone(),
                seq,
            })
        };
        ProviderSubagentTimelinePayload {
            request_id: request.request_id.clone(),
            parent_agent_id: request.parent_agent_id.clone(),
            subagent_id: request.subagent_id.clone(),
            provider: Some(descriptor.provider),
            direction,
            epoch: epoch.clone(),
            projection: Some("projected".to_string()),
            start_cursor: cursor_at(page.start_seq),
            end_cursor: cursor_at(page.end_seq),
            reset,
            stale_cursor,
            gap,
            window: TimelineWindow {
                min_seq: projection.min_seq,
                max_seq: projection.max_seq,
                next_seq: projection.next_seq,
            },
            has_older: page.has_older,
            has_newer: page.has_newer,
            rows: page.entries.into_iter().map(row).collect(),
            error: None,
        }
    }

    /// The children of one agent, oldest first.
    ///
    /// `createdAt` is a whole second, so two children created together fall back to the order
    /// they were first seen in and only then to their ids.
    #[must_use]
    pub fn list(&self, parent_agent_id: &str) -> Vec<ProviderSubagentDescriptor> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let order = self.order.lock().unwrap_or_else(PoisonError::into_inner);
        sorted_children(&inner, &order, parent_agent_id)
    }
}

/// The children of one parent, sorted the way `list` serves them.
fn sorted_children(
    inner: &HashMap<String, ProviderSubagentDescriptor>,
    order: &HashMap<String, u64>,
    parent_agent_id: &str,
) -> Vec<ProviderSubagentDescriptor> {
    let mut rows: Vec<ProviderSubagentDescriptor> = inner
        .values()
        .filter(|row| row.parent_agent_id == parent_agent_id)
        .cloned()
        .collect();
    rows.sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| {
                seen_at(order, parent_agent_id, &left.id).cmp(&seen_at(
                    order,
                    parent_agent_id,
                    &right.id,
                ))
            })
            .then_with(|| left.id.cmp(&right.id))
    });
    rows
}

/// Folds one upsert onto whatever is stored (@@provider-subagents/store.ts:101-120@@).
fn fold(
    inner: &HashMap<String, ProviderSubagentDescriptor>,
    parent_agent_id: &str,
    provider: &str,
    upsert: Upsert,
) -> ProviderSubagentDescriptor {
    let previous = inner.get(&key(parent_agent_id, &upsert.id));
    let timestamp = upsert.timestamp.unwrap_or_else(crate::state::now_rfc3339);
    ProviderSubagentDescriptor {
        id: upsert.id,
        parent_agent_id: parent_agent_id.to_string(),
        parent_subagent_id: sticky(
            upsert.parent_subagent_id,
            previous.and_then(|row| row.parent_subagent_id.clone()),
        ),
        provider: provider.to_string(),
        title: sticky(upsert.title, previous.and_then(|row| row.title.clone())),
        description: sticky(
            upsert.description,
            previous.and_then(|row| row.description.clone()),
        ),
        status: upsert
            .status
            .or(previous.map(|row| row.status))
            .unwrap_or(ProviderSubagentStatus::Running),
        created_at: previous.map_or_else(|| timestamp.clone(), |row| row.created_at.clone()),
        updated_at: timestamp,
        tool_call_id: sticky(
            upsert.tool_call_id,
            previous.and_then(|row| row.tool_call_id.clone()),
        ),
        cwd: sticky(upsert.cwd, previous.and_then(|row| row.cwd.clone())),
        subtitle: sticky(
            upsert.subtitle,
            previous.and_then(|row| row.subtitle.clone()),
        ),
    }
}

/// A field the provider omitted keeps its stored value; an explicit null clears it.
///
/// The three states are the provider contract itself, so the nested option is the point rather than
/// an oversight.
#[allow(clippy::option_option)]
fn sticky(next: Option<Option<String>>, previous: Option<String>) -> Option<String> {
    next.unwrap_or(previous)
}

/// The answer upstream gives for a child this daemon never saw (`session.ts:9168-9184`).
fn not_found(
    request: &ProviderSubagentTimelineRequest,
    direction: TimelineDirection,
) -> ProviderSubagentTimelinePayload {
    ProviderSubagentTimelinePayload {
        request_id: request.request_id.clone(),
        parent_agent_id: request.parent_agent_id.clone(),
        subagent_id: request.subagent_id.clone(),
        provider: None,
        direction,
        epoch: String::new(),
        projection: None,
        start_cursor: None,
        end_cursor: None,
        reset: false,
        stale_cursor: false,
        gap: false,
        window: TimelineWindow {
            min_seq: 0,
            max_seq: 0,
            next_seq: 0,
        },
        has_older: false,
        has_newer: false,
        rows: Vec::new(),
        error: Some("Provider subagent not found".to_string()),
    }
}

/// One projected entry as the subagent pane reads it.
///
/// The row names the entry's own sequences and nothing else: `provider` and the collapse markers
/// belong to the agent family, not this one (`messages.ts:5378-5392`).
fn row(entry: TimelineEntry) -> ProviderSubagentTimelineRow {
    ProviderSubagentTimelineRow {
        item: entry.item,
        timestamp: entry.timestamp,
        seq: entry.seq_end,
        seq_start: Some(entry.seq_start),
        seq_end: Some(entry.seq_end),
        source_seq_ranges: Some(entry.source_seq_ranges),
    }
}

/// The stored key of one child.
fn key(parent_agent_id: &str, id: &str) -> String {
    format!("{parent_agent_id}\u{0}{id}")
}

/// The position one child was first seen at, for a child the order map somehow misses.
fn seen_at(order: &HashMap<String, u64>, parent_agent_id: &str, id: &str) -> u64 {
    order
        .get(&key(parent_agent_id, id))
        .copied()
        .unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use paseo_proto::timeline::{TimelineCursor, TimelineDirection, TimelineItem, TimelineWindow};

    fn upsert(id: &str) -> Upsert {
        Upsert {
            id: id.to_string(),
            ..Upsert::default()
        }
    }

    fn stored(update: Option<ProviderSubagentUpdatePayload>) -> ProviderSubagentDescriptor {
        match update {
            Some(ProviderSubagentUpdatePayload::Upsert { subagent, .. }) => *subagent,
            other => panic!("expected an upsert, got {other:?}"),
        }
    }

    #[test]
    fn a_first_upsert_fills_the_whole_descriptor() {
        let store = ProviderSubagents::default();
        let row = stored(store.apply(
            "agt_1",
            "codex",
            Event::Upsert(Upsert {
                title: Some(Some("Research".into())),
                tool_call_id: Some(Some("call-1".into())),
                timestamp: Some("2026-01-02T03:04:05Z".into()),
                ..upsert("child-1")
            }),
        ));
        assert_eq!(row.id, "child-1");
        assert_eq!(row.parent_agent_id, "agt_1");
        assert_eq!(row.provider, "codex");
        assert_eq!(row.title.as_deref(), Some("Research"));
        assert_eq!(row.tool_call_id.as_deref(), Some("call-1"));
        assert_eq!(row.status, ProviderSubagentStatus::Running);
        assert_eq!(row.created_at, "2026-01-02T03:04:05Z");
        assert_eq!(row.updated_at, "2026-01-02T03:04:05Z");
        assert_eq!(row.description, None);
    }

    #[test]
    fn an_omitted_field_keeps_its_value_and_an_explicit_null_clears_it() {
        let store = ProviderSubagents::default();
        store.apply(
            "agt_1",
            "codex",
            Event::Upsert(Upsert {
                title: Some(Some("Research".into())),
                ..upsert("child-1")
            }),
        );
        let kept = stored(store.apply("agt_1", "codex", Event::Upsert(upsert("child-1"))));
        assert_eq!(kept.title.as_deref(), Some("Research"));
        let cleared = stored(store.apply(
            "agt_1",
            "codex",
            Event::Upsert(Upsert {
                title: Some(None),
                ..upsert("child-1")
            }),
        ));
        assert_eq!(cleared.title, None);
    }

    #[test]
    fn a_status_never_reverts_a_finished_child() {
        let store = ProviderSubagents::default();
        store.apply(
            "agt_1",
            "codex",
            Event::Upsert(Upsert {
                status: Some(ProviderSubagentStatus::Completed),
                ..upsert("child-1")
            }),
        );
        let row = stored(store.apply("agt_1", "codex", Event::Upsert(upsert("child-1"))));
        assert_eq!(row.status, ProviderSubagentStatus::Completed);
    }

    #[test]
    fn the_creation_time_is_the_first_upsert() {
        let store = ProviderSubagents::default();
        store.apply(
            "agt_1",
            "codex",
            Event::Upsert(Upsert {
                timestamp: Some("2026-01-02T03:04:05Z".into()),
                ..upsert("child-1")
            }),
        );
        let row = stored(store.apply(
            "agt_1",
            "codex",
            Event::Upsert(Upsert {
                timestamp: Some("2026-01-02T03:04:09Z".into()),
                ..upsert("child-1")
            }),
        ));
        assert_eq!(row.created_at, "2026-01-02T03:04:05Z");
        assert_eq!(row.updated_at, "2026-01-02T03:04:09Z");
    }

    #[test]
    fn the_list_is_one_parent_sorted_by_creation() {
        let store = ProviderSubagents::default();
        for (id, at) in [("b", "2026-01-02T03:04:06Z"), ("a", "2026-01-02T03:04:05Z")] {
            store.apply(
                "agt_1",
                "codex",
                Event::Upsert(Upsert {
                    timestamp: Some(at.to_string()),
                    ..upsert(id)
                }),
            );
        }
        store.apply("agt_2", "codex", Event::Upsert(upsert("other")));
        let ids: Vec<String> = store.list("agt_1").into_iter().map(|row| row.id).collect();
        assert_eq!(ids, vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn a_same_second_upsert_keeps_the_order_it_was_first_seen_in() {
        let store = ProviderSubagents::default();
        // Both carry the same rounded timestamp, so only the spawn order can break the tie.
        for id in ["child-z", "child-a"] {
            store.apply(
                "agt_1",
                "codex",
                Event::Upsert(Upsert {
                    timestamp: Some("2026-01-02T03:04:05Z".into()),
                    ..upsert(id)
                }),
            );
        }
        let ids: Vec<String> = store.list("agt_1").into_iter().map(|row| row.id).collect();
        assert_eq!(ids, vec!["child-z".to_string(), "child-a".to_string()]);
    }

    #[test]
    fn removing_a_child_reports_it_once() {
        let store = ProviderSubagents::default();
        store.apply("agt_1", "codex", Event::Upsert(upsert("child-1")));
        assert!(matches!(
            store.apply(
                "agt_1",
                "codex",
                Event::Remove {
                    id: "child-1".into()
                }
            ),
            Some(ProviderSubagentUpdatePayload::Remove { .. })
        ));
        assert_eq!(store.list("agt_1").len(), 0);
        assert_eq!(
            store.apply(
                "agt_1",
                "codex",
                Event::Remove {
                    id: "child-1".into()
                }
            ),
            None
        );
    }

    #[test]
    fn deleting_a_parent_clears_only_its_children_and_reports_each_in_list_order() {
        let store = ProviderSubagents::default();
        for id in ["child-b", "child-a"] {
            store.apply("agt_1", "codex", Event::Upsert(upsert(id)));
            store.apply(
                "agt_1",
                "codex",
                Event::Timeline {
                    id: id.into(),
                    item: TimelineItem::AssistantMessage {
                        text: id.into(),
                        message_id: Some(format!("m-{id}")),
                    },
                    timestamp: None,
                },
            );
        }
        store.apply("agt_2", "codex", Event::Upsert(upsert("child-z")));
        let expected: Vec<String> = store.list("agt_1").into_iter().map(|row| row.id).collect();
        assert_eq!(expected.len(), 2);

        let removed = store.delete_parent("agt_1");
        let reported: Vec<String> = removed
            .iter()
            .map(|payload| match payload {
                ProviderSubagentUpdatePayload::Remove {
                    parent_agent_id,
                    subagent_id,
                    ..
                } => {
                    assert_eq!(parent_agent_id, "agt_1");
                    subagent_id.clone()
                }
                other => panic!("expected a remove, got {other:?}"),
            })
            .collect();
        assert_eq!(reported, expected);

        assert_eq!(store.list("agt_1").len(), 0);
        let keep = key("agt_2", "child-z");
        let only = |map_keys: Vec<String>| map_keys == vec![keep.clone()];
        let timelines = store.timelines.lock().unwrap();
        assert!(only(timelines.keys().cloned().collect()), "timelines");
        let order = store.order.lock().unwrap();
        assert!(only(order.keys().cloned().collect()), "order");
        drop((timelines, order));
        assert_eq!(store.list("agt_2").len(), 1);

        assert_eq!(store.delete_parent("agt_1").len(), 0);
    }

    /// One assistant row. Its own message id keeps the projection from merging neighbours, the
    /// way a provider's own item ids do.
    fn said(text: &str, message_id: &str) -> TimelineItem {
        TimelineItem::AssistantMessage {
            text: text.to_string(),
            message_id: Some(message_id.to_string()),
        }
    }

    #[derive(Debug)]
    struct Emitted {
        provider: String,
        timestamp: String,
        seq: u64,
        epoch: String,
    }

    fn emitted(update: Option<ProviderSubagentUpdatePayload>) -> Emitted {
        match update {
            Some(ProviderSubagentUpdatePayload::Timeline {
                provider,
                timestamp,
                seq,
                epoch,
                ..
            }) => Emitted {
                provider,
                timestamp,
                seq,
                epoch,
            },
            other => panic!("expected a timeline update, got {other:?}"),
        }
    }

    fn append(store: &ProviderSubagents, text: &str, at: &str) -> Emitted {
        let message_id = format!("m-{text}");
        emitted(store.apply(
            "agt_1",
            "codex",
            Event::Timeline {
                id: "child-1".into(),
                item: said(text, &message_id),
                timestamp: Some(at.to_string()),
            },
        ))
    }

    /// A store holding one child with three rows, at sequences 1 to 3.
    fn seeded() -> ProviderSubagents {
        let store = ProviderSubagents::default();
        store.apply("agt_1", "codex", Event::Upsert(upsert("child-1")));
        for text in ["one", "two", "three"] {
            append(&store, text, "2026-01-02T03:04:05Z");
        }
        store
    }

    fn page(
        direction: Option<TimelineDirection>,
        cursor: Option<TimelineCursor>,
        limit: Option<u32>,
    ) -> ProviderSubagentTimelineRequest {
        ProviderSubagentTimelineRequest {
            parent_agent_id: "agt_1".into(),
            subagent_id: "child-1".into(),
            request_id: "r".into(),
            direction,
            cursor,
            limit,
        }
    }

    fn texts(payload: &ProviderSubagentTimelinePayload) -> Vec<String> {
        payload
            .rows
            .iter()
            .map(|row| match &row.item {
                TimelineItem::AssistantMessage { text, .. } => text.clone(),
                other => panic!("expected an assistant row, got {other:?}"),
            })
            .collect()
    }

    fn seqs(payload: &ProviderSubagentTimelinePayload) -> Vec<u64> {
        payload.rows.iter().map(|row| row.seq).collect()
    }

    #[test]
    fn two_rows_of_one_child_are_sequenced_in_one_epoch() {
        let store = ProviderSubagents::default();
        store.apply("agt_1", "codex", Event::Upsert(upsert("child-1")));

        let first = append(&store, "one", "2026-01-02T03:04:05Z");
        let second = append(&store, "two", "2026-01-02T03:04:06Z");

        assert_eq!((first.seq, second.seq), (1, 2));
        assert_eq!(first.epoch, second.epoch);
        assert_eq!(
            (first.provider.as_str(), second.provider.as_str()),
            ("codex", "codex")
        );
        assert_eq!(second.timestamp, "2026-01-02T03:04:06Z");
    }

    #[test]
    fn the_tail_serves_every_row_oldest_first() {
        let store = seeded();
        let payload = store.timeline_page(&page(Some(TimelineDirection::Tail), None, Some(0)));

        assert_eq!(texts(&payload), vec!["one", "two", "three"]);
        assert_eq!(seqs(&payload), vec![1, 2, 3]);
        assert_eq!(payload.rows.len(), 3, "distinct rows stay distinct");
        assert!(!payload.has_older);
        assert!(!payload.has_newer);
        assert_eq!(
            payload.window,
            TimelineWindow {
                min_seq: 1,
                max_seq: 3,
                next_seq: 4
            }
        );
        assert_eq!(payload.provider.as_deref(), Some("codex"));
        assert_eq!(payload.projection.as_deref(), Some("projected"));
        assert_eq!(payload.error, None);
        let epoch = payload.epoch;
        assert_eq!(
            payload.start_cursor,
            Some(TimelineCursor {
                epoch: epoch.clone(),
                seq: 1
            })
        );
        assert_eq!(payload.end_cursor, Some(TimelineCursor { epoch, seq: 3 }));
        assert_eq!(payload.rows[0].seq_start, Some(1));
        assert_eq!(payload.rows[0].seq_end, Some(1));
    }

    #[test]
    fn before_and_after_read_from_their_cursor() {
        let store = seeded();
        let epoch = store
            .timeline_page(&page(Some(TimelineDirection::Tail), None, Some(0)))
            .epoch;

        let before = store.timeline_page(&page(
            Some(TimelineDirection::Before),
            Some(TimelineCursor {
                epoch: epoch.clone(),
                seq: 3,
            }),
            Some(1),
        ));
        assert_eq!(seqs(&before), vec![2]);
        assert!(before.has_older, "rows 1 exists before the page");
        assert!(before.has_newer, "row 3 exists after the page");

        let after = store.timeline_page(&page(
            Some(TimelineDirection::After),
            Some(TimelineCursor { epoch, seq: 1 }),
            Some(0),
        ));
        assert_eq!(seqs(&after), vec![2, 3]);
        assert!(after.has_older, "row 1 exists before the page");
        assert!(!after.has_newer);
    }

    #[test]
    fn an_unknown_child_answers_an_error_and_no_rows() {
        let payload = ProviderSubagents::default().timeline_page(&page(
            Some(TimelineDirection::Tail),
            None,
            None,
        ));

        assert_eq!(payload.rows, Vec::new());
        assert_eq!(
            payload.error.as_deref(),
            Some("Provider subagent not found")
        );
        assert_eq!(payload.provider, None);
        assert_eq!(payload.epoch, "");
        assert_eq!(
            payload.window,
            TimelineWindow {
                min_seq: 0,
                max_seq: 0,
                next_seq: 0
            }
        );
        assert!(!payload.reset);
        assert!(!payload.stale_cursor);
        assert!(!payload.gap);
    }

    #[test]
    fn a_cursor_from_another_epoch_resets_to_the_tail() {
        let store = seeded();
        let payload = store.timeline_page(&page(
            Some(TimelineDirection::After),
            Some(TimelineCursor {
                epoch: "another-load".into(),
                seq: 1,
            }),
            Some(0),
        ));

        assert!(payload.stale_cursor);
        assert!(payload.reset);
        assert_eq!(seqs(&payload), vec![1, 2, 3]);
        assert!(!payload.has_older);
    }

    #[test]
    fn removing_a_child_drops_its_rows() {
        let store = seeded();
        store.apply(
            "agt_1",
            "codex",
            Event::Remove {
                id: "child-1".into(),
            },
        );

        let payload = store.timeline_page(&page(Some(TimelineDirection::Tail), None, None));
        assert_eq!(payload.rows, Vec::new());
        assert_eq!(
            payload.error.as_deref(),
            Some("Provider subagent not found")
        );
    }
}
