//! The modern diff family: one subscription, its binary revision frames, and their assembly.
//!
//! The answer to `diff.subscribe.request` carries no patch; the patch follows as opcodes `0x40`-`0x42`
//! (`crates/paseo-proto/src/diff.rs:1-6`). One revision is a Begin, its Bodies, then an End
//! (`crates/paseo-daemon/src/modern_diff.rs:250-275`).

use std::collections::HashMap;

use paseo_proto::diff::{
    DiffEndpoint, DiffSubscribePayload, DiffSubscribeRequest, DiffUnsubscribeRequest,
};
use paseo_proto::diff_frame::{Body, DiffFrame, EndError, Entry, Hunk};
use paseo_proto::session::KnownMessage;

use crate::data::client::DaemonEvent;

/// One complete revision, folded from its three frame kinds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revision {
    /// The subscription's slot.
    pub slot: u8,
    /// This revision's number, increasing from `1`.
    pub revision: u64,
    /// Every file of the revision, in summary order.
    pub entries: Vec<Entry>,
    /// The hunks of the entries that carried a body.
    pub bodies: Vec<Body>,
    /// Whether a cap cut the comparison short.
    pub diff_too_large: bool,
    /// Paths whose patch was left out.
    pub omitted: Vec<String>,
    /// Why the stream cannot continue, when it cannot.
    pub error: Option<EndError>,
}

impl Revision {
    /// The hunks of one path, when a Bodies frame carried them.
    #[must_use]
    pub fn hunks(&self, path: &str) -> Option<&[Hunk]> {
        self.bodies
            .iter()
            .find(|body| body.path == path)
            .map(|body| body.hunks.as_slice())
    }
}

/// One diff event, as the socket emits it.
#[derive(Debug, Clone)]
pub enum DiffEvent {
    /// The subscription started, on the slot its frames will carry.
    Subscribed {
        /// The stream's id, named by the daemon.
        subscription_id: String,
        /// The slot its frames will carry.
        slot: u8,
    },
    /// The subscription was refused before it started.
    Refused {
        /// Request identifier that was refused.
        request_id: String,
        /// The daemon's machine code for the refusal.
        code: paseo_proto::diff_frame::DiffErrorCode,
        /// The human-readable reason.
        message: String,
    },
    /// One complete revision.
    Revision(Revision),
}

#[derive(Debug, Clone, Default)]
struct Partial {
    revision: u64,
    entries: Vec<Entry>,
    bodies: Vec<Body>,
}

/// Folds frames into revisions, one slot at a time. Frames of a revision that is not the open one
/// are ignored, and an End without its Begin emits nothing.
#[derive(Debug, Clone, Default)]
pub struct Assembler {
    partials: HashMap<u8, Partial>,
}

impl Assembler {
    /// An assembler with no open revision.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Folds one frame. Returns the revision only when the frame commits it.
    pub fn push(&mut self, frame: DiffFrame) -> Option<Revision> {
        match frame {
            DiffFrame::Begin {
                slot,
                revision,
                entries,
                ..
            } => {
                self.partials.insert(
                    slot,
                    Partial {
                        revision,
                        entries,
                        bodies: Vec::new(),
                    },
                );
                None
            }
            DiffFrame::Bodies {
                slot,
                revision,
                files,
            } => {
                if let Some(partial) = self.partials.get_mut(&slot)
                    && partial.revision == revision
                {
                    partial.bodies.extend(files);
                }
                None
            }
            DiffFrame::End {
                slot,
                revision,
                diff_too_large,
                omitted,
                error,
            } => {
                if self.partials.get(&slot).map(|partial| partial.revision) != Some(revision) {
                    return None;
                }
                let partial = self.partials.remove(&slot)?;
                Some(Revision {
                    slot,
                    revision,
                    entries: partial.entries,
                    bodies: partial.bodies,
                    diff_too_large,
                    omitted,
                    error,
                })
            }
        }
    }

    /// Drops every open revision, as a new socket must.
    pub fn clear(&mut self) {
        self.partials.clear();
    }
}

/// A request to watch one comparison.
#[must_use]
pub fn subscribe_request(
    request_id: String,
    cwd: &str,
    base: DiffEndpoint,
    head: DiffEndpoint,
    merge_base: bool,
    ignore_whitespace: bool,
) -> KnownMessage {
    KnownMessage::DiffSubscribeRequest(DiffSubscribeRequest {
        request_id,
        cwd: cwd.to_string(),
        base,
        head,
        merge_base: merge_base.then_some(true),
        ignore_whitespace: ignore_whitespace.then_some(true),
        highlight: None,
    })
}

/// A request to release one diff stream. It carries no request id and is never answered.
#[must_use]
pub fn unsubscribe_request(subscription_id: &str) -> KnownMessage {
    KnownMessage::DiffUnsubscribeRequest(DiffUnsubscribeRequest {
        subscription_id: subscription_id.to_string(),
    })
}

/// Maps a `diff.subscribe.response` onto its event.
#[must_use]
pub fn subscribed(payload: DiffSubscribePayload) -> DaemonEvent {
    match payload.error {
        Some(error) => DaemonEvent::Diff(DiffEvent::Refused {
            request_id: payload.request_id,
            code: error.code,
            message: error.message,
        }),
        None => DaemonEvent::Diff(DiffEvent::Subscribed {
            subscription_id: payload.subscription_id,
            slot: payload.slot,
        }),
    }
}
