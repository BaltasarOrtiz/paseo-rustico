//! The binary frames of the modern diff protocol (opcodes `0x40`–`0x42`).
//!
//! One revision of a comparison is three frames: [`DiffFrame::Begin`] names the files and their summary,
//! [`DiffFrame::Bodies`] carries the hunks of those that have a body, and [`DiffFrame::End`] commits the
//! revision. The layout is upstream's (`protocol/src/binary-frames/diff.ts`): a header of opcode, slot
//! and version `1`, a varint revision, and a body that depends on the opcode. Integers are unsigned
//! LEB128 varints, strings are a varint byte length plus UTF-8, and no byte may trail the frame.
//!
//! Highlight runs are not produced: a line is written without them, and the decoder refuses a line that
//! carries any, since nothing in this daemon could have written it.

/// Opcode of a Begin frame.
pub const BEGIN: u8 = 0x40;
/// Opcode of a Bodies frame.
pub const BODIES: u8 = 0x41;
/// Opcode of an End frame.
pub const END: u8 = 0x42;

/// How a file changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// Git created the file.
    Added,
    /// The file exists on both sides.
    Modified,
    /// Git deleted the file.
    Deleted,
    /// The file moved.
    Renamed,
}

/// What a file's patch is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Content {
    /// A text patch.
    Text,
    /// Git calls the file binary.
    Binary,
}

/// The kind of one line of a hunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// Both sides have it.
    Context,
    /// Only the new side has it.
    Add,
    /// Only the old side has it.
    Remove,
    /// The hunk header.
    Header,
}

/// The error a stream can end with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DiffErrorCode {
    /// The directory is not a repository.
    NotGitRepo,
    /// A ref does not resolve.
    RefNotFound,
    /// The two endpoints cannot be compared.
    InvalidCompare,
    /// All 256 slots are taken.
    TooManySubscriptions,
    /// Anything else.
    Unknown,
}

/// One file in a revision's summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The path after the change.
    pub path: String,
    /// The path before a rename.
    pub old_path: Option<String>,
    /// How it changed.
    pub change: Change,
    /// Text or binary.
    pub content: Content,
    /// Added lines.
    pub additions: u64,
    /// Removed lines.
    pub deletions: u64,
    /// Whether a Bodies frame carries its hunks.
    pub body: bool,
}

/// One line of a hunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// What the line is.
    pub kind: LineKind,
    /// Its text.
    pub content: String,
}

/// One hunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    /// First old line.
    pub old_start: u64,
    /// Old line count.
    pub old_count: u64,
    /// First new line.
    pub new_start: u64,
    /// New line count.
    pub new_count: u64,
    /// The lines.
    pub lines: Vec<Line>,
}

/// The hunks of one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Body {
    /// Which entry they belong to.
    pub path: String,
    /// The hunks.
    pub hunks: Vec<Hunk>,
}

/// The error an End frame carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndError {
    /// The code.
    pub code: DiffErrorCode,
    /// The message.
    pub message: String,
}

/// One frame of a revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffFrame {
    /// Opens a revision.
    Begin {
        /// The subscription's slot.
        slot: u8,
        /// This revision's number.
        revision: u64,
        /// The revision it builds on, `0` for none.
        base_revision: u64,
        /// The base commit, empty when the endpoint is not a revision.
        base_sha: String,
        /// The head commit, empty when the endpoint is not a revision.
        head_sha: String,
        /// The merge base, empty when none was asked for.
        merge_base_sha: String,
        /// The files.
        entries: Vec<Entry>,
    },
    /// The hunks of some entries.
    Bodies {
        /// The subscription's slot.
        slot: u8,
        /// The revision they belong to.
        revision: u64,
        /// One body per entry that has one.
        files: Vec<Body>,
    },
    /// Commits a revision.
    End {
        /// The subscription's slot.
        slot: u8,
        /// The revision it commits.
        revision: u64,
        /// Whether a cap cut the comparison short.
        diff_too_large: bool,
        /// Paths whose patch was left out.
        omitted: Vec<String>,
        /// Why the stream cannot continue, if it cannot.
        error: Option<EndError>,
    },
}

