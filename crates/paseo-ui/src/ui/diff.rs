//! Diff pane: one comparison, unified or split, with hunk navigation.
//!
//! Ledger T10. The pane draws `rune_kit::DiffView` over `DiffState` and owns only how the mode, the
//! hunk counter and the states are presented; the open comparison itself lives in `crate::diff`.

use paseo_proto::diff_frame::DiffErrorCode;
use rune::{Color, El, Key, KeyEvent, Tx, col, el, row, text};
use rune_kit::diff::{DiffMode, DiffView, FileDiff, LineRange, LineRef, Side};
use rune_kit::{Button, Kit};

use super::shell::ShellState;
use super::theme;
use crate::diff::state::{ComparePreset, CompareSelection, DiffUpdate};

/// Shown when a cap cut the patch short (upstream `diff_too_large`).
pub const TOO_LARGE: &str = "This diff is too large to preview";
/// Shown when the patch parses to no files (upstream `git/diff-pane.tsx`).
pub const NO_CHANGES: &str = "No changes to display";
/// Shown instead of the daemon's message when the workspace is not a repository.
pub const NOT_A_REPOSITORY: &str = "Not a git repository";

/// Label of the toggle that reads the comparison from the merge base.
pub const MERGE_BASE_LABEL: &str = "Merge base";
/// Label of the toggle that drops whitespace-only changes.
pub const IGNORE_WHITESPACE_LABEL: &str = "Ignore whitespace";

const VIEW_KEY: &str = "paseo_diff_view";
const MODE_UNIFIED_KEY: &str = "paseo_diff_mode_unified";
const MODE_SPLIT_KEY: &str = "paseo_diff_mode_split";
const WRAP_KEY: &str = "paseo_diff_wrap";
const PREV_HUNK_KEY: &str = "paseo_diff_prev_hunk";
const NEXT_HUNK_KEY: &str = "paseo_diff_next_hunk";
const STATE_KEY: &str = "paseo_diff_state";
const TOO_LARGE_KEY: &str = "paseo_diff_too_large";
const OMITTED_KEY: &str = "paseo_diff_omitted";
const OMITTED_TITLE_KEY: &str = "paseo_diff_omitted_title";
const EMPTY_KEY: &str = "paseo_diff_empty";

/// Key of the pane body.
pub fn pane_key() -> &'static str {
    "paseo_diff_pane"
}

/// Key of the mode, wrap, flag and hunk toolbar.
pub fn toolbar_key() -> &'static str {
    "paseo_diff_toolbar"
}

/// Key of the compare row at the top of the toolbar.
pub fn compare_row_key() -> &'static str {
    "paseo_diff_compare_row"
}

/// Key of the hunk counter label.
pub fn counter_key() -> &'static str {
    "paseo_diff_counter"
}

/// Key of the control that releases the open comparison.
pub const CLOSE_KEY: &str = "paseo_diff_close";

/// Key of the toggle that reads the comparison from the merge base.
pub const MERGE_BASE_KEY: &str = "paseo_diff_merge_base";

/// Key of the toggle that drops whitespace-only changes.
pub const IGNORE_WHITESPACE_KEY: &str = "paseo_diff_ignore_whitespace";

/// The label the toolbar shows for one compare preset.
#[must_use]
pub fn preset_label(preset: ComparePreset) -> &'static str {
    match preset {
        ComparePreset::HeadWorktree => "HEAD..Worktree",
        ComparePreset::IndexWorktree => "Index..Worktree",
        ComparePreset::HeadIndex => "HEAD..Index",
        ComparePreset::EmptyWorktree => "Empty..Worktree",
    }
}

/// The key of one compare preset's control.
#[must_use]
pub fn preset_key(preset: ComparePreset) -> &'static str {
    match preset {
        ComparePreset::HeadWorktree => "paseo_diff_compare_head_worktree",
        ComparePreset::IndexWorktree => "paseo_diff_compare_index_worktree",
        ComparePreset::HeadIndex => "paseo_diff_compare_head_index",
        ComparePreset::EmptyWorktree => "paseo_diff_compare_empty_worktree",
    }
}

