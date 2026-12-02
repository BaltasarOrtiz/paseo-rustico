//! Projects a parsed screen row into the style runs the grid renderer draws.

use core::ops::Range;

use rune::Color;

use super::screen::TerminalScreen;
use crate::ui::terminal_palette::AnsiPalette;

/// One run of cells sharing a foreground treatment.
#[derive(Debug, Clone, PartialEq)]
pub struct SpanModel {
    /// Byte range into [`RowModel::text`].
    pub range: Range<usize>,
    /// Foreground colour.
    pub fg: Color,
    /// Bold weight.
    pub bold: bool,
    /// Italic slant.
    pub italic: bool,
    /// Underline in the foreground colour.
    pub underline: bool,
}

/// One run of columns sharing a non-default background.
#[derive(Debug, Clone, PartialEq)]
pub struct FillModel {
    /// First column of the run.
    pub start: u16,
    /// One past the last column of the run.
    pub end: u16,
    /// Fill colour.
    pub color: Color,
}

/// A screen row ready to become one `rune::GridRow`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RowModel {
    /// Visible text, one character per column and none for wide continuations.
    pub text: String,
    /// Foreground runs covering [`RowModel::text`].
    pub spans: Vec<SpanModel>,
    /// Background runs, omitted where the theme background shows through.
    pub fills: Vec<FillModel>,
}

impl RowModel {
    fn push_span(&mut self, start: usize, end: usize, fg: Color, cell: &vt100::Cell) {
        if let Some(last) = self.spans.last_mut()
            && last.range.end == start
            && last.fg == fg
            && last.bold == cell.bold()
            && last.italic == cell.italic()
            && last.underline == cell.underline()
        {
            last.range.end = end;
            return;
        }
        self.spans.push(SpanModel {
            range: start..end,
            fg,
            bold: cell.bold(),
            italic: cell.italic(),
            underline: cell.underline(),
        });
    }

    fn push_fill(&mut self, start: u16, end: u16, color: Color) {
        if let Some(last) = self.fills.last_mut()
            && last.end == start
            && last.color == color
        {
            last.end = end;
            return;
        }
        self.fills.push(FillModel { start, end, color });
    }
}

/// Projects one row of the window using the parser's cell attributes.
#[must_use]
pub fn project_row(screen: &TerminalScreen, row: u16, palette: &AnsiPalette) -> RowModel {
    let cols = screen.size().cols;
    let mut model = RowModel {
        text: String::with_capacity(usize::from(cols)),
        ..RowModel::default()
    };
    for col in 0..cols {
        let Some(cell) = screen.cell(row, col) else {
            break;
        };
        if cell.is_wide_continuation() {
            continue;
        }
        let start = model.text.len();
        let contents = cell.contents();
        if contents.is_empty() {
            model.text.push(' ');
        } else {
            model.text.push_str(contents);
        }
        let end = model.text.len();

        let mut fg = palette.resolve(cell.fgcolor(), palette.foreground);
        let mut bg = palette.resolve(cell.bgcolor(), palette.background);
        if cell.inverse() {
            core::mem::swap(&mut fg, &mut bg);
        }
        model.push_span(start, end, fg, cell);

        if bg != palette.background {
            let width = if cell.is_wide() { 2 } else { 1 };
            model.push_fill(col, col.saturating_add(width).min(cols), bg);
        }
    }
    model
}

#[cfg(test)]
mod tests;
