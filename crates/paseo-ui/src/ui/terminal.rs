//! Terminal pane: the active session as one fixed-cell grid, its header, keys and scrollback.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use paseo_proto::terminal::{TerminalActivity, TerminalActivityState, TerminalAttentionReason};
use rune::{
    El, GridRow, Key, KeyEvent, Mods, Span, TextStyle, Tx, WheelEvent, col, el, grid, row, text,
};
use rune_kit::{Button, Kit};

use super::shell::ShellState;
use super::terminal_palette::AnsiPalette;
use super::theme;
use super::{
    TERMINAL_BOTTOM_KEY, TERMINAL_EMPTY_KEY, TERMINAL_GRID_KEY, TERMINAL_HEADER_KEY,
    TERMINAL_LIFECYCLE_KEY,
};
use crate::terminal::keys::{KeyPress, Modifiers};
use crate::terminal::project::{RowModel, project_row};
use crate::terminal::screen::{Size, TerminalScreen};
use crate::terminal::state::TerminalSession;

/// Pane-local render state kept across frames: the shaped rows, the last measured viewport and
/// the terminal the pane is showing.
#[derive(Default)]
pub struct TerminalPane {
    cache: RefCell<RowCache>,
    metrics: Cell<(f32, f32)>,
    measured: Cell<Option<Size>>,
    /// The terminal last shown, kept after it exits so the pane can report the exit.
    pub shown: Option<String>,
    /// Whether the grid viewport owns the keyboard.
    pub focused: bool,
}

/// The rows shaped for the last frame, with the projection they were shaped from.
#[derive(Default)]
struct RowCache {
    rows: Vec<CachedRow>,
    cursor: Option<(u16, u16)>,
}

struct CachedRow {
    model: RowModel,
    row: Rc<GridRow>,
}

impl TerminalPane {
    /// Records the terminal cell metrics the grid is drawn with.
    pub fn note_metrics(&self, cell_w: f32, cell_h: f32) {
        self.metrics.set((cell_w, cell_h));
    }

    /// The terminal cell metrics last recorded, in points.
    pub fn cell_metrics(&self) -> (f32, f32) {
        self.metrics.get()
    }

    /// Records the viewport size the grid was last laid out at, returning whether it changed.
    pub fn note_size(&self, width: f32, height: f32) -> bool {
        let (cell_w, cell_h) = self.metrics.get();
        if cell_w <= 0.0 || cell_h <= 0.0 {
            return false;
        }
        let size = Size::new(cells(height / cell_h), cells(width / cell_w));
        if self.measured.get() == Some(size) {
            return false;
        }
        self.measured.set(Some(size));
        true
    }

    /// The viewport size last reported by layout, when one was.
    pub fn measured(&self) -> Option<Size> {
        self.measured.get()
    }

    /// Shapes the visible rows, handing back the previous `Rc` for every row whose projection and
    /// cursor state did not change.
    pub fn grid_rows(
        &self,
        screen: &TerminalScreen,
        palette: &AnsiPalette,
        style: TextStyle,
    ) -> Vec<Rc<GridRow>> {
        let size = screen.size();
        let cursor =
            (screen.cursor_visible() && screen.scroll_offset() == 0).then(|| screen.cursor());
        let mut cache = self.cache.borrow_mut();
        let previous = cache.cursor;
        cache.cursor = cursor;
        let mut rows = Vec::with_capacity(usize::from(size.rows));
        for row in 0..size.rows {
            let model = project_row(screen, row, palette);
            let touched = previous.is_some_and(|(cached, _)| cached == row)
                || cursor.is_some_and(|(current, _)| current == row);
            let reusable = !touched
                && cache
                    .rows
                    .get(usize::from(row))
                    .is_some_and(|cached| cached.model == model);
            if reusable {
                rows.push(Rc::clone(&cache.rows[usize::from(row)].row));
                continue;
            }
            let column = cursor
                .filter(|(current, _)| *current == row)
                .map(|(_, column)| column);
            let shaped = Rc::new(build_row(screen, row, &model, palette, style, column));
            let cached = CachedRow {
                model,
                row: Rc::clone(&shaped),
            };
            let index = usize::from(row);
            if index < cache.rows.len() {
                cache.rows[index] = cached;
            } else {
                cache.rows.push(cached);
            }
            rows.push(shaped);
        }
        cache.rows.truncate(usize::from(size.rows));
        rows
    }
}

