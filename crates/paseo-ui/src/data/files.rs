//! File version subscriptions: what a workspace file looks like, and when that changes.
//!
//! A subscription carries a file's version, never its bytes
//! (`crates/paseo-proto/src/files.rs:1-5`).

use paseo_proto::files::{
    FileSubscribePayload, FileSubscribeRequest, FileUnsubscribePayload, FileUnsubscribeRequest,
    FileUpdatePayload, FileVersion,
};
use paseo_proto::session::KnownMessage;

use crate::data::client::DaemonEvent;

/// A file stream that started, with its baseline version.
#[derive(Debug, Clone)]
pub struct FileSubscribed {
    /// The stream's id.
    pub subscription_id: String,
    /// The file as it was when the stream started.
    pub version: FileVersion,
}

/// A request to watch one file's version.
#[must_use]
pub fn subscribe_request(request_id: String, cwd: &str, path: &str) -> KnownMessage {
    KnownMessage::FileSubscribeRequest(FileSubscribeRequest {
        request_id,
        cwd: cwd.to_string(),
        path: path.to_string(),
        subscription_id: None,
    })
}

/// A request to release one file version stream.
#[must_use]
pub fn unsubscribe_request(request_id: String, subscription_id: &str) -> KnownMessage {
    KnownMessage::FileUnsubscribeRequest(FileUnsubscribeRequest {
        request_id,
        subscription_id: subscription_id.to_string(),
    })
}

/// Maps a `fs.file.subscribe.response` onto its event.
#[must_use]
pub fn subscribed(payload: FileSubscribePayload) -> DaemonEvent {
    DaemonEvent::FileSubscribed(Box::new(FileSubscribed {
        subscription_id: payload.subscription_id,
        version: payload.initial,
    }))
}

/// Maps a `fs.file.unsubscribe.response` onto its event.
#[must_use]
pub fn unsubscribed(payload: FileUnsubscribePayload) -> DaemonEvent {
    DaemonEvent::FileUnsubscribed {
        subscription_id: payload.subscription_id,
    }
}

/// Maps a `fs.file.update` onto its event.
#[must_use]
pub fn changed(payload: FileUpdatePayload) -> DaemonEvent {
    DaemonEvent::FileChanged {
        subscription_id: payload.subscription_id,
        version: payload.version,
    }
}
