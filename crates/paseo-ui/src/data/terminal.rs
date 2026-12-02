//! Terminal wire decode for the local daemon.
//!
//! Terminal bytes never travel as JSON: after an attach the daemon addresses a stream by its
//! per-socket slot and sends `[opcode][slot][payload]` frames. This module owns the client half of
//! that layout, with no socket involved, so the demux is unit-tested.

use paseo_proto::terminal::{ReplayBeginPayload, TerminalInfo};

/// One decoded terminal binary frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalFrame {
    /// PTY output towards the client.
    Output {
        /// Terminal slot, scoped to the session.
        slot: u8,
        /// Raw output bytes.
        bytes: Vec<u8>,
    },
    /// A whole-screen restore for a client without chunked replay.
    Restore {
        /// Terminal slot, scoped to the session.
        slot: u8,
        /// Raw screen bytes.
        bytes: Vec<u8>,
    },
    /// Start of a chunked replay.
    ReplayBegin {
        /// Terminal slot, scoped to the session.
        slot: u8,
        /// Rows of the screen the replay describes.
        rows: u16,
        /// Columns of the screen the replay describes.
        cols: u16,
        /// How many history lines the replay preamble contains.
        retained_history_lines: usize,
    },
    /// One chunk of a chunked replay.
    ReplayData {
        /// Terminal slot, scoped to the session.
        slot: u8,
        /// Raw chunk bytes; a chunk may split a character or an escape sequence.
        bytes: Vec<u8>,
    },
    /// End of a chunked replay.
    ReplayEnd {
        /// Terminal slot, scoped to the session.
        slot: u8,
    },
}

/// One step of a screen replay the pane feeds to its parser in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplayStep {
    /// The replay starts; the parser resets to this geometry before any bytes.
    Begin {
        /// Rows of the replayed screen.
        rows: u16,
        /// Columns of the replayed screen.
        cols: u16,
    },
    /// One chunk of replayed screen bytes.
    Data(Vec<u8>),
    /// The replay is complete.
    End,
}

/// A terminal event the client reports to the UI thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalEvent {
    /// The whole terminal directory for one subscription; it replaces the cached list.
    Directory {
        /// Echo of the subscription's workspace.
        workspace_id: Option<String>,
        /// Echo of the subscription's root directory.
        cwd: Option<String>,
        /// The whole matching directory.
        terminals: Vec<TerminalInfo>,
    },
    /// The answer to an explicit `list_terminals_request`.
    Listed {
        /// Workspace the request named, when it named one.
        workspace_id: Option<String>,
        /// Directory the request named, when it named one.
        cwd: Option<String>,
        /// The terminals that match.
        terminals: Vec<TerminalInfo>,
    },
    /// A terminal stream attached and its slot is now live.
    Attached {
        /// The terminal that was attached.
        terminal_id: String,
        /// The slot its binary frames carry.
        slot: u8,
    },
    /// A terminal stream could not attach.
    AttachFailed {
        /// The terminal that was asked for.
        terminal_id: String,
        /// The refusal, shown verbatim.
        error: String,
    },
    /// Output bytes for one attached terminal.
    Output {
        /// The terminal the slot resolves to.
        terminal_id: String,
        /// Raw output bytes.
        bytes: Vec<u8>,
    },
    /// One step of a screen replay for one attached terminal.
    Replay {
        /// The terminal the slot resolves to.
        terminal_id: String,
        /// The replay step.
        step: ReplayStep,
    },
    /// An attachment ended.
    Exit {
        /// The terminal whose observation ended.
        terminal_id: String,
        /// Why the observation failed, when it failed; a PTY exit is not an error.
        error: Option<String>,
    },
    /// Outcome of a `create_terminal_request`.
    Created {
        /// Workspace the request named.
        workspace_id: Option<String>,
        /// Directory the request named.
        cwd: Option<String>,
        /// The created terminal, or `null`.
        terminal: Option<Box<TerminalInfo>>,
        /// The refusal, or `null`.
        error: Option<String>,
    },
    /// Outcome of a `kill_terminal_request`.
    Killed {
        /// The terminal that was asked for.
        terminal_id: String,
        /// Whether it was tracked and killed.
        success: bool,
        /// The failure, when one was reported.
        error: Option<String>,
    },
    /// Outcome of a `terminal.rename.request`.
    Renamed {
        /// The terminal that was asked for.
        terminal_id: String,
        /// Whether the title changed.
        success: bool,
        /// The refusal, shown verbatim.
        error: Option<String>,
    },
    /// Outcome of a `capture_terminal_request`.
    Captured {
        /// The terminal that was read.
        terminal_id: String,
        /// The requested lines.
        lines: Vec<String>,
        /// How many lines the terminal holds in total.
        total_lines: u64,
    },
    /// A terminal wants the human while nobody is looking.
    Attention {
        /// The terminal that wants the human.
        terminal_id: String,
        /// Wire reason string (`finished` / `needs_input`).
        reason: String,
        /// The notification title.
        title: String,
        /// The notification body.
        body: String,
    },
}

/// Opcode of a PTY output frame.
const OPCODE_OUTPUT: u8 = 0x01;
/// Opcode of a whole-screen restore frame.
const OPCODE_RESTORE: u8 = 0x05;
/// Opcode of the first frame of a chunked replay.
const OPCODE_REPLAY_BEGIN: u8 = 0x06;
/// Opcode of one chunk of a chunked replay.
const OPCODE_REPLAY_DATA: u8 = 0x07;
/// Opcode of the last frame of a chunked replay.
const OPCODE_REPLAY_END: u8 = 0x08;