/// Key of one omitted path's stub.
pub fn omitted_stub_key(path: &str) -> String {
    format!("paseo_diff_omitted_{path}")
}

/// One hunk of the comparison, found by walking the files in the order the pane navigates them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HunkRef {
    /// Index in `DiffState::files`.
    pub file: usize,
    /// Index in that file's `hunks`.
    pub hunk: usize,
}

/// The single line a state that draws no patch shows, or `None` while files are drawn.
pub fn state_label(update: &DiffUpdate) -> Option<String> {
    match update {
        DiffUpdate::Idle => Some(String::from("No comparison open")),
        DiffUpdate::Loading => Some(String::from("Loading files...")),
        DiffUpdate::Failed { code, message } => Some(match code {
            DiffErrorCode::NotGitRepo => String::from(NOT_A_REPOSITORY),
            _ => message.clone(),
        }),
        DiffUpdate::Ready { .. } => None,
    }
}

/// Every hunk of the comparison, in navigation order.
pub fn hunk_refs(files: &[FileDiff]) -> Vec<HunkRef> {
    files
        .iter()
        .enumerate()
        .flat_map(|(file, diff)| (0..diff.hunks.len()).map(move |hunk| HunkRef { file, hunk }))
        .collect()
}

/// How many hunks the comparison holds.
pub fn hunk_total(files: &[FileDiff]) -> usize {
    files.iter().map(|diff| diff.hunks.len()).sum()
}

/// The hunk the next or previous press reaches, `None` at either end of the comparison.
pub fn step_hunk(current: Option<usize>, total: usize, forward: bool) -> Option<usize> {
    if total == 0 {
        return None;
    }
    let Some(current) = current else {
        return forward.then_some(0);
    };
    if forward {
        current.checked_add(1).filter(|next| *next < total)
    } else {
        current.min(total).checked_sub(1)
    }
}

/// The hunk index whose lines hold `selection`'s starting line.
pub fn hunk_index_at(files: &[FileDiff], selection: LineRange) -> Option<usize> {
    let start = selection.start;
    hunk_refs(files).into_iter().position(|hunk| {
        hunk.file == selection.file
            && files[hunk.file].hunks[hunk.hunk]
                .lines
                .iter()
                .any(|line| line.number(start.side) == Some(start.line))
    })
}

/// Where navigation puts the selection for one hunk: its first line, preferring the new side.
pub fn hunk_target(files: &[FileDiff], hunk: HunkRef) -> Option<(usize, LineRef)> {
    let lines: &[rune_kit::diff::Line] = &files.get(hunk.file)?.hunks.get(hunk.hunk)?.lines;
    let line = lines
        .iter()
        .find(|line| line.new.is_some())
        .or_else(|| lines.iter().find(|line| line.old.is_some()))?;
    let side = if line.new.is_some() {
        Side::New
    } else {
        Side::Old
    };
    Some((hunk.file, LineRef::new(side, line.number(side)?)))
}

/// The `<n>/<total> hunks` counter the pane shows, `0` while no hunk is selected.
pub fn hunk_counter(selection: Option<LineRange>, files: &[FileDiff]) -> String {
    let total = hunk_total(files);
    let current = selection
        .and_then(|selection| hunk_index_at(files, selection))
        .map_or(0, |index| index.saturating_add(1));
    format!("{current}/{total} hunks")
}

