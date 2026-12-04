//! Terminal state tests: directory, attach flow, output batching, replay and lifecycle.

use super::{DEFAULT_FLUSH_BUDGET, MAX_PENDING_BYTES, TerminalState, scope_key};
use crate::data::client::ClientCommand;
use crate::data::terminal::{ReplayStep, TerminalEvent};
use crate::terminal::Size;
use paseo_proto::terminal::TerminalInfo;

fn info(id: &str) -> TerminalInfo {
    TerminalInfo {
        id: id.to_string(),
        name: format!("Terminal {id}"),
        cwd: "C:/work".to_string(),
        workspace_id: Some("ws".to_string()),
        title: None,
        created_at: Some("2026-01-01T00:00:00Z".to_string()),
        activity: None,
    }
}

fn directory(state: &mut TerminalState, ids: &[&str]) {
    state.apply(TerminalEvent::Directory {
        workspace_id: Some("ws".to_string()),
        cwd: None,
        terminals: ids.iter().map(|id| info(id)).collect(),
    });
}

fn attach(state: &mut TerminalState, id: &str, size: Size) {
    directory(state, &[id]);
    state.select(id, size);
    state.apply(TerminalEvent::Attached {
        terminal_id: id.to_string(),
        slot: 3,
    });
}

fn text(state: &TerminalState, id: &str) -> String {
    let session = state.session(id).expect("session exists");
    session.screen.row_text(0)
}

fn output(state: &mut TerminalState, id: &str, bytes: &[u8]) {
    state.apply(TerminalEvent::Output {
        terminal_id: id.to_string(),
        bytes: bytes.to_vec(),
    });
}

fn pending<'a>(state: &'a TerminalState, id: &str) -> &'a [u8] {
    &state.session(id).expect("session exists").pending
}

#[test]
fn directory_replaces_the_scope_and_retires_vanished_terminals() {
    let mut state = TerminalState::default();
    directory(&mut state, &["t1", "t2"]);
    assert_eq!(state.terminals_for(Some("ws")).len(), 2);
    assert_eq!(
        scope_key(Some("ws"), None),
        state.lists.keys().next().expect("one scope").as_str()
    );

    attach(&mut state, "t1", Size::new(24, 80));
    assert!(state.session("t1").expect("session").attached());
    assert_eq!(state.active.as_deref(), Some("t1"));

    directory(&mut state, &["t2"]);
    let session = state.session("t1").expect("session kept as exited");
    assert!(session.exited);
    assert!(!session.attached());
    assert!(state.active.is_none());
}

#[test]
fn selecting_attaches_at_the_measured_size_and_detaches_the_previous() {
    let mut state = TerminalState::default();
    directory(&mut state, &["t1", "t2"]);
    let commands = state.select("t1", Size::new(30, 100));
    assert_eq!(
        commands,
        vec![ClientCommand::AttachTerminal {
            terminal_id: "t1".to_string(),
            size: paseo_proto::terminal::TerminalSize {
                rows: 30,
                cols: 100,
            },
        }]
    );
    assert!(state.session("t1").is_some());

    let commands = state.select("t2", Size::new(24, 80));
    assert_eq!(
        commands,
        vec![
            ClientCommand::DetachTerminal {
                terminal_id: "t1".to_string(),
            },
            ClientCommand::AttachTerminal {
                terminal_id: "t2".to_string(),
                size: paseo_proto::terminal::TerminalSize { rows: 24, cols: 80 },
            },
        ]
    );
    assert_eq!(state.active.as_deref(), Some("t2"));
    assert_eq!(
        state.select("t2", Size::new(24, 80)),
        Vec::<ClientCommand>::new()
    );
}

