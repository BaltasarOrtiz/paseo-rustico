//! Headless Rune tests for the desktop shell.

use rune::{App, Env, Runtime};

use super::composer::COMPOSER_COLUMN_KEY;
use super::composer::{SEND_KEY, STOP_KEY};
use super::shell::{ShellState, app_spec, view};
use super::theme;
use super::timeline::{
    LOAD_OLDER_KEY, PERMISSION_BANNER_KEY, TIMELINE_COLUMN_KEY, TIMELINE_HEAD_KEY, TIMELINE_KEY,
    reasoning_body_key, row_key,
};
use super::{
    CONNECTION_PILL_KEY, MAIN_FACTS_KEY, MAIN_TITLE_KEY, ROOT_KEY, SIDEBAR_TOGGLE_KEY,
    THEME_TOGGLE_KEY, agent_row_key, status_dot_key, workspace_row_key,
};
use crate::data::client::ClientCommand;
use crate::fonts;
use crate::state::fixtures::{
    build_demo_scene, build_empty_scene, build_offline_scene, build_streaming_scene,
};
use crate::state::{AppState, StatusBucket, TimelineRowKind};
use paseo_proto::timeline::{TimelineCursor, TimelineDirection};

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

#[test]
fn demo_timeline_renders_committed_rows_and_pagination() {
    let rt = runtime(build_demo_scene());
    assert!(rt.find(TIMELINE_KEY).is_some(), "timeline body is mounted");
    for id in [
        "user:seq:10",
        "reasoning:seq:11",
        "tool:call_demo_1",
        "assistant:seq:13",
        "todo:latest",
        "compaction:seq:15",
    ] {
        assert!(rt.find(&row_key(id)).is_some(), "row {id} is rendered");
    }
    assert_eq!(
        rt.elements()
            .into_iter()
            .find(|element| !element.exiting
                && element.key.as_deref() == Some(row_key("user:seq:10").as_str()))
            .and_then(|element| element.text),
        None,
        "a user row is a bubble container"
    );
    assert!(
        has_text(&rt, "Native Rune"),
        "assistant markdown is rendered"
    );
    assert!(
        has_text(&rt, "Context compacted"),
        "compaction divider is rendered"
    );
    assert!(rt.find(LOAD_OLDER_KEY).is_some(), "older rows are offered");
}

#[test]
fn reasoning_rows_render_their_body_only_when_expanded() {
    let mut rt = runtime(build_demo_scene());
    let body = reasoning_body_key("reasoning:seq:11");
    assert!(
        rt.find(&body).is_none(),
        "closed reasoning blocks hide the body"
    );

    rt.update_if(|state, _tx| {
        state.reasoning_open.insert("reasoning:seq:11".to_string());
        true
    });
    rt.frame(1.0 / 60.0);

    assert!(
        rt.find(&body).is_some(),
        "expanded reasoning blocks show the body"
    );
}

#[test]
fn streaming_scene_renders_head_and_stop_button() {
    let rt = runtime(build_streaming_scene());
    assert!(
        rt.find(TIMELINE_HEAD_KEY).is_some(),
        "streaming head is mounted"
    );
    assert!(rt.find(SEND_KEY).is_some(), "composer send is mounted");
    assert!(rt.find(STOP_KEY).is_some(), "running agents offer stop");
    assert!(has_text(&rt, "Streaming"), "streaming indicator is visible");

    let idle = runtime(build_demo_scene());
    assert!(idle.find(STOP_KEY).is_none(), "idle agents hide stop");
}

#[test]
fn composer_send_queues_prompt_and_optimistic_row() {
    let mut rt = runtime(build_demo_scene());
    rt.state.draft.replace_text("Ship the timeline");
    rt.frame(0.0);

    click(&mut rt, SEND_KEY);

    let sent = rt
        .state
        .outbox
        .iter()
        .find_map(|command| match command {
            ClientCommand::SendMessage {
                agent_id,
                text,
                client_message_id,
                ..
            } => Some((agent_id.clone(), text.clone(), client_message_id.clone())),
            _ => None,
        })
        .expect("a send_agent_message command is queued");
    assert_eq!(sent.0, "agt_ui");
    assert_eq!(sent.1, "Ship the timeline");
    assert_eq!(sent.2.len(), 36, "correlation id is a uuid");
    assert!(rt.state.app.composer.sending, "submission is optimistic");
    assert!(rt.state.draft.text.is_empty(), "the draft is cleared");

    let optimistic = rt
        .state
        .app
        .timelines
        .get("agt_ui")
        .is_some_and(|state_timeline| {
            state_timeline.tail.iter().any(|row| {
                matches!(&row.kind, TimelineRowKind::UserMessage { text, optimistic: true, .. } if text == "Ship the timeline")
            })
        });
    assert!(optimistic, "the optimistic user row is appended");
}

