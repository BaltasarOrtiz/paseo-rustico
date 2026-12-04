//! Terminal directory and per-terminal session state owned by the UI.

use std::collections::BTreeMap;

use paseo_proto::terminal::{TerminalInfo, TerminalSize};

use super::Size;
use super::screen::TerminalScreen;
use crate::data::client::ClientCommand;
use crate::data::terminal::{ReplayStep, TerminalEvent};

/// Bytes fed to the parser per terminal on one poll before the rest waits for the next frame.
pub const DEFAULT_FLUSH_BUDGET: usize = 256 * 1024;

/// Most output held for one terminal while the pane is busy, before the oldest bytes are dropped.
pub const MAX_PENDING_BYTES: usize = 8 * 1024 * 1024;

/// Bytes examined on either side of a trim when it looks for an escape-sequence boundary.
///
/// Bounds the extra work a trim may do: a sequence whose start or terminator lies further away
/// than this is left to the parser, which recovers from the partial bytes.
const ESCAPE_SCAN_WINDOW: usize = 4 * 1024;

/// The `ESC` byte that opens every escape sequence and aborts every control string.
const ESC: u8 = 0x1B;

/// Most UTF-8 continuation bytes one character can carry after its lead byte.
const MAX_CONTINUATION_BYTES: usize = 3;

/// Largest replay geometry the pane will adopt, so malformed metadata cannot allocate the world.
pub const MAX_REPLAY_ROWS: u16 = 1000;
/// Largest replay width the pane will adopt.
pub const MAX_REPLAY_COLS: u16 = 1000;

/// Terminals the daemon reported for one scope.
#[derive(Debug, Default)]
pub struct TerminalList {
    /// Workspace the scope named, when it named one.
    pub workspace_id: Option<String>,
    /// Root directory the scope named, when it named one.
    pub cwd: Option<String>,
    /// The whole matching directory, sorted the way the daemon sorts it.
    pub terminals: Vec<TerminalInfo>,
    /// Last failure reported for this scope, shown verbatim.
    pub last_error: Option<String>,
}

/// One attached terminal: its parser, its slot and its queued output.
#[derive(Debug)]
pub struct TerminalSession {
    /// The parser and scrollback window for this terminal.
    pub screen: TerminalScreen,
    /// Slot its binary frames carry while attached.
    pub slot: Option<u8>,
    /// Output received but not yet fed to the parser.
    pub pending: Vec<u8>,
    /// Whether a daemon replay is still arriving.
    pub replaying: bool,
    /// Whether the socket that owned this attachment went away, so a fresh one owes it a re-attach.
    pub stale: bool,
    /// Whether the attachment ended or the terminal disappeared.
    pub exited: bool,
    /// Why the attach failed, when it did.
    pub error: Option<String>,
    /// Last attention reason reported for this terminal.
    pub attention: Option<String>,
    /// The size the pane last measured for this terminal.
    pub desired_size: Size,
}

/// The whole terminal half of the domain state.
#[derive(Debug, Default)]
pub struct TerminalState {
    /// Directory per scope key.
    pub lists: BTreeMap<String, TerminalList>,
    /// Attached terminals by id.
    pub sessions: BTreeMap<String, TerminalSession>,
    /// Terminal the pane is showing, when any.
    pub active: Option<String>,
    /// Titles requested by rename, applied when the daemon confirms.
    pending_titles: BTreeMap<String, String>,
}

/// Key of the directory slice for one scope.
#[must_use]
pub fn scope_key(workspace_id: Option<&str>, cwd: Option<&str>) -> String {
    format!(
        "{}::{}",
        workspace_id.unwrap_or_default(),
        cwd.unwrap_or_default()
    )
}

