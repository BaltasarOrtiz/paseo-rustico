//! The file explorer's state: one workspace's listings, the expanded directories, the page size and
//! the selection.
//!
//! Listings are lazy and cached: one request per directory the user expands, and a refresh drops
//! everything and re-requests the root plus every expanded directory.

use std::collections::{BTreeMap, HashMap};

use paseo_proto::explorer::{EntryKind, ExplorerEntry, ExplorerMode};

use crate::data::client::ClientCommand;
use crate::data::explorer::{ExplorerAnswer, ExplorerOutcome};

/// Entries rendered per directory before the "show more" row. The daemon has no pagination
/// (`crates/paseo-daemon/src/explorer.rs:150-196`), so the client pages.
pub const PAGE: usize = 200;

/// The row that reveals the next page of its directory, drawn after the current page.
const MORE: &str = "Show more";

/// What one row of the tree is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    /// A file or a directory.
    Entry(EntryKind),
    /// The row that reveals the next page of its directory.
    ShowMore,
}

/// One visible row of the tree, flattened in display order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The entry's path relative to the workspace, or the directory a "show more" row belongs to.
    pub path: String,
    /// The text to draw.
    pub name: String,
    /// Zero at the root.
    pub depth: usize,
    /// A file, a directory, or the page row.
    pub kind: RowKind,
    /// Whether a directory row is expanded.
    pub expanded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Listing {
    entries: Vec<ExplorerEntry>,
    shown: usize,
}

/// One workspace's explorer state.
#[derive(Debug, Clone, Default)]
pub struct ExplorerState {
    cwd: Option<String>,
    listings: BTreeMap<String, Listing>,
    errors: BTreeMap<String, String>,
    expanded: BTreeMap<String, bool>,
    pending: HashMap<String, (String, u64)>,
    selected: Option<String>,
    show_hidden: bool,
    generation: u64,
    next_request: u64,
    reconnect_needed: bool,
}

impl ExplorerState {
    /// Points the explorer at a workspace and requests its root listing.
    pub fn open_scope(&mut self, cwd: &str) -> Vec<ClientCommand> {
        self.cwd = Some(cwd.to_string());
        self.listings.clear();
        self.errors.clear();
        self.expanded.clear();
        self.pending.clear();
        self.selected = None;
        self.generation = self.generation.saturating_add(1);
        self.reconnect_needed = false;
        vec![self.request(".")]
    }

    /// Expands or collapses one directory, requesting it the first time it opens.
    pub fn toggle(&mut self, path: &str) -> Vec<ClientCommand> {
        if self.cwd.is_none() {
            return Vec::new();
        }
        let expanded = !self.is_expanded(path);
        self.expanded.insert(path.to_string(), expanded);
        if !expanded || self.listings.contains_key(path) || self.is_pending(path) {
            return Vec::new();
        }
        vec![self.request(path)]
    }

    /// Reveals the next page of one directory.
    pub fn show_more(&mut self, path: &str) {
        if let Some(listing) = self.listings.get_mut(path) {
            listing.shown = listing.shown.saturating_add(PAGE);
        }
    }

    /// Selects one entry, or clears the selection.
    pub fn select(&mut self, path: Option<&str>) {
        self.selected = path.map(str::to_string);
    }

    /// Shows or hides dot entries. It never costs a request.
    pub fn set_show_hidden(&mut self, show_hidden: bool) {
        self.show_hidden = show_hidden;
    }

    /// Drops every listing and requests the root plus every expanded directory again.
    pub fn refresh(&mut self) -> Vec<ClientCommand> {
        if self.cwd.is_none() {
            return Vec::new();
        }
        self.generation = self.generation.saturating_add(1);
        self.pending.clear();
        self.listings.clear();
        self.errors.clear();
        self.reconnect_needed = false;
        self.expanded_paths()
            .iter()
            .map(|path| self.request(path))
            .collect()
    }

    /// Marks every outstanding request stale after the socket that carried it went away.
    ///
    /// The listings, the expansion and the selection stay, so the tree keeps rendering; the next
    /// generation makes an answer the old socket still owed unrecognisable.
    pub fn invalidate(&mut self) {
        self.pending.clear();
        self.generation = self.generation.saturating_add(1);
        self.reconnect_needed = self.cwd.is_some();
    }

