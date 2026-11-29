//! The binary frames of file transfer (opcodes `0x10`–`0x12`).
//!
//! Uploads travel this way: `file.upload.request` names the transfer, and three frames carry it — Begin
//! with its metadata, one Chunk per piece, End. A large read travels the same direction. The layout is
//! upstream's (`protocol/src/binary-frames/file-transfer.ts`): the request id is length-prefixed, and a
//! Begin also carries a 16-bit big-endian JSON metadata length. The socket message boundary is the frame
//! boundary, so a Chunk's payload is simply the rest of the frame.

use bytes::Bytes;
use serde::{Deserialize, Serialize};

/// Opcode of a Begin frame.
pub const BEGIN: u8 = 0x10;
/// Opcode of a Chunk frame.
pub const CHUNK: u8 = 0x11;
/// Opcode of an End frame.
pub const END: u8 = 0x12;

/// How the bytes of a file read are meant to be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Encoding {
    /// Text.
    #[serde(rename = "utf-8")]
    Utf8,
    /// Anything else.
    #[serde(rename = "binary")]
    Binary,
}

/// What a Begin frame says about the transfer it opens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Metadata {
    /// The file's media type.
    pub mime: String,
    /// Its size in bytes.
    pub size: u64,
    /// How to decode the payload.
    pub encoding: Encoding,
    /// When it was last modified, RFC-3339.
    pub modified_at: String,
    /// The file's version, when the sender has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// The name to show the user, when it is not the path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
}

/// One frame of a transfer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    /// Opens a transfer.
    Begin {
        /// Which transfer.
        request_id: String,
        /// What it carries.
        metadata: Metadata,
    },
    /// Carries a piece of it.
    Chunk {
        /// Which transfer.
        request_id: String,
        /// The piece.
        payload: Bytes,
    },
    /// Closes it.
    End {
        /// Which transfer.
        request_id: String,
    },
}

/// Why a frame cannot be encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EncodeError {
    /// The request id is empty.
    #[error("File transfer requestId is required")]
    MissingRequestId,
    /// The request id is longer than its one-byte length allows.
    #[error("File transfer requestId is too long")]
    RequestIdTooLong,
    /// The metadata does not fit its two-byte length.
    #[error("FileBegin metadata is too long")]
    MetadataTooLong,
}

/// Encodes one frame.
///
/// # Errors
/// Fails on an empty or overlong request id, and on metadata over 65,535 bytes.
pub fn encode(frame: &Frame) -> Result<Bytes, EncodeError> {
    let request_id = match frame {
        Frame::Begin { request_id, .. }
        | Frame::Chunk { request_id, .. }
        | Frame::End { request_id } => request_id,
    };
    let id = request_id.as_bytes();
    if id.is_empty() {
        return Err(EncodeError::MissingRequestId);
    }
    let id_len = u8::try_from(id.len()).map_err(|_| EncodeError::RequestIdTooLong)?;

    match frame {
        Frame::Begin { metadata, .. } => {
            let json = serde_json::to_vec(metadata).map_err(|_| EncodeError::MetadataTooLong)?;
            let json_len = u16::try_from(json.len()).map_err(|_| EncodeError::MetadataTooLong)?;
            let mut out = Vec::with_capacity(4 + id.len() + json.len());
            out.push(BEGIN);
            out.push(id_len);
            out.extend_from_slice(id);
            out.extend_from_slice(&json_len.to_be_bytes());
            out.extend_from_slice(&json);
            Ok(Bytes::from(out))
        }
        Frame::Chunk { payload, .. } => {
            let mut out = Vec::with_capacity(2 + id.len() + payload.len());
            out.push(CHUNK);
            out.push(id_len);
            out.extend_from_slice(id);
            out.extend_from_slice(payload);
            Ok(Bytes::from(out))
        }
        Frame::End { .. } => {
            let mut out = Vec::with_capacity(2 + id.len());
            out.push(END);
            out.push(id_len);
            out.extend_from_slice(id);
            Ok(Bytes::from(out))
        }
    }
}