#[test]
fn prompt_ids_are_unique_across_shell_instances() {
    let send = |state: AppState| {
        let mut rt = runtime(state);
        rt.state.draft.replace_text("hola");
        rt.frame(0.0);
        click(&mut rt, SEND_KEY);
        rt.state
            .outbox
            .iter()
            .find_map(|command| match command {
                ClientCommand::SendMessage {
                    client_message_id, ..
                } => Some(client_message_id.clone()),
                _ => None,
            })
            .expect("a send command is queued")
    };
    let first = send(build_demo_scene());
    let second = send(build_demo_scene());
    assert_ne!(first, second, "a fresh process must not reuse a message id");
    assert_eq!(first.len(), 36, "ids are uuids, not a per-process counter");
}

#[test]
fn timeline_and_composer_columns_are_centered_at_820() {
    let rt = runtime(build_demo_scene());
    for key in [TIMELINE_COLUMN_KEY, COMPOSER_COLUMN_KEY] {
        let width = rt
            .elements()
            .into_iter()
            .find(|element| !element.exiting && element.key.as_deref() == Some(key))
            .map_or(0.0, |element| element.rect[2]);
        assert!(
            (width - 820.0).abs() < 1.0,
            "{key} is an 820pt column, got {width}"
        );
    }
}

#[test]
fn stop_button_cancels_the_running_agent() {
    let mut rt = runtime(build_streaming_scene());
    click(&mut rt, STOP_KEY);
    assert!(
        rt.state.outbox.iter().any(|command| matches!(
            command,
            ClientCommand::CancelAgent { agent_id } if agent_id == "agt_ui"
        )),
        "stop queues a cancel_agent command"
    );
}

#[test]
fn load_older_requests_the_previous_page_with_the_timeline_cursor() {
    let mut rt = runtime(build_demo_scene());
    click(&mut rt, LOAD_OLDER_KEY);
    let fetched = rt
        .state
        .outbox
        .iter()
        .find_map(|command| match command {
            ClientCommand::FetchTimeline {
                agent_id,
                direction,
                cursor,
                ..
            } => Some((agent_id.clone(), *direction, cursor.clone())),
            _ => None,
        })
        .expect("a fetch_agent_timeline command is queued");
    assert_eq!(fetched.0, "agt_ui");
    assert_eq!(fetched.1, TimelineDirection::Before);
    assert_eq!(
        fetched.2,
        Some(TimelineCursor {
            epoch: "epoch-demo-1".to_string(),
            seq: 10
        })
    );
    assert!(
        rt.state.app.timelines["agt_ui"].loading_older,
        "the page is marked as loading"
    );
}

#[test]
fn selecting_an_agent_with_pending_permissions_shows_the_banner() {
    let mut rt = runtime(build_demo_scene());
    click(&mut rt, &agent_row_key("agt_perm"));
    for _ in 0..5 {
        rt.frame(1.0 / 60.0);
    }
    assert!(
        rt.find(PERMISSION_BANNER_KEY).is_some(),
        "pending permissions block the timeline with a read-only banner"
    );
}

#[test]
fn syncing_selection_subscribes_once_to_the_selected_agent() {
    let mut rt = runtime(build_demo_scene());
    rt.state.outbox.clear();

    assert!(
        rt.state.sync_selection(),
        "the first sync changes the subscription"
    );
    assert!(
        matches!(
            rt.state.outbox.first(),
            Some(ClientCommand::SetTimelineSubscription { agent_ids }) if agent_ids == &vec!["agt_ui".to_string()]
        ),
        "the selected agent is subscribed"
    );
    assert!(
        matches!(
            rt.state.outbox.get(1),
            Some(ClientCommand::FetchTimeline {
                direction: TimelineDirection::Tail,
                ..
            })
        ),
        "the tail page is requested"
    );
    assert!(!rt.state.sync_selection(), "repeating the sync is a no-op");
}

#[test]
fn closing_the_viewer_lets_the_same_selection_open_again() {
    assert!(
        crate::ui::shell::should_open(Some("a.txt"), "a.txt", None),
        "a file the viewer closed must reopen"
    );
    assert!(
        !crate::ui::shell::should_open(Some("a.txt"), "a.txt", Some("a.txt")),
        "an already open file must not be read again"
    );
    assert!(
        crate::ui::shell::should_open(None, "a.txt", None),
        "the first selection opens"
    );
    assert!(
        crate::ui::shell::should_open(Some("a.txt"), "b.txt", Some("a.txt")),
        "a changed selection opens"
    );
}
