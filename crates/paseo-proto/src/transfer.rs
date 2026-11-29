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

/// `project_icon_request`: the icon a workspace already carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The workspace directory to search.
    pub cwd: String,
}

/// `project_icon_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectIconResponse {
    /// The response body.
    pub payload: ProjectIconPayload,
}

/// The body of a `project_icon_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIconPayload {
    /// The workspace, trimmed.
    pub cwd: String,
    /// The icon, or none when the workspace has no usable one.
    pub icon: Option<ProjectIcon>,
    /// Why the search could not run.
    pub error: Option<String>,
    /// Echo of the request id.
    pub request_id: String,
}

/// One icon, inline as base64.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectIcon {
    /// The bytes, base64.
    pub data: String,
    /// Their media type.
    pub mime_type: String,
}
/// `file.upload.request`: names a transfer whose bytes follow as the binary frames of
/// [`crate::transfer_frame`]. The answer waits for the end of those frames.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileUploadRequest {
    /// Correlates the answer and the frames.
    pub request_id: String,
    /// The name the user's machine gave it.
    pub file_name: String,
    /// Its media type as the client understands it.
    pub mime_type: String,
    /// How many bytes the frames will carry, exactly.
    pub size: u64,
    /// When the client last saw it change.
    pub modified_at: String,
}

/// `file.upload.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileUploadResponse {
    /// The response body.
    pub payload: FileUploadPayload,
}

/// The body of a `file.upload.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileUploadPayload {
    /// Echo of the request id.
    pub request_id: String,
    /// The stored file, or none when the transfer failed.
    pub file: Option<UploadedFile>,
    /// Why the transfer failed.
    pub error: Option<String>,
}

/// A file the daemon now holds, ready to be attached to a prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadedFile {
    /// Always `uploaded_file`; the schema discriminates on it.
    #[serde(rename = "type")]
    pub kind: UploadedFileKind,
    /// The store's id, `upload_<uuid>`.
    pub id: String,
    /// The name after the daemon sanitized it.
    pub file_name: String,
    /// The media type the client declared.
    pub mime_type: String,
    /// How many bytes were stored.
    pub size: u64,
    /// The absolute path on this machine.
    pub path: String,
}

/// The one discriminator an uploaded file carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadedFileKind {
    /// `"uploaded_file"`.
    UploadedFile,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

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
    fn an_uploaded_file_carries_its_discriminator() {
        let response = FileUploadResponse {
            payload: FileUploadPayload {
                request_id: "u".into(),
                file: Some(UploadedFile {
                    kind: UploadedFileKind::UploadedFile,
                    id: "upload_1".into(),
                    file_name: "a.txt".into(),
                    mime_type: "text/plain".into(),
                    size: 2,
                    path: "/home/uploads/upload_1/a.txt".into(),
                }),
                error: None,
            },
        };
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(value["payload"]["file"]["type"], "uploaded_file");
        assert_eq!(value["payload"]["file"]["fileName"], "a.txt");
        assert_eq!(value["payload"]["error"], Value::Null);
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
