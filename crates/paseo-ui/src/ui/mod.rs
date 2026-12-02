//! Rune views for the native Paseo desktop shell.

pub mod app;
pub mod composer;
pub mod diff;
pub mod explorer;
pub mod file_view;
pub mod git;
pub mod shell;
pub mod sidebar;
pub mod terminal;
pub mod terminal_palette;
pub mod theme;
pub mod timeline;

pub use self::composer::{COMPOSER_KEY, SEND_KEY, STOP_KEY};
pub use self::shell::{ShellState, app_spec, view};
pub use self::terminal::TerminalPane;
pub use self::timeline::{LOAD_OLDER_KEY, TIMELINE_HEAD_KEY, TIMELINE_KEY, row_key};

#[cfg(test)]
mod tests;

/// Key of the shell root element.
pub const ROOT_KEY: &str = "paseo_root";
/// Key of the daemon connection pill in the sidebar header.
pub const CONNECTION_PILL_KEY: &str = "paseo_connection_pill";
/// Key of the toolbar's sidebar toggle button.
pub const SIDEBAR_TOGGLE_KEY: &str = "paseo_sidebar_toggle";
/// Key of the toolbar's theme toggle button.
pub const THEME_TOGGLE_KEY: &str = "paseo_theme_toggle";
/// Key of the toolbar's terminal toggle button.
pub const TERMINAL_TOGGLE_KEY: &str = "paseo_terminal_toggle";
/// Key of the main pane title.
pub const MAIN_TITLE_KEY: &str = "paseo_main_title";
/// Key of the main pane facts line.
pub const MAIN_FACTS_KEY: &str = "paseo_main_facts";
/// Key of the timeline and terminal split.
pub const TERMINAL_SPLIT_KEY: &str = "paseo_terminal_split";
/// Key of the explorer and file viewer split.
pub const FILES_SPLIT_KEY: &str = "paseo_files_split";
/// Key of the toolbar's chat panel button.
pub const PANEL_TIMELINE_KEY: &str = "paseo_panel_timeline";
/// Key of the toolbar's files panel button.
pub const PANEL_FILES_KEY: &str = "paseo_panel_files";
/// Key of the toolbar's diff panel button.
pub const PANEL_DIFF_KEY: &str = "paseo_panel_diff";
/// Key of the toolbar's git panel button.
pub const PANEL_GIT_KEY: &str = "paseo_panel_git";
/// Key of the terminal title in the pane header.
pub const TERMINAL_HEADER_KEY: &str = "paseo_terminal_header";
/// Key of the terminal lifecycle line in the pane header.
pub const TERMINAL_LIFECYCLE_KEY: &str = "paseo_terminal_lifecycle";
/// Key of the terminal grid viewport; it owns the keyboard while the pane is focused.
pub const TERMINAL_GRID_KEY: &str = "paseo_terminal_grid";
/// Key of the empty state shown when no terminal is selected.
pub const TERMINAL_EMPTY_KEY: &str = "paseo_terminal_empty";
/// Key of the control that returns the grid to the live view.
pub const TERMINAL_BOTTOM_KEY: &str = "paseo_terminal_bottom";

/// Key of one workspace row in the sidebar.
pub fn workspace_row_key(workspace_id: &str) -> String {
    format!("paseo_workspace_{workspace_id}")
}

/// Key of one agent row in the sidebar.
pub fn agent_row_key(agent_id: &str) -> String {
    format!("paseo_agent_{agent_id}")
}

/// Key of the semantic status dot drawn for a workspace or agent id.
pub fn status_dot_key(owner_id: &str) -> String {
    format!("paseo_status_dot_{owner_id}")
}