    /// Whether the tree still has to re-request its listings on a new socket.
    #[must_use]
    pub fn reconnect_needed(&self) -> bool {
        self.reconnect_needed
    }

    /// Re-requests the root plus every expanded directory, keeping what the pane shows.
    pub fn reissue(&mut self) -> Vec<ClientCommand> {
        if !self.reconnect_needed {
            return Vec::new();
        }
        self.reconnect_needed = false;
        if self.cwd.is_none() {
            return Vec::new();
        }
        self.expanded_paths()
            .iter()
            .map(|path| self.request(path))
            .collect()
    }

    /// Folds one explorer answer, dropping it when it is stale or for another workspace.
    pub fn apply(&mut self, answer: ExplorerAnswer) {
        if answer.mode != ExplorerMode::List || Some(answer.cwd.as_str()) != self.cwd.as_deref() {
            return;
        }
        let Some((path, generation)) = self.pending.remove(&answer.request_id) else {
            return;
        };
        if generation != self.generation {
            return;
        }
        match answer.outcome {
            Ok(ExplorerOutcome::Directory(directory)) => {
                self.errors.remove(&path);
                self.listings.insert(
                    path,
                    Listing {
                        entries: directory.entries,
                        shown: PAGE,
                    },
                );
            }
            Ok(ExplorerOutcome::File(_)) => {}
            Err(error) => {
                self.errors.insert(path, error);
            }
        }
    }

    /// The rows to draw, in display order.
    #[must_use]
    pub fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        self.walk(".", 0, &mut rows);
        rows
    }

    /// The root listing's failure, when it has one.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.errors.get(".").map(String::as_str)
    }

    /// The workspace the explorer is pointed at.
    #[must_use]
    pub fn cwd(&self) -> Option<&str> {
        self.cwd.as_deref()
    }

    /// The selected entry, when there is one.
    #[must_use]
    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// Whether a directory row is expanded.
    #[must_use]
    pub fn is_expanded(&self, path: &str) -> bool {
        self.expanded.get(path).copied().unwrap_or(false)
    }

    /// Whether dot entries are shown.
    #[must_use]
    pub fn shows_hidden(&self) -> bool {
        self.show_hidden
    }

    /// Appends the visible rows of one directory and, under each expanded directory, its children.
    fn walk(&self, path: &str, depth: usize, rows: &mut Vec<Row>) {
        let Some(listing) = self.listings.get(path) else {
            return;
        };
        let mut visible = 0;
        for entry in &listing.entries {
            if !self.show_hidden && entry.name.starts_with('.') {
                continue;
            }
            if visible >= listing.shown {
                rows.push(Row {
                    path: path.to_string(),
                    name: MORE.to_string(),
                    depth,
                    kind: RowKind::ShowMore,
                    expanded: false,
                });
                return;
            }
            visible += 1;
            let expanded = entry.kind == EntryKind::Directory && self.is_expanded(&entry.path);
            rows.push(Row {
                path: entry.path.clone(),
                name: entry.name.clone(),
                depth,
                kind: RowKind::Entry(entry.kind),
                expanded,
            });
            if expanded {
                self.walk(&entry.path, depth + 1, rows);
            }
        }
    }

    /// The root plus every expanded directory, in request order.
    fn expanded_paths(&self) -> Vec<String> {
        let mut paths = vec![".".to_string()];
        paths.extend(
            self.expanded
                .iter()
                .filter(|(_, open)| **open)
                .map(|(path, _)| path.clone()),
        );
        paths.sort();
        paths.dedup();
        paths
    }

    /// Records a request so a stale answer can be recognised, and builds the command.
    fn request(&mut self, path: &str) -> ClientCommand {
        self.next_request = self.next_request.saturating_add(1);
        let request_id = format!("explorer-{}", self.next_request);
        self.pending
            .insert(request_id.clone(), (path.to_string(), self.generation));
        ClientCommand::ReadDirectory {
            request_id,
            cwd: self.cwd.clone().unwrap_or_default(),
            path: (path != ".").then(|| path.to_string()),
        }
    }

    /// Whether a request for this path is still unanswered.
    fn is_pending(&self, path: &str) -> bool {
        self.pending
            .values()
            .any(|(pending, _)| pending.as_str() == path)
    }
}

#[cfg(test)]
mod tests;
