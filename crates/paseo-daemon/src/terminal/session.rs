//! One PTY-backed terminal: its process, its writer and the screen it feeds.

use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use paseo_proto::terminal::{TerminalInfo, TerminalSize};
use portable_pty::{Child, MasterPty, PtySize};

/// How many history rows the screen keeps for a replay.
pub const SCROLLBACK_ROWS: usize = 10_000;

/// The viewport a terminal starts with when the request names none.
pub const DEFAULT_ROWS: u16 = 24;
/// The columns a terminal starts with when the request names none.
pub const DEFAULT_COLS: u16 = 80;

/// What a terminal refused.
#[derive(Debug, thiserror::Error)]
pub enum TerminalError {
    /// The directory the request named is not absolute.
    #[error("cwd must be absolute path")]
    RelativeCwd,
    /// The directory the request named does not exist or is not a directory.
    #[error("cwd does not exist or is not a directory: {0}")]
    MissingCwd(String),
    /// The PTY could not be created or the program could not be started.
    #[error("{0}")]
    Spawn(String),
}

/// One running terminal.
pub struct Terminal {
    id: String,
    name: Mutex<String>,
    /// The secret a hook presents when it reports this terminal's activity.
    activity_token: String,
    /// What the terminal is doing, per the hook reports and the user's interrupts.
    activity: Mutex<crate::terminal::activity::ActivityTracker>,
    title: Arc<Mutex<Option<String>>>,
    cwd: String,
    workspace_id: Option<String>,
    created_at: String,
    writer: Mutex<Box<dyn Write + Send>>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    screen: Mutex<vt100::Parser<TitleCallbacks>>,
    child: Arc<Mutex<Box<dyn Child + Send + Sync>>>,
    /// The socket that last claimed the viewport.
    owner: Mutex<Option<String>>,
    /// Set once the reader thread has stopped.
    read_finished: Arc<AtomicBool>,
    /// The tail of the previous chunk, kept only while it could be an unfinished query.
    pending: Mutex<Vec<u8>>,
    exited: AtomicBool,
}

impl std::fmt::Debug for Terminal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Terminal")
            .field("id", &self.id)
            .field("cwd", &self.cwd)
            .field("exited", &self.is_exited())
            .finish_non_exhaustive()
    }
}

