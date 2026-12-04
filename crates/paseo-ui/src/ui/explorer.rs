//! Explorer pane: the workspace's file tree.
//!
//! Ledger T8. The pane draws `ExplorerState::rows` as one clickable row per visible entry and
//! dispatches the requests its expansion needs; the state owns the data.
//!
//! `rune_kit::Tree` would need a tree model owned by `ShellState`, so this phase draws the rows
//! `ExplorerState` already flattened. No virtualization: `ExplorerState` pages a directory at 200
//! entries, so the row count is bounded before it reaches the pane.

use paseo_proto::explorer::EntryKind;
use rune::{El, ScrollSpec, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Kit};

use super::shell::ShellState;
use super::theme;
use crate::explorer::state::{Row, RowKind};

/// Key of the "Hidden" toggle in the pane header.
pub const HIDDEN_TOGGLE_KEY: &str = "paseo_explorer_hidden";
/// Key of the label shown when the pane has no rows to draw.
pub const STATUS_LABEL_KEY: &str = "paseo_explorer_status";
/// Key of the scrollable row list.
pub const LIST_KEY: &str = "paseo_explorer_list";
/// Key of the control that relists the root and every expanded directory.
pub const REFRESH_KEY: &str = "paseo_explorer_refresh";

/// Points of left padding added per depth level.
const INDENT_STEP: f32 = 12.0;
/// Width of the chevron column, so files line up under directories.
const CHEVRON_WIDTH: f32 = 12.0;
/// Padding between the pane edge and the first column.
const EDGE_PADDING: f32 = 6.0;

/// Key of the explorer pane root.
pub fn pane_key() -> &'static str {
    "paseo_explorer"
}

/// Key of one explorer row, derived only from its path so it survives re-listings.
pub fn row_key(path: &str) -> String {
    format!("paseo_explorer_row_{path}")
}

/// Key of the "Show more" row of one directory, distinct from the directory's own row because
/// both carry the same path.
pub fn show_more_key(path: &str) -> String {
    format!("paseo_explorer_more_{path}")
}

/// Left padding, in points, for a row at `depth`.
#[allow(clippy::cast_precision_loss)]
pub fn indent_for_depth(depth: usize) -> f32 {
    // A depth larger than f32 can represent would need a directory tree no filesystem has.
    depth as f32 * INDENT_STEP
}

/// The glyph a row draws in its chevron column: directories point at their expansion, every
/// other row leaves the column empty.
pub fn chevron(kind: EntryKind, expanded: bool) -> &'static str {
    match (kind, expanded) {
        (EntryKind::Directory, true) => "▾",
        (EntryKind::Directory, false) => "▸",
        (EntryKind::File, _) => "",
    }
}

/// The one label a pane with no rows to draw shows, or `None` when the rows speak for themselves.
///
/// A missing workspace and a daemon failure outrank an empty listing, because they explain why
/// the listing never arrived.
pub fn status_label(cwd: Option<&str>, error: Option<&str>, rows: usize) -> Option<String> {
    if cwd.is_none() {
        return Some(String::from("Workspace is unavailable"));
    }
    if let Some(error) = error {
        return Some(error.to_string());
    }
    if rows == 0 {
        return Some(String::from("No files"));
    }
    None
}

/// Draws the file tree of the selected workspace.
#[must_use]
pub fn explorer_pane(state: &ShellState, kit: &Kit, dark: bool) -> El {
    // The pane is drawn from the themed kit, which already carries the appearance; the flag is
    // part of the pane signature the shell composes with.
    let _ = dark;
    let explorer = &state.app.explorer;
    let rows = explorer.rows();
    let pane = col()
        .key(pane_key())
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(kit.c.page)
        .child(header(explorer.shows_hidden(), kit));
    if let Some(label) = status_label(explorer.cwd(), explorer.error(), rows.len()) {
        return pane.child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .padding(EDGE_PADDING + 6.0)
                .child(
                    text(label)
                        .key(STATUS_LABEL_KEY)
                        .font(kit.ty.small)
                        .color(kit.c.text_faint)
                        .wrap(),
                ),
        );
    }
    let selected = explorer.selected();
    let mut list = col().w_full().gap(1.0);
    for item in &rows {
        list = list.child(row_el(item, selected, kit));
    }
    pane.child(
        col()
            .key(LIST_KEY)
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .padding(EDGE_PADDING)
            .scroll(ScrollSpec::default())
            .child(list),
    )
}