impl TerminalState {
    /// Applies one terminal event and returns any follow-up commands.
    pub fn apply(&mut self, event: TerminalEvent) {
        match event {
            TerminalEvent::Directory {
                workspace_id,
                cwd,
                terminals,
            }
            | TerminalEvent::Listed {
                workspace_id,
                cwd,
                terminals,
            } => self.replace_directory(workspace_id, cwd, terminals),
            TerminalEvent::Attached { terminal_id, slot } => self.on_attached(&terminal_id, slot),
            TerminalEvent::AttachFailed { terminal_id, error } => {
                self.on_attach_failed(&terminal_id, error);
            }
            TerminalEvent::Output { terminal_id, bytes } => {
                self.on_output(&terminal_id, &bytes);
            }
            TerminalEvent::Replay { terminal_id, step } => self.on_replay(&terminal_id, step),
            TerminalEvent::Exit { terminal_id, error } => self.on_exit(&terminal_id, error),
            TerminalEvent::Created {
                workspace_id,
                cwd,
                terminal,
                error,
            } => self.on_created(workspace_id, cwd, terminal, error),
            TerminalEvent::Renamed {
                terminal_id,
                success,
                error,
            } => self.on_renamed(&terminal_id, success, error),
            TerminalEvent::Killed {
                terminal_id,
                success,
                error,
            } => self.on_killed(&terminal_id, success, error),
            TerminalEvent::Attention {
                terminal_id,
                reason,
                ..
            } => self.on_attention(&terminal_id, reason),
            TerminalEvent::Captured { .. } => {}
        }
    }

    fn on_attached(&mut self, terminal_id: &str, slot: u8) {
        let size = self.session_size(terminal_id);
        let session = self.session_mut(terminal_id, size);
        session.slot = Some(slot);
        session.stale = false;
        session.error = None;
        session.exited = false;
    }

    fn on_attach_failed(&mut self, terminal_id: &str, error: String) {
        let size = self.session_size(terminal_id);
        let session = self.session_mut(terminal_id, size);
        session.slot = None;
        session.stale = false;
        session.error = Some(error);
    }

    fn on_output(&mut self, terminal_id: &str, bytes: &[u8]) {
        let Some(session) = self.sessions.get_mut(terminal_id) else {
            return;
        };
        if session.exited {
            return;
        }
        session.pending.extend_from_slice(bytes);
        trim_pending(&mut session.pending);
    }

    fn on_replay(&mut self, terminal_id: &str, step: ReplayStep) {
        let Some(session) = self.sessions.get_mut(terminal_id) else {
            return;
        };
        if session.exited {
            return;
        }
        match step {
            ReplayStep::Begin { rows, cols } => {
                session.pending.clear();
                session.screen.reset();
                if rows > 0 && cols > 0 {
                    let size = Size::new(rows.min(MAX_REPLAY_ROWS), cols.min(MAX_REPLAY_COLS));
                    session.screen.resize(size);
                }
                session.replaying = true;
            }
            ReplayStep::Data(bytes) => session.screen.feed(&bytes),
            ReplayStep::End => {
                session.replaying = false;
                session.screen.resize(session.desired_size);
                if !session.pending.is_empty() {
                    let pending = core::mem::take(&mut session.pending);
                    session.screen.feed(&pending);
                }
            }
        }
    }

    fn on_exit(&mut self, terminal_id: &str, error: Option<String>) {
        if let Some(session) = self.sessions.get_mut(terminal_id) {
            session.slot = None;
            session.stale = false;
            session.pending.clear();
            session.replaying = false;
            session.exited = true;
            session.error = error;
        }
        if self.active.as_deref() == Some(terminal_id) {
            self.active = None;
        }
    }

    fn on_created(
        &mut self,
        workspace_id: Option<String>,
        cwd: Option<String>,
        terminal: Option<Box<TerminalInfo>>,
        error: Option<String>,
    ) {
        if let Some(error) = error {
            self.record_error(workspace_id.as_deref(), cwd.as_deref(), error);
        }
        if let Some(terminal) = terminal {
            self.upsert(*terminal, workspace_id, cwd);
        }
    }

    fn on_renamed(&mut self, terminal_id: &str, success: bool, error: Option<String>) {
        let title = self.pending_titles.remove(terminal_id);
        if success && let Some(title) = title {
            for list in self.lists.values_mut() {
                if let Some(terminal) = list
                    .terminals
                    .iter_mut()
                    .find(|terminal| terminal.id == terminal_id)
                {
                    terminal.title = Some(title.clone());
                }
            }
        }
        if let Some(error) = error {
            self.record_error(None, None, error);
        }
    }