/// Decodes one binary frame, or `None` for anything that is not a terminal frame this client reads.
///
/// Six families share the binary side of the socket, so every other opcode range, every unknown
/// byte and every frame shorter than its two-byte header is rejected here instead of being
/// misread as terminal output.
#[must_use]
pub fn decode_frame(raw: &[u8]) -> Option<TerminalFrame> {
    let (&opcode, rest) = raw.split_first()?;
    let (&slot, payload) = rest.split_first()?;
    match opcode {
        OPCODE_OUTPUT => Some(TerminalFrame::Output {
            slot,
            bytes: payload.to_vec(),
        }),
        OPCODE_RESTORE => Some(TerminalFrame::Restore {
            slot,
            bytes: payload.to_vec(),
        }),
        OPCODE_REPLAY_BEGIN => {
            let begin: ReplayBeginPayload = serde_json::from_slice(payload).ok()?;
            Some(TerminalFrame::ReplayBegin {
                slot,
                rows: begin.rows,
                cols: begin.cols,
                retained_history_lines: usize::try_from(begin.retained_history_lines).ok()?,
            })
        }
        OPCODE_REPLAY_DATA => Some(TerminalFrame::ReplayData {
            slot,
            bytes: payload.to_vec(),
        }),
        OPCODE_REPLAY_END => Some(TerminalFrame::ReplayEnd { slot }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_payload(opcode: u8, slot: u8, payload: &[u8]) -> Vec<u8> {
        let mut raw = vec![opcode, slot];
        raw.extend_from_slice(payload);
        raw
    }

    fn replay_begin(rows: u16, cols: u16, retained_history_lines: usize) -> Vec<u8> {
        let payload = serde_json::json!({
            "rows": rows,
            "cols": cols,
            "retainedHistoryLines": retained_history_lines,
        })
        .to_string();
        with_payload(OPCODE_REPLAY_BEGIN, 7, payload.as_bytes())
    }

    #[test]
    fn output_and_replay_opcodes_decode_with_their_slot_and_payload() {
        assert_eq!(
            decode_frame(&with_payload(OPCODE_OUTPUT, 3, b"hi")),
            Some(TerminalFrame::Output {
                slot: 3,
                bytes: b"hi".to_vec(),
            })
        );
        assert_eq!(
            decode_frame(&with_payload(OPCODE_OUTPUT, 0, b"")),
            Some(TerminalFrame::Output {
                slot: 0,
                bytes: Vec::new(),
            })
        );
        assert_eq!(
            decode_frame(&with_payload(OPCODE_RESTORE, 0, b"\x1b[H")),
            Some(TerminalFrame::Restore {
                slot: 0,
                bytes: b"\x1b[H".to_vec(),
            })
        );
        assert_eq!(
            decode_frame(&with_payload(OPCODE_REPLAY_DATA, 9, b"z")),
            Some(TerminalFrame::ReplayData {
                slot: 9,
                bytes: b"z".to_vec(),
            })
        );
        assert_eq!(
            decode_frame(&with_payload(OPCODE_REPLAY_END, 9, b"")),
            Some(TerminalFrame::ReplayEnd { slot: 9 })
        );
    }

    #[test]
    fn replay_begin_parses_its_json_metadata() {
        assert_eq!(
            decode_frame(&replay_begin(40, 120, 7)),
            Some(TerminalFrame::ReplayBegin {
                slot: 7,
                rows: 40,
                cols: 120,
                retained_history_lines: 7,
            })
        );
    }

    #[test]
    fn malformed_replay_begin_metadata_is_rejected() {
        // Positive control: the decoder must accept a valid preamble before the rejections below
        // can mean anything.
        assert!(decode_frame(&replay_begin(24, 80, 0)).is_some());
        assert_eq!(
            decode_frame(&with_payload(OPCODE_REPLAY_BEGIN, 1, b"")),
            None
        );
        assert_eq!(
            decode_frame(&with_payload(OPCODE_REPLAY_BEGIN, 1, b"{oops")),
            None
        );
        assert_eq!(
            decode_frame(&with_payload(OPCODE_REPLAY_BEGIN, 1, b"{\"rows\":24}")),
            None
        );
        assert_eq!(
            decode_frame(&with_payload(
                OPCODE_REPLAY_BEGIN,
                1,
                b"{\"rows\":\"24\",\"cols\":80,\"retainedHistoryLines\":0}"
            )),
            None
        );
    }

    #[test]
    fn truncated_headers_and_unknown_terminal_opcodes_are_rejected() {
        // Positive control for the same reason as above.
        assert!(decode_frame(&with_payload(OPCODE_OUTPUT, 1, b"")).is_some());
        assert_eq!(decode_frame(&[]), None);
        assert_eq!(decode_frame(&[OPCODE_OUTPUT]), None);
        for opcode in [0x00, 0x02, 0x03, 0x04, 0x09, 0x0a, 0xff] {
            assert_eq!(
                decode_frame(&with_payload(opcode, 1, b"payload")),
                None,
                "opcode 0x{opcode:02x} must not decode as a terminal frame"
            );
        }
    }

    #[test]
    fn every_other_binary_family_is_rejected() {
        assert!(decode_frame(&with_payload(OPCODE_OUTPUT, 0, b"")).is_some());
        for opcode in [
            0x10, 0x11, 0x12, 0x20, 0x21, 0x22, 0x30, 0x31, 0x40, 0x41, 0x42,
        ] {
            assert_eq!(
                decode_frame(&with_payload(opcode, 0, b"\xff\xfe")),
                None,
                "family opcode 0x{opcode:02x} must not decode as a terminal frame"
            );
        }
    }
}
