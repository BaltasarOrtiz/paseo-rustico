//! The pid lock record.
//!
//! `paseo.pid` is how a CLI discovers a live endpoint without probing ports. It carries
//! identity *and* health: the file's modification time is the heartbeat.
//!
//! The record is not a cryptographic identity. Edited endpoints, copied records, pid reuse and
//! address-takeover races remain outside the guarantee — see
//! `guidelines/05-daemon-core.md`.

use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// What a supervisor publishes about its worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PidRecord {
    /// Worker process id.
    pub pid: u32,
    /// The bound endpoint, as a listen target string.
    pub listen: String,
    /// The daemon identity, so a client can verify it reached the daemon it expected.
    pub server_id: String,
    /// Machine hostname.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    /// Daemon version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// When the supervisor started this worker, ISO-8601.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    /// Whether the desktop app supervises this daemon.
    #[serde(default)]
    pub desktop_managed: bool,
}

/// Reading or writing the record failed.
#[derive(Debug, thiserror::Error)]
pub enum PidError {
    /// The record could not be read or written.
    #[error("cannot access {path}: {source}")]
    Io {
        /// The path involved.
        path: std::path::PathBuf,
        /// The underlying failure.
        #[source]
        source: io::Error,
    },
    /// The record exists but cannot be parsed.
    #[error("invalid pid record at {path}: {source}")]
    Invalid {
        /// The path involved.
        path: std::path::PathBuf,
        /// The parse failure.
        #[source]
        source: serde_json::Error,
    },
}

impl PidRecord {
    /// Reads the record, returning `None` when there is none.
    ///
    /// # Errors
    /// Fails on an unreadable or unparsable record. An unreadable record is reported rather than
    /// ignored, because silently treating a live daemon as absent is how a second daemon gets
    /// started on the same home.
    pub fn read(path: &Path) -> Result<Option<Self>, PidError> {
        match fs::read_to_string(path) {
            Ok(raw) => serde_json::from_str(&raw)
                .map(Some)
                .map_err(|source| PidError::Invalid {
                    path: path.to_path_buf(),
                    source,
                }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(source) => Err(PidError::Io {
                path: path.to_path_buf(),
                source,
            }),
        }
    }

    /// Publishes the record atomically.
    ///
    /// # Errors
    /// Fails when the file cannot be written.
    pub fn write(&self, path: &Path) -> Result<(), PidError> {
        crate::atomic::write_json_atomic(path, self).map_err(|source| PidError::Io {
            path: path.to_path_buf(),
            source,
        })
    }

    /// Removes the record, ignoring absence.
    ///
    /// # Errors
    /// Fails when the file exists and cannot be removed.
    pub fn remove(path: &Path) -> Result<(), PidError> {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(source) => Err(PidError::Io {
                path: path.to_path_buf(),
                source,
            }),
        }
    }
}
