//! Key-encoding tests: control bytes, cursor modes, function keys and paste.

use super::{InputModes, KeyPress, Modifiers, encode_key, encode_paste};

fn plain() -> (Modifiers, InputModes) {
    (Modifiers::default(), InputModes::default())
}

fn bytes(key: KeyPress, mods: Modifiers, modes: InputModes) -> Vec<u8> {
    encode_key(key, mods, modes).expect("key encodes")
}

#[test]
fn plain_characters_encode_as_utf8() {
    let (mods, modes) = plain();
    assert_eq!(bytes(KeyPress::Char('a'), mods, modes), b"a");
    assert_eq!(
        bytes(KeyPress::Char('\u{f1}'), mods, modes),
        "\u{f1}".as_bytes()
    );
    let shifted = Modifiers {
        shift: true,
        ..Modifiers::default()
    };
    assert_eq!(bytes(KeyPress::Char('A'), shifted, modes), b"A");
}

#[test]
fn control_letters_become_control_bytes() {
    let modes = InputModes::default();
    let ctrl = Modifiers {
        ctrl: true,
        ..Modifiers::default()
    };
    assert_eq!(bytes(KeyPress::Char('c'), ctrl, modes), vec![0x03]);
    assert_eq!(bytes(KeyPress::Char('a'), ctrl, modes), vec![0x01]);
    assert_eq!(bytes(KeyPress::Char('z'), ctrl, modes), vec![0x1a]);
    assert_eq!(bytes(KeyPress::Char('['), ctrl, modes), vec![0x1b]);
    assert_eq!(bytes(KeyPress::Char(' '), ctrl, modes), vec![0x00]);
}

#[test]
fn alt_prefixes_escape() {
    let (_, modes) = plain();
    let alt = Modifiers {
        alt: true,
        ..Modifiers::default()
    };
    assert_eq!(bytes(KeyPress::Char('x'), alt, modes), b"\x1bx");
    let alt_up = bytes(KeyPress::Up, alt, modes);
    assert_eq!(alt_up, b"\x1b\x1b[A");
}

#[test]
fn editing_keys_use_their_exact_bytes() {
    let (mods, modes) = plain();
    assert_eq!(bytes(KeyPress::Enter, mods, modes), b"\r");
    assert_eq!(bytes(KeyPress::Backspace, mods, modes), b"\x7f");
    assert_eq!(bytes(KeyPress::Tab, mods, modes), b"\t");
    assert_eq!(bytes(KeyPress::BackTab, mods, modes), b"\x1b[Z");
    assert_eq!(bytes(KeyPress::Escape, mods, modes), b"\x1b");
}

#[test]
fn cursor_keys_follow_the_application_cursor_mode() {
    let (mods, normal) = plain();
    let application = InputModes {
        application_cursor: true,
        ..InputModes::default()
    };
    assert_eq!(bytes(KeyPress::Up, mods, normal), b"\x1b[A");
    assert_eq!(bytes(KeyPress::Up, mods, application), b"\x1bOA");
    assert_eq!(bytes(KeyPress::Down, mods, application), b"\x1bOB");
    assert_eq!(bytes(KeyPress::Right, mods, application), b"\x1bOC");
    assert_eq!(bytes(KeyPress::Left, mods, application), b"\x1bOD");
    assert_eq!(bytes(KeyPress::Home, mods, normal), b"\x1b[H");
    assert_eq!(bytes(KeyPress::Home, mods, application), b"\x1bOH");
    assert_eq!(bytes(KeyPress::End, mods, application), b"\x1bOF");
}

#[test]
fn navigation_keys_use_csi_sequences() {
    let (mods, modes) = plain();
    assert_eq!(bytes(KeyPress::Insert, mods, modes), b"\x1b[2~");
    assert_eq!(bytes(KeyPress::Delete, mods, modes), b"\x1b[3~");
    assert_eq!(bytes(KeyPress::PageUp, mods, modes), b"\x1b[5~");
    assert_eq!(bytes(KeyPress::PageDown, mods, modes), b"\x1b[6~");
}

#[test]
fn function_keys_use_xterm_sequences() {
    let (mods, modes) = plain();
    assert_eq!(bytes(KeyPress::Function(1), mods, modes), b"\x1bOP");
    assert_eq!(bytes(KeyPress::Function(4), mods, modes), b"\x1bOS");
    assert_eq!(bytes(KeyPress::Function(5), mods, modes), b"\x1b[15~");
    assert_eq!(bytes(KeyPress::Function(12), mods, modes), b"\x1b[24~");
    assert_eq!(encode_key(KeyPress::Function(0), mods, modes), None);
    assert_eq!(encode_key(KeyPress::Function(13), mods, modes), None);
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