#[test]
fn output_waits_for_one_flush_per_poll() {
    let mut state = TerminalState::default();
    attach(&mut state, "t1", Size::new(24, 80));
    state.apply(TerminalEvent::Output {
        terminal_id: "t1".to_string(),
        bytes: b"he".to_vec(),
    });
    state.apply(TerminalEvent::Output {
        terminal_id: "t1".to_string(),
        bytes: b"llo".to_vec(),
    });
    assert_eq!(text(&state, "t1"), "");
    assert_eq!(state.session("t1").expect("session").pending.len(), 5);

    assert!(state.flush_output(DEFAULT_FLUSH_BUDGET));
    assert_eq!(text(&state, "t1"), "hello");
    assert_eq!(
        state.session("t1").expect("session").pending,
        Vec::<u8>::new()
    );
    assert!(!state.flush_output(DEFAULT_FLUSH_BUDGET));
}

#[test]
fn a_flush_budget_leaves_the_remainder_queued() {
    let mut state = TerminalState::default();
    attach(&mut state, "t1", Size::new(24, 80));
    state.apply(TerminalEvent::Output {
        terminal_id: "t1".to_string(),
        bytes: b"abcdefghij".to_vec(),
    });
    assert!(state.flush_output(4));
    assert_eq!(text(&state, "t1"), "abcd");
    assert_eq!(state.session("t1").expect("session").pending.len(), 6);
    assert!(state.flush_output(4));
    assert_eq!(text(&state, "t1"), "abcdefgh");
    assert!(state.flush_output(4));
    assert_eq!(text(&state, "t1"), "abcdefghij");
}

#[test]
fn a_replay_resets_the_parser_and_restores_the_layout_size_at_the_end() {
    let mut state = TerminalState::default();
    attach(&mut state, "t1", Size::new(5, 20));
    state.apply(TerminalEvent::Output {
        terminal_id: "t1".to_string(),
        bytes: b"old".to_vec(),
    });
    state.flush_output(DEFAULT_FLUSH_BUDGET);
    assert_eq!(text(&state, "t1"), "old");

    state.apply(TerminalEvent::Replay {
        terminal_id: "t1".to_string(),
        step: ReplayStep::Begin { rows: 2, cols: 10 },
    });
    assert_eq!(text(&state, "t1"), "");
    let screen = &state.session("t1").expect("session").screen;
    assert_eq!(screen.size(), Size::new(2, 10));
    assert!(state.session("t1").expect("session").replaying);

    state.apply(TerminalEvent::Replay {
        terminal_id: "t1".to_string(),
        step: ReplayStep::Data(b"fresh".to_vec()),
    });
    state.apply(TerminalEvent::Replay {
        terminal_id: "t1".to_string(),
        step: ReplayStep::End,
    });
    let session = state.session("t1").expect("session");
    assert!(!session.replaying);
    assert_eq!(session.screen.size(), Size::new(5, 20));
    assert_eq!(text(&state, "t1"), "fresh");
}

#[test]
fn a_legacy_restore_keeps_the_current_geometry() {
    let mut state = TerminalState::default();
    attach(&mut state, "t1", Size::new(6, 30));
    state.apply(TerminalEvent::Replay {
        terminal_id: "t1".to_string(),
        step: ReplayStep::Begin { rows: 0, cols: 0 },
    });
    assert_eq!(
        state.session("t1").expect("session").screen.size(),
        Size::new(6, 30)
    );
    state.apply(TerminalEvent::Replay {
        terminal_id: "t1".to_string(),
        step: ReplayStep::Data(b"legacy".to_vec()),
    });
    assert_eq!(text(&state, "t1"), "legacy");
}

#[test]
fn output_for_an_unattached_terminal_is_ignored() {
    let mut state = TerminalState::default();
    directory(&mut state, &["t1"]);
    state.select("t1", Size::new(24, 80));
    state.apply(TerminalEvent::Output {
        terminal_id: "t1".to_string(),
        bytes: b"early".to_vec(),
    });
    state.apply(TerminalEvent::Output {
        terminal_id: "unknown".to_string(),
        bytes: b"lost".to_vec(),
    });
    state.flush_output(DEFAULT_FLUSH_BUDGET);
    assert_eq!(text(&state, "t1"), "early");
    assert!(state.session("unknown").is_none());
}

