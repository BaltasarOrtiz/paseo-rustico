//! The file viewer's state: the open file, its content or refusal, and the version subscription that
//! says when to read it again.
//!
//! The daemon reads a file inline only under `MAX_INLINE_BYTES` and refuses larger files with a
//! literal message (`crates/paseo-daemon/src/explorer.rs:31,210-213`); highlighting is client-side and
//! capped tighter than the read (upstream's native budget is 1 MiB and 100 000 characters).

use paseo_proto::explorer::{ContentEncoding, ExplorerMode};
use paseo_proto::files::{FileKind, FileVersion};

use crate::data::client::ClientCommand;
use crate::data::explorer::{ExplorerAnswer, ExplorerOutcome};
use crate::data::files::FileSubscribed;

/// Text larger than this is rendered without syntax highlighting.
pub const MAX_HIGHLIGHT_BYTES: u64 = 1024 * 1024;
/// Text with more characters than this is rendered without syntax highlighting.
pub const MAX_HIGHLIGHT_CHARS: usize = 100_000;

/// What a file the client cannot show says.
pub const BINARY_MESSAGE: &str = "Binary preview unavailable";
/// What a path that disappeared says.
pub const MISSING_MESSAGE: &str = "File not found";

/// What the viewer is showing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum FileView {
    /// Nothing is open.
    #[default]
    Empty,
    /// The read is in flight.
    Loading {
        /// The file being read.
        path: String,
    },
    /// A text file, highlighted when it fits the budget.
    Text {
        /// The file being shown.
        path: String,
        /// Its content.
        content: String,
        /// Whether the renderer may highlight it.
        highlighted: bool,
    },
    /// An image the client decoded.
    Image {
        /// The file being shown.
        path: String,
        /// The media type the daemon reported.
        mime: String,
        /// The decoded bytes.
        bytes: Vec<u8>,
    },
    /// A file the viewer cannot show, and why.
    Unavailable {
        /// The file that was asked for.
        path: String,
        /// The reason, shown unchanged.
        message: String,
    },
}

/// One workspace's file viewer.
#[derive(Debug, Clone, Default)]
pub struct FileState {
    cwd: Option<String>,
    open: Option<String>,
    request_id: Option<String>,
    subscription_id: Option<String>,
    revision: Option<String>,
    view: FileView,
    next_request: u64,
    subscribe_pending: bool,
    reconnect_needed: bool,
}

impl FileState {
    /// Opens a file: releases any previous subscription, reads it and watches its version.
    pub fn open(&mut self, cwd: &str, path: &str, known_size: Option<u64>) -> Vec<ClientCommand> {
        let mut commands = Vec::new();
        if let Some(subscription_id) = self.subscription_id.take() {
            commands.push(ClientCommand::UnsubscribeFile { subscription_id });
        }
        self.cwd = Some(cwd.to_string());
        self.open = Some(path.to_string());
        self.revision = None;
        self.view = FileView::Loading {
            path: path.to_string(),
        };
        self.reconnect_needed = false;
        let request_id = self.next_id();
        self.request_id = Some(request_id.clone());
        self.subscribe_pending = true;
        commands.push(ClientCommand::ReadFile {
            request_id,
            cwd: cwd.to_string(),
            path: path.to_string(),
            max_bytes: known_size.map(|size| size.min(crate::data::explorer::MAX_INLINE_BYTES)),
        });
        commands.push(ClientCommand::SubscribeFile {
            cwd: cwd.to_string(),
            path: path.to_string(),
        });
        commands
    }

    /// Folds one explorer answer, when it answers this viewer's request.
    pub fn apply_explorer(&mut self, answer: ExplorerAnswer) -> Vec<ClientCommand> {
        if answer.mode != ExplorerMode::File
            || Some(answer.request_id.as_str()) != self.request_id.as_deref()
            || Some(answer.cwd.as_str()) != self.cwd.as_deref()
        {
            return Vec::new();
        }
        self.request_id = None;
        let path = answer.path;
        self.view = match answer.outcome {
            Ok(ExplorerOutcome::File(file)) => {
                let (revision, view) = view_of(file);
                self.revision = revision;
                view
            }
            Ok(ExplorerOutcome::Directory(_)) => FileView::Unavailable {
                path,
                message: BINARY_MESSAGE.to_string(),
            },
            Err(message) => FileView::Unavailable { path, message },
        };
        Vec::new()
    }

    /// Records the stream that watches the open file and its baseline revision.
    pub fn apply_subscribed(&mut self, subscribed: FileSubscribed) {
        if !self.subscribe_pending {
            return;
        }
        let (cwd, path) = location(&subscribed.version);
        if Some(cwd) != self.cwd.as_deref() || Some(path) != self.open.as_deref() {
            return;
        }
        self.subscribe_pending = false;
        self.subscription_id = Some(subscribed.subscription_id);
        match &subscribed.version {
            FileVersion::Ready { revision, .. } => self.revision = Some(revision.clone()),
            FileVersion::Missing { .. } => {
                self.revision = None;
                self.view = FileView::Unavailable {
                    path: path.to_string(),
                    message: MISSING_MESSAGE.to_string(),
                };
            }
            FileVersion::Error { error, .. } => {
                self.revision = None;
                self.view = FileView::Unavailable {
                    path: path.to_string(),
                    message: error.clone(),
                };
            }
        }
    }

