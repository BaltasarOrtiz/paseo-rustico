//! Headless tests for the terminal pane.

use rune::{App, Env, Key, KeyEvent, Runtime};

use crate::data::client::ClientCommand;
use crate::data::terminal::TerminalEvent;
use crate::state::fixtures::build_empty_scene;
use crate::terminal::project::project_row;
use crate::ui::app::{SCENE_FIRST_ROW, SCENE_TERMINAL_ID, scene_terminal};
use crate::ui::app_spec;
use crate::ui::shell::ShellState;
use crate::ui::terminal_palette::AnsiPalette;
use crate::ui::{
    TERMINAL_BOTTOM_KEY, TERMINAL_EMPTY_KEY, TERMINAL_GRID_KEY, TERMINAL_LIFECYCLE_KEY,
};

fn runtime() -> Runtime<ShellState> {
    let mut rt = App::new(app_spec()).headless_runtime((1180.0, 720.0), Env::new(true, 1.0));
    // `setup` is not skipped for a headless runtime, so drop the live client these tests never
    // serve: they assert against the outbox, exactly as an app with no daemon would.
    rt.state.client = None;
    rt.frame(0.0);
    rt
}

fn terminal_runtime() -> Runtime<ShellState> {
    let mut rt = runtime();
    rt.update(|state, _| scene_terminal(state));
    rt.frame(0.0);
    rt
}

fn text_of(rt: &Runtime<ShellState>, key: &str) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|element| !element.exiting && element.key.as_deref() == Some(key))
        .and_then(|element| element.text)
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

fn focus_grid(rt: &mut Runtime<ShellState>) {
    rt.update(|_, tx| tx.focus(TERMINAL_GRID_KEY, false));
    rt.frame(1.0 / 60.0);
}

#[test]
fn terminal_scene_renders_the_grid_with_the_first_row_text() {
    let rt = terminal_runtime();
    assert!(
        rt.find(TERMINAL_GRID_KEY).is_some(),
        "the grid viewport is mounted"
    );
    let session = rt
        .state
        .app
        .terminal
        .active_session()
        .expect("the scene attaches a terminal");
    assert_eq!(session.screen.row_text(0), SCENE_FIRST_ROW);

    let tree = format!("{:?}", rt.accessibility_tree());
    assert!(
        tree.contains(SCENE_FIRST_ROW),
        "the grid's first row is readable in the accessibility tree: {tree}"
    );
}

#[test]
fn a_colour_escape_reaches_the_grid() {
    let rt = terminal_runtime();
    let palette = AnsiPalette::dark();
    let session = rt
        .state
        .app
        .terminal
        .active_session()
        .expect("the scene attaches a terminal");
    let row = project_row(&session.screen, 0, &palette);
    let green = palette.colors[2];
    assert_ne!(green, palette.foreground);
    assert_eq!(
        row.spans.first().map(|span| span.fg),
        Some(green),
        "the SGR 32 run keeps the palette's green, not the default foreground"
    );
    assert!(row.text.starts_with(SCENE_FIRST_ROW));
    let tree = format!("{:?}", rt.accessibility_tree());
    assert!(
        tree.contains(SCENE_FIRST_ROW),
        "the coloured row is the one the grid draws: {tree}"
    );
}

#[test]
fn pressing_a_key_in_the_focused_grid_queues_terminal_input() {
    let mut rt = terminal_runtime();
    rt.state.outbox.clear();
    focus_grid(&mut rt);

    rt.key(KeyEvent::from(Key::Text("a".to_string())));
    rt.frame(1.0 / 60.0);

    let input = rt
        .state
        .outbox
        .iter()
        .find_map(|command| match command {
            ClientCommand::TerminalInput { terminal_id, data } => {
                Some((terminal_id.clone(), data.clone()))
            }
            _ => None,
        })
        .expect("a terminal_input command is queued");
    assert_eq!(input.0, SCENE_TERMINAL_ID);
    assert_eq!(input.1, "a");
}