/// Decodes a client's frame.
///
/// `None` is upstream's answer for anything it cannot read: the frame is dropped, never an error.
#[must_use]
pub fn decode(bytes: &[u8]) -> Option<Frame> {
    let (&opcode, rest) = bytes.split_first()?;
    if !matches!(opcode, BEGIN | CHUNK | END) {
        return None;
    }
    let (&id_len, rest) = rest.split_first()?;
    let id_len = usize::from(id_len);
    if id_len == 0 || id_len > rest.len() {
        return None;
    }
    let (id, body) = rest.split_at(id_len);
    let request_id = std::str::from_utf8(id).ok()?.to_string();

    match opcode {
        BEGIN => {
            if body.len() < 2 {
                return None;
            }
            let (declared, json) = body.split_at(2);
            let declared = usize::from(u16::from_be_bytes([declared[0], declared[1]]));
            if declared != json.len() {
                return None;
            }
            let metadata: Metadata = serde_json::from_slice(json).ok()?;
            if metadata.mime.is_empty() {
                return None;
            }
            Some(Frame::Begin {
                request_id,
                metadata,
            })
        }
        CHUNK => Some(Frame::Chunk {
            request_id,
            payload: Bytes::copy_from_slice(body),
        }),
        _ => {
            if !body.is_empty() {
                return None;
            }
            Some(Frame::End { request_id })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metadata() -> Metadata {
        Metadata {
            mime: "image/png".into(),
            size: 7,
            encoding: Encoding::Binary,
            modified_at: "2026-01-02T03:04:05Z".into(),
            revision: None,
            file_name: None,
        }
    }

    fn begin_bytes() -> Vec<u8> {
        let json =
            br#"{"mime":"image/png","size":7,"encoding":"binary","modifiedAt":"2026-01-02T03:04:05Z"}"#;
        let mut out = vec![BEGIN, 3, b'a', b'b', b'c'];
        out.extend_from_slice(&u16::try_from(json.len()).unwrap().to_be_bytes());
        out.extend_from_slice(json);
        out
    }

    #[test]
    fn a_begin_matches_the_bytes_upstream_writes() {
        let frame = Frame::Begin {
            request_id: "abc".into(),
            metadata: metadata(),
        };
        assert_eq!(encode(&frame).unwrap(), begin_bytes());
    }

    #[test]
    fn a_chunk_is_the_opcode_the_id_and_the_rest() {
        let frame = Frame::Chunk {
            request_id: "abc".into(),
            payload: Bytes::from_static(b"hello"),
        };
        assert_eq!(
            encode(&frame).unwrap(),
            Bytes::from_static(b"\x11\x03abchello")
        );
    }

    #[test]
    fn an_end_is_the_opcode_and_the_id() {
        let frame = Frame::End {
            request_id: "abc".into(),
        };
        assert_eq!(encode(&frame).unwrap(), Bytes::from_static(b"\x12\x03abc"));
    }

    #[test]
    fn every_frame_decodes_back() {
        let frames = [
            Frame::Begin {
                request_id: "a".into(),
                metadata: Metadata {
                    revision: Some("12:34".into()),
                    file_name: Some("logo.png".into()),
                    ..metadata()
                },
            },
            Frame::Chunk {
                request_id: "a".into(),
                payload: Bytes::from_static(b"\x00\xff"),
            },
            Frame::End {
                request_id: "a".into(),
            },
        ];
        for frame in frames {
            assert_eq!(decode(&encode(&frame).unwrap()).as_ref(), Some(&frame));
        }
    }

    #[test]
    fn an_empty_request_id_cannot_be_encoded() {
        let frame = Frame::End {
            request_id: String::new(),
        };
        assert_eq!(encode(&frame), Err(EncodeError::MissingRequestId));
    }

    #[test]
    fn an_overlong_request_id_cannot_be_encoded() {
        let frame = Frame::End {
            request_id: "x".repeat(256),
        };
        assert_eq!(encode(&frame), Err(EncodeError::RequestIdTooLong));
    }

    #[test]
    fn truncated_or_unknown_frames_are_dropped() {
        assert_eq!(decode(&[]), None);
        assert_eq!(decode(&[BEGIN]), None);
        assert_eq!(decode(&[0x13, 1, b'a']), None);
        assert_eq!(decode(&[BEGIN, 0]), None);
        assert_eq!(decode(&[CHUNK, 4, b'a']), None);
    }

    #[test]
    fn a_begin_with_a_bad_metadata_block_is_dropped() {
        let mut short = vec![BEGIN, 1, b'a'];
        short.extend_from_slice(&[0, 0]);
        assert_eq!(decode(&short), None);

        let mut wrong_length = begin_bytes();
        wrong_length[5] = 0;
        wrong_length[6] = 1;
        assert_eq!(decode(&wrong_length), None);

        let mut invalid_json = begin_bytes();
        let at = invalid_json.len() - 1;
        invalid_json[at] = b']';
        assert_eq!(decode(&invalid_json), None);
    }

    #[test]
    fn an_end_with_a_payload_is_dropped() {
        assert_eq!(decode(b"\x12\x01ab"), None);
    }
}
