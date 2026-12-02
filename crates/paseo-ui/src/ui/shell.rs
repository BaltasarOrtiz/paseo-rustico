//! Desktop split shell: sidebar, toolbar, timeline, terminal and composer.

use std::collections::BTreeSet;

use rune::{AppSpec, Cx, El, TextEdit, col, el, row, text};
use rune_kit::{Button, Kit, PaneState, SplitPane, SplitView, Toolbar};

use super::app;
use super::composer::composer;
use super::sidebar::sidebar;
use super::terminal::{TerminalPane, terminal_pane};
use super::theme;
use super::timeline::timeline;
use super::{
    MAIN_FACTS_KEY, MAIN_TITLE_KEY, ROOT_KEY, SIDEBAR_TOGGLE_KEY, TERMINAL_SPLIT_KEY,
    TERMINAL_TOGGLE_KEY, THEME_TOGGLE_KEY,
};
use crate::data::client::{ClientCommand, ClientHandle};
use crate::state::{AppState, DEFAULT_TIMELINE_LIMIT, agent_display_title};
use crate::terminal::Size;
use crate::terminal::keys::{InputModes, KeyPress, Modifiers, encode_key, encode_paste};
use paseo_proto::timeline::{TimelineCursor, TimelineDirection};

/// Application state owned by the Rune runtime.
pub struct ShellState {
    /// Domain state mirrored from the daemon.
    pub app: AppState,
    /// Sidebar pane geometry and open/closed state.
    pub sidebar: PaneState,
    /// Explicit theme override; `None` follows the system appearance.
    pub dark: Option<bool>,
    /// Editable composer draft bound to the `TextArea`.
    pub draft: TextEdit,
    /// Commands queued while no live client is attached (headless tests, startup).
    pub outbox: Vec<ClientCommand>,
    /// Background WebSocket client, when the live bridge is connected.
    pub client: Option<ClientHandle>,
    /// Agent whose live timeline stream is currently requested.
    pub subscribed_agent: Option<String>,
    /// Reasoning rows the user expanded.
    pub reasoning_open: BTreeSet<String>,
    /// Whether the terminal pane is open under the timeline.
    pub terminal_open: bool,
    /// Share of the split the timeline takes while the terminal is open.
    pub terminal_ratio: f32,
    /// Shaped rows, measured size and focus of the terminal pane.
    pub terminal_pane: TerminalPane,
    /// The diff view model `rune_kit` renders, kept in sync from `app.diff`.
    pub diff_view: rune_kit::diff::DiffState,
    /// Workspace whose terminal directory was already requested.
    pub subscribed_terminals: Option<Option<String>>,
    /// Resize waiting for the debounce window.
    pending_terminal_resize: Option<(String, Size)>,
    /// Monotonic seconds when the pending resize may be sent.
    terminal_resize_due: f64,
    /// Terminals this pane already claimed the PTY size for.
    claimed_terminals: BTreeSet<String>,
}

/// Delay before a measured terminal size reaches the daemon.
pub const RESIZE_DEBOUNCE_SECONDS: f64 = 0.1;

impl ShellState {
    /// Wraps a domain state in a fresh shell.
    pub fn new(app: AppState) -> Self {
        Self {
            app,
            sidebar: PaneState::default(),
            dark: None,
            draft: TextEdit::default(),
            outbox: Vec::new(),
            client: None,
            subscribed_agent: None,
            reasoning_open: BTreeSet::new(),
            terminal_open: false,
            terminal_ratio: 0.62,
            terminal_pane: TerminalPane::default(),
            diff_view: rune_kit::diff::DiffState::new(Vec::new()),
            subscribed_terminals: None,
            pending_terminal_resize: None,
            terminal_resize_due: 0.0,
            claimed_terminals: BTreeSet::new(),
        }
    }

    /// Resolves the effective dark mode.
    pub fn is_dark(&self, system_dark: bool) -> bool {
        self.dark.unwrap_or(system_dark)
    }

    /// Pins the theme to an explicit appearance.
    pub fn set_dark(&mut self, dark: bool) {
        self.dark = Some(dark);
    }

    /// Selects a workspace and its newest agent, if any.
    pub fn select_workspace(&mut self, workspace_id: &str) {
        self.app.selected_workspace_id = Some(workspace_id.to_string());
        let agent = self
            .app
            .project_groups()
            .into_iter()
            .flat_map(|group| group.workspaces)
            .find(|item| item.workspace.id == workspace_id)
            .and_then(|item| item.agents.first().map(|entry| entry.agent.id.clone()));
        if let Some(agent) = agent {
            self.app.selected_agent_id = Some(agent);
        }
    }