/// Why bytes are not a diff frame.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid diff frame: {0}")]
pub struct FrameError(pub &'static str);

const VERSION: u8 = 1;
/// The largest integer upstream's JavaScript can hold exactly; a larger varint is not a frame.
const MAX_INT: u64 = 9_007_199_254_740_991;

/// Encodes one frame.
#[must_use]
pub fn encode(frame: &DiffFrame) -> Vec<u8> {
    let mut out = Vec::new();
    match frame {
        DiffFrame::Begin {
            slot,
            revision,
            base_revision,
            base_sha,
            head_sha,
            merge_base_sha,
            entries,
        } => {
            header(&mut out, BEGIN, *slot, *revision);
            uint(&mut out, *base_revision);
            for sha in [base_sha, head_sha, merge_base_sha] {
                string(&mut out, sha);
            }
            uint(&mut out, entries.len() as u64);
            for entry in entries {
                encode_entry(&mut out, entry);
            }
        }
        DiffFrame::Bodies {
            slot,
            revision,
            files,
        } => {
            header(&mut out, BODIES, *slot, *revision);
            uint(&mut out, files.len() as u64);
            for file in files {
                string(&mut out, &file.path);
                uint(&mut out, file.hunks.len() as u64);
                for hunk in &file.hunks {
                    encode_hunk(&mut out, hunk);
                }
            }
        }
        DiffFrame::End {
            slot,
            revision,
            diff_too_large,
            omitted,
            error,
        } => {
            header(&mut out, END, *slot, *revision);
            out.push(u8::from(*diff_too_large));
            uint(&mut out, omitted.len() as u64);
            for path in omitted {
                string(&mut out, path);
            }
            out.push(error.as_ref().map_or(0, |error| error_byte(error.code)));
            string(&mut out, error.as_ref().map_or("", |error| &error.message));
        }
    }
    out
}

fn header(out: &mut Vec<u8>, opcode: u8, slot: u8, revision: u64) {
    out.extend([opcode, slot, VERSION]);
    uint(out, revision);
}

fn uint(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let low = (value % 128) as u8;
        value /= 128;
        out.push(if value == 0 { low } else { low | 128 });
        if value == 0 {
            return;
        }
    }
}

fn string(out: &mut Vec<u8>, value: &str) {
    uint(out, value.len() as u64);
    out.extend(value.as_bytes());
}

fn encode_entry(out: &mut Vec<u8>, entry: &Entry) {
    string(out, &entry.path);
    string(out, entry.old_path.as_deref().unwrap_or(""));
    out.push(match entry.change {
        Change::Added => 0,
        Change::Modified => 1,
        Change::Deleted => 2,
        Change::Renamed => 3,
    });
    out.push(match entry.content {
        Content::Text => 0,
        Content::Binary => 1,
    });
    uint(out, entry.additions);
    uint(out, entry.deletions);
    out.push(u8::from(entry.body));
}

fn encode_hunk(out: &mut Vec<u8>, hunk: &Hunk) {
    for number in [
        hunk.old_start,
        hunk.old_count,
        hunk.new_start,
        hunk.new_count,
    ] {
        uint(out, number);
    }
    uint(out, hunk.lines.len() as u64);
    for line in &hunk.lines {
        // No highlight runs: the flag bit stays clear and the run count is zero.
        out.push(match line.kind {
            LineKind::Context => 0,
            LineKind::Add => 1,
            LineKind::Remove => 2,
            LineKind::Header => 3,
        });
        string(out, &line.content);
        uint(out, 0);
    }
}

