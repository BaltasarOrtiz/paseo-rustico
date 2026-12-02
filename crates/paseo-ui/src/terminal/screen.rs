//! One terminal screen backed by the same `vt100` parser the daemon uses.

use core::num::NonZeroU16;

/// Rows of history retained by the pane, matching the daemon's own retention.
pub const SCROLLBACK_ROWS: usize = 10_000;

/// Visible dimensions of a terminal screen, in cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Size {
    /// Visible rows.
    pub rows: u16,
    /// Visible columns.
    pub cols: u16,
}

impl Size {
    /// Builds a size with each dimension clamped to at least one cell.
    #[must_use]
    pub fn new(rows: u16, cols: u16) -> Self {
        Self {
            rows: rows.max(1),
            cols: cols.max(1),
        }
    }

    const fn rows_non_zero(self) -> NonZeroU16 {
        match NonZeroU16::new(self.rows) {
            Some(rows) => rows,
            None => NonZeroU16::MIN,
        }
    }

    const fn cols_non_zero(self) -> NonZeroU16 {
        match NonZeroU16::new(self.cols) {
            Some(cols) => cols,
            None => NonZeroU16::MIN,
        }
    }
}

/// A parsed terminal screen plus its scrollback window.
pub struct TerminalScreen {
    parser: vt100::Parser,
    size: Size,
    generation: u64,
}

impl TerminalScreen {
    /// Creates an empty screen of the given size.
    #[must_use]
    pub fn new(size: Size) -> Self {
        let size = Size::new(size.rows, size.cols);
        Self {
            parser: vt100::Parser::new(size.rows_non_zero(), size.cols_non_zero(), SCROLLBACK_ROWS),
            size,
            generation: 0,
        }
    }

    /// Visible dimensions.
    #[must_use]
    pub const fn size(&self) -> Size {
        self.size
    }

    /// Monotonic counter bumped whenever the visible content may have changed.
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    fn bump(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// Feeds raw terminal bytes, in order, exactly as they arrived on the wire.
    ///
    /// `vte` keeps its own UTF-8 and escape state, so a character or escape
    /// sequence split across two chunks is decoded correctly.
    pub fn feed(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.parser.process(bytes);
        self.bump();
    }

    /// Drops all state, as required before applying a fresh daemon snapshot.
    pub fn reset(&mut self) {
        self.parser = vt100::Parser::new(
            self.size.rows_non_zero(),
            self.size.cols_non_zero(),
            SCROLLBACK_ROWS,
        );
        self.bump();
    }

    /// Changes the visible dimensions without losing retained history.
    pub fn resize(&mut self, size: Size) {
        let size = Size::new(size.rows, size.cols);
        if size == self.size {
            return;
        }
        self.size = size;
        self.parser
            .set_size(size.rows_non_zero(), size.cols_non_zero());
        self.bump();
    }

    /// One cell of the window, or `None` outside the grid.
    #[must_use]
    pub fn cell(&self, row: u16, col: u16) -> Option<&vt100::Cell> {
        self.parser.screen().cell(row, col)
    }

    /// Cursor position as `(row, col)` inside the visible window.
    #[must_use]
    pub fn cursor(&self) -> (u16, u16) {
        self.parser.screen().cursor_position()
    }

    /// Whether the parser currently draws a cursor.
    #[must_use]
    pub fn cursor_visible(&self) -> bool {
        !self.parser.screen().hide_cursor()
    }

    /// Whether the program asked for application cursor keys (`DECCKM`).
    #[must_use]
    pub fn application_cursor(&self) -> bool {
        self.parser.screen().application_cursor()
    }

    /// Whether the program enabled bracketed paste.
    #[must_use]
    pub fn bracketed_paste(&self) -> bool {
        self.parser.screen().bracketed_paste()
    }

    /// Whether the alternate screen is active.
    #[must_use]
    pub fn alternate_screen(&self) -> bool {
        self.parser.screen().alternate_screen()
    }

    /// Rows currently retained above the window.
    #[must_use]
    pub fn scrollback_len(&self) -> usize {
        self.parser.screen().scrollback_len()
    }

    /// Rows the window is scrolled back from the live screen; `0` is the live view.
    #[must_use]
    pub fn scroll_offset(&self) -> usize {
        self.parser.screen().scrollback()
    }

    /// Scrolls the window to an absolute offset, clamped to the retained history.
    /// Returns whether the visible window changed.
    pub fn scroll_to(&mut self, offset: usize) -> bool {
        let clamped = offset.min(self.scrollback_len());
        if clamped == self.scroll_offset() {
            return false;
        }
        self.parser.screen_mut().set_scrollback(clamped);
        self.bump();
        true
    }

    /// Scrolls the window by a signed number of rows. Returns whether it changed.
    pub fn scroll_by(&mut self, delta: i32) -> bool {
        let target = if delta < 0 {
            let step = usize::try_from(delta.unsigned_abs()).unwrap_or(usize::MAX);
            self.scroll_offset().saturating_sub(step)
        } else {
            let step = usize::try_from(delta.unsigned_abs()).unwrap_or(usize::MAX);
            self.scroll_offset().saturating_add(step)
        };
        self.scroll_to(target)
    }

    /// Text of one visible row, with wide continuations skipped and trailing blanks trimmed.
    #[must_use]
    pub fn row_text(&self, row: u16) -> String {
        let mut text = String::with_capacity(usize::from(self.size.cols));
        for col in 0..self.size.cols {
            let Some(cell) = self.cell(row, col) else {
                break;
            };
            if cell.is_wide_continuation() {
                continue;
            }
            text.push_str(cell.contents());
        }
        text.truncate(text.trim_end().len());
        text
    }
}

impl core::fmt::Debug for TerminalScreen {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("TerminalScreen")
            .field("parser", &"<vt100 parser>")
            .field("size", &self.size)
            .field("generation", &self.generation)
            .field("scroll_offset", &self.scroll_offset())
            .field("scrollback_len", &self.scrollback_len())
            .finish()
    }
}

#[cfg(test)]
mod tests;
