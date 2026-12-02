//! Headless Rune tests for the desktop shell.

use rune::{App, Env, Runtime};

use super::shell::{ShellState, app_spec, view};
use super::theme;
use super::{
    CONNECTION_PILL_KEY, MAIN_FACTS_KEY, MAIN_TITLE_KEY, ROOT_KEY, SIDEBAR_TOGGLE_KEY,
    THEME_TOGGLE_KEY, agent_row_key, status_dot_key, workspace_row_key,
};
use crate::fonts;
use crate::state::fixtures::{
    build_demo_scene, build_empty_scene, build_offline_scene, build_streaming_scene,
};
use crate::state::{AppState, StatusBucket};

fn runtime(state: AppState) -> Runtime<ShellState> {
    let mut rt = Runtime::new(
        ShellState::new(state),
        view,
        (1180.0, 720.0),
        Env::new(true, 1.0),
    );
    rt.frame(0.0);
    rt
}

fn text_of(rt: &Runtime<ShellState>, key: &str) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|element| !element.exiting && element.key.as_deref() == Some(key))
        .and_then(|element| element.text)
}

fn has_text(rt: &Runtime<ShellState>, needle: &str) -> bool {
    rt.elements().iter().any(|element| {
        element
            .text
            .as_deref()
            .is_some_and(|text| text.contains(needle))
    })
}

fn dot_fill(rt: &Runtime<ShellState>, key: &str) -> rune::Color {
    rt.elements()
        .into_iter()
        .find(|element| !element.exiting && element.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing element {key}"))
        .fill
}

fn click(rt: &mut Runtime<ShellState>, key: &str) {
    let (x, y) = rt
        .find(key)
        .unwrap_or_else(|| panic!("missing element {key}"));
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
}

#[test]
fn demo_scene_renders_projects_workspaces_agents_and_connection() {
    let rt = runtime(build_demo_scene());
    assert!(rt.find(ROOT_KEY).is_some(), "shell root is mounted");
    assert!(
        rt.find(CONNECTION_PILL_KEY).is_some(),
        "connection pill is mounted"
    );
    assert_eq!(
        text_of(&rt, CONNECTION_PILL_KEY),
        None,
        "pill is a container"
    );

    for id in ["ws_rune_ui", "ws_main", "ws_docs"] {
        assert!(
            rt.find(&workspace_row_key(id)).is_some(),
            "workspace row {id} is mounted"
        );
    }
    for id in ["agt_ui", "agt_perm", "agt_docs"] {
        assert!(
            rt.find(&agent_row_key(id)).is_some(),
            "agent row {id} is mounted"
        );
    }
    for title in [
        "paseo-rustico",
        "paseo-docs",
        "scratch-lab",
        "Native Rune UI slice",
    ] {
        assert!(has_text(&rt, title), "sidebar shows {title}");
    }
}

#[test]
fn status_dots_follow_paseo_bucket_colors() {
    let rt = runtime(build_demo_scene());
    let kit = theme::kit(true);

    assert_eq!(
        dot_fill(&rt, &status_dot_key("ws_main")),
        kit.c.warning.fg,
        "needs-input workspaces are amber"
    );
    assert_eq!(
        dot_fill(&rt, &status_dot_key("ws_docs")),
        kit.c.danger.fg,
        "failed workspaces are red"
    );
    assert_eq!(
        dot_fill(&rt, &status_dot_key("ws_rune_ui")),
        kit.c.success.fg,
        "attention workspaces are green"
    );
    assert_eq!(
        theme::status_dot_color(kit, StatusBucket::Running),
        kit.c.info.fg,
        "running workspaces are blue"
    );
    assert_eq!(
        theme::status_dot_color(kit, StatusBucket::Done),
        kit.c.border_muted,
        "settled workspaces drop to the muted border"
    );

    let streaming = runtime(build_streaming_scene());
    assert_eq!(
        dot_fill(&streaming, &status_dot_key("ws_rune_ui")),
        kit.c.info.fg,
        "a running agent turns its workspace dot blue"
    );
}

#[test]
fn theme_toggle_flips_between_dark_and_light() {
    let mut rt = runtime(build_demo_scene());
    assert!(
        rt.state.is_dark(true),
        "follows the system appearance by default"
    );
    let dark_ink = theme::kit(true).c.text_base;
    assert_eq!(
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(MAIN_TITLE_KEY))
            .and_then(|element| element.text_color),
        Some(dark_ink),
        "title uses the dark palette"
    );

    click(&mut rt, THEME_TOGGLE_KEY);
    for _ in 0..120 {
        rt.frame(1.0 / 60.0);
    }

    assert_eq!(rt.state.dark, Some(false), "toggle pins light mode");
    let light_ink = theme::kit(false).c.text_base;
    assert_eq!(
        rt.elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(MAIN_TITLE_KEY))
            .and_then(|element| element.text_color),
        Some(light_ink),
        "title uses the light palette"
    );
}

#[test]
fn selecting_an_agent_updates_selection_and_toolbar_title() {
    let mut rt = runtime(build_demo_scene());
    assert_eq!(rt.state.app.selected_agent_id.as_deref(), Some("agt_ui"));

    click(&mut rt, &agent_row_key("agt_docs"));

    assert_eq!(rt.state.app.selected_agent_id.as_deref(), Some("agt_docs"));
    assert_eq!(
        rt.state.app.selected_workspace_id.as_deref(),
        Some("ws_docs")
    );
    assert!(has_text(&rt, "Protocol guide refresh"));
    let facts = text_of(&rt, MAIN_FACTS_KEY).unwrap_or_default();
    assert!(
        facts.contains("codex"),
        "facts line shows the provider: {facts}"
    );
}

#[test]
fn sidebar_toggle_collapses_the_sidebar() {
    let mut rt = runtime(build_demo_scene());
    assert!(rt.find(&workspace_row_key("ws_rune_ui")).is_some());

    click(&mut rt, SIDEBAR_TOGGLE_KEY);
    for _ in 0..120 {
        rt.frame(1.0 / 60.0);
    }

    assert!(!rt.state.sidebar.is_open(), "the pane is closed");
    let visible = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(workspace_row_key("ws_rune_ui").as_str()))
        .map_or([0.0; 4], |element| element.visible);
    assert!(
        visible[2] < 1.0,
        "collapsed sidebar rows are clipped away, visible width {}",
        visible[2]
    );
}

#[test]
fn offline_and_empty_scenes_render_their_connection_state() {
    let offline = runtime(build_offline_scene());
    assert!(has_text(&offline, "Offline"));
    assert!(
        has_text(&offline, "Connection refused"),
        "offline pill keeps the failure reason"
    );

    let empty = runtime(build_empty_scene());
    assert!(has_text(&empty, "Online"));
    assert_eq!(
        text_of(&empty, MAIN_TITLE_KEY).as_deref(),
        Some("Paseo"),
        "nothing selected falls back to the app name"
    );
    assert_eq!(
        text_of(&empty, MAIN_FACTS_KEY).as_deref(),
        Some("No agent selected")
    );
}

#[test]
fn app_spec_wires_bundled_fonts_and_boots_headless() {
    let spec = app_spec();
    assert_eq!(spec.fonts.len(), fonts::FONTS.len());
    assert_eq!(spec.families, fonts::FAMILIES);

    let mut rt = App::new(spec).headless_runtime((1180.0, 720.0), Env::new(true, 1.0));
    rt.frame(0.0);
    assert!(
        rt.find(ROOT_KEY).is_some(),
        "the shell mounts through AppSpec"
    );
}
