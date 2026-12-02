//! Rune views for the native Paseo desktop shell.

pub mod shell;
pub mod sidebar;
pub mod theme;

pub use self::shell::{ShellState, app_spec, view};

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
/// Key of the main pane title.
pub const MAIN_TITLE_KEY: &str = "paseo_main_title";
/// Key of the main pane facts line.
pub const MAIN_FACTS_KEY: &str = "paseo_main_facts";
/// Key of the main pane placeholder shown until the timeline view lands.
pub const MAIN_PLACEHOLDER_KEY: &str = "paseo_main_placeholder";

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
