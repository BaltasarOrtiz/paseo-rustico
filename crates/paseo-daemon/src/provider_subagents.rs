//! The provider-owned subagents this daemon is observing.
//!
//! Upstream keeps them in memory, one descriptor per (parent agent, child id), and folds partial
//! upserts into the stored value: an omitted field preserves what is there and an explicit null
//! clears it (`provider-subagents/store.ts:69-132`). Nothing is persisted; the provider rebuilds
//! them.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use paseo_proto::provider_subagents::{
    ProviderSubagentDescriptor, ProviderSubagentStatus, ProviderSubagentUpdatePayload,
};

/// One change a provider reports about its children
/// (`provider-subagents/store.ts:26-45`).
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A child appeared, or one of its fields changed.
    Upsert(Upsert),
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

/// The descriptors, keyed by parent agent and child id.
#[derive(Default)]
pub struct ProviderSubagents {
    inner: Mutex<HashMap<String, ProviderSubagentDescriptor>>,
}

impl ProviderSubagents {
    /// Folds one change in, returning the update the sockets should hear.
    pub fn apply(
        &self,
        parent_agent_id: &str,
        provider: &str,
        event: Event,
    ) -> Option<ProviderSubagentUpdatePayload> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            Event::Remove { id } => {
                inner.remove(&key(parent_agent_id, &id))?;
                Some(ProviderSubagentUpdatePayload::Remove {
                    subscription_id: None,
                    parent_agent_id: parent_agent_id.to_string(),
                    subagent_id: id,
                })
            }
            Event::Upsert(upsert) => {
                let descriptor = fold(&inner, parent_agent_id, provider, upsert);
                inner.insert(key(parent_agent_id, &descriptor.id), descriptor.clone());
                Some(ProviderSubagentUpdatePayload::Upsert {
                    subscription_id: None,
                    subagent: Box::new(descriptor),
                })
            }
        }
    }

    /// The children of one agent, oldest first.
    #[must_use]
    pub fn list(&self, parent_agent_id: &str) -> Vec<ProviderSubagentDescriptor> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let mut rows: Vec<ProviderSubagentDescriptor> = inner
            .values()
            .filter(|row| row.parent_agent_id == parent_agent_id)
            .cloned()
            .collect();
        rows.sort_by(|left, right| {
            left.created_at
                .cmp(&right.created_at)
                .then_with(|| left.id.cmp(&right.id))
        });
        rows
    }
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

/// The stored key of one child.
fn key(parent_agent_id: &str, id: &str) -> String {
    format!("{parent_agent_id}\u{0}{id}")
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
