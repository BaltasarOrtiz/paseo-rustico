//! The file explorer: listing and reading a workspace, editing a file, and managing entries.
//!
//! Every answer reports its failure in the payload's own `error` (or in the write result), never as an
//! `rpc_error`, so the panel stays on screen with a reason. Nullable fields are always written: the
//! schemas want the key.

use serde::{Deserialize, Serialize};

use crate::files::{FileKind, FileVersion};

/// What a `file_explorer_request` asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExplorerMode {
    /// A directory's entries.
    List,
    /// One file's content.
    File,
}

/// `file_explorer_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileExplorerRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The workspace directory.
    pub cwd: String,
    /// Relative to `cwd`; the root when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// List a directory or read a file.
    pub mode: ExplorerMode,
    /// The client can take the file as binary frames. Accepted and not acted on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accept_binary: Option<bool>,
    /// Refuse a file larger than this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
}

/// Whether an entry is a file or a directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    /// A file.
    File,
    /// A directory.
    Directory,
}

/// One entry of a listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplorerEntry {
    /// The entry's name.
    pub name: String,
    /// Relative to the workspace, `/`-separated.
    pub path: String,
    /// File or directory.
    pub kind: EntryKind,
    /// Size in bytes.
    pub size: u64,
    /// Last modification, RFC-3339 UTC.
    pub modified_at: String,
}

/// A listed directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplorerDirectory {
    /// Relative to the workspace, `.` for the root.
    pub path: String,
    /// Newest first, then by name.
    pub entries: Vec<ExplorerEntry>,
}

/// How a file's content is written in the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContentEncoding {
    /// Text.
    #[serde(rename = "utf-8")]
    Utf8,
    /// Bytes, base64-encoded.
    #[serde(rename = "base64")]
    Base64,
    /// No content: the file is binary.
    #[serde(rename = "none")]
    None,
}

/// A file read inline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplorerFile {
    /// Relative to the workspace.
    pub path: String,
    /// Text, image or binary.
    pub kind: FileKind,
    /// How `content` is written.
    pub encoding: ContentEncoding,
    /// The content, absent for a binary file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// The media type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    /// Size in bytes.
    pub size: u64,
    /// Last modification, RFC-3339 UTC.
    pub modified_at: String,
    /// Changes whenever size or timestamp does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

/// `file_explorer_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileExplorerResponse {
    /// The answer body.
    pub payload: FileExplorerPayload,
}

/// The body of a `file_explorer_response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileExplorerPayload {
    /// Echo of the request's `cwd`.
    pub cwd: String,
    /// The path answered.
    pub path: String,
    /// Echo of the mode.
    pub mode: ExplorerMode,
    /// The listing, `null` unless listing succeeded.
    pub directory: Option<ExplorerDirectory>,
    /// The file, `null` unless reading succeeded.
    pub file: Option<ExplorerFile>,
    /// Why it failed.
    pub error: Option<String>,
    /// Echo of the request id.
    pub request_id: String,
}

/// How the write's content is encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WriteEncoding {
    /// Text.
    #[serde(rename = "utf-8")]
    Utf8,
    /// Bytes, base64-encoded.
    #[serde(rename = "base64")]
    Base64,
}

/// `fs.file.write.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileWriteRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The workspace directory.
    pub cwd: String,
    /// The file, relative to `cwd`.
    pub path: String,
    /// The new content.
    pub content: String,
    /// How `content` is encoded; text when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_encoding: Option<WriteEncoding>,
    /// The modification time the caller last saw.
    pub expected_modified_at: String,
    /// The revision the caller last saw; wins over the time when sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<String>,
}

/// The outcome of a write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum FileWriteResult {
    /// The file now holds the content.
    #[serde(rename_all = "camelCase")]
    Written {
        /// The new modification time.
        modified_at: String,
        /// The new size.
        size: u64,
        /// The new revision.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revision: Option<String>,
    },
    /// The file is not what the caller expected.
    Conflict {
        /// What it is now.
        version: FileVersion,
    },
    /// The write was refused or failed.
    Error {
        /// Why.
        error: String,
    },
}

/// `fs.file.write.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileWriteResponse {
    /// The answer body.
    pub payload: FileWritePayload,
}

/// The body of a `fs.file.write.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileWritePayload {
    /// The outcome.
    pub result: FileWriteResult,
    /// Echo of the request id.
    pub request_id: String,
}

/// `fs.entry.create.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntryCreateRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The workspace directory.
    pub cwd: String,
    /// The directory to create in, relative to `cwd`.
    pub parent_path: String,
    /// The new entry's name.
    pub name: String,
    /// File or directory.
    pub kind: EntryKind,
}

/// `fs.entry.rename.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntryRenameRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The workspace directory.
    pub cwd: String,
    /// The entry, relative to `cwd`.
    pub path: String,
    /// Its new name.
    pub name: String,
}

/// `fs.entry.duplicate.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntryDuplicateRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The workspace directory.
    pub cwd: String,
    /// The entry, relative to `cwd`.
    pub path: String,
}

