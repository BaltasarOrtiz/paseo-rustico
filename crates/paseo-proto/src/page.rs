//! Shared directory page cursor state.

use serde::{Deserialize, Serialize};

/// Cursor state for one directory page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageInfo {
    /// Forward cursor, written as an explicit `null`.
    #[serde(default)]
    pub next_cursor: Option<String>,
    /// Backward cursor, written as an explicit `null`.
    #[serde(default)]
    pub prev_cursor: Option<String>,
    /// Whether another page exists.
    pub has_more: bool,
}

impl PageInfo {
    /// The cursor state of an empty first page.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            next_cursor: None,
            prev_cursor: None,
            has_more: false,
        }
    }
}
