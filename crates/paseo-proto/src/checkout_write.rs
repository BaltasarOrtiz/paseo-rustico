//! The git writes the app can ask for: commit, merge, pull, push, branch switching and discarding.
//!
//! Seven request families and their answers. Requests carry their fields at the root; answers nest
//! them under `payload`, the same shape `checkout_status_response` uses. A failure travels in the
//! payload's own `error` with the shared checkout vocabulary, never as an `rpc_error`, and `error` is
//! always written so a successful answer says `null`.

use serde::{Deserialize, Serialize};

use crate::checkout::CheckoutError;

/// `checkout_commit_request`.
///
/// A missing or blank `message` commits the daemon's own `"Update files"`: this daemon never calls a
/// model to write one. `addAll` defaults to staging everything first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutCommitRequest {
    /// The anchored workspace directory.
    pub cwd: String,
    /// The commit message, `None` for `"Update files"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// Whether to stage every change first, `None` meaning yes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub add_all: Option<bool>,
    /// Correlates the answer.
    pub request_id: String,
}

/// How a merge brings the branch in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MergeStrategy {
    /// A merge commit.
    Merge,
    /// One squashed commit.
    Squash,
}

/// `checkout_merge_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutMergeRequest {
    /// The anchored workspace directory.
    pub cwd: String,
    /// The base to merge the current branch into, `None` for the workspace's own base branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    /// The merge style, `None` for a merge commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy: Option<MergeStrategy>,
    /// Whether a dirty tree is refused before anything runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_clean_target: Option<bool>,
    /// Correlates the answer.
    pub request_id: String,
}

/// `checkout_merge_from_base_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutMergeFromBaseRequest {
    /// The anchored workspace directory.
    pub cwd: String,
    /// The base whose branch to merge in, `None` for the workspace's own base branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    /// Whether a dirty tree is refused before anything runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_clean_target: Option<bool>,
    /// Correlates the answer.
    pub request_id: String,
}

/// `checkout_pull_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutPullRequest {
    /// The anchored workspace directory.
    pub cwd: String,
    /// Correlates the answer.
    pub request_id: String,
}

/// `checkout_push_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutPushRequest {
    /// The anchored workspace directory.
    pub cwd: String,
    /// Correlates the answer.
    pub request_id: String,
}

/// `checkout_switch_branch_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutSwitchBranchRequest {
    /// The anchored workspace directory.
    pub cwd: String,
    /// The branch to check out, local or remote-tracking.
    pub branch: String,
    /// Correlates the answer.
    pub request_id: String,
}

/// `checkout.discard_changes.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutDiscardChangesRequest {
    /// The anchored workspace directory.
    pub cwd: String,
    /// The working-tree paths to restore, each relative to `cwd`.
    pub paths: Vec<String>,
    /// Correlates the answer.
    pub request_id: String,
}

/// `checkout_commit_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutCommitResponse {
    /// The answer body.
    pub payload: CheckoutCommitResponsePayload,
}

/// The body of a `checkout_commit_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutCommitResponsePayload {
    /// Echo of the request's `cwd`.
    pub cwd: String,
    /// Whether the commit happened.
    pub success: bool,
    /// Why it did not, `null` on success.
    pub error: Option<CheckoutError>,
    /// Echo of the request id.
    pub request_id: String,
}

/// `checkout_merge_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutMergeResponse {
    /// The answer body.
    pub payload: CheckoutMergeResponsePayload,
}

/// The body of a `checkout_merge_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutMergeResponsePayload {
    /// Echo of the request's `cwd`.
    pub cwd: String,
    /// Whether the merge happened.
    pub success: bool,
    /// Why it did not, `MERGE_CONFLICT` when the merge left conflicts.
    pub error: Option<CheckoutError>,
    /// Echo of the request id.
    pub request_id: String,
}

/// `checkout_merge_from_base_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutMergeFromBaseResponse {
    /// The answer body.
    pub payload: CheckoutMergeFromBaseResponsePayload,
}