    /// Selects an agent and the workspace that owns it.
    pub fn select_agent(&mut self, agent_id: &str) {
        self.app.selected_agent_id = Some(agent_id.to_string());
        if let Some(workspace) = self
            .app
            .agents
            .get(agent_id)
            .and_then(|entry| entry.agent.workspace_id.clone())
        {
            self.app.selected_workspace_id = Some(workspace);
        }
    }

    /// Title of the active pane, falling back through workspace and app name.
    pub fn active_title(&self) -> String {
        if let Some(agent) = self
            .app
            .selected_agent_id
            .as_ref()
            .and_then(|id| self.app.agents.get(id))
        {
            return agent_display_title(&agent.agent);
        }
        if let Some(workspace) = self
            .app
            .selected_workspace_id
            .as_ref()
            .and_then(|id| self.app.workspaces.get(id))
        {
            return workspace.name.clone();
        }
        String::from("Paseo")
    }

    /// Facts line for the active pane: provider, model and mode.
    pub fn facts_line(&self) -> String {
        let Some(agent) = self
            .app
            .selected_agent_id
            .as_ref()
            .and_then(|id| self.app.agents.get(id))
        else {
            return String::from("No agent selected");
        };
        format!(
            "{} · {} · {}",
            agent.agent.provider,
            agent.agent.model.as_deref().unwrap_or("default"),
            agent.agent.current_mode_id.as_deref().unwrap_or("default"),
        )
    }

    /// Sends the composer draft to the selected agent as an optimistic user message.
    pub fn send_prompt(&mut self) {
        let text = self.draft.text.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.app.set_draft(text);
        let commands = self.app.submit_draft();
        if commands.is_empty() {
            return;
        }
        self.draft.clear();
        for command in commands {
            self.dispatch(command);
        }
    }

    /// Requests cancellation of the selected agent's running turn.
    pub fn cancel_agent(&mut self) {
        let Some(agent_id) = self.app.selected_agent_id.clone() else {
            return;
        };
        self.dispatch(ClientCommand::CancelAgent { agent_id });
    }

    /// Requests the previous timeline page when the agent has older rows.
    pub fn load_older(&mut self) {
        let Some(agent_id) = self.app.selected_agent_id.clone() else {
            return;
        };
        let cursor = {
            let Some(state_timeline) = self.app.timelines.get_mut(&agent_id) else {
                return;
            };
            if !state_timeline.has_older || state_timeline.loading_older {
                return;
            }
            let (Some(epoch), Some(seq)) = (state_timeline.epoch.clone(), state_timeline.start_seq)
            else {
                return;
            };
            state_timeline.loading_older = true;
            TimelineCursor { epoch, seq }
        };
        self.dispatch(ClientCommand::FetchTimeline {
            agent_id,
            direction: TimelineDirection::Before,
            cursor: Some(cursor),
            limit: Some(DEFAULT_TIMELINE_LIMIT),
        });
    }

    /// Expands or collapses one reasoning block.
    pub fn toggle_reasoning(&mut self, row_id: &str) {
        if !self.reasoning_open.remove(row_id) {
            self.reasoning_open.insert(row_id.to_string());
        }
    }

    /// Opens or closes the terminal pane, attaching the newest terminal on first open.
    pub fn toggle_terminal(&mut self) {
        self.terminal_open = !self.terminal_open;
        if self.terminal_open {
            self.attach_terminal();
        } else {
            for command in self.app.terminal.detach() {
                self.dispatch(command);
            }
        }
    }

    fn attach_terminal(&mut self) {
        if self.app.terminal.active.is_some() {
            return;
        }
        let workspace = self.app.selected_workspace_id.clone();
        let size = self
            .terminal_pane
            .measured()
            .unwrap_or_else(|| Size::new(24, 80));
        if let Some(terminal_id) = self
            .app
            .terminal
            .attachable(workspace.as_deref())
            .map(|terminal| terminal.id.clone())
        {
            let commands = self.app.terminal.select(&terminal_id, size);
            self.terminal_pane.shown = Some(terminal_id);
            for command in commands {
                self.dispatch(command);
            }
            return;
        }
        let Some(workspace_id) = workspace else {
            return;
        };
        let Some(directory) = self
            .app
            .workspaces
            .get(&workspace_id)
            .map(|workspace| workspace.workspace_directory.clone())
        else {
            return;
        };
        for command in self.app.terminal.create(&workspace_id, &directory, size) {
            self.dispatch(command);
        }
    }

