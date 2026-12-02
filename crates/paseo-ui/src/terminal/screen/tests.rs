//! Screen-model tests: byte feeding, replay reset, scrolling and reported modes.

use super::{SCROLLBACK_ROWS, Size, TerminalScreen};

fn screen(rows: u16, cols: u16) -> TerminalScreen {
    TerminalScreen::new(Size::new(rows, cols))
}

#[test]
fn plain_text_lands_in_the_first_row() {
    let mut screen = screen(3, 20);
    screen.feed(b"hello");
    assert_eq!(screen.row_text(0), "hello");
    assert_eq!(screen.row_text(1), "");
}

#[test]
fn utf8_characters_split_across_chunks_are_decoded() {
    let mut screen = screen(3, 20);
    screen.feed(b"caf");
    screen.feed(&[0xC3]);
    screen.feed(&[0xA9]);
    assert_eq!(screen.row_text(0), "café");
}

#[test]
fn escape_sequence_split_across_chunks_still_applies() {
    let mut screen = screen(3, 20);
    screen.feed(b"\x1b[");
    screen.feed(b"31m");
    screen.feed(b"red");
    let cell = screen.cell(0, 0).expect("first cell exists");
    assert_eq!(cell.fgcolor(), vt100::Color::Idx(1));
    assert_eq!(screen.row_text(0), "red");
}

#[test]
fn wide_characters_take_two_columns_and_render_once() {
    let mut screen = screen(3, 20);
    screen.feed("你好".as_bytes());
    assert_eq!(screen.row_text(0), "你好");
    assert!(screen.cell(0, 0).expect("wide cell").is_wide());
    assert!(
        screen
            .cell(0, 1)
            .expect("continuation")
            .is_wide_continuation()
    );
}

#[test]
fn cursor_position_tracks_escapes() {
    let mut screen = screen(5, 20);
    screen.feed(b"ab\x1b[2;3H");
    assert_eq!(screen.cursor(), (1, 2));
}

#[test]
fn replay_reset_drops_the_previous_screen_and_its_history() {
    let mut screen = screen(3, 20);
    for line in 0..8 {
        screen.feed(format!("line{line}\r\n").as_bytes());
    }
    assert!(screen.scrollback_len() > 0);
    screen.reset();
    assert_eq!(screen.scrollback_len(), 0);
    assert_eq!(screen.scroll_offset(), 0);
    screen.feed(b"fresh");
    assert_eq!(screen.row_text(0), "fresh");
    assert_eq!(screen.row_text(1), "");
}

#[test]
fn scrolling_moves_the_window_and_clamps_to_the_retained_history() {
    let mut screen = screen(3, 20);
    for line in 0..8 {
        screen.feed(format!("line{line}\r\n").as_bytes());
    }
    let live = screen.row_text(0);
    let retained = screen.scrollback_len();
    assert!(retained >= 5, "expected retained history, got {retained}");

    assert!(screen.scroll_to(1));
    assert_eq!(screen.scroll_offset(), 1);
    assert_ne!(screen.row_text(0), live);
    assert!(!screen.scroll_to(1), "repeating the offset changes nothing");

    assert!(screen.scroll_to(usize::MAX));
    assert_eq!(screen.scroll_offset(), retained);

    assert!(screen.scroll_to(0));
    assert_eq!(screen.row_text(0), live);
}

#[test]
fn scroll_by_is_saturating_in_both_directions() {
    let mut screen = screen(3, 20);
    for line in 0..8 {
        screen.feed(format!("line{line}\r\n").as_bytes());
    }
    assert!(!screen.scroll_by(-5), "already at the live view");
    assert!(screen.scroll_by(2));
    assert_eq!(screen.scroll_offset(), 2);
    assert!(screen.scroll_by(10_000));
    assert_eq!(screen.scroll_offset(), screen.scrollback_len());
    assert!(!screen.scroll_by(1));
}

#[test]
fn modes_report_application_cursor_bracketed_paste_and_cursor_visibility() {
    let mut screen = screen(3, 20);
    assert!(!screen.application_cursor());
    assert!(!screen.bracketed_paste());
    assert!(screen.cursor_visible());
    screen.feed(b"\x1b[?1h\x1b[?2004h\x1b[?25l");
    assert!(screen.application_cursor());
    assert!(screen.bracketed_paste());
    assert!(!screen.cursor_visible());
    assert!(!screen.alternate_screen());
    screen.feed(b"\x1b[?1049h");
    assert!(screen.alternate_screen());
}

#[test]
fn resize_never_goes_below_one_cell_and_keeps_history() {
    let mut screen = screen(3, 20);
    screen.feed(b"keep");
    screen.resize(Size::new(0, 0));
    assert_eq!(screen.size(), Size::new(1, 1));
    screen.resize(Size::new(5, 20));
    assert_eq!(screen.size(), Size::new(5, 20));
    assert!(screen.generation() > 0);
}

#[test]
fn generation_only_advances_on_real_changes() {
    let mut screen = screen(3, 20);
    let start = screen.generation();
    screen.feed(b"");
    assert_eq!(screen.generation(), start);
    screen.feed(b"x");
    let after_feed = screen.generation();
    assert!(after_feed > start);
    screen.scroll_to(0);
    assert_eq!(
        screen.generation(),
        after_feed,
        "a clamped no-op is not a change"
    );
    assert_eq!(SCROLLBACK_ROWS, 10_000);
}