    fn on_killed(&mut self, terminal_id: &str, success: bool, error: Option<String>) {
        if success {
            self.forget(terminal_id);
        }
        if let Some(error) = error {
            self.record_error(None, None, error);
        }
    }

    fn on_attention(&mut self, terminal_id: &str, reason: String) {
        if let Some(session) = self.sessions.get_mut(terminal_id) {
            session.attention = Some(reason);
        }
    }

    fn session_size(&self, terminal_id: &str) -> Size {
        self.sessions
            .get(terminal_id)
            .map_or_else(|| Size::new(24, 80), |session| session.desired_size)
    }

    fn session_mut(&mut self, terminal_id: &str, size: Size) -> &mut TerminalSession {
        self.sessions
            .entry(terminal_id.to_string())
            .or_insert_with(|| TerminalSession {
                screen: TerminalScreen::new(size),
                slot: None,
                pending: Vec::new(),
                replaying: false,
                stale: false,
                exited: false,
                error: None,
                attention: None,
                desired_size: size,
            })
    }

    fn replace_directory(
        &mut self,
        workspace_id: Option<String>,
        cwd: Option<String>,
        terminals: Vec<TerminalInfo>,
    ) {
        let key = scope_key(workspace_id.as_deref(), cwd.as_deref());
        let mut terminals = terminals;
        sort_terminals(&mut terminals);
        for terminal in &terminals {
            self.pending_titles.remove(&terminal.id);
        }
        self.lists.insert(
            key,
            TerminalList {
                workspace_id,
                cwd,
                terminals,
                last_error: None,
            },
        );
        let present: std::collections::BTreeSet<String> = self
            .lists
            .values()
            .flat_map(|list| list.terminals.iter().map(|terminal| terminal.id.clone()))
            .collect();
        let vanished: Vec<String> = self
            .sessions
            .iter()
            .filter(|(id, session)| !session.exited && !present.contains(*id))
            .map(|(id, _)| id.clone())
            .collect();
        for id in vanished {
            if let Some(session) = self.sessions.get_mut(&id) {
                session.slot = None;
                session.stale = false;
                session.exited = true;
                session.pending.clear();
            }
            if self.active.as_deref() == Some(id.as_str()) {
                self.active = None;
            }
        }
    }

    fn upsert(
        &mut self,
        terminal: TerminalInfo,
        workspace_id: Option<String>,
        cwd: Option<String>,
    ) {
        let Some(key) = self.list_key_for(workspace_id.as_deref(), cwd.as_deref()) else {
            let key = scope_key(workspace_id.as_deref(), cwd.as_deref());
            self.lists.insert(
                key,
                TerminalList {
                    workspace_id,
                    cwd,
                    terminals: vec![terminal],
                    last_error: None,
                },
            );
            return;
        };
        if let Some(list) = self.lists.get_mut(&key) {
            list.terminals.retain(|existing| existing.id != terminal.id);
            list.terminals.push(terminal);
            sort_terminals(&mut list.terminals);
        }
    }

    fn list_key_for(&self, workspace_id: Option<&str>, cwd: Option<&str>) -> Option<String> {
        let exact = scope_key(workspace_id, cwd);
        if self.lists.contains_key(&exact) {
            return Some(exact);
        }
        workspace_id?;
        self.lists
            .iter()
            .find(|(_, list)| list.workspace_id.as_deref() == workspace_id)
            .map(|(key, _)| key.clone())
    }

    fn record_error(&mut self, workspace_id: Option<&str>, cwd: Option<&str>, error: String) {
        if let Some(key) = self.list_key_for(workspace_id, cwd)
            && let Some(list) = self.lists.get_mut(&key)
        {
            list.last_error = Some(error);
            return;
        }
        let key = scope_key(workspace_id, cwd);
        let list = self.lists.entry(key).or_insert_with(|| TerminalList {
            workspace_id: workspace_id.map(ToOwned::to_owned),
            cwd: cwd.map(ToOwned::to_owned),
            ..TerminalList::default()
        });
        list.last_error = Some(error);
    }