/// The body of a `checkout_merge_from_base_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutMergeFromBaseResponsePayload {
    /// Echo of the request's `cwd`.
    pub cwd: String,
    /// Whether the merge happened.
    pub success: bool,
    /// Why it did not, `MERGE_CONFLICT` when the merge left conflicts.
    pub error: Option<CheckoutError>,
    /// Echo of the request id.
    pub request_id: String,
}

/// `checkout_pull_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutPullResponse {
    /// The answer body.
    pub payload: CheckoutPullResponsePayload,
}

/// The body of a `checkout_pull_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutPullResponsePayload {
    /// Echo of the request's `cwd`.
    pub cwd: String,
    /// Whether the pull happened.
    pub success: bool,
    /// Why it did not; a conflicted pull is aborted and reported as `UNKNOWN`.
    pub error: Option<CheckoutError>,
    /// Echo of the request id.
    pub request_id: String,
}

/// `checkout_push_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutPushResponse {
    /// The answer body.
    pub payload: CheckoutPushResponsePayload,
}

/// The body of a `checkout_push_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutPushResponsePayload {
    /// Echo of the request's `cwd`.
    pub cwd: String,
    /// Whether the push happened.
    pub success: bool,
    /// Why it did not.
    pub error: Option<CheckoutError>,
    /// Echo of the request id.
    pub request_id: String,
}

/// `checkout.discard_changes.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutDiscardChangesResponse {
    /// The answer body.
    pub payload: CheckoutDiscardChangesResponsePayload,
}

/// The body of a `checkout.discard_changes.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutDiscardChangesResponsePayload {
    /// Echo of the request's `cwd`.
    pub cwd: String,
    /// Whether every path was restored.
    pub success: bool,
    /// Why it was not, `null` on success.
    pub error: Option<CheckoutError>,
    /// Echo of the request id.
    pub request_id: String,
}

/// Where the branch the client asked for came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BranchSource {
    /// A local branch was checked out.
    Local,
    /// A remote-tracking branch was checked out as a new local branch.
    Remote,
}

/// `checkout_switch_branch_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutSwitchBranchResponse {
    /// The answer body.
    pub payload: CheckoutSwitchBranchResponsePayload,
}

