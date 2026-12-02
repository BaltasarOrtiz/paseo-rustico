//! Key-encoding tests: control bytes, cursor modes, function keys and `PTY` paste.

use super::{InputModes, KeyPress, Modifiers, encode_key, encode_paste};

fn plain() -> (Modifiers, InputModes) {
    (Modifiers::default(), InputModes::default())
}

fn bytes(key: KeyPress, modifiers: Modifiers, input_modes: InputModes) -> Vec<u8> {
    encode_key(key, modifiers, input_modes).expect("key encodes")
}

#[test]
fn plain_characters_encode_as_utf8() {
    let (modifiers, input_modes) = plain();
    assert_eq!(bytes(KeyPress::Char('a'), modifiers, input_modes), b"a");
    assert_eq!(
        bytes(KeyPress::Char('\u{f1}'), modifiers, input_modes),
        "\u{f1}".as_bytes()
    );
    let shifted = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    assert_eq!(bytes(KeyPress::Char('A'), shifted, input_modes), b"A");
}

#[test]
fn control_letters_become_control_bytes() {
    let input_modes = InputModes::default();
    let ctrl = Modifiers {
        ctrl: true,
        ..Modifiers::default()
    };
    assert_eq!(bytes(KeyPress::Char('c'), ctrl, input_modes), vec![0x03]);
    assert_eq!(bytes(KeyPress::Char('a'), ctrl, input_modes), vec![0x01]);
    assert_eq!(bytes(KeyPress::Char('z'), ctrl, input_modes), vec![0x1a]);
    assert_eq!(bytes(KeyPress::Char('['), ctrl, input_modes), vec![0x1b]);
    assert_eq!(bytes(KeyPress::Char(' '), ctrl, input_modes), vec![0x00]);
}

#[test]
fn alt_prefixes_escape() {
    let (_, input_modes) = plain();
    let alt = Modifiers {
        alt: true,
        ..Modifiers::default()
    };
    assert_eq!(bytes(KeyPress::Char('x'), alt, input_modes), b"\x1bx");
    let alt_up = bytes(KeyPress::Up, alt, input_modes);
    assert_eq!(alt_up, b"\x1b\x1b[A");
}

#[test]
fn editing_keys_use_their_exact_bytes() {
    let (modifiers, input_modes) = plain();
    assert_eq!(bytes(KeyPress::Enter, modifiers, input_modes), b"\r");
    assert_eq!(bytes(KeyPress::Backspace, modifiers, input_modes), b"\x7f");
    assert_eq!(bytes(KeyPress::Tab, modifiers, input_modes), b"\t");
    assert_eq!(bytes(KeyPress::BackTab, modifiers, input_modes), b"\x1b[Z");
    assert_eq!(bytes(KeyPress::Escape, modifiers, input_modes), b"\x1b");
}

#[test]
fn cursor_keys_follow_the_application_cursor_mode() {
    let (modifiers, normal) = plain();
    let application = InputModes {
        application_cursor: true,
        ..InputModes::default()
    };
    assert_eq!(bytes(KeyPress::Up, modifiers, normal), b"\x1b[A");
    assert_eq!(bytes(KeyPress::Up, modifiers, application), b"\x1bOA");
    assert_eq!(bytes(KeyPress::Down, modifiers, application), b"\x1bOB");
    assert_eq!(bytes(KeyPress::Right, modifiers, application), b"\x1bOC");
    assert_eq!(bytes(KeyPress::Left, modifiers, application), b"\x1bOD");
    assert_eq!(bytes(KeyPress::Home, modifiers, normal), b"\x1b[H");
    assert_eq!(bytes(KeyPress::Home, modifiers, application), b"\x1bOH");
    assert_eq!(bytes(KeyPress::End, modifiers, application), b"\x1bOF");
}

#[test]
fn navigation_keys_use_csi_sequences() {
    let (modifiers, input_modes) = plain();
    assert_eq!(bytes(KeyPress::Insert, modifiers, input_modes), b"\x1b[2~");
    assert_eq!(bytes(KeyPress::Delete, modifiers, input_modes), b"\x1b[3~");
    assert_eq!(bytes(KeyPress::PageUp, modifiers, input_modes), b"\x1b[5~");
    assert_eq!(
        bytes(KeyPress::PageDown, modifiers, input_modes),
        b"\x1b[6~"
    );
}

#[test]
fn function_keys_use_xterm_sequences() {
    let (modifiers, input_modes) = plain();
    assert_eq!(
        bytes(KeyPress::Function(1), modifiers, input_modes),
        b"\x1bOP"
    );
    assert_eq!(
        bytes(KeyPress::Function(4), modifiers, input_modes),
        b"\x1bOS"
    );
    assert_eq!(
        bytes(KeyPress::Function(5), modifiers, input_modes),
        b"\x1b[15~"
    );
    assert_eq!(
        bytes(KeyPress::Function(12), modifiers, input_modes),
        b"\x1b[24~"
    );
    assert_eq!(
        encode_key(KeyPress::Function(0), modifiers, input_modes),
        None
    );
    assert_eq!(
        encode_key(KeyPress::Function(13), modifiers, input_modes),
        None
    );
}

#[test]
fn paste_is_only_wrapped_when_bracketing_is_enabled() {
    assert_eq!(encode_paste("hi", false), b"hi");
    assert_eq!(encode_paste("hi", true), b"\x1b[200~hi\x1b[201~");
}

#[test]
fn paste_strips_an_embedded_guard() {
    assert_eq!(encode_paste("a\x1b[201~b", true), b"\x1b[200~ab\x1b[201~");
}

#[test]
fn paste_normalizes_newlines_to_carriage_returns() {
    assert_eq!(encode_paste("a\nb\r\nc", false), b"a\rb\rc");
}
