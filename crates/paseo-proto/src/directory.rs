//! `directorySync`: the optional cursor the directory RPCs carry.
//!
//! The app keeps a replica of the agent and workspace directories and asks for the changes since
//! its cursor. This daemon keeps no delta log, so it answers a snapshot with `headSeq: 0` and no
//! removals, and the app replaces its replica from that snapshot.

use serde::{Deserialize, Serialize};

/// The `sync` field of `fetch_agents_request`, `fetch_workspaces_request` and
/// `project.list.request`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectorySyncRequest {
    /// The replica generation the client holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<String>,
    /// The last sequence the client has seen in that generation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_seq: Option<u64>,
}

/// The `sync` field of the three directory responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectorySyncMetadata {
    /// The generation the answer belongs to.
    pub generation: String,
    /// The sequence the answer reaches.
    pub head_seq: u64,
    /// Whether the answer is a whole snapshot or a delta.
    pub mode: DirectorySyncMode,
    /// Why the daemon answered a snapshot instead of a delta.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<DirectorySyncReason>,
    /// The entries the client must drop from its replica. Always written, even when empty.
    #[serde(default)]
    pub removals: Vec<DirectorySyncRemoval>,
}

/// How a directory answer relates to the client's cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectorySyncMode {
    /// The whole directory.
    Snapshot,
    /// The changes since the cursor.
    Changes,
}

/// Why a request that asked for changes got a snapshot instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectorySyncReason {
    /// The client sent no cursor.
    NoCursor,
    /// The daemon's replica generation changed.
    GenerationChanged,
    /// The cursor is older than what the daemon can serve.
    CursorExpired,
    /// The delta would be larger than one answer may be.
    ChangesTooLarge,
}

/// One entry the client must drop, of `DirectorySyncMetadata.removals`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectorySyncRemoval {
    /// The vanished entry's id.
    pub id: String,
    /// The sequence at which it vanished.
    pub seq: u64,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_empty_request_serializes_nothing() {
        let request = DirectorySyncRequest::default();
        assert_eq!(serde_json::to_value(&request).unwrap(), json!({}));
    }

    #[test]
    fn a_request_round_trips_with_generation_and_sequence() {
        let raw = json!({ "generation": "gen-1", "afterSeq": 42 });
        let request: DirectorySyncRequest = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(request.generation.as_deref(), Some("gen-1"));
        assert_eq!(request.after_seq, Some(42));
        assert_eq!(serde_json::to_value(&request).unwrap(), raw);
    }

    #[test]
    fn a_snapshot_metadata_round_trips_and_writes_its_removals() {
        let raw = json!({
            "generation": "gen-1",
            "headSeq": 0,
            "mode": "snapshot",
            "reason": "no_cursor",
            "removals": []
        });
        let metadata: DirectorySyncMetadata = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(metadata.mode, DirectorySyncMode::Snapshot);
        assert_eq!(metadata.reason, Some(DirectorySyncReason::NoCursor));
        assert_eq!(metadata.removals, Vec::new());
        assert_eq!(serde_json::to_value(&metadata).unwrap(), raw);
    }

    #[test]
    fn a_changes_metadata_with_removals_round_trips() {
        let raw = json!({
            "generation": "gen-2",
            "headSeq": 7,
            "mode": "changes",
            "removals": [{ "id": "agt_1", "seq": 6 }]
        });
        let metadata: DirectorySyncMetadata = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(metadata.mode, DirectorySyncMode::Changes);
        assert_eq!(metadata.reason, None);
        assert_eq!(metadata.removals[0].id, "agt_1");
        assert_eq!(metadata.removals[0].seq, 6);
        assert_eq!(serde_json::to_value(&metadata).unwrap(), raw);
    }

    #[test]
    fn every_reason_uses_its_snake_case_name() {
        for (reason, wire) in [
            (DirectorySyncReason::NoCursor, "no_cursor"),
            (DirectorySyncReason::GenerationChanged, "generation_changed"),
            (DirectorySyncReason::CursorExpired, "cursor_expired"),
            (DirectorySyncReason::ChangesTooLarge, "changes_too_large"),
        ] {
            assert_eq!(serde_json::to_value(reason).unwrap(), json!(wire));
        }
    }
}