fn error_byte(code: DiffErrorCode) -> u8 {
    match code {
        DiffErrorCode::NotGitRepo => 1,
        DiffErrorCode::RefNotFound => 2,
        DiffErrorCode::InvalidCompare => 3,
        DiffErrorCode::TooManySubscriptions => 4,
        DiffErrorCode::Unknown => 5,
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl Reader<'_> {
    fn byte(&mut self) -> Result<u8, FrameError> {
        let byte = *self
            .bytes
            .get(self.offset)
            .ok_or(FrameError("truncated frame"))?;
        self.offset += 1;
        Ok(byte)
    }

    fn uint(&mut self) -> Result<u64, FrameError> {
        let mut value: u64 = 0;
        let mut factor: u64 = 1;
        for _ in 0..8 {
            let byte = self.byte()?;
            value += u64::from(byte & 127) * factor;
            if value > MAX_INT {
                return Err(FrameError("integer overflow"));
            }
            if byte < 128 {
                return Ok(value);
            }
            factor *= 128;
        }
        Err(FrameError("invalid varint"))
    }

    /// A count of items that each take at least one byte, so it cannot exceed what is left.
    fn count(&mut self) -> Result<usize, FrameError> {
        let value = self.uint()?;
        if value > (self.bytes.len() - self.offset) as u64 {
            return Err(FrameError("count exceeds the frame"));
        }
        usize::try_from(value).map_err(|_| FrameError("count exceeds the frame"))
    }

    fn string(&mut self) -> Result<String, FrameError> {
        let size = self.count()?;
        let start = self.offset;
        self.offset += size;
        std::str::from_utf8(&self.bytes[start..self.offset])
            .map(str::to_string)
            .map_err(|_| FrameError("invalid UTF-8"))
    }

    fn done(&self) -> Result<(), FrameError> {
        if self.offset == self.bytes.len() {
            Ok(())
        } else {
            Err(FrameError("trailing bytes"))
        }
    }
}

/// Decodes one frame.
///
/// # Errors
/// Fails on a truncated frame, an unknown version, opcode or enum value, trailing bytes, a count larger
/// than the frame, a line that carries highlight runs, or invalid UTF-8.
pub fn decode(bytes: &[u8]) -> Result<DiffFrame, FrameError> {
    let mut reader = Reader { bytes, offset: 0 };
    let opcode = reader.byte()?;
    let slot = reader.byte()?;
    if reader.byte()? != VERSION {
        return Err(FrameError("unknown diff version"));
    }
    let revision = reader.uint()?;
    let frame = match opcode {
        BEGIN => decode_begin(&mut reader, slot, revision)?,
        BODIES => {
            let mut files = Vec::new();
            for _ in 0..reader.count()? {
                let path = reader.string()?;
                let mut hunks = Vec::new();
                for _ in 0..reader.count()? {
                    hunks.push(decode_hunk(&mut reader)?);
                }
                files.push(Body { path, hunks });
            }
            DiffFrame::Bodies {
                slot,
                revision,
                files,
            }
        }
        END => decode_end(&mut reader, slot, revision)?,
        _ => return Err(FrameError("unknown diff opcode")),
    };
    reader.done()?;
    Ok(frame)
}

fn decode_begin(reader: &mut Reader<'_>, slot: u8, revision: u64) -> Result<DiffFrame, FrameError> {
    let base_revision = reader.uint()?;
    let base_sha = reader.string()?;
    let head_sha = reader.string()?;
    let merge_base_sha = reader.string()?;
    let mut entries = Vec::new();
    for _ in 0..reader.count()? {
        let path = reader.string()?;
        let old_path = Some(reader.string()?).filter(|old| !old.is_empty());
        let change = match reader.byte()? {
            0 => Change::Added,
            1 => Change::Modified,
            2 => Change::Deleted,
            3 => Change::Renamed,
            _ => return Err(FrameError("unknown enum value")),
        };
        let content = match reader.byte()? {
            0 => Content::Text,
            1 => Content::Binary,
            _ => return Err(FrameError("unknown enum value")),
        };
        let additions = reader.uint()?;
        let deletions = reader.uint()?;
        let body = match reader.byte()? {
            0 => false,
            1 => true,
            _ => return Err(FrameError("invalid entry body")),
        };
        if content == Content::Binary && body {
            return Err(FrameError("invalid entry body"));
        }
        entries.push(Entry {
            path,
            old_path,
            change,
            content,
            additions,
            deletions,
            body,
        });
    }
    Ok(DiffFrame::Begin {
        slot,
        revision,
        base_revision,
        base_sha,
        head_sha,
        merge_base_sha,
        entries,
    })
}

fn decode_hunk(reader: &mut Reader<'_>) -> Result<Hunk, FrameError> {
    let old_start = reader.uint()?;
    let old_count = reader.uint()?;
    let new_start = reader.uint()?;
    let new_count = reader.uint()?;
    let mut lines = Vec::new();
    for _ in 0..reader.count()? {
        let flags = reader.byte()?;
        if flags & 128 != 0 {
            return Err(FrameError("highlight runs are not produced"));
        }
        let kind = match flags {
            0 => LineKind::Context,
            1 => LineKind::Add,
            2 => LineKind::Remove,
            3 => LineKind::Header,
            _ => return Err(FrameError("unknown enum value")),
        };
        let content = reader.string()?;
        if reader.count()? != 0 {
            return Err(FrameError("runs without flag"));
        }
        lines.push(Line { kind, content });
    }
    Ok(Hunk {
        old_start,
        old_count,
        new_start,
        new_count,
        lines,
    })
}

fn decode_end(reader: &mut Reader<'_>, slot: u8, revision: u64) -> Result<DiffFrame, FrameError> {
    let diff_too_large = match reader.byte()? {
        0 => false,
        1 => true,
        _ => return Err(FrameError("unknown flags")),
    };
    let mut omitted = Vec::new();
    for _ in 0..reader.count()? {
        omitted.push(reader.string()?);
    }
    let code = match reader.byte()? {
        0 => None,
        1 => Some(DiffErrorCode::NotGitRepo),
        2 => Some(DiffErrorCode::RefNotFound),
        3 => Some(DiffErrorCode::InvalidCompare),
        4 => Some(DiffErrorCode::TooManySubscriptions),
        5 => Some(DiffErrorCode::Unknown),
        _ => return Err(FrameError("unknown enum value")),
    };
    let message = reader.string()?;
    Ok(DiffFrame::End {
        slot,
        revision,
        diff_too_large,
        omitted,
        error: code.map(|code| EndError { code, message }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_begin() -> DiffFrame {
        DiffFrame::Begin {
            slot: 3,
            revision: 300,
            base_revision: 0,
            base_sha: "a".repeat(40),
            head_sha: String::new(),
            merge_base_sha: "b".repeat(40),
            entries: vec![
                Entry {
                    path: "é.rs".into(),
                    old_path: Some("old.rs".into()),
                    change: Change::Renamed,
                    content: Content::Text,
                    additions: 128,
                    deletions: 2,
                    body: true,
                },
                Entry {
                    path: "logo.png".into(),
                    old_path: None,
                    change: Change::Added,
                    content: Content::Binary,
                    additions: 0,
                    deletions: 0,
                    body: false,
                },
            ],
        }
    }

    #[test]
    fn an_empty_begin_matches_the_bytes_upstream_pins() {
        let frame = DiffFrame::Begin {
            slot: 0,
            revision: 1,
            base_revision: 0,
            base_sha: String::new(),
            head_sha: String::new(),
            merge_base_sha: String::new(),
            entries: vec![],
        };
        assert_eq!(encode(&frame), [64, 0, 1, 1, 0, 0, 0, 0, 0]);
        assert_eq!(decode(&[64, 0, 1, 1, 0, 0, 0, 0, 0]).unwrap(), frame);
    }

    #[test]
    fn a_one_line_body_has_the_layout_upstream_reads() {
        let frame = DiffFrame::Bodies {
            slot: 0,
            revision: 1,
            files: vec![Body {
                path: "x".into(),
                hunks: vec![Hunk {
                    old_start: 0,
                    old_count: 0,
                    new_start: 1,
                    new_count: 1,
                    lines: vec![Line {
                        kind: LineKind::Add,
                        content: "a".into(),
                    }],
                }],
            }],
        };
        // opcode, slot, version, revision | files | "x" | hunks | 0 0 1 1 | lines | add, "a", no runs
        let expected = [65, 0, 1, 1, 1, 1, 120, 1, 0, 0, 1, 1, 1, 1, 1, 97, 0];
        assert_eq!(encode(&frame), expected);
        assert_eq!(decode(&expected).unwrap(), frame);
    }

    #[test]
    fn every_frame_round_trips() {
        let frames = [
            sample_begin(),
            DiffFrame::Bodies {
                slot: 255,
                revision: 128,
                files: vec![Body {
                    path: "é.rs".into(),
                    hunks: vec![Hunk {
                        old_start: 1,
                        old_count: 2,
                        new_start: 1,
                        new_count: 3,
                        lines: vec![
                            Line {
                                kind: LineKind::Header,
                                content: "@@ -1,2 +1,3 @@".into(),
                            },
                            Line {
                                kind: LineKind::Context,
                                content: "😀é".into(),
                            },
                            Line {
                                kind: LineKind::Remove,
                                content: String::new(),
                            },
                            Line {
                                kind: LineKind::Add,
                                content: "x".into(),
                            },
                        ],
                    }],
                }],
            },
            DiffFrame::End {
                slot: 1,
                revision: 9_007_199_254_740_991,
                diff_too_large: true,
                omitted: vec!["a.ts".into()],
                error: Some(EndError {
                    code: DiffErrorCode::RefNotFound,
                    message: "missing".into(),
                }),
            },
            DiffFrame::End {
                slot: 2,
                revision: 1,
                diff_too_large: false,
                omitted: vec![],
                error: None,
            },
        ];
        for frame in frames {
            assert_eq!(decode(&encode(&frame)).unwrap(), frame);
        }
    }

    #[test]
    fn every_truncated_prefix_is_refused() {
        let bytes = encode(&sample_begin());
        for length in 0..bytes.len() {
            assert!(
                decode(&bytes[..length]).is_err(),
                "prefix of {length} bytes decoded"
            );
        }
    }

    #[test]
    fn an_unknown_version_a_trailing_byte_and_an_unknown_opcode_are_refused() {
        let mut bytes = encode(&sample_begin());
        let mut versioned = bytes.clone();
        versioned[2] = 2;
        assert!(decode(&versioned).is_err());
        bytes.push(0);
        assert!(decode(&bytes).is_err());
        assert!(decode(&[0x43, 0, 1, 1]).is_err());
    }

    #[test]
    fn a_count_larger_than_the_frame_is_refused_before_it_allocates() {
        // A Begin whose entry count is 2^28 with nothing after it.
        let bytes = [64, 0, 1, 1, 0, 0, 0, 0, 0x80, 0x80, 0x80, 0x80, 0x01];
        assert!(decode(&bytes).is_err());
    }
}
