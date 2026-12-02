//! Encodes key presses and pastes into the bytes a `PTY` expects.

/// Terminal input modes that change how a key is encoded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InputModes {
    /// The program requested `SS3` cursor keys (`DECCKM`).
    pub application_cursor: bool,
    /// The program requested bracketed paste.
    pub bracketed_paste: bool,
}

/// Modifiers held for one key press.
///
/// Control, Alt, Shift and Super are independent flags, not a state machine, so four
/// booleans are the honest shape here.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    /// Control.
    pub ctrl: bool,
    /// Alt, or Option on macOS.
    pub alt: bool,
    /// Shift.
    pub shift: bool,
    /// Super/Command.
    pub meta: bool,
}

/// One key press, independent of the UI toolkit that produced it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyPress {
    /// A printable character.
    Char(char),
    /// Return.
    Enter,
    /// Backspace.
    Backspace,
    /// Tab.
    Tab,
    /// Shift+Tab.
    BackTab,
    /// Escape.
    Escape,
    /// Up arrow.
    Up,
    /// Down arrow.
    Down,
    /// Left arrow.
    Left,
    /// Right arrow.
    Right,
    /// Home.
    Home,
    /// End.
    End,
    /// Page up.
    PageUp,
    /// Page down.
    PageDown,
    /// Insert.
    Insert,
    /// Delete.
    Delete,
    /// Function key `F1`..`F12`, numbered from one.
    Function(u8),
}

/// Encodes one key press, or `None` when the key has no meaning for a terminal.
#[must_use]
pub fn encode_key(key: KeyPress, modifiers: Modifiers, input_modes: InputModes) -> Option<Vec<u8>> {
    let base = base_bytes(key, modifiers, input_modes)?;
    let mut out = Vec::with_capacity(base.len() + 1);
    if modifiers.alt {
        out.push(0x1b);
    }
    out.extend_from_slice(&base);
    Some(out)
}

fn base_bytes(key: KeyPress, modifiers: Modifiers, input_modes: InputModes) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    match key {
        KeyPress::Char(character) => {
            if modifiers.ctrl
                && let Some(byte) = control_byte(character)
            {
                out.push(byte);
                return Some(out);
            }
            let mut buffer = [0_u8; 4];
            out.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
        }
        KeyPress::Enter => out.push(b'\r'),
        KeyPress::Backspace => out.push(0x7f),
        KeyPress::Tab => out.push(b'\t'),
        KeyPress::BackTab => out.extend_from_slice(b"\x1b[Z"),
        KeyPress::Escape => out.push(0x1b),
        KeyPress::Up => cursor_key(&mut out, input_modes, b'A'),
        KeyPress::Down => cursor_key(&mut out, input_modes, b'B'),
        KeyPress::Right => cursor_key(&mut out, input_modes, b'C'),
        KeyPress::Left => cursor_key(&mut out, input_modes, b'D'),
        KeyPress::Home => cursor_key(&mut out, input_modes, b'H'),
        KeyPress::End => cursor_key(&mut out, input_modes, b'F'),
        KeyPress::Insert => out.extend_from_slice(b"\x1b[2~"),
        KeyPress::Delete => out.extend_from_slice(b"\x1b[3~"),
        KeyPress::PageUp => out.extend_from_slice(b"\x1b[5~"),
        KeyPress::PageDown => out.extend_from_slice(b"\x1b[6~"),
        KeyPress::Function(number) => {
            let sequence: &[u8] = match number {
                1 => b"\x1bOP",
                2 => b"\x1bOQ",
                3 => b"\x1bOR",
                4 => b"\x1bOS",
                5 => b"\x1b[15~",
                6 => b"\x1b[17~",
                7 => b"\x1b[18~",
                8 => b"\x1b[19~",
                9 => b"\x1b[20~",
                10 => b"\x1b[21~",
                11 => b"\x1b[23~",
                12 => b"\x1b[24~",
                _ => return None,
            };
            out.extend_from_slice(sequence);
        }
    }
    Some(out)
}

fn cursor_key(out: &mut Vec<u8>, input_modes: InputModes, final_byte: u8) {
    if input_modes.application_cursor {
        out.extend_from_slice(&[0x1b, b'O', final_byte]);
    } else {
        out.extend_from_slice(&[0x1b, b'[', final_byte]);
    }
}

fn control_byte(character: char) -> Option<u8> {
    let lower = character.to_ascii_lowercase();
    if lower.is_ascii_lowercase() {
        let offset = u32::from(lower) - u32::from(b'a') + 1;
        return u8::try_from(offset).ok();
    }
    match character {
        '@' | ' ' => Some(0x00),
        '[' => Some(0x1b),
        '\\' => Some(0x1c),
        ']' => Some(0x1d),
        '^' => Some(0x1e),
        '_' => Some(0x1f),
        _ => None,
    }
}

/// Encodes pasted text, normalizing newlines and stripping the paste guard.
#[must_use]
pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    let sanitized = text.replace("\x1b[201~", "");
    let normalized = sanitized.replace("\r\n", "\r").replace('\n', "\r");
    if !bracketed {
        return normalized.into_bytes();
    }
    let mut out = Vec::with_capacity(normalized.len() + 12);
    out.extend_from_slice(b"\x1b[200~");
    out.extend_from_slice(normalized.as_bytes());
    out.extend_from_slice(b"\x1b[201~");
    out
}

#[cfg(test)]
mod tests;