/// `fs.entry.delete.request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntryDeleteRequest {
    /// Correlates the answer.
    pub request_id: String,
    /// The workspace directory.
    pub cwd: String,
    /// The entry, relative to `cwd`.
    pub path: String,
}

/// `fs.entry.create.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntryCreateResponse {
    /// The answer body.
    pub payload: FileEntryCreatePayload,
}

/// The body of a `fs.entry.create.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntryCreatePayload {
    /// Echo of the request's `cwd`.
    pub cwd: String,
    /// Echo of the parent path.
    pub parent_path: String,
    /// The created entry, relative to the workspace.
    pub path: Option<String>,
    /// Whether it worked.
    pub success: bool,
    /// Why it did not.
    pub error: Option<String>,
    /// Echo of the request id.
    pub request_id: String,
}

/// `fs.entry.rename.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntryRenameResponse {
    /// The answer body.
    pub payload: FileEntryRenamePayload,
}

/// The body of a `fs.entry.rename.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntryRenamePayload {
    /// Echo of the request's `cwd`.
    pub cwd: String,
    /// Echo of the entry that was renamed.
    pub path: String,
    /// Its new path.
    pub renamed_path: Option<String>,
    /// Whether it worked.
    pub success: bool,
    /// Why it did not.
    pub error: Option<String>,
    /// Echo of the request id.
    pub request_id: String,
}

/// `fs.entry.duplicate.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntryDuplicateResponse {
    /// The answer body.
    pub payload: FileEntryDuplicatePayload,
}

/// The body of a `fs.entry.duplicate.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntryDuplicatePayload {
    /// Echo of the request's `cwd`.
    pub cwd: String,
    /// Echo of the entry that was copied.
    pub path: String,
    /// The copy's path.
    pub duplicated_path: Option<String>,
    /// Whether it worked.
    pub success: bool,
    /// Why it did not.
    pub error: Option<String>,
    /// Echo of the request id.
    pub request_id: String,
}

/// `fs.entry.delete.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntryDeleteResponse {
    /// The answer body.
    pub payload: FileEntryDeletePayload,
}

/// The body of a `fs.entry.delete.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntryDeletePayload {
    /// Echo of the request's `cwd`.
    pub cwd: String,
    /// Echo of the entry that was deleted.
    pub path: String,
    /// Whether it worked.
    pub success: bool,
    /// Why it did not.
    pub error: Option<String>,
    /// Echo of the request id.
    pub request_id: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_failed_listing_writes_its_nulls() {
        let answer = FileExplorerResponse {
            payload: FileExplorerPayload {
                cwd: "c".into(),
                path: "p".into(),
                mode: ExplorerMode::List,
                directory: None,
                file: None,
                error: Some("no".into()),
                request_id: "r".into(),
            },
        };
        assert_eq!(
            serde_json::to_value(&answer).unwrap(),
            json!({ "payload": { "cwd": "c", "path": "p", "mode": "list", "directory": null,
                "file": null, "error": "no", "requestId": "r" } })
        );
    }

    #[test]
    fn a_binary_file_has_no_content_key_and_the_encodings_use_their_wire_names() {
        let file = ExplorerFile {
            path: "x".into(),
            kind: FileKind::Binary,
            encoding: ContentEncoding::None,
            content: None,
            mime_type: Some("application/octet-stream".into()),
            size: 4,
            modified_at: "t".into(),
            revision: None,
        };
        let value = serde_json::to_value(&file).unwrap();
        assert!(value.get("content").is_none());
        assert_eq!(value["encoding"], "none");
        assert_eq!(
            serde_json::to_value(ContentEncoding::Utf8).unwrap(),
            "utf-8"
        );
        assert_eq!(
            serde_json::to_value(ContentEncoding::Base64).unwrap(),
            "base64"
        );
    }

    #[test]
    fn a_write_result_is_tagged_by_status() {
        assert_eq!(
            serde_json::to_value(FileWriteResult::Written {
                modified_at: "t".into(),
                size: 3,
                revision: Some("r".into())
            })
            .unwrap(),
            json!({ "status": "written", "modifiedAt": "t", "size": 3, "revision": "r" })
        );
        assert_eq!(
            serde_json::to_value(FileWriteResult::Error { error: "no".into() }).unwrap(),
            json!({ "status": "error", "error": "no" })
        );
        let conflict = FileWriteResult::Conflict {
            version: FileVersion::Missing {
                cwd: "c".into(),
                path: "p".into(),
            },
        };
        assert_eq!(
            serde_json::to_value(conflict).unwrap(),
            json!({ "status": "conflict", "version": { "status": "missing", "cwd": "c", "path": "p" } })
        );
    }

    #[test]
    fn a_write_request_reads_its_optional_fields() {
        let request: FileWriteRequest = serde_json::from_value(json!({
            "requestId": "r", "cwd": "c", "path": "p", "content": "x",
            "expectedModifiedAt": "t", "contentEncoding": "base64"
        }))
        .unwrap();
        assert_eq!(request.content_encoding, Some(WriteEncoding::Base64));
        assert_eq!(request.expected_revision, None);
    }
}