/// Builds the terminal pane for the terminal the shell is showing.
pub fn terminal_pane(state: &ShellState, kit: &Kit, dark: bool) -> El {
    let palette = if dark {
        AnsiPalette::dark()
    } else {
        AnsiPalette::light()
    }
    .with_defaults(kit.c.text_base, kit.c.page);
    let Some(terminal_id) = shown_terminal(state) else {
        return empty_state(state, kit);
    };
    let mut header = row()
        .w_full()
        .px(12.0)
        .py(6.0)
        .items_center()
        .gap(8.0)
        .child(
            text(terminal_title(state, terminal_id))
                .key(TERMINAL_HEADER_KEY)
                .font(kit.ty.small_medium)
                .color(kit.c.text_base),
        )
        .child(el().grow(1.0));
    let (label, color) = lifecycle(state, terminal_id, kit);
    header = header.child(
        text(label)
            .key(TERMINAL_LIFECYCLE_KEY)
            .font(kit.ty.small)
            .color(color),
    );
    let scrolled = state
        .app
        .terminal
        .session(terminal_id)
        .is_some_and(|session| session.screen.scroll_offset() > 0);
    if scrolled {
        header = header.child(
            Button::new("Bottom")
                .on_press(|state: &mut ShellState| {
                    state.terminal_to_bottom();
                })
                .build(kit)
                .key(TERMINAL_BOTTOM_KEY),
        );
    }
    let mut pane = col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(palette.background)
        .child(header);
    let Some(session) = state.app.terminal.session(terminal_id) else {
        return pane;
    };
    if session.exited || session.error.is_some() {
        return pane;
    }
    pane = pane.child(grid_viewport(state, session, &palette, kit));
    pane
}

fn empty_state(state: &ShellState, kit: &Kit) -> El {
    let detail = state
        .app
        .terminal
        .error_for(state.app.selected_workspace_id.as_deref())
        .map_or_else(
            || "No terminal selected.".to_string(),
            |error| format!("No terminal selected. {error}"),
        );
    col().w_full().h_full().min_h(0.0).padding(16.0).child(
        text(detail)
            .key(TERMINAL_EMPTY_KEY)
            .font(kit.ty.small)
            .color(kit.c.text_faint),
    )
}

fn grid_viewport(
    state: &ShellState,
    session: &TerminalSession,
    palette: &AnsiPalette,
    kit: &Kit,
) -> El {
    let style = theme::mono(kit);
    let cell_w = rune::text::advance("M", style).max(1.0);
    let cell_h = line_height(style).max(1.0);
    state.terminal_pane.note_metrics(cell_w, cell_h);
    let size = session.screen.size();
    let rows = state
        .terminal_pane
        .grid_rows(&session.screen, palette, style);
    let mut screen = grid(size.cols, cell_w, cell_h, rows)
        .w(f32::from(size.cols) * cell_w)
        .h(f32::from(size.rows) * cell_h);
    if session.screen.cursor_visible() && session.screen.scroll_offset() == 0 {
        let (row, column) = session.screen.cursor();
        screen = screen.grid_caret(column.min(size.cols.saturating_sub(1)), row);
    }
    col()
        .key(TERMINAL_GRID_KEY)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .focusable(true)
        .focus_ring(2.0, -2.0, kit.c.border_focus)
        .on_key(|state: &mut ShellState, event: &KeyEvent, tx: &mut Tx| on_key(state, event, tx))
        .on_wheel(|state: &mut ShellState, event: WheelEvent, tx: &mut Tx| {
            on_wheel(state, event, tx)
        })
        .on_focus_change(|state: &mut ShellState, focused, tx| {
            state.terminal_pane.focused = focused;
            if focused {
                state.claim_terminal();
                tx.request_poll();
            }
        })
        .on_layout_tx(
            |state: &mut ShellState, [_x, _y, width, height], tx: &mut Tx| {
                tx.live_only();
                if state.terminal_pane.note_size(width, height) {
                    tx.request_poll();
                }
            },
        )
        .child(screen)
}