impl Terminal {
    /// Wires one spawned process to its reader, writer and screen.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        id: String,
        name: String,
        activity_token: String,
        cwd: String,
        workspace_id: Option<String>,
        created_at: String,
        size: TerminalSize,
        writer: Box<dyn Write + Send>,
        master: Box<dyn MasterPty + Send>,
        child: Arc<Mutex<Box<dyn Child + Send + Sync>>>,
    ) -> Self {
        let (rows, cols) = non_zero(size);
        let title = Arc::new(Mutex::new(None));
        let mut parser = vt100::Parser::new_with_callbacks(
            rows,
            cols,
            SCROLLBACK_ROWS,
            TitleCallbacks {
                title: Arc::clone(&title),
            },
        );
        parser.screen_mut().set_scrollback(SCROLLBACK_ROWS);
        Self {
            id,
            name: Mutex::new(name),
            activity_token,
            activity: Mutex::new(crate::terminal::activity::ActivityTracker::new()),
            title,
            cwd,
            workspace_id,
            created_at,
            writer: Mutex::new(writer),
            master: Mutex::new(master),
            screen: Mutex::new(parser),
            child,

            owner: Mutex::new(None),
            read_finished: Arc::new(AtomicBool::new(false)),
            pending: Mutex::new(Vec::new()),
            exited: AtomicBool::new(false),
        }
    }

    /// The terminal id every later request uses.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The directory the shell runs in.
    #[must_use]
    pub fn cwd(&self) -> &str {
        &self.cwd
    }

    /// The workspace that owns it, when one does.
    #[must_use]
    pub fn workspace_id(&self) -> Option<&str> {
        self.workspace_id.as_deref()
    }

    /// The flag the reader thread sets when it stops.
    pub(crate) fn read_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.read_finished)
    }

    /// Whether the reader thread has stopped, which is how a test proves a killed terminal is gone.
    #[must_use]
    pub fn read_finished(&self) -> bool {
        self.read_finished.load(Ordering::Acquire)
    }

    /// Whether the process is gone.
    #[must_use]
    pub fn is_exited(&self) -> bool {
        self.exited.load(Ordering::Acquire)
    }

    /// The directory entry for this terminal.
    #[must_use]
    pub fn info(&self) -> TerminalInfo {
        TerminalInfo {
            id: self.id.clone(),
            name: self
                .name
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
            cwd: self.cwd.clone(),
            workspace_id: self.workspace_id.clone(),
            title: self
                .title
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
            created_at: Some(self.created_at.clone()),
            activity: self.activity(),
        }
    }

    /// The display name every push repeats.
    #[must_use]
    pub fn name(&self) -> String {
        self.name
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The secret a hook presents with its report.
    #[must_use]
    pub fn activity_token(&self) -> &str {
        &self.activity_token
    }

    /// What the terminal is doing, absent while nothing is known.
    #[must_use]
    pub fn activity(&self) -> Option<paseo_proto::terminal::TerminalActivity> {
        self.activity
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .snapshot()
    }

    /// Applies one activity report and answers what it did.
    pub fn set_activity(
        &self,
        state: paseo_proto::terminal::TerminalActivityState,
    ) -> crate::terminal::activity::ActivityChange {
        self.activity
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .set(state)
    }

    /// Forgets a working state after a user interrupt; true when it changed.
    pub fn interrupt_activity(&self) -> bool {
        self.activity
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .interrupt()
    }

    /// Writes keystrokes to the PTY. A write to a dead terminal is dropped.
    pub fn write(&self, data: &[u8]) {
        if self.is_exited() {
            return;
        }
        let mut writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = writer.write_all(data);
        let _ = writer.flush();
    }

    /// Resizes the PTY and the screen together.
    pub fn resize(&self, rows: u16, cols: u16) {
        if rows == 0 || cols == 0 {
            return;
        }
        let size = PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        };
        let _ = self
            .master
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .resize(size);
        let (rows, cols) = non_zero(TerminalSize { rows, cols });
        self.screen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .set_size(rows, cols);
    }

    /// Takes viewport ownership and applies the new size.
    pub fn resize_claim(&self, owner: &str, rows: u16, cols: u16) {
        *self.owner.lock().unwrap_or_else(PoisonError::into_inner) = Some(owner.to_string());
        self.resize(rows, cols);
    }

    /// Applies a size only when this socket owns the viewport.
    pub fn resize_update(&self, owner: &str, rows: u16, cols: u16) {
        let is_owner = self
            .owner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_deref()
            == Some(owner);
        if is_owner {
            self.resize(rows, cols);
        }
    }

    /// The viewport the PTY currently has.
    #[must_use]
    pub fn size(&self) -> TerminalSize {
        let (rows, cols) = self
            .screen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .screen()
            .size();
        TerminalSize {
            rows: rows.get(),
            cols: cols.get(),
        }
    }

    /// Feeds provider bytes into the screen and answers the queries a console asks.
    ///
    /// `ConPTY` asks for the cursor position before it lets the program run
    /// (`terminal.ts:820-834`), so an emulator that stays silent leaves every shell blocked.
    pub fn feed(&self, bytes: &[u8]) {
        self.screen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .process(bytes);
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        let mut combined = std::mem::take(&mut *pending);
        combined.extend_from_slice(bytes);
        let cursor = self
            .screen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .screen()
            .cursor_position();
        let answers = query_answers(&combined, cursor);
        *pending = pending_tail(&combined);
        drop(pending);
        if !answers.is_empty() {
            self.write(&answers);
        }
    }

    /// The visible screen as plain text, one line per row without trailing blanks.
    #[must_use]
    pub fn screen_text(&self) -> String {
        self.screen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .screen()
            .contents()
    }

    /// The screen and its history as ANSI, ready to be replayed into another terminal.
    #[must_use]
    pub fn screen_ansi(&self) -> String {
        self.screen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .screen()
            .contents_formatted()
    }

    /// Replaces the title.
    pub fn set_title(&self, title: &str) {
        let text = title.trim().to_string();
        *self.title.lock().unwrap_or_else(PoisonError::into_inner) =
            (!text.is_empty()).then_some(text);
    }

    /// Lines of the screen, resolved the way upstream resolves them
    /// (`terminal-capture.ts:15-59`).
    ///
    /// `stripAnsi` has no effect here on purpose: the screen's text is already plain, exactly like
    /// upstream's buffer, which reads the plain cells and only then applies the flag
    /// (`terminal-capture.ts:56-57`).
    #[must_use]
    pub fn capture_lines(&self, start: Option<i64>, end: Option<i64>) -> (Vec<String>, u64) {
        let screen = self.screen.lock().unwrap_or_else(PoisonError::into_inner);
        let lines: Vec<String> = screen
            .screen()
            .contents()
            .lines()
            .map(|line| line.trim_end().to_string())
            .collect();
        let total = lines.len() as u64;
        if lines.is_empty() {
            return (Vec::new(), total);
        }
        let first = resolve_capture_index(start, lines.len(), true);
        let last = resolve_capture_index(end, lines.len(), false);
        if first > last {
            return (Vec::new(), total);
        }
        (lines[first..=last].to_vec(), total)
    }

    /// Marks the process as gone.
    pub(crate) fn mark_exited(&self) {
        self.exited.store(true, Ordering::Release);
    }

    /// Kills the process. Killing an already dead terminal is a no-op.
    pub fn kill(&self) {
        self.mark_exited();
        let mut child = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = child.kill();
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.mark_exited();
        self.child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .kill()
            .ok();
    }
}