#[test]
fn an_exit_detaches_and_ignores_later_output() {
    let mut state = TerminalState::default();
    attach(&mut state, "t1", Size::new(24, 80));
    state.apply(TerminalEvent::Exit {
        terminal_id: "t1".to_string(),
        error: None,
    });
    let session = state.session("t1").expect("session");
    assert!(session.exited);
    assert!(!session.attached());
    assert!(session.slot.is_none());
    assert!(state.active.is_none());

    state.apply(TerminalEvent::Output {
        terminal_id: "t1".to_string(),
        bytes: b"late".to_vec(),
    });
    assert_eq!(state.session("t1").expect("session").pending.len(), 0);
}

#[test]
fn created_renamed_and_killed_terminals_track_the_directory() {
    let mut state = TerminalState::default();
    directory(&mut state, &["t1"]);
    state.apply(TerminalEvent::Created {
        workspace_id: Some("ws".to_string()),
        cwd: None,
        terminal: Some(Box::new(info("t2"))),
        error: None,
    });
    assert_eq!(state.terminals_for(Some("ws")).len(), 2);

    let commands = state.rename("t2", "Build");
    assert_eq!(
        commands,
        vec![ClientCommand::RenameTerminal {
            terminal_id: "t2".to_string(),
            title: "Build".to_string(),
        }]
    );
    state.apply(TerminalEvent::Renamed {
        terminal_id: "t2".to_string(),
        success: true,
        error: None,
    });
    let renamed = state
        .terminals_for(Some("ws"))
        .iter()
        .find(|terminal| terminal.id == "t2")
        .expect("t2 listed");
    assert_eq!(renamed.title.as_deref(), Some("Build"));

    attach(&mut state, "t1", Size::new(24, 80));
    state.apply(TerminalEvent::Killed {
        terminal_id: "t1".to_string(),
        success: true,
        error: None,
    });
    assert_eq!(state.terminals_for(Some("ws")), []);
    assert!(state.session("t1").is_none());
    assert!(state.active.is_none());
}

#[test]
fn scrolling_moves_the_window_of_the_named_session() {
    let mut state = TerminalState::default();
    attach(&mut state, "t1", Size::new(3, 20));
    for line in 0..8 {
        state.apply(TerminalEvent::Output {
            terminal_id: "t1".to_string(),
            bytes: format!("line{line}\r\n").into_bytes(),
        });
    }
    state.flush_output(DEFAULT_FLUSH_BUDGET);
    assert!(!state.scroll_by("t1", -1));
    assert!(state.scroll_by("t1", 2));
    assert_eq!(
        state.session("t1").expect("session").screen.scroll_offset(),
        2
    );
    assert!(state.scroll_by("t1", 10_000));
    assert_eq!(
        state.session("t1").expect("session").screen.scroll_offset(),
        state
            .session("t1")
            .expect("session")
            .screen
            .scrollback_len()
    );
}

#[test]
fn keystrokes_only_go_to_the_attached_active_terminal() {
    let mut state = TerminalState::default();
    directory(&mut state, &["t1"]);
    assert_eq!(state.send_input(b"x"), Vec::<ClientCommand>::new());
    state.select("t1", Size::new(24, 80));
    assert_eq!(
        state.send_input(b"x"),
        Vec::<ClientCommand>::new(),
        "not attached yet"
    );
    state.apply(TerminalEvent::Attached {
        terminal_id: "t1".to_string(),
        slot: 1,
    });
    assert_eq!(
        state.send_input(b"\x1b[A"),
        vec![ClientCommand::TerminalInput {
            terminal_id: "t1".to_string(),
            data: "\u{1b}[A".to_string(),
        }]
    );
}

#[test]
fn resizing_records_the_measured_size_and_claims_only_when_asked() {
    let mut state = TerminalState::default();
    attach(&mut state, "t1", Size::new(24, 80));
    let commands = state.resize("t1", Size::new(40, 120), true);
    assert_eq!(
        commands,
        vec![ClientCommand::ResizeTerminal {
            terminal_id: "t1".to_string(),
            size: paseo_proto::terminal::TerminalSize {
                rows: 40,
                cols: 120,
            },
            claim: true,
        }]
    );
    let session = state.session("t1").expect("session");
    assert_eq!(session.desired_size, Size::new(40, 120));
    assert_eq!(session.screen.size(), Size::new(40, 120));
    assert_eq!(session.wire_size().rows, 40);

    let commands = state.resize("t1", Size::new(40, 120), false);
    assert!(matches!(
        commands.as_slice(),
        [ClientCommand::ResizeTerminal { claim: false, .. }]
    ));
}