fn on_key(state: &mut ShellState, event: &KeyEvent, tx: &mut Tx) -> bool {
    if !event.mods.ctrl && !event.mods.alt {
        let page = state
            .app
            .terminal
            .active_session()
            .map_or(1, |session| session.screen.size().rows.max(1));
        let page = i32::from(page);
        if event.key == Key::PageUp && state.terminal_scroll_by(page) {
            tx.instant();
            return true;
        }
        if event.key == Key::PageDown && state.terminal_scroll_by(-page) {
            tx.instant();
            return true;
        }
    }
    let Some(key) = key_press(&event.key, event.mods.shift) else {
        return false;
    };
    if state.terminal_key(key, modifiers(event.mods)) {
        tx.instant();
        true
    } else {
        false
    }
}

fn on_wheel(state: &mut ShellState, event: WheelEvent, tx: &mut Tx) -> bool {
    let (_, cell_h) = state.terminal_pane.cell_metrics();
    if cell_h <= 0.0 {
        return false;
    }
    let rows = scroll_rows(event.dy / cell_h);
    if rows == 0 {
        return false;
    }
    if state.terminal_scroll_by(rows) {
        tx.instant();
        true
    } else {
        false
    }
}

fn key_press(key: &Key, shift: bool) -> Option<KeyPress> {
    match key {
        Key::Text(text) => {
            let mut characters = text.chars();
            let first = characters.next()?;
            characters.next().is_none().then_some(KeyPress::Char(first))
        }
        Key::Enter => Some(KeyPress::Enter),
        Key::Backspace => Some(KeyPress::Backspace),
        Key::Delete => Some(KeyPress::Delete),
        Key::Left => Some(KeyPress::Left),
        Key::Right => Some(KeyPress::Right),
        Key::Up => Some(KeyPress::Up),
        Key::Down => Some(KeyPress::Down),
        Key::Home => Some(KeyPress::Home),
        Key::End => Some(KeyPress::End),
        Key::PageUp => Some(KeyPress::PageUp),
        Key::PageDown => Some(KeyPress::PageDown),
        Key::Insert => Some(KeyPress::Insert),
        Key::Escape => Some(KeyPress::Escape),
        Key::Tab if shift => Some(KeyPress::BackTab),
        Key::Tab => Some(KeyPress::Tab),
        Key::Function(number) => Some(KeyPress::Function(*number)),
        // On Windows and Linux the primary modifier is Control, so Ctrl+letter arrives as a
        // Command key and becomes a control byte. On macOS it is Command, which belongs to the
        // app's own shortcuts rather than to the terminal.
        Key::Command(character) => {
            if matches!(rune::KeyPlatform::current(), rune::KeyPlatform::Mac) {
                None
            } else {
                Some(KeyPress::Char(*character))
            }
        }
        _ => None,
    }
}

const fn modifiers(mods: Mods) -> Modifiers {
    Modifiers {
        ctrl: mods.ctrl,
        alt: mods.alt,
        shift: mods.shift,
        meta: mods.logo,
    }
}

/// Rounds a point scroll delta down to whole rows, in the direction the window moves: a positive
/// delta moves the content down and so shows older rows.
#[allow(clippy::cast_possible_truncation)]
fn scroll_rows(rows: f32) -> i32 {
    if !rows.is_finite() {
        return 0;
    }
    // Float-to-int casts saturate, so a huge delta clamps to the row range instead of wrapping.
    rows.round() as i32
}

/// Rounds a point measurement down to whole cells, clamped to at least one.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn cells(value: f32) -> u16 {
    if !value.is_finite() {
        return 1;
    }
    // Clamped to `1..=u16::MAX` before the cast, so it neither truncates nor loses the sign.
    value.floor().clamp(1.0, f32::from(u16::MAX)) as u16
}

fn line_height(style: TextStyle) -> f32 {
    if style.line_height > 0.0 {
        style.line_height
    } else {
        style.size * 1.25
    }
}