/// Keeps the title the shell reports through OSC 0/2.
pub(crate) struct TitleCallbacks {
    title: Arc<Mutex<Option<String>>>,
}

impl vt100::Callbacks for TitleCallbacks {
    fn set_window_title(&mut self, _screen: &mut vt100::Screen, title: &[u8]) {
        let text = String::from_utf8_lossy(title).trim().to_string();
        *self.title.lock().unwrap_or_else(PoisonError::into_inner) =
            (!text.is_empty()).then_some(text);
    }
}

/// The viewport as the screen type wants it, never zero.
fn non_zero(size: TerminalSize) -> (NonZeroU16, NonZeroU16) {
    let rows = NonZeroU16::new(size.rows).unwrap_or(NonZeroU16::MIN);
    let cols = NonZeroU16::new(size.cols).unwrap_or(NonZeroU16::MIN);
    (rows, cols)
}

/// One capture index, counting from the end when negative and clamped to the screen.
fn resolve_capture_index(requested: Option<i64>, total: usize, start: bool) -> usize {
    let fallback = if start { 0 } else { total - 1 };
    let Some(requested) = requested else {
        return fallback;
    };
    let resolved = if requested < 0 {
        i64::try_from(total).unwrap_or(i64::MAX) + requested
    } else {
        requested
    };
    if resolved < 0 {
        return 0;
    }
    let resolved = usize::try_from(resolved).unwrap_or(usize::MAX);
    resolved.min(total - 1)
}

/// The queries a console sends and the answers it expects (`terminal.ts:812-851`).
const QUERIES: &[&[u8]] = &[
    b"\x1b[c",
    b"\x1b[0c",
    b"\x1b[5n",
    b"\x1b[6n",
    b"\x1b[?6n",
    b"\x1b]10;?",
    b"\x1b]11;?",
    b"\x1b]12;?",
];

