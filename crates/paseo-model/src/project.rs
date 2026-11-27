//! Projects.
//!
//! A project is a directory registered with the daemon. Its identity is daemon-global and
//! deliberately independent of the directory path, so renaming or moving the directory does not
//! orphan the workspaces underneath it.

use serde::{Deserialize, Serialize};

/// A registered project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    /// Daemon-global identifier. Never derived from the path.
    pub id: String,
    /// Absolute path to the project root on the daemon's machine.
    pub path: String,
    /// Display name. Defaults to the directory name at registration time.
    pub name: String,
    /// Optional icon reference: a relative `.png` or an `https` URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Creation timestamp, ISO-8601 with an offset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    /// Last time anything in this project changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

impl Project {
    /// Registers a directory under an explicit id and display name.
    #[must_use]
    pub fn new(id: impl Into<String>, path: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            path: path.into(),
            name: name.into(),
            icon: None,
            created_at: None,
            updated_at: None,
        }
    }
}

/// A directory suggestion offered when opening a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectorySuggestion {
    /// Absolute path.
    pub path: String,
    /// Final path component, for display.
    pub name: String,
    /// Whether a daemon project already points here.
    pub already_registered: bool,
}