#[test]
fn attach_failures_are_reported_and_attention_is_recorded() {
    let mut state = TerminalState::default();
    directory(&mut state, &["t1"]);
    state.select("t1", Size::new(24, 80));
    state.apply(TerminalEvent::AttachFailed {
        terminal_id: "t1".to_string(),
        error: "Terminal not found".to_string(),
    });
    let session = state.session("t1").expect("session");
    assert_eq!(session.error.as_deref(), Some("Terminal not found"));
    assert!(!session.attached());

    state.apply(TerminalEvent::Attention {
        terminal_id: "t1".to_string(),
        reason: "needs_input".to_string(),
        title: "Terminal needs input".to_string(),
        body: "Claude is waiting".to_string(),
    });
    assert_eq!(
        state.session("t1").expect("session").attention.as_deref(),
        Some("needs_input")
    );
}

#[test]
fn output_that_arrives_during_a_replay_waits_for_the_snapshot() {
    let mut state = TerminalState::default();
    attach(&mut state, "t1", Size::new(5, 20));
    state.apply(TerminalEvent::Replay {
        terminal_id: "t1".to_string(),
        step: ReplayStep::Begin { rows: 5, cols: 20 },
    });
    state.apply(TerminalEvent::Output {
        terminal_id: "t1".to_string(),
        bytes: b"late".to_vec(),
    });
    assert!(
        !state.flush_output(DEFAULT_FLUSH_BUDGET),
        "nothing is fed while the snapshot is arriving"
    );
    assert_eq!(text(&state, "t1"), "");
    state.apply(TerminalEvent::Replay {
        terminal_id: "t1".to_string(),
        step: ReplayStep::End,
    });
    assert_eq!(text(&state, "t1"), "late");
}

#[test]
fn hostile_replay_geometry_is_clamped() {
    let mut state = TerminalState::default();
    attach(&mut state, "t1", Size::new(5, 20));
    state.apply(TerminalEvent::Replay {
        terminal_id: "t1".to_string(),
        step: ReplayStep::Begin {
            rows: u16::MAX,
            cols: u16::MAX,
        },
    });
    let screen = &state.session("t1").expect("session").screen;
    assert_eq!(
        screen.size(),
        Size::new(super::MAX_REPLAY_ROWS, super::MAX_REPLAY_COLS)
    );
}

#[test]
fn a_disconnection_drops_attachments_and_keeps_the_screen() {
    let mut state = TerminalState::default();
    attach(&mut state, "t1", Size::new(5, 20));
    state.apply(TerminalEvent::Output {
        terminal_id: "t1".to_string(),
        bytes: b"kept".to_vec(),
    });
    state.flush_output(DEFAULT_FLUSH_BUDGET);
    assert!(state.session("t1").expect("session").attached());

    state.drop_attachments();
    let session = state.session("t1").expect("session");
    assert!(!session.attached());
    assert!(!session.exited);
    assert_eq!(session.screen.row_text(0), "kept");
    assert_eq!(state.send_input(b"x"), Vec::<ClientCommand>::new());
}

#[test]
fn a_push_for_another_scope_does_not_retire_a_live_session() {
    let mut state = TerminalState::default();
    directory(&mut state, &["t1"]);
    attach(&mut state, "t1", Size::new(5, 20));
    state.apply(TerminalEvent::Directory {
        workspace_id: Some("other".to_string()),
        cwd: None,
        terminals: vec![TerminalInfo {
            workspace_id: Some("other".to_string()),
            ..info("t2")
        }],
    });
    let session = state.session("t1").expect("session");
    assert!(!session.exited);
    assert!(session.attached());
    assert_eq!(state.active.as_deref(), Some("t1"));
}