    /// Scrolls the active terminal window by a signed number of rows.
    pub fn terminal_scroll_by(&mut self, delta: i32) -> bool {
        let Some(active) = self.app.terminal.active.clone() else {
            return false;
        };
        self.app.terminal.scroll_by(&active, delta)
    }

    /// Returns the active terminal window to the live view.
    pub fn terminal_to_bottom(&mut self) -> bool {
        self.terminal_scroll_by(-i32::MAX)
    }

    /// Encodes one key press with the active parser's modes and sends it to the terminal.
    pub fn terminal_key(&mut self, key: KeyPress, modifiers: Modifiers) -> bool {
        let Some(session) = self.app.terminal.active_session() else {
            return false;
        };
        let modes = InputModes {
            application_cursor: session.screen.application_cursor(),
            bracketed_paste: session.screen.bracketed_paste(),
        };
        let Some(bytes) = encode_key(key, modifiers, modes) else {
            return false;
        };
        let commands = self.app.terminal.send_input(&bytes);
        let sent = !commands.is_empty();
        for command in commands {
            self.dispatch(command);
        }
        sent
    }

    /// Encodes pasted text with the active parser's bracketed-paste mode and sends it.
    pub fn terminal_paste(&mut self, text: &str) -> bool {
        let Some(session) = self.app.terminal.active_session() else {
            return false;
        };
        let bytes = encode_paste(text, session.screen.bracketed_paste());
        let commands = self.app.terminal.send_input(&bytes);
        let sent = !commands.is_empty();
        for command in commands {
            self.dispatch(command);
        }
        sent
    }

    /// Takes viewport ownership of the active terminal the moment the pane is focused, without
    /// waiting for the next size change.
    pub fn claim_terminal(&mut self) -> bool {
        if !self.terminal_open {
            return false;
        }
        let Some(active) = self.app.terminal.active.clone() else {
            return false;
        };
        let size = self.terminal_pane.measured().or_else(|| {
            self.app
                .terminal
                .session(&active)
                .map(|session| session.desired_size)
        });
        let Some(size) = size else {
            return false;
        };
        let commands = self.app.terminal.resize(&active, size, true);
        for command in commands {
            self.dispatch(command);
        }
        true
    }

    /// Requests the terminal directory for the selected workspace once per scope.
    pub fn sync_terminals(&mut self) -> bool {
        let mut changed = false;
        if !self.app.connection.is_online() {
            return changed;
        }
        let workspace = self.app.selected_workspace_id.clone();
        if self.subscribed_terminals.as_ref() == Some(&workspace) {
            return changed;
        }
        self.subscribed_terminals = Some(workspace.clone());
        self.dispatch(ClientCommand::SubscribeTerminals {
            workspace_id: workspace,
            cwd: None,
        });
        changed = true;
        changed
    }

    fn flush_terminal_resize(&mut self, now: f64) -> bool {
        let Some((terminal_id, size)) = self.pending_terminal_resize.clone() else {
            return false;
        };
        if now < self.terminal_resize_due {
            return false;
        }
        self.pending_terminal_resize = None;
        let claim = self.claimed_terminals.insert(terminal_id.clone());
        for command in self.app.terminal.resize(&terminal_id, size, claim) {
            self.dispatch(command);
        }
        true
    }

    /// Keeps the pane's shown terminal and its measured size aligned with the domain state.
    pub fn sync_terminal_view(&mut self, now: f64) -> bool {
        let mut changed = self.flush_terminal_resize(now);
        if let Some(active) = self.app.terminal.active.clone()
            && self.terminal_pane.shown.as_deref() != Some(active.as_str())
        {
            self.terminal_pane.shown = Some(active);
            changed = true;
        }
        if !self.terminal_open {
            return changed;
        }
        if self.app.terminal.active.is_none() {
            let workspace = self.app.selected_workspace_id.clone();
            if self.app.terminal.attachable(workspace.as_deref()).is_some() {
                self.attach_terminal();
                return true;
            }
            return changed;
        }
        let Some(active) = self.app.terminal.active.clone() else {
            return changed;
        };
        let Some(measured) = self.terminal_pane.measured() else {
            return changed;
        };
        let current = self
            .app
            .terminal
            .session(&active)
            .map(|session| session.desired_size);
        if current == Some(measured)
            || self.pending_terminal_resize.as_ref() == Some(&(active.clone(), measured))
        {
            return changed;
        }
        self.pending_terminal_resize = Some((active, measured));
        self.terminal_resize_due = now + RESIZE_DEBOUNCE_SECONDS;
        true
    }

