//! Binary frames.
//!
//! Six families share the binary side of the socket, multiplexed by opcode:
//!
//! | Range | Family |
//! | --- | --- |
//! | `0x01–0x08` | terminal |
//! | `0x10–0x12` | file transfer |
//! | `0x20–0x22` | plugin |
//! | `0x30` | host route |
//! | `0x31` | chunked text/binary transport |
//! | `0x40–0x42` | diff |
//!
//! A terminal frame is `[opcode][slot][payload…]`. This module owns that layout.

use bytes::{BufMut, Bytes, BytesMut};

/// What a terminal frame does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TerminalOpcode {
    /// PTY output towards the client.
    Output = 0x01,
    /// Keystrokes towards the PTY.
    Input = 0x02,
    /// A viewport size claim.
    Resize = 0x03,
    /// A serialized screen snapshot.
    Snapshot = 0x04,
    /// A full restore stream for older clients.
    Restore = 0x05,
    /// Start of a chunked replay.
    ReplayBegin = 0x06,
    /// One chunk of a chunked replay.
    ReplayData = 0x07,
    /// End of a chunked replay.
    ReplayEnd = 0x08,
}

impl TerminalOpcode {
    /// Maps a wire byte to an opcode.
    #[must_use]
    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0x01 => Some(Self::Output),
            0x02 => Some(Self::Input),
            0x03 => Some(Self::Resize),
            0x04 => Some(Self::Snapshot),
            0x05 => Some(Self::Restore),
            0x06 => Some(Self::ReplayBegin),
            0x07 => Some(Self::ReplayData),
            0x08 => Some(Self::ReplayEnd),
            _ => None,
        }
    }

    /// This opcode as a wire byte.
    #[must_use]
    pub const fn as_byte(self) -> u8 {
        self as u8
    }
}

/// A decoded terminal frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalFrame {
    /// What to do.
    pub opcode: TerminalOpcode,
    /// Which terminal slot, scoped to the session.
    pub slot: u8,
    /// The payload, unparsed.
    pub payload: Bytes,
}

/// Reasons a binary frame cannot be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    /// Fewer than two bytes: no room for the opcode and the slot.
    #[error("binary frame is shorter than its two-byte header")]
    TooShort,
    /// The opcode byte belongs to no family.
    #[error("unknown opcode 0x{0:02x}")]
    UnknownOpcode(u8),
}

impl TerminalFrame {
    /// Encodes `[opcode][slot][payload]`.
    #[must_use]
    pub fn encode(&self) -> Bytes {
        let mut out = BytesMut::with_capacity(2 + self.payload.len());
        out.put_u8(self.opcode.as_byte());
        out.put_u8(self.slot);
        out.put_slice(&self.payload);
        out.freeze()
    }

    /// Decodes a frame produced by a client.
    ///
    /// # Errors
    /// Fails on a truncated header or an opcode outside the terminal range.
    pub fn decode(frame: &[u8]) -> Result<Self, FrameError> {
        if frame.len() < 2 {
            return Err(FrameError::TooShort);
        }
        let opcode =
            TerminalOpcode::from_byte(frame[0]).ok_or(FrameError::UnknownOpcode(frame[0]))?;
        let slot = frame[1];
        let payload = Bytes::copy_from_slice(&frame[2..]);
        Ok(Self {
            opcode,
            slot,
            payload,
        })
    }

    /// Builds an output frame.
    #[must_use]
    pub fn output(slot: u8, payload: impl Into<Bytes>) -> Self {
        Self {
            opcode: TerminalOpcode::Output,
            slot,
            payload: payload.into(),
        }
    }

    /// Builds an input frame.
    #[must_use]
    pub fn input(slot: u8, payload: impl Into<Bytes>) -> Self {
        Self {
            opcode: TerminalOpcode::Input,
            slot,
            payload: payload.into(),
        }
    }

    /// Builds a single-frame restore for a client without chunked replay.
    #[must_use]
    pub fn restore(slot: u8, payload: impl Into<Bytes>) -> Self {
        Self {
            opcode: TerminalOpcode::Restore,
            slot,
            payload: payload.into(),
        }
    }

    /// Builds the first frame of a chunked replay.
    #[must_use]
    pub fn replay_begin(slot: u8, payload: impl Into<Bytes>) -> Self {
        Self {
            opcode: TerminalOpcode::ReplayBegin,
            slot,
            payload: payload.into(),
        }
    }

    /// Builds one chunk of a chunked replay.
    #[must_use]
    pub fn replay_data(slot: u8, payload: impl Into<Bytes>) -> Self {
        Self {
            opcode: TerminalOpcode::ReplayData,
            slot,
            payload: payload.into(),
        }
    }

    /// Builds the last frame of a chunked replay.
    #[must_use]
    pub fn replay_end(slot: u8) -> Self {
        Self {
            opcode: TerminalOpcode::ReplayEnd,
            slot,
            payload: Bytes::new(),
        }
    }
}

/// Decodes a resize payload.
///
/// # Errors
/// Fails when the payload is not a JSON object with `rows` and `cols`.
pub fn decode_resize(payload: &[u8]) -> serde_json::Result<(u16, u16)> {
    #[derive(serde::Deserialize)]
    struct Size {
        rows: u16,
        cols: u16,
    }
    let size: Size = serde_json::from_slice(payload)?;
    Ok((size.rows, size.cols))
}

/// Decodes a resize payload that may name who owns the size.
///
/// # Errors
/// Fails when the payload is not a JSON object with `rows` and `cols`.
pub fn decode_resize_intent(
    payload: &[u8],
) -> serde_json::Result<(u16, u16, Option<crate::terminal::ResizeIntent>)> {
    #[derive(serde::Deserialize)]
    struct Size {
        rows: u16,
        cols: u16,
        #[serde(default)]
        intent: Option<crate::terminal::ResizeIntent>,
    }
    let size: Size = serde_json::from_slice(payload)?;
    Ok((size.rows, size.cols, size.intent))
}

/// Encodes a resize payload.
///
/// # Errors
/// Fails only if serialization fails, which would be a bug.
pub fn encode_resize(rows: u16, cols: u16) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec(&serde_json::json!({ "rows": rows, "cols": cols }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_frame_round_trips() {
        let frame = TerminalFrame::input(3, Bytes::from_static(b"ls\r"));
        let encoded = frame.encode();
        assert_eq!(&encoded[..2], &[0x02, 0x03]);
        assert_eq!(TerminalFrame::decode(&encoded).unwrap(), frame);
    }

    #[test]
    fn truncated_frame_is_rejected() {
        assert_eq!(
            TerminalFrame::decode(&[0x01]).unwrap_err(),
            FrameError::TooShort
        );
    }

    #[test]
    fn foreign_opcode_is_rejected() {
        assert_eq!(
            TerminalFrame::decode(&[0x40, 0x00]).unwrap_err(),
            FrameError::UnknownOpcode(0x40)
        );
    }

    #[test]
    fn resize_round_trips() {
        let encoded = encode_resize(40, 120).unwrap();
        assert_eq!(decode_resize(&encoded).unwrap(), (40, 120));
    }
}