#[test]
fn a_reattach_asks_for_the_visible_terminal_once_and_drops_the_stale_screen() {
    let mut state = TerminalState::default();
    attach(&mut state, "t1", Size::new(5, 20));
    state.apply(TerminalEvent::Output {
        terminal_id: "t1".to_string(),
        bytes: b"stale".to_vec(),
    });
    state.flush_output(DEFAULT_FLUSH_BUDGET);
    assert_eq!(text(&state, "t1"), "stale");

    state.drop_attachments();
    let commands = state.reattach(Size::new(6, 30));
    assert_eq!(
        commands,
        vec![ClientCommand::AttachTerminal {
            terminal_id: "t1".to_string(),
            size: paseo_proto::terminal::TerminalSize { rows: 6, cols: 30 },
        }],
        "one re-attach at the measured size, without detaching"
    );
    assert_eq!(
        state.active.as_deref(),
        Some("t1"),
        "the pane keeps showing the terminal it had"
    );
    let session = state.session("t1").expect("session");
    assert_eq!(session.desired_size, Size::new(6, 30));
    assert_eq!(text(&state, "t1"), "", "the stale screen is dropped");

    assert_eq!(
        state.reattach(Size::new(6, 30)),
        Vec::<ClientCommand>::new(),
        "a reconnect re-attaches once"
    );

    state.apply(TerminalEvent::Attached {
        terminal_id: "t1".to_string(),
        slot: 7,
    });
    state.apply(TerminalEvent::Replay {
        terminal_id: "t1".to_string(),
        step: ReplayStep::Begin { rows: 5, cols: 20 },
    });
    state.apply(TerminalEvent::Replay {
        terminal_id: "t1".to_string(),
        step: ReplayStep::Data(b"fresh".to_vec()),
    });
    state.apply(TerminalEvent::Replay {
        terminal_id: "t1".to_string(),
        step: ReplayStep::End,
    });
    assert_eq!(
        text(&state, "t1"),
        "fresh",
        "the replay replaces the screen instead of appending to it"
    );
    assert_eq!(
        state.session("t1").expect("session").screen.size(),
        Size::new(6, 30)
    );
}

#[test]
fn a_reattach_leaves_an_exited_terminal_alone() {
    let mut state = TerminalState::default();
    attach(&mut state, "t1", Size::new(5, 20));
    state.drop_attachments();
    state.apply(TerminalEvent::Exit {
        terminal_id: "t1".to_string(),
        error: Some("shell exited".to_string()),
    });

    assert_eq!(
        state.reattach(Size::new(5, 20)),
        Vec::<ClientCommand>::new(),
        "an exited terminal is never re-attached"
    );
    let session = state.session("t1").expect("session kept for its exit");
    assert!(session.exited);
    assert_eq!(session.error.as_deref(), Some("shell exited"));
}

#[test]
fn a_cap_trim_keeps_the_front_on_a_character_boundary() {
    let mut state = TerminalState::default();
    attach(&mut state, "t1", Size::new(5, 20));
    output(&mut state, "t1", "x\u{20ac}".as_bytes());
    output(&mut state, "t1", &vec![b'a'; MAX_PENDING_BYTES - 1]);
    // Three bytes over the cap, so the cap drops three bytes: the first two bytes of the euro
    // sign are gone and a front left there would be a lone continuation byte.
    let kept = pending(&state, "t1");
    assert_eq!(
        &kept[..1],
        b"a",
        "the front starts on a whole character, not on a continuation byte"
    );
    assert_eq!(kept.len(), MAX_PENDING_BYTES - 1);
}

#[test]
fn a_cap_trim_skips_the_rest_of_a_control_sequence() {
    let mut state = TerminalState::default();
    attach(&mut state, "t1", Size::new(5, 20));
    output(&mut state, "t1", b"\x1b[38;5;196m");
    output(&mut state, "t1", &vec![b'a'; MAX_PENDING_BYTES - 7]);
    // Four bytes over the cap lands on the `5` of `\x1b[38;5;196m`, so the retained front would be
    // the tail of a `CSI` that never had one.
    let kept = pending(&state, "t1");
    assert_eq!(
        kept.len(),
        MAX_PENDING_BYTES - 7,
        "the rest of the control sequence is dropped with its front"
    );
    assert_eq!(&kept[..4], b"aaaa", "the front starts after the terminator");
}

