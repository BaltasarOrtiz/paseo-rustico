//! The file explorer family: directory listings and inline file reads.
//!
//! Every answer reports its failure inside the payload, never as an `rpc_error`, so a pane can stay
//! on screen with a reason (`crates/paseo-proto/src/explorer.rs:1-6`).

use paseo_proto::explorer::{
    ExplorerDirectory, ExplorerFile, ExplorerMode, FileExplorerPayload, FileExplorerRequest,
};
use paseo_proto::session::KnownMessage;

use crate::data::client::DaemonEvent;

/// The most a single inline read may ask for; the daemon refuses anything larger
/// (`crates/paseo-daemon/src/explorer.rs:31`).
pub const MAX_INLINE_BYTES: u64 = 8 * 1024 * 1024;

/// What an explorer answer carried.
#[derive(Debug, Clone)]
pub enum ExplorerOutcome {
    /// A directory's entries.
    Directory(ExplorerDirectory),
    /// A file's content.
    File(ExplorerFile),
}

/// One explorer answer. It is correlated by `cwd`, `path` and `mode` because the payload echoes all
/// three, and by the request id it also echoes.
#[derive(Debug, Clone)]
pub struct ExplorerAnswer {
    /// The request this answers, so a stale answer can be dropped.
    pub request_id: String,
    /// The workspace the answer belongs to.
    pub cwd: String,
    /// The path answered, relative to `cwd`.
    pub path: String,
    /// What was asked for.
    pub mode: ExplorerMode,
    /// The listing or the file, or why it failed.
    pub outcome: Result<ExplorerOutcome, String>,
}

/// A request to list one directory.
#[must_use]
pub fn list_request(request_id: String, cwd: &str, path: Option<&str>) -> KnownMessage {
    KnownMessage::FileExplorerRequest(FileExplorerRequest {
        request_id,
        cwd: cwd.to_string(),
        path: path.map(str::to_string),
        mode: ExplorerMode::List,
        accept_binary: None,
        max_bytes: None,
    })
}

/// A request to read one file inline, clamped to the daemon's cap.
#[must_use]
pub fn read_request(
    request_id: String,
    cwd: &str,
    path: &str,
    max_bytes: Option<u64>,
) -> KnownMessage {
    KnownMessage::FileExplorerRequest(FileExplorerRequest {
        request_id,
        cwd: cwd.to_string(),
        path: Some(path.to_string()),
        mode: ExplorerMode::File,
        accept_binary: None,
        max_bytes: Some(max_bytes.unwrap_or(MAX_INLINE_BYTES).min(MAX_INLINE_BYTES)),
    })
}

/// Maps a `file_explorer_response` onto its event.
#[must_use]
pub fn answer(payload: FileExplorerPayload) -> DaemonEvent {
    let outcome = match (payload.directory, payload.file, payload.error) {
        (_, _, Some(error)) => Err(error),
        (Some(directory), _, None) => Ok(ExplorerOutcome::Directory(directory)),
        (_, Some(file), None) => Ok(ExplorerOutcome::File(file)),
        (None, None, None) => Err("the answer carried neither a directory nor a file".to_string()),
    };
    DaemonEvent::Explorer(Box::new(ExplorerAnswer {
        request_id: payload.request_id,
        cwd: payload.cwd,
        path: payload.path,
        mode: payload.mode,
        outcome,
    }))
}
