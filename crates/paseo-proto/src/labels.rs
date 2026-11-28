//! The workspace label list.
//!
//! Only the read is modelled. Assigning, renaming and deleting labels are not served, so the catalog
//! never changes while the daemon runs and its sync sequence never advances.

use serde::{Deserialize, Serialize};

/// The ten colors a label may have (`workspace-labels.ts`).
pub const LABEL_COLORS: [&str; 10] = [
    "violet", "sky", "emerald", "orange", "pink", "indigo", "teal", "red", "amber", "blue",
];

/// `workspace.label.list.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceLabelListRequest {
    /// Correlates the response.
    pub request_id: String,
    /// Present when the client wants to be told about changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscribe: Option<LabelSubscribe>,
}

/// The `subscribe` option of a label list request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LabelSubscribe {
    /// The id the client wants the stream to carry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
}

/// One entry of the catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelDefinition {
    /// The label's name.
    pub name: String,
    /// One of [`LABEL_COLORS`].
    pub color: String,
}

/// How a client keeps its copy of the catalog in step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LabelSync {
    /// `snapshot` here: the answer is the whole catalog.
    pub mode: String,
    /// Names one run of the sequence.
    pub generation: String,
    /// The newest change number the answer includes.
    pub head_seq: u64,
    /// Labels removed since the cursor; always empty for a snapshot.
    pub removals: Vec<LabelRemoval>,
}

/// A label that was removed, and when.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelRemoval {
    /// The label's name.
    pub name: String,
    /// The change number of the removal.
    pub seq: u64,
}

/// `workspace.label.list.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceLabelListResponse {
    /// The response body.
    pub payload: WorkspaceLabelListPayload,
}

/// The body of a `workspace.label.list.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceLabelListPayload {
    /// Echo of the request id.
    pub request_id: String,
    /// Echoed (or generated) when the request subscribed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
    /// The catalog.
    pub labels: Vec<LabelDefinition>,
    /// How to keep it current.
    pub sync: LabelSync,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_response_omits_an_absent_subscription_id() {
        let response = WorkspaceLabelListResponse {
            payload: WorkspaceLabelListPayload {
                request_id: "r".into(),
                subscription_id: None,
                labels: vec![LabelDefinition {
                    name: "a".into(),
                    color: "red".into(),
                }],
                sync: LabelSync {
                    mode: "snapshot".into(),
                    generation: "g".into(),
                    head_seq: 0,
                    removals: vec![],
                },
            },
        };
        assert_eq!(
            serde_json::to_value(&response).unwrap(),
            json!({ "payload": {
                "requestId": "r",
                "labels": [{ "name": "a", "color": "red" }],
                "sync": { "mode": "snapshot", "generation": "g", "headSeq": 0, "removals": [] }
            }})
        );
    }

    #[test]
    fn a_bare_subscribe_object_is_accepted() {
        let request: WorkspaceLabelListRequest =
            serde_json::from_value(json!({ "requestId": "r", "subscribe": {} })).unwrap();
        assert_eq!(request.subscribe, Some(LabelSubscribe::default()));
    }
}
