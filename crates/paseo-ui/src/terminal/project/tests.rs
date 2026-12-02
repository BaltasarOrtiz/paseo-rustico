//! Projection tests: colours, attributes, wide cells and run merging.

use super::{FillModel, SpanModel, project_row};
use crate::terminal::Size;
use crate::terminal::screen::TerminalScreen;
use crate::ui::terminal_palette::AnsiPalette;

fn screen(cols: u16) -> TerminalScreen {
    TerminalScreen::new(Size::new(3, cols))
}

fn palette() -> AnsiPalette {
    AnsiPalette::dark()
}

#[test]
fn plain_text_becomes_one_default_span_and_no_fill() {
    let mut screen = screen(20);
    screen.feed(b"hi");
    let row = project_row(&screen, 0, &palette());
    assert_eq!(row.text.len(), 20);
    assert!(row.text.starts_with("hi"));
    assert_eq!(
        row.spans,
        vec![SpanModel {
            range: 0..20,
            fg: palette().foreground,
            bold: false,
            italic: false,
            underline: false,
        }]
    );
    assert_eq!(row.fills, Vec::new());
}

#[test]
fn foreground_colour_comes_from_the_ansi_palette() {
    let mut screen = screen(10);
    screen.feed(b"\x1b[31mred\x1b[0m");
    let row = project_row(&screen, 0, &palette());
    assert_eq!(row.spans[0].fg, palette().colors[1]);
    assert_eq!(row.spans[0].range, 0..3);
}

#[test]
fn background_colour_becomes_a_fill_run() {
    let mut screen = screen(10);
    screen.feed(b"\x1b[41mred\x1b[0m");
    let row = project_row(&screen, 0, &palette());
    assert_eq!(
        row.fills,
        vec![FillModel {
            start: 0,
            end: 3,
            color: palette().colors[1],
        }]
    );
}

#[test]
fn adjacent_cells_with_the_same_background_merge_into_one_run() {
    let mut screen = screen(10);
    screen.feed(b"\x1b[42ma\x1b[44mb\x1b[42mc\x1b[0m");
    let row = project_row(&screen, 0, &palette());
    assert_eq!(
        row.fills,
        vec![
            FillModel {
                start: 0,
                end: 1,
                color: palette().colors[2],
            },
            FillModel {
                start: 1,
                end: 2,
                color: palette().colors[4],
            },
            FillModel {
                start: 2,
                end: 3,
                color: palette().colors[2],
            },
        ]
    );
}

#[test]
fn bold_italic_and_underline_fold_into_the_span() {
    let mut screen = screen(10);
    screen.feed(b"\x1b[1;3;4mstyled\x1b[0m");
    let row = project_row(&screen, 0, &palette());
    assert!(row.spans[0].bold);
    assert!(row.spans[0].italic);
    assert!(row.spans[0].underline);
}

#[test]
fn inverse_swaps_foreground_and_background() {
    let mut screen = screen(10);
    screen.feed(b"\x1b[7minv\x1b[0m");
    let row = project_row(&screen, 0, &palette());
    assert_eq!(row.spans[0].fg, palette().background);
    assert_eq!(
        row.fills,
        vec![FillModel {
            start: 0,
            end: 3,
            color: palette().foreground,
        }]
    );
}

#[test]
fn a_wide_cell_covers_two_columns_in_its_fill() {
    let mut screen = screen(10);
    screen.feed("\x1b[45m\u{4f60}\u{597d}\x1b[0m".as_bytes());
    let row = project_row(&screen, 0, &palette());
    assert!(row.text.starts_with("\u{4f60}\u{597d}"));
    assert_eq!(
        row.fills,
        vec![FillModel {
            start: 0,
            end: 4,
            color: palette().colors[5],
        }]
    );
}

#[test]
fn spans_tile_the_whole_row_without_gaps_or_overlap() {
    let mut screen = screen(8);
    screen.feed(b"a\x1b[31mb\x1b[0mc");
    let row = project_row(&screen, 0, &palette());
    assert_eq!(row.spans.len(), 3);
    assert_eq!(row.spans[0].range, 0..1);
    assert_eq!(row.spans[1].range, 1..2);
    assert_eq!(row.spans[2].range, 2..8);
    assert_eq!(row.spans[1].fg, palette().colors[1]);
    assert_eq!(row.spans[2].fg, palette().foreground);
}