#[test]
fn page_up_scrolls_back_and_bottom_returns_to_the_live_view() {
    let mut rt = terminal_runtime();
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    focus_grid(&mut rt);

    let mut bytes = Vec::new();
    for line in 0..60 {
        bytes.extend_from_slice(format!("line {line}\r\n").as_bytes());
    }
    rt.state.app.terminal.apply(TerminalEvent::Output {
        terminal_id: SCENE_TERMINAL_ID.to_string(),
        bytes,
    });
    rt.frame(1.0 / 60.0);

    let scrolled_back = rt
        .state
        .app
        .terminal
        .active_session()
        .expect("still attached")
        .screen
        .scrollback_len();
    assert!(scrolled_back > 0, "the scene has retained history");

    rt.key(KeyEvent::from(Key::PageUp));
    rt.frame(1.0 / 60.0);

    let offset = rt
        .state
        .app
        .terminal
        .active_session()
        .expect("still attached")
        .screen
        .scroll_offset();
    assert!(offset > 0, "page up leaves the live view, offset {offset}");
    assert!(
        rt.find(TERMINAL_BOTTOM_KEY).is_some(),
        "the bottom affordance appears while scrolled back"
    );

    click(&mut rt, TERMINAL_BOTTOM_KEY);

    let offset = rt
        .state
        .app
        .terminal
        .active_session()
        .expect("still attached")
        .screen
        .scroll_offset();
    assert_eq!(offset, 0, "the bottom affordance restores the live view");
}

#[test]
fn an_exited_session_renders_the_exited_state_without_a_grid() {
    let mut rt = terminal_runtime();
    rt.update(|state, _| {
        state.app.terminal.apply(TerminalEvent::Exit {
            terminal_id: SCENE_TERMINAL_ID.to_string(),
            error: None,
        });
    });
    rt.frame(1.0 / 60.0);

    assert_eq!(
        text_of(&rt, TERMINAL_LIFECYCLE_KEY).as_deref(),
        Some("Terminal exited")
    );
    assert!(
        rt.find(TERMINAL_GRID_KEY).is_none(),
        "an exited terminal draws no grid"
    );
}

#[test]
fn no_selection_renders_the_empty_state() {
    let mut rt = runtime();
    rt.update(|state, _| {
        state.app = build_empty_scene();
        state.terminal_open = true;
    });
    rt.frame(1.0 / 60.0);

    assert!(
        rt.find(TERMINAL_EMPTY_KEY).is_some(),
        "the empty state explains there is no terminal"
    );
    assert!(rt.find(TERMINAL_GRID_KEY).is_none());
}

#[test]
fn closing_the_pane_detaches_the_stream() {
    let mut rt = terminal_runtime();
    assert!(rt.state.app.terminal.active.is_some(), "the scene attaches");
    rt.update(|state, _| state.toggle_terminal());
    rt.frame(0.0);
    assert!(rt.state.app.terminal.active.is_none());
    assert!(
        rt.state
            .outbox
            .iter()
            .any(|command| matches!(command, ClientCommand::DetachTerminal { .. })),
        "closing the pane detaches the stream"
    );
}

#[test]
fn opening_the_terminal_subscribes_and_creates_when_none_exists() {
    use crate::terminal::state::TerminalState;

    let mut rt = terminal_runtime();
    rt.update(|state, _| {
        state.app.terminal = TerminalState::default();
        state.terminal_open = false;
        state.subscribed_terminals = None;
        state.outbox.clear();
    });
    rt.frame(0.0);
    assert!(
        rt.state
            .outbox
            .iter()
            .any(|command| matches!(command, ClientCommand::SubscribeTerminals { .. })),
        "the directory is requested for the selected workspace"
    );
    rt.update(|state, _| {
        state.outbox.clear();
        state.toggle_terminal();
    });
    assert!(
        rt.state
            .outbox
            .iter()
            .any(|command| matches!(command, ClientCommand::CreateTerminal { .. })),
        "opening with no terminal in the directory asks for one"
    );
}

#[test]
fn resizing_is_debounced_and_the_first_resize_claims_the_pty() {
    let mut rt = terminal_runtime();
    rt.update(|state, _| {
        state.outbox.clear();
        state.terminal_pane.note_metrics(8.0, 16.0);
        state.terminal_pane.note_size(800.0, 320.0);
        state.sync_terminal_view(0.0);
    });
    assert!(
        !rt.state
            .outbox
            .iter()
            .any(|command| matches!(command, ClientCommand::ResizeTerminal { .. })),
        "nothing is sent inside the debounce window"
    );
    rt.update(|state, _| {
        state.sync_terminal_view(0.05);
    });
    assert!(
        !rt.state
            .outbox
            .iter()
            .any(|command| matches!(command, ClientCommand::ResizeTerminal { .. }))
    );
    rt.update(|state, _| {
        state.sync_terminal_view(0.12);
    });
    let resizes: Vec<_> = rt
        .state
        .outbox
        .iter()
        .filter(|command| matches!(command, ClientCommand::ResizeTerminal { .. }))
        .collect();
    assert_eq!(resizes.len(), 1, "one resize per settled size");
    assert!(
        matches!(
            resizes[0],
            ClientCommand::ResizeTerminal { claim: true, .. }
        ),
        "the first resize takes viewport ownership"
    );
}
