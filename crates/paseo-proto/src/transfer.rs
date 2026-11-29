//! Downloads through the socket.
//!
//! A download is two steps: `file_download_token_request` names the file and earns a single-use token, and
//! the client spends it on the daemon's HTTP route. The bytes never cross the socket. Uploads are the other
//! direction and live in [`crate::transfer_frame`] with the binary frames that carry them.
//!
//! Failures travel in the payload's own `error`, never as an `rpc_error`, because the panel keeps the action
//! on screen and shows the reason.

use serde::{Deserialize, Serialize};

/// `file_download_token_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDownloadTokenRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The workspace directory the path is relative to.
    pub cwd: String,
    /// The file, relative to `cwd`.
    pub path: String,
}

/// `file_download_token_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDownloadTokenResponse {
    /// The response body.
    pub payload: FileDownloadTokenPayload,
}

/// The body of a `file_download_token_response`.
///
/// Every nullable field is always written, the error included: the schema wants the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDownloadTokenPayload {
    /// The workspace, trimmed.
    pub cwd: String,
    /// The file, normalized relative to the workspace.
    pub path: String,
    /// The single-use token, or none when the file cannot be downloaded.
    pub token: Option<String>,
    /// The name to save it under.
    pub file_name: Option<String>,
    /// Its media type.
    pub mime_type: Option<String>,
    /// Its size in bytes.
    pub size: Option<u64>,
    /// Why the file cannot be downloaded.
    pub error: Option<String>,
    /// Echo of the request id.
    pub request_id: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_reads_its_wire_fields() {
        let request: FileDownloadTokenRequest = serde_json::from_str(
            r#"{"type":"file_download_token_request","cwd":"/tmp","path":"a.txt","requestId":"r"}"#,
        )
        .unwrap();
        assert_eq!(request.cwd, "/tmp");
        assert_eq!(request.path, "a.txt");
        assert_eq!(request.request_id, "r");
    }

    #[test]
    fn an_answer_keeps_every_nullable_key() {
        let response = FileDownloadTokenResponse {
            payload: FileDownloadTokenPayload {
                cwd: "/tmp".into(),
                path: "a.txt".into(),
                token: None,
                file_name: None,
                mime_type: None,
                size: None,
                error: Some("nope".into()),
                request_id: "r".into(),
            },
        };
        let value = serde_json::to_value(&response).unwrap();
        for key in ["token", "fileName", "mimeType", "size"] {
            assert!(value["payload"][key].is_null(), "{key} missing: {value}");
        }
        assert_eq!(value["payload"]["error"], "nope");
        assert_eq!(value["payload"]["requestId"], "r");
    }
}
