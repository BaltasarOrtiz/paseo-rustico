//! Desktop split shell: sidebar, toolbar, timeline and composer.

use std::collections::BTreeSet;

use rune::{AppSpec, Cx, El, TextEdit, col, row, text};
use rune_kit::{Button, Kit, PaneState, SplitView, Toolbar};

use super::app;
use super::composer::composer;
use super::sidebar::sidebar;
use super::theme;
use super::timeline::timeline;
use super::{MAIN_FACTS_KEY, MAIN_TITLE_KEY, ROOT_KEY, SIDEBAR_TOGGLE_KEY, THEME_TOGGLE_KEY};
use crate::data::client::{ClientCommand, ClientHandle};
use crate::state::{AppState, DEFAULT_TIMELINE_LIMIT, agent_display_title};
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
    /// Monotonic counter for optimistic message correlation ids.
    pub next_local_id: u64,
    /// Reasoning rows the user expanded.
    pub reasoning_open: BTreeSet<String>,
}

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
            next_local_id: 0,
            reasoning_open: BTreeSet::new(),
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
        let Some(agent_id) = self.app.selected_agent_id.clone() else {
            return;
        };
        let client_message_id = format!("ui-{}", self.next_local_id);
        self.next_local_id = self.next_local_id.saturating_add(1);
        self.app.composer.draft.clone_from(&text);
        self.app.composer.sending = true;
        if let Some(state_timeline) = self.app.timelines.get_mut(&agent_id) {
            state_timeline.push_optimistic_user_message(text.clone(), client_message_id.clone());
        }
        self.draft.clear();
        self.dispatch(ClientCommand::SendMessage {
            agent_id,
            text,
            client_message_id,
            active_turn_behavior: None,
        });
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

/// Root view composed of the split shell, sidebar, toolbar, timeline and composer.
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
        );
    let toolbar = Toolbar::new()
        .title(state.active_title())
        .trailing(controls);
    SplitView::new(main_pane(state, k))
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
        .key(ROOT_KEY)
        .w_full()
        .h_full()
}

fn main_pane(state: &ShellState, k: &Kit) -> El {
    col()
        .key("paseo_main")
        .w_full()
        .h_full()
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
        .child(timeline(state, k))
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