/// The pane header: its title and the toggle that reveals dot entries.
fn header(shows_hidden: bool, kit: &Kit) -> El {
    row()
        .w_full()
        .items_center()
        .gap(8.0)
        .px(12.0)
        .py(6.0)
        .child(
            text("Files")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base),
        )
        .child(el().grow(1.0))
        .child(
            Button::new("Refresh")
                .on_press(|state: &mut ShellState| {
                    let commands = state.app.explorer.refresh();
                    for command in commands {
                        state.dispatch(command);
                    }
                })
                .build(kit)
                .key(REFRESH_KEY),
        )
        .child(
            Button::new("Hidden")
                .variant(ButtonVariant::Ghost)
                .pressed(shows_hidden)
                .help("Show dot entries")
                .on_press(|state: &mut ShellState| {
                    let explorer = &mut state.app.explorer;
                    explorer.set_show_hidden(!explorer.shows_hidden());
                })
                .build(kit)
                .key(HIDDEN_TOGGLE_KEY),
        )
}

/// One row, already resolved to the element and handler its kind deserves.
fn row_el(item: &Row, selected: Option<&str>, kit: &Kit) -> El {
    match item.kind {
        RowKind::ShowMore => show_more_row(item, kit),
        RowKind::Entry(kind) => {
            let is_selected = selected == Some(item.path.as_str());
            entry_row(item, kind, is_selected, kit)
        }
    }
}

/// A file or a directory: its chevron, its name and the dispatch its press runs.
fn entry_row(item: &Row, kind: EntryKind, selected: bool, kit: &Kit) -> El {
    let mut line = row()
        .w_full()
        .items_center()
        .gap(4.0)
        .py(2.0)
        .pl(indent_for_depth(item.depth) + EDGE_PADDING)
        .pr(EDGE_PADDING)
        .radius(kit.radius.sm)
        .child(chevron_cell(kind, item.expanded, kit))
        .child(
            text(item.name.clone())
                .font(kit.ty.small)
                .color(if item.name.starts_with('.') {
                    kit.c.text_faint
                } else {
                    kit.c.text_base
                })
                .truncate(),
        );
    if selected {
        line = line.fill(kit.c.layer_02);
    }
    let path = item.path.clone();
    match kind {
        EntryKind::Directory => line.on_press(move |state: &mut ShellState| {
            let commands = state.app.explorer.toggle(&path);
            for command in commands {
                state.dispatch(command);
            }
        }),
        EntryKind::File => line.on_press(move |state: &mut ShellState| {
            state.app.explorer.select(Some(&path));
        }),
    }
    .key(row_key(&item.path))
}

/// The fixed-width column that keeps names aligned whether or not the row has a chevron.
fn chevron_cell(kind: EntryKind, expanded: bool, kit: &Kit) -> El {
    let mut cell = row().w(CHEVRON_WIDTH).justify_center();
    let glyph = chevron(kind, expanded);
    if !glyph.is_empty() {
        cell = cell.child(text(glyph).font(theme::mono(kit)).color(kit.c.text_faint));
    }
    cell
}

/// The row that reveals the next page of its directory.
fn show_more_row(item: &Row, kit: &Kit) -> El {
    let path = item.path.clone();
    row()
        .w_full()
        .items_center()
        .py(2.0)
        .pl(indent_for_depth(item.depth) + EDGE_PADDING + CHEVRON_WIDTH + 4.0)
        .pr(EDGE_PADDING)
        .radius(kit.radius.sm)
        .child(
            text(item.name.clone())
                .font(kit.ty.small)
                .color(kit.c.text_faint),
        )
        .on_press(move |state: &mut ShellState| state.app.explorer.show_more(&path))
        .key(show_more_key(&item.path))
}

#[cfg(test)]
mod tests;