/// The replies to every complete query in a chunk, in order.
fn query_answers(bytes: &[u8], cursor: (u16, u16)) -> Vec<u8> {
    let mut answers = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let rest = &bytes[index..];
        if rest.starts_with(b"\x1b[") {
            if let Some((params, final_byte, consumed)) = csi(rest) {
                answer_csi(params, final_byte, cursor, &mut answers);
                index += consumed;
                continue;
            }
        } else if rest.starts_with(b"\x1b]") {
            if let Some((code, consumed)) = osc_query(rest) {
                match code {
                    10 | 12 => answers.extend_from_slice(b"\x1b]10;rgb:e6e6/e6e6/e6e6\x1b\\"),
                    11 => answers.extend_from_slice(b"\x1b]11;rgb:0b0b/0b0b/0b0b\x1b\\"),
                    _ => {}
                }
                index += consumed;
                continue;
            }
        }
        index += 1;
    }
    answers
}

/// Splits one CSI sequence into its parameters, its final byte and how much it used.
fn csi(bytes: &[u8]) -> Option<(&[u8], u8, usize)> {
    let mut index = 2;
    while index < bytes.len() {
        let byte = bytes[index];
        if (0x40..=0x7e).contains(&byte) {
            return Some((&bytes[2..index], byte, index + 1));
        }
        index += 1;
    }
    None
}

fn answer_csi(params: &[u8], final_byte: u8, cursor: (u16, u16), answers: &mut Vec<u8>) {
    let (row, col) = (cursor.0.saturating_add(1), cursor.1.saturating_add(1));
    match (params, final_byte) {
        (params, b'c') if params.is_empty() || params == b"0" => {
            answers.extend_from_slice(b"\x1b[?62;4;22c");
        }
        (b"5", b'n') => answers.extend_from_slice(b"\x1b[0n"),
        (b"6", b'n') => answers.extend_from_slice(format!("\x1b[{row};{col}R").as_bytes()),
        (b"?6", b'n') => answers.extend_from_slice(format!("\x1b[?{row};{col}R").as_bytes()),
        _ => {}
    }
}

/// Recognizes an OSC color query and how much of the chunk it used.
fn osc_query(bytes: &[u8]) -> Option<(u8, usize)> {
    let body = bytes.get(2..)?;
    let code: u8 = match body {
        [b'1', digit, b';', b'?', ..] if digit.is_ascii_digit() => digit.saturating_sub(b'0') + 10,
        _ => return None,
    };
    let end = body
        .iter()
        .position(|byte| *byte == 0x07 || *byte == 0x1b)?;
    Some((code, 2 + end + 1))
}

/// The trailing bytes of a chunk that may start a query the next chunk completes.
fn pending_tail(bytes: &[u8]) -> Vec<u8> {
    let longest = 8.min(bytes.len());
    for length in (1..=longest).rev() {
        let candidate = &bytes[bytes.len() - length..];
        if QUERIES
            .iter()
            .any(|query| query.len() > length && query.starts_with(candidate))
        {
            return candidate.to_vec();
        }
    }
    Vec::new()
}

/// Reads the PTY until the process closes it.
///
/// `ConPTY` keeps the output pipe open while the master is held, so end of file is not proof the
/// process died: `wait_loop` owns that verdict.
pub(crate) fn read_loop(
    mut reader: Box<dyn Read + Send>,
    terminal: std::sync::Weak<Terminal>,
    read_finished: Arc<AtomicBool>,
    on_output: impl Fn(&[u8]) + Send + 'static,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buffer = [0_u8; 8192];
        loop {
            // The thread holds no strong reference: when the terminal drops, its master closes and
            // this read returns, so a killed terminal does not pin a thread and a screen forever.
            match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    let Some(terminal) = terminal.upgrade() else {
                        break;
                    };
                    terminal.feed(&buffer[..read]);
                    drop(terminal);
                    on_output(&buffer[..read]);
                }
            }
        }
        read_finished.store(true, Ordering::Release);
    })
}