    fn forget(&mut self, terminal_id: &str) {
        self.sessions.remove(terminal_id);
        for list in self.lists.values_mut() {
            list.terminals.retain(|terminal| terminal.id != terminal_id);
        }
        if self.active.as_deref() == Some(terminal_id) {
            self.active = None;
        }
    }

    /// Drops every live attachment after the socket goes away, keeping the parsed screens.
    pub fn drop_attachments(&mut self) {
        for session in self.sessions.values_mut() {
            session.slot = None;
            session.replaying = false;
            session.stale = true;
        }
    }

    /// Re-attaches the terminal the pane is showing after the socket that owned it went away.
    ///
    /// The fresh attachment makes the daemon replay the visible screen, which replaces what this
    /// pane parsed rather than being appended to it, so the stale screen is dropped here. A
    /// terminal that exited or lost the directory keeps its exit state and is left alone.
    pub fn reattach(&mut self, size: Size) -> Vec<ClientCommand> {
        let Some(terminal_id) = self.active.clone() else {
            return Vec::new();
        };
        let Some(session) = self.sessions.get_mut(&terminal_id) else {
            return Vec::new();
        };
        if !session.stale || session.exited {
            return Vec::new();
        }
        session.stale = false;
        session.desired_size = size;
        session.screen.resize(size);
        session.screen.reset();
        session.pending.clear();
        vec![ClientCommand::AttachTerminal {
            terminal_id,
            size: wire_size(size),
        }]
    }

    /// Last failure reported for one workspace scope, when any.
    #[must_use]
    pub fn error_for(&self, workspace_id: Option<&str>) -> Option<&str> {
        self.lists
            .values()
            .find(|list| list.workspace_id.as_deref() == workspace_id)
            .and_then(|list| list.last_error.as_deref())
    }

    /// Feeds queued output to the parsers, at most `budget` bytes per terminal.
    pub fn flush_output(&mut self, budget: usize) -> bool {
        let mut changed = false;
        for session in self.sessions.values_mut() {
            if session.pending.is_empty() || session.exited || session.replaying {
                continue;
            }
            let take = session.pending.len().min(budget);
            if take == 0 {
                continue;
            }
            let bytes: Vec<u8> = session.pending.drain(..take).collect();
            session.screen.feed(&bytes);
            changed = true;
        }
        changed
    }

    /// Attaches one terminal at the measured size, detaching the previous one.
    pub fn select(&mut self, terminal_id: &str, size: Size) -> Vec<ClientCommand> {
        if self.active.as_deref() == Some(terminal_id) {
            return Vec::new();
        }
        let mut commands = self.detach();
        let session = self.session_mut(terminal_id, size);
        session.desired_size = size;
        session.stale = false;
        session.screen.resize(size);
        session.exited = false;
        session.error = None;
        self.active = Some(terminal_id.to_string());
        commands.push(ClientCommand::AttachTerminal {
            terminal_id: terminal_id.to_string(),
            size: wire_size(size),
        });
        commands
    }

    /// Detaches the active terminal, if any.
    pub fn detach(&mut self) -> Vec<ClientCommand> {
        let Some(active) = self.active.take() else {
            return Vec::new();
        };
        if let Some(session) = self.sessions.get_mut(&active) {
            session.slot = None;
            session.pending.clear();
            session.replaying = false;
        }
        vec![ClientCommand::DetachTerminal {
            terminal_id: active,
        }]
    }

    /// Requests a new terminal in a workspace at the measured size.
    pub fn create(&mut self, workspace_id: &str, cwd: &str, size: Size) -> Vec<ClientCommand> {
        vec![ClientCommand::CreateTerminal {
            workspace_id: workspace_id.to_string(),
            cwd: cwd.to_string(),
            name: None,
            size: wire_size(size),
        }]
    }

    /// Kills one terminal and its local session.
    pub fn kill(&mut self, terminal_id: &str) -> Vec<ClientCommand> {
        vec![ClientCommand::KillTerminal {
            terminal_id: terminal_id.to_string(),
        }]
    }

