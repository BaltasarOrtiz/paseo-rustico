//! Desktop split shell: sidebar, toolbar and the selected agent pane.

use rune::{AppSpec, Cx, El, col, text};
use rune_kit::{Button, Kit, PaneState, SplitView, Toolbar};

use super::sidebar::sidebar;
use super::theme;
use super::{
    MAIN_FACTS_KEY, MAIN_PLACEHOLDER_KEY, MAIN_TITLE_KEY, ROOT_KEY, SIDEBAR_TOGGLE_KEY,
    THEME_TOGGLE_KEY,
};
use crate::state::{AppState, agent_display_title};

/// Application state owned by the Rune runtime.
pub struct ShellState {
    /// Domain state mirrored from the daemon.
    pub app: AppState,
    /// Sidebar pane geometry and open/closed state.
    pub sidebar: PaneState,
    /// Explicit theme override; `None` follows the system appearance.
    pub dark: Option<bool>,
}

impl ShellState {
    /// Wraps a domain state in a fresh shell.
    pub fn new(app: AppState) -> Self {
        Self {
            app,
            sidebar: PaneState::default(),
            dark: None,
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
}

/// Root view composed of the split shell, sidebar and toolbar.
pub fn view(state: &ShellState, cx: &mut Cx<ShellState>) -> El {
    let dark = state.is_dark(cx.system_dark());
    let k = theme::kit(dark);
    let controls = rune::row()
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
        .padding(24.0)
        .gap(10.0)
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
        )
        .child(
            text("Projected timeline renders here once the live bridge lands.")
                .key(MAIN_PLACEHOLDER_KEY)
                .font(k.ty.small)
                .color(k.c.text_faint),
        )
}

/// App specification wiring the bundled OpenMono/Inter fonts and the shell view.
pub fn app_spec() -> AppSpec<ShellState> {
    AppSpec {
        fonts: crate::fonts::FONTS,
        families: crate::fonts::FAMILIES,
        ..AppSpec::new(
            "Paseo",
            (1120.0, 720.0),
            || ShellState::new(AppState::new()),
            view,
        )
    }
}