    /// Sends a command to the live client, or queues it for the next one.
    pub fn dispatch(&mut self, command: ClientCommand) {
        if let Some(client) = self.client.as_ref() {
            let _ = client.send(command);
        } else {
            self.outbox.push(command);
        }
    }

    /// Keeps the daemon timeline subscription aligned with the selection.
    pub fn sync_selection(&mut self) -> bool {
        let selected = self.app.selected_agent_id.clone();
        if selected == self.subscribed_agent {
            return false;
        }
        self.subscribed_agent.clone_from(&selected);
        match selected {
            Some(agent_id) => {
                self.dispatch(ClientCommand::SetTimelineSubscription {
                    agent_ids: vec![agent_id.clone()],
                });
                self.dispatch(ClientCommand::FetchTimeline {
                    agent_id,
                    direction: TimelineDirection::Tail,
                    cursor: None,
                    limit: Some(DEFAULT_TIMELINE_LIMIT),
                });
            }
            None => self.dispatch(ClientCommand::SetTimelineSubscription {
                agent_ids: Vec::new(),
            }),
        }
        true
    }
}

/// Root view composed of the split shell, sidebar, toolbar, timeline, terminal and composer.
pub fn view(state: &ShellState, cx: &mut Cx<ShellState>) -> El {
    let dark = state.is_dark(cx.system_dark());
    let k = theme::kit(dark);
    let controls = row()
        .items_center()
        .gap(6.0)
        .child(
            Button::new("Sidebar")
                .on_press(|state: &mut ShellState| state.sidebar.toggle())
                .build(k)
                .key(SIDEBAR_TOGGLE_KEY),
        )
        .child(
            Button::new(if dark { "Light" } else { "Dark" })
                .on_press(move |state: &mut ShellState| state.set_dark(!dark))
                .build(k)
                .key(THEME_TOGGLE_KEY),
        )
        .child(
            Button::new("Terminal")
                .on_press(|state: &mut ShellState| state.toggle_terminal())
                .build(k)
                .key(TERMINAL_TOGGLE_KEY),
        );
    let toolbar = Toolbar::new()
        .title(state.active_title())
        .trailing(controls);
    SplitView::new(main_pane(state, k, dark))
        .sidebar(
            &state.sidebar,
            |state: &mut ShellState| &mut state.sidebar,
            sidebar(state, k),
        )
        .toolbar(toolbar)
        .hide_sidebar_toggle()
        .titlebar_inset(cx.titlebar_inset())
        .frame_inset(8.0)
        .build(k)
        .on_paste(|state: &mut ShellState, pasted: &str, _tx: &mut rune::Tx| {
            state.terminal_paste(pasted);
        })
        .key(ROOT_KEY)
        .w_full()
        .h_full()
}

fn main_pane(state: &ShellState, k: &Kit, dark: bool) -> El {
    let conversation = col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(
            col()
                .w_full()
                .gap(2.0)
                .px(16.0)
                .pt(12.0)
                .child(
                    text(state.active_title())
                        .key(MAIN_TITLE_KEY)
                        .font(k.ty.body_medium)
                        .color(k.c.text_base),
                )
                .child(
                    text(state.facts_line())
                        .key(MAIN_FACTS_KEY)
                        .font(theme::mono(k))
                        .color(k.c.text_muted),
                ),
        )
        .child(timeline(state, k));
    let panes = if state.terminal_open {
        SplitPane::vertical(
            state.terminal_ratio,
            conversation,
            terminal_pane(state, k, dark),
        )
        .key(TERMINAL_SPLIT_KEY)
        .min_sizes(200.0, 120.0)
        .label("Resize timeline and terminal panes")
        .on_change(|state: &mut ShellState, ratio| state.terminal_ratio = ratio)
        .build(k)
    } else {
        conversation
    };
    col()
        .key("paseo_main")
        .w_full()
        .h_full()
        .child(
            el().key("paseo_main_body")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(panes),
        )
        .child(col().w_full().px(16.0).pb(12.0).child(composer(state, k)))
}

/// App specification wiring the bundled fonts, the live bridge and the CLI scenes.
pub fn app_spec() -> AppSpec<ShellState> {
    AppSpec {
        fonts: crate::fonts::FONTS,
        families: crate::fonts::FAMILIES,
        setup: Some(app::setup),
        poll: Some(app::poll),
        scenes: app::SCENES,
        ..AppSpec::new(
            "Paseo",
            (1120.0, 720.0),
            || ShellState::new(AppState::new()),
            view,
        )
    }
}
