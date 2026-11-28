//! File subscriptions: what a workspace file looks like, and when that changes.
//!
//! A subscription carries a file's *version* (its size, timestamp and kind), never its bytes, so the
//! panel can say "this changed" without the daemon reading anything. See
//! `guidelines/33-client-parity-findings.md`.

use serde::{Deserialize, Serialize};

/// `fs.file.subscribe.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSubscribeRequest {
    /// Correlates the response.
    pub request_id: String,
    /// The workspace directory the path is relative to.
    pub cwd: String,
    /// The file, relative to `cwd`.
    pub path: String,
    /// The id the client wants the stream to carry; generated when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_id: Option<String>,
}

/// `fs.file.subscribe.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSubscribeResponse {
    /// The response body.
    pub payload: FileSubscribePayload,
}

/// The body of a `fs.file.subscribe.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSubscribePayload {
    /// The stream's id.
    pub subscription_id: String,
    /// The file as it is now, and the baseline of the stream.
    pub initial: FileVersion,
    /// Echo of the request id.
    pub request_id: String,
}

/// `fs.file.unsubscribe.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileUnsubscribeRequest {
    /// Correlates the response.
    pub request_id: String,
    /// The stream to release.
    pub subscription_id: String,
}

/// `fs.file.unsubscribe.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileUnsubscribeResponse {
    /// The response body.
    pub payload: FileUnsubscribePayload,
}

/// The body of a `fs.file.unsubscribe.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileUnsubscribePayload {
    /// The stream that was released, known or not.
    pub subscription_id: String,
    /// Echo of the request id.
    pub request_id: String,
}

/// `fs.file.update`: a watched file's version changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileUpdate {
    /// The update body.
    pub payload: FileUpdatePayload,
}

/// The body of a `fs.file.update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileUpdatePayload {
    /// The stream the change belongs to.
    pub subscription_id: String,
    /// The file as it is now.
    pub version: FileVersion,
}

/// What a file looks like at one moment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum FileVersion {
    /// The file exists and is a regular file.
    #[serde(rename_all = "camelCase")]
    Ready {
        /// The directory the request named.
        cwd: String,
        /// The path the request named.
        path: String,
        /// Size in bytes.
        size: u64,
        /// Last modification, RFC-3339 UTC.
        modified_at: String,
        /// Changes whenever the file's size or timestamp does.
        revision: String,
        /// How a client should open it.
        kind: FileKind,
        /// The media type the extension implies.
        mime_type: String,
    },
    /// Nothing exists at the path.
    Missing {
        /// The directory the request named.
        cwd: String,
        /// The path the request named.
        path: String,
    },
    /// The path cannot be answered.
    Error {
        /// The directory the request named.
        cwd: String,
        /// The path the request named.
        path: String,
        /// Why.
        error: String,
    },
}

/// How a client should open a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    /// Readable as text.
    Text,
    /// A picture the client can show.
    Image,
    /// Anything else.
    Binary,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_ready_version_uses_the_wire_names() {
        let version = FileVersion::Ready {
            cwd: "H:/w".into(),
            path: "a.txt".into(),
            size: 3,
            modified_at: "2026-11-28T00:00:00Z".into(),
            revision: "3:1".into(),
            kind: FileKind::Text,
            mime_type: "text/plain".into(),
        };
        assert_eq!(
            serde_json::to_value(&version).unwrap(),
            json!({
                "status": "ready", "cwd": "H:/w", "path": "a.txt", "size": 3,
                "modifiedAt": "2026-11-28T00:00:00Z", "revision": "3:1",
                "kind": "text", "mimeType": "text/plain"
            })
        );
    }

    #[test]
    fn missing_and_error_carry_only_their_fields() {
        let missing = FileVersion::Missing {
            cwd: "c".into(),
            path: "p".into(),
        };
        assert_eq!(
            serde_json::to_value(&missing).unwrap(),
            json!({ "status": "missing", "cwd": "c", "path": "p" })
        );
        let error = FileVersion::Error {
            cwd: "c".into(),
            path: "p".into(),
            error: "no".into(),
        };
        assert_eq!(
            serde_json::to_value(&error).unwrap(),
            json!({ "status": "error", "cwd": "c", "path": "p", "error": "no" })
        );
    }

    #[test]
    fn a_subscribe_request_reads_its_optional_id() {
        let request: FileSubscribeRequest = serde_json::from_value(json!({
            "cwd": "c", "path": "p", "requestId": "r"
        }))
        .unwrap();
        assert_eq!(request.subscription_id, None);
    }
}