fn build_row(
    screen: &TerminalScreen,
    row: u16,
    model: &RowModel,
    palette: &AnsiPalette,
    style: TextStyle,
    cursor: Option<u16>,
) -> GridRow {
    let mut spans: Vec<Span> = model
        .spans
        .iter()
        .map(|span| {
            let mut out = Span::new(span.range.start, span.range.end).color(span.fg);
            if span.bold {
                out = out.weight(600.0);
            }
            if span.italic {
                out = out.italic();
            }
            if span.underline {
                out = out.underline(span.fg);
            }
            out
        })
        .collect();
    let cursor_range = cursor.and_then(|column| cursor_bytes(screen, row, column));
    if let Some((start, end)) = cursor_range {
        spans.push(Span::new(start, end).color(palette.background));
    }
    let mut drawn = GridRow::new(model.text.clone(), spans, style);
    for fill in &model.fills {
        drawn = drawn.fill(fill.start, fill.end, fill.color);
    }
    if let Some(column) = cursor.filter(|_| cursor_range.is_some()) {
        drawn = drawn.fill(column, column.saturating_add(1), palette.foreground);
    }
    drawn
}

/// Byte range of the character drawn at `column` of one row, using the same column walk the
/// projection uses (wide continuations carry no character of their own).
fn cursor_bytes(screen: &TerminalScreen, row: u16, column: u16) -> Option<(usize, usize)> {
    let mut offset = 0;
    for cell_column in 0..screen.size().cols {
        let cell = screen.cell(row, cell_column)?;
        if cell.is_wide_continuation() {
            continue;
        }
        let end = offset + cell.contents().len().max(1);
        if cell_column == column {
            return Some((offset, end));
        }
        offset = end;
    }
    None
}

fn shown_terminal(state: &ShellState) -> Option<&str> {
    if let Some(active) = state.app.terminal.active.as_deref() {
        return Some(active);
    }
    state.terminal_pane.shown.as_deref().filter(|terminal_id| {
        state
            .app
            .terminal
            .session(terminal_id)
            .is_some_and(|session| session.exited || session.error.is_some())
    })
}

fn terminal_title(state: &ShellState, terminal_id: &str) -> String {
    for list in state.app.terminal.lists.values() {
        let Some(info) = list
            .terminals
            .iter()
            .find(|terminal| terminal.id == terminal_id)
        else {
            continue;
        };
        if let Some(title) = info.title.as_deref().map(str::trim)
            && !title.is_empty()
        {
            return title.to_string();
        }
        let name = info.name.trim();
        if !name.is_empty() {
            return name.to_string();
        }
    }
    String::from("Terminal")
}

fn lifecycle(state: &ShellState, terminal_id: &str, kit: &Kit) -> (String, rune::Color) {
    let Some(session) = state.app.terminal.session(terminal_id) else {
        return (String::from("Connecting"), kit.c.text_muted);
    };
    if let Some(error) = session.error.as_deref() {
        return (error.to_string(), kit.c.danger.fg);
    }
    if session.exited {
        return (String::from("Terminal exited"), kit.c.text_muted);
    }
    if let Some(reason) = session.attention.as_deref() {
        return (attention_label(reason), kit.c.warning.fg);
    }
    if !session.attached() {
        return (String::from("Connecting"), kit.c.text_muted);
    }
    if let Some(activity) = terminal_activity(state, terminal_id) {
        return activity_label(activity, kit);
    }
    (String::from("Connected"), kit.c.success.fg)
}

fn terminal_activity(state: &ShellState, terminal_id: &str) -> Option<TerminalActivity> {
    state
        .app
        .terminal
        .lists
        .values()
        .flat_map(|list| list.terminals.iter())
        .find(|terminal| terminal.id == terminal_id)
        .and_then(|terminal| terminal.activity)
}

fn activity_label(activity: TerminalActivity, kit: &Kit) -> (String, rune::Color) {
    match (activity.state, activity.attention_reason) {
        (TerminalActivityState::Attention, Some(reason)) => {
            (attention_reason_label(reason), kit.c.warning.fg)
        }
        (TerminalActivityState::Attention, None) => (String::from("Attention"), kit.c.warning.fg),
        (TerminalActivityState::Working, _) => (String::from("Working"), kit.c.info.fg),
        (TerminalActivityState::Idle, _) => (String::from("Idle"), kit.c.text_muted),
    }
}

fn attention_label(reason: &str) -> String {
    match reason {
        "needs_input" => String::from("Needs input"),
        "finished" => String::from("Finished"),
        other => other.to_string(),
    }
}

fn attention_reason_label(reason: TerminalAttentionReason) -> String {
    match reason {
        TerminalAttentionReason::Finished => String::from("Finished"),
        TerminalAttentionReason::NeedsInput => String::from("Needs input"),
    }
}

#[cfg(test)]
mod tests;