    /// Renames one terminal, remembering the title until the daemon confirms.
    pub fn rename(&mut self, terminal_id: &str, title: &str) -> Vec<ClientCommand> {
        let title = title.trim();
        if title.is_empty() {
            return Vec::new();
        }
        self.pending_titles
            .insert(terminal_id.to_string(), title.to_string());
        vec![ClientCommand::RenameTerminal {
            terminal_id: terminal_id.to_string(),
            title: title.to_string(),
        }]
    }

    /// Sends already-encoded keystrokes to the active terminal.
    pub fn send_input(&mut self, bytes: &[u8]) -> Vec<ClientCommand> {
        let Some(active) = self.active.as_ref() else {
            return Vec::new();
        };
        let Some(session) = self.sessions.get(active) else {
            return Vec::new();
        };
        if !session.attached() {
            return Vec::new();
        }
        let Ok(data) = String::from_utf8(bytes.to_vec()) else {
            return Vec::new();
        };
        vec![ClientCommand::TerminalInput {
            terminal_id: active.clone(),
            data,
        }]
    }

    /// Records the measured size and tells the daemon, claiming ownership when asked.
    pub fn resize(&mut self, terminal_id: &str, size: Size, claim: bool) -> Vec<ClientCommand> {
        let Some(session) = self.sessions.get_mut(terminal_id) else {
            return Vec::new();
        };
        session.desired_size = size;
        session.screen.resize(size);
        vec![ClientCommand::ResizeTerminal {
            terminal_id: terminal_id.to_string(),
            size: wire_size(size),
            claim,
        }]
    }

    /// Scrolls one terminal's window by a signed number of rows.
    pub fn scroll_by(&mut self, terminal_id: &str, delta: i32) -> bool {
        self.sessions
            .get_mut(terminal_id)
            .is_some_and(|session| session.screen.scroll_by(delta))
    }

    /// One session, when it exists.
    #[must_use]
    pub fn session(&self, terminal_id: &str) -> Option<&TerminalSession> {
        self.sessions.get(terminal_id)
    }

    /// The directory slice for one workspace, empty when unknown.
    #[must_use]
    pub fn terminals_for(&self, workspace_id: Option<&str>) -> &[TerminalInfo] {
        self.lists
            .values()
            .find(|list| list.workspace_id.as_deref() == workspace_id)
            .map_or(&[], |list| list.terminals.as_slice())
    }

    /// The newest terminal in the scope that has not exited, when any.
    #[must_use]
    pub fn attachable(&self, workspace_id: Option<&str>) -> Option<&TerminalInfo> {
        self.terminals_for(workspace_id)
            .iter()
            .rev()
            .find(|terminal| {
                self.sessions
                    .get(&terminal.id)
                    .is_none_or(|session| !session.exited)
            })
    }

    /// The active terminal's session, when one is attached.
    #[must_use]
    pub fn active_session(&self) -> Option<&TerminalSession> {
        self.active.as_ref().and_then(|id| self.sessions.get(id))
    }
}

impl TerminalSession {
    /// Whether the daemon stream for this terminal is live.
    #[must_use]
    pub const fn attached(&self) -> bool {
        self.slot.is_some() && !self.exited
    }

    /// The wire size for this session.
    #[must_use]
    pub const fn wire_size(&self) -> TerminalSize {
        wire_size(self.desired_size)
    }
}

const fn wire_size(size: Size) -> TerminalSize {
    TerminalSize {
        rows: size.rows,
        cols: size.cols,
    }
}

/// Drops the oldest queued bytes until the buffer fits [`MAX_PENDING_BYTES`].
///
/// The cap and the drop-from-the-front policy are unchanged; only the front itself moves. A front
/// that lands inside a UTF-8 character or inside an escape sequence would hand the parser a
/// fragment it can never reconstruct, so it advances to the next safe point instead.
fn trim_pending(pending: &mut Vec<u8>) {
    if pending.len() <= MAX_PENDING_BYTES {
        return;
    }
    let front = safe_front(pending, pending.len() - MAX_PENDING_BYTES);
    pending.drain(..front);
}