/// Draws the open comparison, or the state that says why there is none.
///
/// The toolbar stays mounted through every state: a compare, a flag or the close control must
/// stay reachable while a comparison loads or after one failed, not only once files are drawn.
pub fn diff_pane(state: &ShellState, kit: &Kit, _dark: bool) -> El {
    let pane = col()
        .key(pane_key())
        .w_full()
        .h_full()
        .min_h(0.0)
        .gap(6.0)
        .padding(8.0)
        .focusable(true)
        .on_key(|state: &mut ShellState, event: &KeyEvent, tx: &mut Tx| on_key(state, event, tx))
        .child(toolbar(state, kit));
    match state.app.diff.update() {
        DiffUpdate::Ready {
            too_large, omitted, ..
        } => ready(state, kit, pane, *too_large, omitted),
        other => {
            let label = state_label(other).unwrap_or_default();
            pane.child(
                text(label)
                    .key(STATE_KEY)
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            )
        }
    }
}

fn ready(state: &ShellState, kit: &Kit, mut pane: El, too_large: bool, omitted: &[String]) -> El {
    pane = pane.child(counter_row(state, kit));
    if too_large {
        pane = pane.child(note(TOO_LARGE, TOO_LARGE_KEY, kit.c.warning.fg, kit));
    }
    if !omitted.is_empty() {
        pane = pane.child(omitted_stubs(omitted, kit));
    }
    if state.diff_view.files().is_empty() {
        return pane.child(note(NO_CHANGES, EMPTY_KEY, kit.c.text_faint, kit));
    }
    pane.child(comparison(state, kit))
}

fn toolbar(state: &ShellState, kit: &Kit) -> El {
    col()
        .key(toolbar_key())
        .w_full()
        .gap(6.0)
        .child(compare_row(state, kit))
        .child(view_row(state, kit))
}

/// The comparison the pane reads, one button per preset, and the control that releases it.
fn compare_row(state: &ShellState, kit: &Kit) -> El {
    let mut bar = row()
        .key(compare_row_key())
        .w_full()
        .items_center()
        .gap(6.0);
    for preset in ComparePreset::ALL {
        bar = bar.child(preset_button(preset, state.compare, kit));
    }
    bar.child(el().grow(1.0)).child(
        Button::new("Close")
            .on_press(|state: &mut ShellState| {
                state.close_diff();
            })
            .build(kit)
            .key(CLOSE_KEY),
    )
}

/// How the open comparison is drawn and what it ignores.
fn view_row(state: &ShellState, kit: &Kit) -> El {
    let mode = state.diff_view.mode();
    let wrap = state.diff_view.wrap();
    let mut bar = row()
        .w_full()
        .items_center()
        .gap(6.0)
        .child(mode_button(
            "Unified",
            DiffMode::Unified,
            mode == DiffMode::Unified,
            MODE_UNIFIED_KEY,
            kit,
        ))
        .child(mode_button(
            "Split",
            DiffMode::Split,
            mode == DiffMode::Split,
            MODE_SPLIT_KEY,
            kit,
        ))
        .child(
            Button::new(if wrap { "No wrap" } else { "Wrap" })
                .pressed(wrap)
                .on_press(move |state: &mut ShellState| state.diff_view.set_wrap(!wrap))
                .build(kit)
                .key(WRAP_KEY),
        )
        .child(prev_button(kit))
        .child(next_button(kit))
        .child(el().grow(1.0));
    if state.compare.takes_merge_base() {
        bar = bar.child(merge_base_button(state.compare, kit));
    }
    bar.child(ignore_whitespace_button(state.compare, kit))
}

fn preset_button(preset: ComparePreset, selection: CompareSelection, kit: &Kit) -> El {
    Button::new(preset_label(preset))
        .pressed(selection.preset() == preset)
        .on_press(move |state: &mut ShellState| {
            state.select_compare_preset(preset);
        })
        .build(kit)
        .key(preset_key(preset))
}

fn merge_base_button(selection: CompareSelection, kit: &Kit) -> El {
    Button::new(MERGE_BASE_LABEL)
        .pressed(selection.merge_base())
        .help("Compare from the merge base of the two sides")
        .on_press(|state: &mut ShellState| {
            state.toggle_merge_base();
        })
        .build(kit)
        .key(MERGE_BASE_KEY)
}