/// Waits for the process to end and reports it once.
pub(crate) fn wait_loop(
    child: Arc<Mutex<Box<dyn Child + Send + Sync>>>,
    terminal: Arc<Terminal>,
    on_exit: impl FnOnce() + Send + 'static,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        loop {
            let ended = {
                let mut child = child.lock().unwrap_or_else(PoisonError::into_inner);
                match child.try_wait() {
                    Ok(None) => false,
                    Ok(Some(_)) | Err(_) => true,
                }
            };
            if ended {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        terminal.mark_exited();
        on_exit();
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cursor_query_is_answered_one_based() {
        assert_eq!(query_answers(b"\x1b[6n", (0, 0)), b"\x1b[1;1R".to_vec());
        assert_eq!(
            query_answers(b"\x1b[?6n", (11, 79)),
            b"\x1b[?12;80R".to_vec()
        );
    }

    #[test]
    fn the_other_queries_get_upstreams_answers() {
        assert_eq!(query_answers(b"\x1b[c", (0, 0)), b"\x1b[?62;4;22c".to_vec());
        assert_eq!(
            query_answers(b"\x1b[0c", (0, 0)),
            b"\x1b[?62;4;22c".to_vec()
        );
        assert_eq!(query_answers(b"\x1b[5n", (0, 0)), b"\x1b[0n".to_vec());
        assert_eq!(
            query_answers(b"\x1b]11;?\x07", (0, 0)),
            b"\x1b]11;rgb:0b0b/0b0b/0b0b\x1b\\".to_vec()
        );
    }

    #[test]
    fn ordinary_output_is_not_answered_and_a_split_query_is_held() {
        assert_eq!(query_answers(b"plain text\r\n", (0, 0)), Vec::<u8>::new());
        assert_eq!(pending_tail(b"plain text\x1b[6"), b"\x1b[6".to_vec());
        assert_eq!(pending_tail(b"plain text\x1b[6n"), Vec::<u8>::new());
    }

    /// A terminal over a real PTY and an idle shell; the test feeds the screen bytes directly.
    fn idle_terminal() -> Terminal {
        let pair = portable_pty::native_pty_system()
            .openpty(PtySize {
                rows: DEFAULT_ROWS,
                cols: DEFAULT_COLS,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("open a pty");
        let program = if cfg!(windows) { "cmd.exe" } else { "sh" };
        let child = pair
            .slave
            .spawn_command(portable_pty::CommandBuilder::new(program))
            .expect("spawn an idle shell");
        let writer = pair.master.take_writer().expect("take the writer");
        Terminal::new(
            "term-1".to_string(),
            "term".to_string(),
            "token".to_string(),
            ".".to_string(),
            None,
            "2026-01-01T00:00:00Z".to_string(),
            TerminalSize {
                rows: DEFAULT_ROWS,
                cols: DEFAULT_COLS,
            },
            writer,
            pair.master,
            Arc::new(Mutex::new(child)),
        )
    }

    /// Pins the CURRENT contract: capture lines come from the plain cells, so an SGR sequence
    /// never reaches them, whatever `stripAnsi` says (the flag is ignored in `ws.rs`).
    /// An implementation that honors `stripAnsi:false` must change this test: the raw capture
    /// would then carry `\x1b[31m` and `\x1b[0m` around the marker.
    #[test]
    fn capture_lines_drop_a_real_sgr_sequence_regardless_of_strip_ansi() {
        let terminal = idle_terminal();
        terminal.feed(b"\x1b[31mstrip-marker\x1b[0m\r\n");

        let (lines, _) = terminal.capture_lines(None, None);
        assert!(
            lines.iter().any(|line| line == "strip-marker"),
            "the marker is captured bare: {lines:?}"
        );
        assert!(
            lines.iter().all(|line| !line.contains('\x1b')),
            "no escape survives in the captured lines: {lines:?}"
        );
        assert!(
            terminal.screen_ansi().contains("\x1b[31m"),
            "the escape really reached the screen, so the plain lines prove stripping"
        );
        terminal.kill();
    }
}