/// First byte a trimmed buffer may keep, at or after `cut`.
///
/// The rule has two steps and never looks further than [`ESCAPE_SCAN_WINDOW`] in either
/// direction:
///
/// 1. Step past UTF-8 continuation bytes, so the front is never a lone `0b10xxxxxx` fragment.
/// 2. If the last `ESC` within the window behind that front still opens a sequence at it, skip
///    forward to the byte after that sequence's terminator, so no front is the tail of a `CSI`,
///    `OSC`, `DCS` or similar.
///
/// When neither step finds a safe point inside the window the caller keeps the UTF-8 boundary
/// alone; the parser recovers from the partial bytes as it does today.
fn safe_front(bytes: &[u8], cut: usize) -> usize {
    let front = skip_continuation(bytes, cut);
    let behind = front.saturating_sub(ESCAPE_SCAN_WINDOW);
    let Some(escape) = bytes[behind..front].iter().rposition(|byte| *byte == ESC) else {
        return front;
    };
    let (state, _) = scan_control(&bytes[behind + escape..front], Scan::Ground);
    if state == Scan::Ground {
        return front;
    }
    let ahead = (front + ESCAPE_SCAN_WINDOW).min(bytes.len());
    let (_, restart) = scan_control(&bytes[front..ahead], state);
    restart.map_or(front, |offset| skip_continuation(bytes, front + offset))
}

/// First index at or after `start` that is not a UTF-8 continuation byte.
///
/// It never steps past [`MAX_CONTINUATION_BYTES`]: a buffer that reaches the trim with a long run
/// of continuation bytes at its front would otherwise make the trim drop every byte it holds.
fn skip_continuation(bytes: &[u8], start: usize) -> usize {
    let last = (start + MAX_CONTINUATION_BYTES).min(bytes.len());
    let mut index = start;
    while index < last && bytes[index] & 0xC0 == 0x80 {
        index += 1;
    }
    index
}

/// How terminal control syntax reads at one point of the queued output.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scan {
    /// Ordinary text: no escape sequence is open.
    Ground,
    /// An `ESC` was read and its sequence is still open.
    Escape,
    /// A control sequence (`CSI`) is collecting parameters and intermediates.
    Control,
    /// An `OSC` string is collecting its payload.
    Osc,
    /// A `DCS`, `SOS`, `PM` or `APC` string is collecting its payload.
    String,
}

/// Reads `bytes` as terminal control syntax and reports the state it ends in.
///
/// It also reports the first index at which a sequence that was already open closes, which is the
/// restart the trim looks for; that index is only tracked when the scan starts out of ground.
fn scan_control(bytes: &[u8], mut state: Scan) -> (Scan, Option<usize>) {
    let closing = state != Scan::Ground;
    let mut restart = None;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        match state {
            Scan::Ground => {
                if byte == ESC {
                    state = Scan::Escape;
                }
            }
            Scan::Escape => {
                state = match byte {
                    ESC | 0x20..=0x2F => Scan::Escape,
                    b'[' => Scan::Control,
                    b']' => Scan::Osc,
                    b'P' | b'X' | b'^' | b'_' => Scan::String,
                    _ => Scan::Ground,
                };
            }
            Scan::Control => {
                state = match byte {
                    ESC => Scan::Escape,
                    0x40..=0x7E => Scan::Ground,
                    _ => Scan::Control,
                };
            }
            Scan::Osc | Scan::String => {
                let bell = state == Scan::Osc && byte == 0x07;
                let terminator = byte == ESC && bytes.get(index + 1) == Some(&b'\\');
                if bell || terminator {
                    if terminator {
                        index += 1;
                    }
                    state = Scan::Ground;
                } else if byte == ESC {
                    state = Scan::Escape;
                }
            }
        }
        index += 1;
        if closing && restart.is_none() && state == Scan::Ground {
            restart = Some(index);
        }
    }
    (state, restart)
}

fn sort_terminals(terminals: &mut [TerminalInfo]) {
    terminals.sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| left.id.cmp(&right.id))
    });
}

#[cfg(test)]
mod tests;