fn ignore_whitespace_button(selection: CompareSelection, kit: &Kit) -> El {
    Button::new(IGNORE_WHITESPACE_LABEL)
        .pressed(selection.ignore_whitespace())
        .help("Ignore whitespace-only changes")
        .on_press(|state: &mut ShellState| {
            state.toggle_ignore_whitespace();
        })
        .build(kit)
        .key(IGNORE_WHITESPACE_KEY)
}

fn mode_button(label: &str, mode: DiffMode, active: bool, key: &'static str, kit: &Kit) -> El {
    Button::new(label)
        .pressed(active)
        .on_press(move |state: &mut ShellState| state.diff_view.set_mode(mode))
        .build(kit)
        .key(key)
}

fn prev_button(kit: &Kit) -> El {
    Button::new("Prev hunk")
        .help("Previous hunk (Ctrl+Up)")
        .on_press_tx(|state: &mut ShellState, tx: &mut Tx| {
            move_hunk(state, false, tx);
        })
        .build(kit)
        .key(PREV_HUNK_KEY)
}

fn next_button(kit: &Kit) -> El {
    Button::new("Next hunk")
        .help("Next hunk (Ctrl+Down)")
        .on_press_tx(|state: &mut ShellState, tx: &mut Tx| {
            move_hunk(state, true, tx);
        })
        .build(kit)
        .key(NEXT_HUNK_KEY)
}

fn counter_row(state: &ShellState, kit: &Kit) -> El {
    row().w_full().items_center().child(
        text(hunk_counter(
            state.diff_view.selection(),
            state.diff_view.files(),
        ))
        .key(counter_key())
        .font(theme::mono(kit))
        .color(kit.c.text_muted),
    )
}

fn omitted_stubs(paths: &[String], kit: &Kit) -> El {
    let mut section = col().key(OMITTED_KEY).w_full().gap(2.0).child(note(
        "Omitted files",
        OMITTED_TITLE_KEY,
        kit.c.text_muted,
        kit,
    ));
    for path in paths {
        section = section.child(
            row()
                .w_full()
                .padding(6.0)
                .radius(kit.radius.sm)
                .fill(kit.c.layer_02)
                .child(
                    text(path.clone())
                        .key(omitted_stub_key(path))
                        .font(theme::mono(kit))
                        .color(kit.c.text_faint),
                ),
        );
    }
    section
}

fn comparison(state: &ShellState, kit: &Kit) -> El {
    DiffView::new(
        |state: &ShellState| &state.diff_view,
        |state: &mut ShellState| &mut state.diff_view,
    )
    .key(VIEW_KEY)
    .scroll_bar(true)
    .build(state, kit)
}

fn note(message: &str, key: &'static str, color: Color, kit: &Kit) -> El {
    text(message.to_string())
        .key(key)
        .font(kit.ty.small)
        .color(color)
}

/// Moves the selection to the previous or next hunk and scrolls it below the sticky header.
fn move_hunk(state: &mut ShellState, forward: bool, tx: &mut Tx) -> bool {
    let target = {
        let files = state.diff_view.files();
        let current = state
            .diff_view
            .selection()
            .and_then(|selection| hunk_index_at(files, selection));
        step_hunk(current, hunk_total(files), forward)
            .and_then(|index| hunk_refs(files).get(index).copied())
            .and_then(|hunk| hunk_target(files, hunk))
    };
    let Some((file, line)) = target else {
        return false;
    };
    state
        .diff_view
        .set_selection(Some(LineRange::line(file, line)));
    state.diff_view.scroll_to_line(file, line, tx);
    true
}

/// Ctrl+Down and Ctrl+Up over the focused pane, so the rest of the shell keeps its arrows.
fn on_key(state: &mut ShellState, event: &KeyEvent, tx: &mut Tx) -> bool {
    if !event.mods.ctrl {
        return false;
    }
    match &event.key {
        Key::Down => move_hunk(state, true, tx),
        Key::Up => move_hunk(state, false, tx),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
