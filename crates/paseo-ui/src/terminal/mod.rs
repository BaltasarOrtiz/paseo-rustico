//! Terminal emulation, input encoding and wire plumbing for the embedded terminal pane.

pub mod keys;
pub mod project;
pub mod screen;

pub use self::screen::{SCROLLBACK_ROWS, Size, TerminalScreen};