#[test]
fn a_cap_trim_skips_the_rest_of_a_control_string() {
    let mut state = TerminalState::default();
    attach(&mut state, "t1", Size::new(5, 20));
    output(&mut state, "t1", b"\x1b]0;window title\x07");
    output(&mut state, "t1", &vec![b'a'; MAX_PENDING_BYTES - 13]);
    // Four bytes over the cap lands on the payload of a `\x1b]` string, whose terminator is the
    // `BEL` seventeen bytes in.
    let kept = pending(&state, "t1");
    assert_eq!(kept.len(), MAX_PENDING_BYTES - 13);
    assert_eq!(&kept[..4], b"aaaa", "the whole string is dropped");
}

#[test]
fn a_cap_trim_stops_looking_for_a_terminator_after_the_window() {
    let mut state = TerminalState::default();
    attach(&mut state, "t1", Size::new(5, 20));
    output(&mut state, "t1", b"\x1b[38;");
    output(&mut state, "t1", &vec![b'1'; MAX_PENDING_BYTES - 2]);
    // Three bytes over the cap lands inside a `CSI` that no terminator closes: the trim keeps the
    // character boundary only and lets the parser recover.
    let kept = pending(&state, "t1");
    assert_eq!(kept.len(), MAX_PENDING_BYTES, "the bounded scan gives up");
    assert_eq!(&kept[..1], b"8", "the character boundary alone is kept");
}

#[test]
fn a_cap_trim_stops_a_run_of_continuation_bytes_at_three() {
    let mut state = TerminalState::default();
    attach(&mut state, "t1", Size::new(5, 20));
    // Every byte is a UTF-8 continuation byte, so a front that stepped past all of them would
    // throw the whole buffer away instead of only its oldest bytes.
    output(&mut state, "t1", &vec![0x80; MAX_PENDING_BYTES + 100]);
    let kept = pending(&state, "t1");
    assert!(
        kept.len() <= MAX_PENDING_BYTES && kept.len() + 3 >= MAX_PENDING_BYTES,
        "the trim keeps the cap minus at most three skipped bytes, kept {}",
        kept.len()
    );
}

#[test]
fn a_buffer_at_the_cap_keeps_every_byte() {
    let mut state = TerminalState::default();
    attach(&mut state, "t1", Size::new(5, 20));
    output(&mut state, "t1", "x\u{20ac}".as_bytes());
    output(&mut state, "t1", &vec![b'a'; MAX_PENDING_BYTES - 4]);
    let kept = pending(&state, "t1");
    assert_eq!(
        kept.len(),
        MAX_PENDING_BYTES,
        "a full buffer is not trimmed"
    );
    assert_eq!(&kept[..4], "x\u{20ac}".as_bytes());
}

#[test]
fn a_buffer_over_the_cap_drops_only_the_oldest_bytes() {
    let mut state = TerminalState::default();
    attach(&mut state, "t1", Size::new(5, 20));
    output(&mut state, "t1", b"0123456789");
    output(&mut state, "t1", &vec![b'a'; MAX_PENDING_BYTES]);
    let kept = pending(&state, "t1");
    assert_eq!(kept.len(), MAX_PENDING_BYTES, "the cap still holds");
    assert_eq!(&kept[..1], b"a", "the oldest bytes are the ones dropped");
    assert_eq!(&kept[kept.len() - 1..], b"a", "the newest bytes are kept");
}

#[test]
fn a_terminal_that_never_lost_its_socket_is_not_reattached() {
    let mut state = TerminalState::default();
    attach(&mut state, "t1", Size::new(5, 20));
    assert_eq!(
        state.reattach(Size::new(5, 20)),
        Vec::<ClientCommand>::new(),
        "a live attachment is left alone"
    );
    assert_eq!(
        state.session("t1").expect("session").slot,
        Some(3),
        "the live slot is kept"
    );
}
