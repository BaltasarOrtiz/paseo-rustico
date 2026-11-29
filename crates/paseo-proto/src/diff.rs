//! The modern diff subscription: `diff.subscribe.request` and its answer.
//!
//! The answer carries no files. The patch follows as binary frames addressed by `slot`
//! ([`crate::diff_frame`]), which is why a subscription has a slot at all. The error enum here is the
//! diff family's own, `DiffErrorSchema` upstream, and not the four-code enum the legacy
//! `subscribe_checkout_diff_request` payloads carry.

use serde::{Deserialize, Serialize};

use crate::diff_frame::DiffErrorCode;

/// One side of a comparison.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum DiffEndpoint {
    /// A commit, branch or tag.
    Rev {
        /// The ref, as the client wrote it.
        rev: String,
    },
    /// The index.
    Index,
    /// The working tree.
    Worktree,
    /// Nothing at all: the empty tree.
    Empty,
}

/// `diff.subscribe.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffSubscribeRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The workspace directory.
    pub cwd: String,
    /// The old side.
    pub base: DiffEndpoint,
    /// The new side.
    pub head: DiffEndpoint,
    /// Compare from the merge base of the two sides instead of from the base itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_base: Option<bool>,
    /// Ignore whitespace changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ignore_whitespace: Option<bool>,
    /// Ask for highlight runs. Accepted and ignored: this daemon does not highlight.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highlight: Option<bool>,
}

/// `diff.unsubscribe.request`. It carries no request id, so nothing answers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffUnsubscribeRequest {
    /// The subscription to release.
    pub subscription_id: String,
}

/// An error that stops a diff subscription.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffError {
    /// The code.
    pub code: DiffErrorCode,
    /// The message.
    pub message: String,
}

/// `diff.subscribe.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffSubscribeResponse {
    /// The answer body.
    pub payload: DiffSubscribePayload,
}

/// The body of a `diff.subscribe.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffSubscribePayload {
    /// Echo of the request id.
    pub request_id: String,
    /// The stream's id, empty when the request was refused.
    pub subscription_id: String,
    /// The slot the frames will carry, `0` when the request was refused.
    pub slot: u8,
    /// Why the request was refused. The key is always written: the schema wants `null`.
    pub error: Option<DiffError>,
}

impl DiffSubscribeResponse {
    /// A subscription that started.
    #[must_use]
    pub fn started(request_id: &str, subscription_id: String, slot: u8) -> Self {
        Self {
            payload: DiffSubscribePayload {
                request_id: request_id.to_string(),
                subscription_id,
                slot,
                error: None,
            },
        }
    }

    /// A request that cannot start: no id, slot `0`, and the reason.
    #[must_use]
    pub fn refused(request_id: &str, code: DiffErrorCode, message: impl Into<String>) -> Self {
        Self {
            payload: DiffSubscribePayload {
                request_id: request_id.to_string(),
                subscription_id: String::new(),
                slot: 0,
                error: Some(DiffError {
                    code,
                    message: message.into(),
                }),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_four_endpoints_use_the_wire_names() {
        let endpoints: Vec<DiffEndpoint> = serde_json::from_value(json!([
            { "kind": "rev", "rev": "main" },
            { "kind": "index" },
            { "kind": "worktree" },
            { "kind": "empty" }
        ]))
        .unwrap();
        assert_eq!(
            endpoints,
            vec![
                DiffEndpoint::Rev { rev: "main".into() },
                DiffEndpoint::Index,
                DiffEndpoint::Worktree,
                DiffEndpoint::Empty
            ]
        );
    }

    #[test]
    fn a_request_reads_its_optional_flags() {
        let request: DiffSubscribeRequest = serde_json::from_value(json!({
            "requestId": "r", "cwd": "c",
            "base": { "kind": "rev", "rev": "HEAD" }, "head": { "kind": "worktree" },
            "mergeBase": true, "highlight": false
        }))
        .unwrap();
        assert_eq!(request.merge_base, Some(true));
        assert_eq!(request.ignore_whitespace, None);
        assert_eq!(request.highlight, Some(false));
    }

    #[test]
    fn a_started_answer_writes_a_null_error() {
        assert_eq!(
            serde_json::to_value(DiffSubscribeResponse::started("r", "diff-1".into(), 4)).unwrap(),
            json!({ "payload": { "requestId": "r", "subscriptionId": "diff-1", "slot": 4, "error": null } })
        );
    }

    #[test]
    fn a_refused_answer_has_no_id_and_slot_zero() {
        assert_eq!(
            serde_json::to_value(DiffSubscribeResponse::refused(
                "r",
                DiffErrorCode::RefNotFound,
                "no such ref"
            ))
            .unwrap(),
            json!({ "payload": { "requestId": "r", "subscriptionId": "", "slot": 0,
                "error": { "code": "REF_NOT_FOUND", "message": "no such ref" } } })
        );
    }
}