/// The body of a `checkout_switch_branch_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckoutSwitchBranchResponsePayload {
    /// Echo of the request's `cwd`.
    pub cwd: String,
    /// Whether the switch happened.
    pub success: bool,
    /// The branch that is current after the answer.
    pub branch: String,
    /// Where it came from, absent when there was nothing to switch to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<BranchSource>,
    /// Why it did not happen.
    pub error: Option<CheckoutError>,
    /// Echo of the request id.
    pub request_id: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkout::CheckoutErrorCode;
    use crate::session::SessionMessage;
    use serde_json::{json, Value};

    /// One request case: the id it answers, and its exact upstream JSON.
    fn request_cases() -> Vec<(&'static str, Value)> {
        vec![
            (
                "commit-1",
                json!({ "type": "checkout_commit_request", "cwd": "H:/ws", "requestId": "commit-1" }),
            ),
            (
                "commit-2",
                json!({
                    "type": "checkout_commit_request",
                    "cwd": "H:/ws",
                    "message": "feat: stage the change",
                    "addAll": false,
                    "requestId": "commit-2"
                }),
            ),
            (
                "merge-1",
                json!({ "type": "checkout_merge_request", "cwd": "H:/ws", "requestId": "merge-1" }),
            ),
            (
                "merge-2",
                json!({
                    "type": "checkout_merge_request",
                    "cwd": "H:/ws",
                    "baseRef": "main",
                    "strategy": "squash",
                    "requireCleanTarget": true,
                    "requestId": "merge-2"
                }),
            ),
            (
                "merge-3",
                json!({
                    "type": "checkout_merge_request",
                    "cwd": "H:/ws",
                    "strategy": "merge",
                    "requestId": "merge-3"
                }),
            ),
            (
                "merge-base-1",
                json!({
                    "type": "checkout_merge_from_base_request",
                    "cwd": "H:/ws",
                    "requestId": "merge-base-1"
                }),
            ),
            (
                "merge-base-2",
                json!({
                    "type": "checkout_merge_from_base_request",
                    "cwd": "H:/ws",
                    "baseRef": "origin/main",
                    "requireCleanTarget": false,
                    "requestId": "merge-base-2"
                }),
            ),
            (
                "pull-1",
                json!({ "type": "checkout_pull_request", "cwd": "H:/ws", "requestId": "pull-1" }),
            ),
            (
                "push-1",
                json!({ "type": "checkout_push_request", "cwd": "H:/ws", "requestId": "push-1" }),
            ),
            (
                "switch-1",
                json!({
                    "type": "checkout_switch_branch_request",
                    "cwd": "H:/ws",
                    "branch": "feat/x",
                    "requestId": "switch-1"
                }),
            ),
            (
                "discard-1",
                json!({
                    "type": "checkout.discard_changes.request",
                    "cwd": "H:/ws",
                    "paths": ["a.txt", "b/c.txt"],
                    "requestId": "discard-1"
                }),
            ),
        ]
    }

    /// Serializes one answer, asserting nothing sits beside its `payload`.
    fn payload_of<T: serde::Serialize>(response: &T) -> Value {
        let value = serde_json::to_value(response).unwrap();
        assert!(value.get("payload").is_some(), "the answer has no payload");
        for key in ["cwd", "success", "branch", "error", "requestId"] {
            assert!(value.get(key).is_none(), "{key} leaked to the answer root");
        }
        value["payload"].clone()
    }

    #[test]
    fn every_request_round_trips_from_its_upstream_json() {
        for (request_id, value) in request_cases() {
            let message = SessionMessage::from_value(value.clone()).unwrap();
            assert!(
                matches!(message, SessionMessage::Known(_)),
                "{} fell through to Unrecognized",
                value["type"]
            );
            assert_eq!(message.message_type(), value["type"].as_str().unwrap());
            assert!(message.is_request(), "{} is not a request", value["type"]);
            assert_eq!(message.request_id(), Some(request_id));
            assert_eq!(serde_json::to_value(&message).unwrap(), value);
        }
    }

    #[test]
    fn the_requests_read_their_optionals_and_omit_them_when_absent() {
        let bare: CheckoutCommitRequest =
            serde_json::from_value(json!({ "cwd": "H:/ws", "requestId": "c-1" })).unwrap();
        assert_eq!(bare.message, None);
        assert_eq!(bare.add_all, None);

        let full: CheckoutCommitRequest = serde_json::from_value(json!({
            "cwd": "H:/ws",
            "message": " feat: x ",
            "addAll": true,
            "requestId": "c-1"
        }))
        .unwrap();
        assert_eq!(full.message.as_deref(), Some(" feat: x "));
        assert_eq!(full.add_all, Some(true));

        let squash: CheckoutMergeRequest = serde_json::from_value(json!({
            "cwd": "H:/ws",
            "strategy": "squash",
            "requestId": "m-1"
        }))
        .unwrap();
        assert_eq!(squash.strategy, Some(MergeStrategy::Squash));
        assert_eq!(squash.base_ref, None);
        assert_eq!(squash.require_clean_target, None);

        let merge: CheckoutMergeRequest = serde_json::from_value(json!({
            "cwd": "H:/ws",
            "baseRef": "main",
            "strategy": "merge",
            "requireCleanTarget": true,
            "requestId": "m-2"
        }))
        .unwrap();
        assert_eq!(merge.strategy, Some(MergeStrategy::Merge));
        assert_eq!(merge.base_ref.as_deref(), Some("main"));
        assert_eq!(merge.require_clean_target, Some(true));

        let from_base: CheckoutMergeFromBaseRequest = serde_json::from_value(json!({
            "cwd": "H:/ws",
            "baseRef": "origin/main",
            "requireCleanTarget": false,
            "requestId": "mb-1"
        }))
        .unwrap();
        assert_eq!(from_base.base_ref.as_deref(), Some("origin/main"));
        assert_eq!(from_base.require_clean_target, Some(false));

        let switch: CheckoutSwitchBranchRequest = serde_json::from_value(json!({
            "cwd": "H:/ws",
            "branch": "feat/x",
            "requestId": "s-1"
        }))
        .unwrap();
        assert_eq!(switch.branch, "feat/x");

        let discard: CheckoutDiscardChangesRequest = serde_json::from_value(json!({
            "cwd": "H:/ws",
            "paths": ["a.txt", "b/c.txt"],
            "requestId": "d-1"
        }))
        .unwrap();
        assert_eq!(discard.paths, ["a.txt", "b/c.txt"]);
    }

    #[test]
    fn every_simple_answer_nests_its_payload_and_writes_a_null_error() {
        let commit = CheckoutCommitResponse {
            payload: CheckoutCommitResponsePayload {
                cwd: "H:/ws".into(),
                success: true,
                error: None,
                request_id: "commit-1".into(),
            },
        };
        let merge = CheckoutMergeResponse {
            payload: CheckoutMergeResponsePayload {
                cwd: "H:/ws".into(),
                success: true,
                error: None,
                request_id: "merge-1".into(),
            },
        };
        let from_base = CheckoutMergeFromBaseResponse {
            payload: CheckoutMergeFromBaseResponsePayload {
                cwd: "H:/ws".into(),
                success: true,
                error: None,
                request_id: "merge-base-1".into(),
            },
        };
        let pull = CheckoutPullResponse {
            payload: CheckoutPullResponsePayload {
                cwd: "H:/ws".into(),
                success: true,
                error: None,
                request_id: "pull-1".into(),
            },
        };
        let push = CheckoutPushResponse {
            payload: CheckoutPushResponsePayload {
                cwd: "H:/ws".into(),
                success: true,
                error: None,
                request_id: "push-1".into(),
            },
        };
        let discard = CheckoutDiscardChangesResponse {
            payload: CheckoutDiscardChangesResponsePayload {
                cwd: "H:/ws".into(),
                success: true,
                error: None,
                request_id: "discard-1".into(),
            },
        };

        let cases = [
            (payload_of(&commit), "commit-1"),
            (payload_of(&merge), "merge-1"),
            (payload_of(&from_base), "merge-base-1"),
            (payload_of(&pull), "pull-1"),
            (payload_of(&push), "push-1"),
            (payload_of(&discard), "discard-1"),
        ];
        for (payload, request_id) in cases {
            assert_eq!(payload["requestId"], request_id);
            assert_eq!(payload["cwd"], "H:/ws");
            assert_eq!(payload["success"], true);
            assert_eq!(payload["error"], Value::Null);
            assert_eq!(payload.as_object().unwrap().len(), 4);
        }
    }

    #[test]
    fn the_switch_answer_writes_its_branch_and_only_a_present_source() {
        let answer = |source: Option<BranchSource>, success: bool| CheckoutSwitchBranchResponse {
            payload: CheckoutSwitchBranchResponsePayload {
                cwd: "H:/ws".into(),
                success,
                branch: "feat/x".into(),
                source,
                error: None,
                request_id: "switch-1".into(),
            },
        };

        let local = payload_of(&answer(Some(BranchSource::Local), true));
        assert_eq!(local["branch"], "feat/x");
        assert_eq!(local["source"], "local");
        assert_eq!(local["error"], Value::Null);

        let remote = payload_of(&answer(Some(BranchSource::Remote), true));
        assert_eq!(remote["source"], "remote");

        let absent = payload_of(&answer(None, true));
        assert!(absent.get("source").is_none());
        assert_eq!(absent["error"], Value::Null);
    }

    #[test]
    fn a_failed_answer_reuses_the_shared_error_vocabulary() {
        let response = CheckoutMergeResponse {
            payload: CheckoutMergeResponsePayload {
                cwd: "H:/ws".into(),
                success: false,
                error: Some(crate::checkout::CheckoutError {
                    code: CheckoutErrorCode::MergeConflict,
                    message: "Automatic merge failed; fix conflicts".into(),
                }),
                request_id: "merge-1".into(),
            },
        };
        assert_eq!(
            payload_of(&response)["error"],
            json!({
                "code": "MERGE_CONFLICT",
                "message": "Automatic merge failed; fix conflicts"
            })
        );
    }
}