    /// Re-reads the file when the version stream reports a revision the viewer has not rendered.
    pub fn apply_changed(
        &mut self,
        subscription_id: &str,
        version: &FileVersion,
    ) -> Vec<ClientCommand> {
        if self.subscription_id.as_deref() != Some(subscription_id) {
            return Vec::new();
        }
        let path = self.open.clone().unwrap_or_default();
        let FileVersion::Ready { revision, .. } = version else {
            self.revision = None;
            self.view = FileView::Unavailable {
                path,
                message: match version {
                    FileVersion::Error { error, .. } => error.clone(),
                    FileVersion::Missing { .. } | FileVersion::Ready { .. } => {
                        MISSING_MESSAGE.to_string()
                    }
                },
            };
            return Vec::new();
        };
        if self.revision.as_deref() == Some(revision.as_str()) {
            return Vec::new();
        }
        self.revision = Some(revision.clone());
        let (Some(cwd), Some(open)) = (self.cwd.clone(), self.open.clone()) else {
            return Vec::new();
        };
        let request_id = self.next_id();
        self.request_id = Some(request_id.clone());
        vec![ClientCommand::ReadFile {
            request_id,
            cwd,
            path: open,
            max_bytes: None,
        }]
    }

    /// Closes the viewer and releases its stream.
    pub fn close(&mut self) -> Vec<ClientCommand> {
        self.open = None;
        self.request_id = None;
        self.revision = None;
        self.view = FileView::Empty;
        self.subscribe_pending = false;
        self.reconnect_needed = false;
        self.subscription_id
            .take()
            .map_or_else(Vec::new, |subscription_id| {
                vec![ClientCommand::UnsubscribeFile { subscription_id }]
            })
    }

    /// Marks the request and the stream stale after the socket that carried them went away.
    ///
    /// The file stays on screen: only the ids that a new socket must not answer are dropped.
    pub fn invalidate(&mut self) {
        self.request_id = None;
        self.subscription_id = None;
        self.subscribe_pending = false;
        self.reconnect_needed = self.open.is_some();
    }

    /// Whether the open file still has to be read and watched on a new socket.
    #[must_use]
    pub fn reconnect_needed(&self) -> bool {
        self.reconnect_needed
    }

    /// Reads the open file again and watches its version on the new socket.
    pub fn reissue(&mut self) -> Vec<ClientCommand> {
        if !self.reconnect_needed {
            return Vec::new();
        }
        self.reconnect_needed = false;
        let (Some(cwd), Some(path)) = (self.cwd.clone(), self.open.clone()) else {
            return Vec::new();
        };
        let request_id = self.next_id();
        self.request_id = Some(request_id.clone());
        self.subscribe_pending = true;
        vec![
            ClientCommand::ReadFile {
                request_id,
                cwd: cwd.clone(),
                path: path.clone(),
                max_bytes: None,
            },
            ClientCommand::SubscribeFile { cwd, path },
        ]
    }

    /// What the viewer is showing.
    #[must_use]
    pub fn view(&self) -> &FileView {
        &self.view
    }

    /// The open file, when there is one.
    #[must_use]
    pub fn path(&self) -> Option<&str> {
        self.open.as_deref()
    }

    fn next_id(&mut self) -> String {
        self.next_request = self.next_request.saturating_add(1);
        format!("file-read-{}", self.next_request)
    }
}

/// What an inline read of one file shows, and the revision it was read at.
fn view_of(file: paseo_proto::explorer::ExplorerFile) -> (Option<String>, FileView) {
    let paseo_proto::explorer::ExplorerFile {
        path,
        kind,
        encoding,
        content,
        mime_type,
        revision,
        ..
    } = file;
    if kind == FileKind::Binary || encoding == ContentEncoding::None {
        return (
            revision,
            FileView::Unavailable {
                path,
                message: BINARY_MESSAGE.to_string(),
            },
        );
    }
    if kind == FileKind::Image {
        return match content.as_deref().and_then(decode_base64) {
            Some(bytes) => (
                revision,
                FileView::Image {
                    path,
                    mime: mime_type.unwrap_or_default(),
                    bytes,
                },
            ),
            None => (
                revision,
                FileView::Unavailable {
                    path,
                    message: BINARY_MESSAGE.to_string(),
                },
            ),
        };
    }
    let content = content.unwrap_or_default();
    let highlighted = (content.len() as u64) <= MAX_HIGHLIGHT_BYTES
        && content.chars().count() <= MAX_HIGHLIGHT_CHARS;
    (
        revision,
        FileView::Text {
            path,
            content,
            highlighted,
        },
    )
}

/// The workspace and path a version names, whichever variant it is.
fn location(version: &FileVersion) -> (&str, &str) {
    match version {
        FileVersion::Ready { cwd, path, .. }
        | FileVersion::Missing { cwd, path }
        | FileVersion::Error { cwd, path, .. } => (cwd, path),
    }
}

/// Decodes the base64 the daemon writes for images (`crates/paseo-daemon/src/transfer.rs`).
fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for byte in input.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\n' | b'\r' => continue,
            _ => return None,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from((buffer >> bits) & 0xff).ok()?);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests;
