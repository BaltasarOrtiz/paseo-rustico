# Rune reconnect and the deferred advisories

Objective: make the three shipped Rune panes (`crates/paseo-ui`: files/diff/git and the terminal) truthful across a daemon reconnect and close the recorded deferred advisories, with no new wire family and no new dependency.
Branch: rust-rewrite. Delivery: one conventional commit per work unit, local only; no push, PR or merge without explicit word.
Test runner: at the repository root `cargo fmt --check` and `cargo test --workspace --no-fail-fast`; for the UI crate, inside `crates/paseo-ui`, `cargo fmt --check`, `cargo test --no-fail-fast`, `cargo clippy --all-targets`, `cargo build`. `crates/paseo-ui` is excluded from the root workspace (`Cargo.toml:10-12`), so `cargo test -p paseo-ui` does not resolve (observed: exit 101, ``error: package ID specification `paseo-ui` did not match any packages``, Log L2). PATH must include `$HOME/.cargo/bin`.

## Specs

S1. Scope, quoted verbatim.

    User request 1 (verbatim): "Necesito que me digas todo lo ultimo que se hizo en este proyecto, y que es lo siguiente pendiente, podes utilizar subagentes para delegar tareas como corresponda y analizar de forma completa lo proximo a implementar."

    User request 2 (verbatim): "Dale recorda hacer uso de la skill de feature-ledger a traves de aperture por las dudas, pero si continua con lo que decis."

    Assistant proposal the user approved (quoted as context, verbatim): "Reconexión y resuscripción más los advisories diferidos... Es una fase chica o mediana (unas 6 a 8 unidades), sin protocolo ni dependencias nuevas y con bajo riesgo."

    The advisories this phase closes, quoted verbatim with their source:

    - `odd/tasks/rune-files-diff-git.md:165-166` (S10 #10): "The comparison is fixed to `HEAD`..worktree with `mergeBase: false` and `ignoreWhitespace: false`; no control changes it in this phase."
    - `odd/tasks/rune-files-diff-git.md:167-168` (S10 #11): "The explorer has no refresh affordance and the diff pane has no close, so their refresh/generation and unsubscribe paths run only in tests (`ExplorerState::refresh`, `DiffState::close`)."
    - `odd/tasks/rune-files-diff-git.md:170-171` (S10 #13): "After a reconnect the pane subscriptions are not re-established and the panes keep their data, the same class as the terminal phase's deferred gap 10."
    - `odd/tasks/rune-terminal-widget.md:176-177` (S11 #10): "After a reconnect the socket's attachments are dropped and the pane keeps the parsed screen; nothing re-attaches automatically, so the user must close and reopen the pane."
    - `odd/tasks/rune-terminal-widget.md:180-181` (S11 #12): "The 8 MiB pending cap drops bytes from the front, which can cut a UTF-8 character or an escape sequence; the parser recovers but the dropped bytes are gone."
    - `odd/tasks/rune-ui-vertical-slice.md:73` (S11 #10): "Deferred after review: `AppState::last_error` (discovery/TLS and unmatched RPC failures) has no banner in the shell yet."

S2. Reconnect contract, with evidence.

    - The daemon builds a fresh `SocketState` for every socket (`crates/paseo-daemon/src/ws.rs:118-210`, allocated at `:189-209`); that state owns the timelines, event subscriptions, terminal directories, terminal streams, checkout diffs, file subscriptions and modern diff subscriptions (`crates/paseo-daemon/src/ws.rs:1073-1117`), and all of it dies with the socket. `file.subscribe`, `diff.subscribe`, the terminal directory and the terminal stream subscriptions must therefore be re-established by the client after a reconnect; nothing on the daemon side restores them.
    - PTYs are process-wide (`crates/paseo-daemon/src/state.rs:231,336`), so a terminal session survives the socket drop; its frames replay only after a new subscribe (`crates/paseo-daemon/src/ws.rs:796` `terminal_resync`, `:688` `restore_frames`).
    - Client loop: `Connecting` then `Connected` on the same task, then `drive_session` (`crates/paseo-ui/src/data/client.rs:696,711,714`); `Disconnected` on drop (`:727-729`); backoff from `ReconnectPolicy` 1 s growing to a 15 s cap (`:44-48`, `:109-114`, `:735-738`).
    - `send_bootstrap` (`crates/paseo-ui/src/data/client.rs:936-970`) re-sends `session.events` subscription, `fetch_workspaces`, `fetch_agents` and the retained timeline subscription (`desired_timeline_agents`, `:491`, `:965-972`). `SessionState::begin_session` (`:634-639`) clears terminal slots, terminal requests and diff frames.
    - Offline commands are dropped, not queued: `handle_offline_command` (`crates/paseo-ui/src/data/client.rs:506-583`) records only `SetTimelineSubscription`; explorer, file, diff, checkout, `FetchTimeline`, attach and resize fall into a no-op arm (`:568-582`).
    - UI side: `apply_connection_loss` (`crates/paseo-ui/src/state.rs:311-315`) stores the status and calls `terminal.drop_attachments()` only. The `Connected` branch (`:333-341`) clears `last_error` (`:339`) and returns `commands_on_reconnect` (`:691-708`), which emits only `SetTimelineSubscription` plus `FetchTimeline`.

S3. Reconnect behavior rules.

    - On connection loss every pane's subscription handle is invalidated as stale: `files.subscription_id` and `request_id` (`crates/paseo-ui/src/files/state.rs:69-70`), `diff.subscription_id`/`slot`/`revision`/`assembler` (`crates/paseo-ui/src/diff/state.rs:42-45`), `explorer.pending` (`crates/paseo-ui/src/explorer/state.rs:59`) and the terminal slot (`crates/paseo-ui/src/terminal/state.rs:41`).
    - On `Connected` each active pane re-issues exactly one request: the explorer listings of every expanded directory and the open file through `ReadDirectory`/`ReadFile` plus `SubscribeFile`, the active comparison through `SubscribeDiff`, the checkout status and PR checks, `SubscribeTerminals` and the re-attach of the active terminal.
    - Data stays visible but is marked as reconnecting until fresh answers land; a pane never shows an empty surface for data it already had.
    - A stale answer from a previous socket is never merged: the guards are the explorer generation (`crates/paseo-ui/src/explorer/state.rs:61`, `apply` `:129-141`) and the file subscription/request ids (`crates/paseo-ui/src/files/state.rs:104-111,157-161`), extended to the diff and git handles for this phase.
    - No duplicate request per reconnect. The shell markers that must be reset are `subscribed_explorer` (`crates/paseo-ui/src/ui/shell.rs:76,411`), `subscribed_git` (`:78,422`), `subscribed_diff` (`:80,438`) and `subscribed_terminals` (`:88,480`); `sync_panes` returns early while the connection is not online (`:400`) and never resets them today.
    - The known duplicate `SetTimelineSubscription` + `FetchTimeline` pair on first connect (`odd/tasks/rune-ui-vertical-slice.md:75-76`, S11 #12) is out of scope unless this phase's code touches it.

S4. Terminal rules.

    - After `Connected` the pane re-subscribes the terminal directory and re-attaches the active session exactly once. Today `sync_terminals` (`crates/paseo-ui/src/ui/shell.rs:474-490`) and `sync_terminal_view` (`:509-545`) only attach when `terminal.active.is_none()` (`:518-527`), while `drop_attachments` (`crates/paseo-ui/src/terminal/state.rs:376-382`) keeps both `active` and the parsed screen, which is the deferred gap itself.
    - Re-attach resumes from the daemon's replay; the replayed frames replace the screen instead of being appended to it (`replaying`, `crates/paseo-ui/src/terminal/state.rs:45`).
    - The 8 MiB pending cap trims at a UTF-8 character boundary and never inside an escape sequence; the exact trim rule is the design of the unit that implements it (assumption: a boundary-aware trim needs the parser's own state, which is not yet exposed).
    - Assumption, unverified: the terminal viewport's ownership is silently replaced by the next claimant (`crates/paseo-ui/src/terminal/session.rs:49-50`, `resize_claim` `:249-253`), so a re-attach needs a fresh resize claim rather than a replayed one.

S5. Affordances.

    - Explorer refresh control: bumps the generation and re-requests the root plus every expanded directory through the existing `ExplorerState::refresh` (`crates/paseo-ui/src/explorer/state.rs:74,113`).
    - Diff close control: releases the stream through the existing `DiffState::close` path, which today runs only in tests.
    - Diff compare controls: base and head through the existing `DiffEndpoint` (`rev`/`index`/`worktree`/`empty`), with `mergeBase` and `ignoreWhitespace` toggles; exactly one subscription per distinct compare and the previous one released (`crates/paseo-ui/src/diff/state.rs:42-44`, `apply_revision` `:106-111`).
    - Error banner in the shell for `AppState::last_error`, cleared when the connection returns. The field is `crates/paseo-ui/src/state.rs:273`, set at `:422` (RPC error) and `:905`, and from `crates/paseo-ui/src/ui/app.rs:379,388`; it is cleared only at `:339` today and has no banner.
    - Strings: reuse the existing upstream strings where one exists; every new string this phase introduces is listed in the deviation register (S9) with its reason.

S6. Out of scope: git writes and worktrees; agent actions; command palette and settings; terminal selection/copy/kill/rename UI; key modifier encoding (`odd/tasks/rune-terminal-widget.md` S11 #9, #11, #13); the toolbar overlap advisory (`odd/tasks/rune-files-diff-git.md:169`, S10 #12); any new wire family or dependency; the five Windows-only `paseo-daemon` baseline failures (Log L2); P7 and TLS.

S7. Architecture and build rules.

    - `crates/paseo-ui` only, plus its tests; the daemon, the protocol crates and `rune-kit` are not edited in this phase.
    - No new dependency: the production set stays `futures-util`, `paseo-proto`, `paseo-store`, `rune`, `rune-kit`, `rune-theme-opencode`, `serde`, `serde_json`, `thiserror`, `tokio`, `tokio-tungstenite`, `tracing`, `tracing-subscriber`, `uuid`, `vt100` (`crates/paseo-ui/Cargo.toml`).
    - `unsafe_code = "forbid"` and `clippy::pedantic` stay clean with the existing `too_many_lines = 100` (`crates/paseo-ui/Cargo.toml:31,35`).
    - `docs/coding-standards.md:11` ("No "while I'm at it" cleanups - make the change you came for") and `:54` ("Every fallible user action owns explicit pending, success, and failure UI") apply; the file's language-specific rules target the TypeScript host, so the Rust conventions come from the sibling ledgers' S8.
    - Every new pane state keeps the existing shape (`<domain>::state` owns the data, `ui::shell` only composes and issues commands).

S8. Tests (RED-first).

    - Every unit starts with failing tests at the lowest level that observes the rule: pane state unit tests for invalidation, generation and subscription-id guards, the terminal trim rule and the banner state.
    - One end-to-end test stops and restarts the in-process daemon on the same address and asserts that every pane re-subscribes and recovers, reusing the `tests/e2e_panes.rs` harness (`crates/paseo-ui/tests/e2e_panes.rs:59-107`, `pump_until` `:140-166`) and the restart pattern of `reconnects_cleanly_after_daemon_restart` (`crates/paseo-ui/tests/daemon_client.rs:438-480`), which today asserts only `Connected`/`Disconnected`.
    - Assertions go through the public interface: state transitions and emitted `ClientCommand`s, never private fields.
    - Shared code (`ui::shell`'s `sync_*`) gets a differential pin of the old behavior: one script runs the previous code and the new code on the same input and compares stdout, stderr and exit code, with no committed test that reads git history.

S9. Deliberate divergences, filled with evidence as each unit lands (never silently):
     1. S3's "Data stays visible but is marked as reconnecting until fresh answers land" ships as
        data-stays-visible only: T1 clears its flag in `reissue()`
        (`crates/paseo-ui/src/explorer/state.rs:143-155`, `files/state.rs:234-254`,
        `diff/state.rs:174-195`, `git/state.rs:108-122`), so no pane state survives to render a
        reconnecting marker, and none of the four panes exposes a freshness flag through its public
        interface. Nothing shows an empty surface: the rows, the file, the comparison and the
        repository report stay on screen across the loss (pinned by
        `state/tests.rs::a_lost_socket_never_merges_its_late_answers_into_the_panes` and
        `ui/tests.rs::a_reconnect_keeps_every_pane_visible`), and the shell already says the socket
        is down through the connection pill, which renders `ConnectionStatus::label()`
        (`crates/paseo-ui/src/state.rs:75-82`) in `crates/paseo-ui/src/ui/sidebar.rs:34-60`. A
        per-pane or shell-level reconnecting banner needs new state and a new string, which S5
        assigns to the shell banner unit T7 (`AppState::last_error`); T2 defers it there instead of
        inventing a second string source in `ui::shell`.
        T7 verified that evidence and closed the item as far as the outage goes: the pill is
        mounted in every panel (`crates/paseo-ui/src/ui/sidebar.rs:16-28`) and reads "Connecting"
        with its "attempt N" detail, or "Offline" with the failure reason, for the whole time the
        socket is down (`:34-60`), so the shell already marks the reconnecting state without new UI.
        One narrow window stays a deviation: between `Connected` and the reissued answers landing
        the pill reads "Online" while the panes still show the previous socket's data. A marker
        there needs a per-pane "answer pending" flag, and the flags that already say so are private
        (`ExplorerState::pending`, `FileState::request_id`/`subscribe_pending`,
        `DiffState::subscribe_in_flight`, `GitState::status_in_flight`/`pr_in_flight`); their modules
        (`explorer/state.rs`, `files/state.rs`, `diff/state.rs`, `git/state.rs`) are outside T7's
        edit surfaces, and a shell-level guess would also fire on ordinary refreshes, so T7 added
        none and S3's marker stays a deviation in that window.
     2. A task under review reads `in progress (in review, uncommitted)` rather than "in review":
        the ledger grammar only accepts `pending`, `in progress`, `done`, `blocked` or `dropped`
        (`references/ledger-format.md`, enforced by `scripts/ledger-check.mjs`), and a `done` task
        must carry its commit hash, which the parent supplies after the commit. The parenthetical
        records the real state until then; T2 carried it until `d92fe342e`, T3 until `2a5e0b589`, T4
        until `b25534023`, T5 until `8f067a37f`.
     3. S4's viewport assumption is verified, and the paths it cites move: the claim lives in
        `crates/paseo-daemon/src/terminal/session.rs`, not in
        `crates/paseo-ui/src/terminal/session.rs`, which does not exist (read only, no daemon edit).
        `owner: Mutex<Option<String>>` (`:49-50`, "The socket that last claimed the viewport"),
        `resize_claim` replaces it unconditionally (`:249-253`) and `resize_update` applies only
        while it matches (`:255-265`); the daemon keys it by a per-socket random `socket_key`
        (`crates/paseo-daemon/src/ws.rs:207,679`) and never claims on attach for an owned socket
        (`:592-597`). So the viewport is silently replaced by the next claimant, which confirms the
        assumption and means a re-attach needs a fresh claim: T3 clears `claimed_terminals` for a
        new daemon session (`crates/paseo-ui/src/ui/shell.rs:537-546`), so the first later resize
        claims the PTY again. The shell learns about that new session from
        `AppState::socket_epoch` (`crates/paseo-ui/src/state.rs:260`), bumped on every `Connected`,
        rather than from a poll that observes the socket going down, because `Disconnected` and
        `Connected` can land in the same `ui::app::poll` batch and the markers would then never
        reset. T3 adds no user-visible string: the re-subscribe and the re-attach reuse the
        existing surfaces and labels.
     4. S4 leaves the exact trim rule to the unit that implements it; T4 chose the two-step rule it
        states in the code (`crates/paseo-ui/src/terminal/state.rs:614-729`): 1. step past UTF-8
        continuation bytes (`0b10xxxxxx`), so the new front is never a lone character fragment;
        2. if the last `ESC` inside the 4 KiB window behind that front still opens a sequence at it,
        skip forward to the byte after that sequence's terminator, so no front is the tail of a
        `CSI`/`OSC`/`DCS`/`SOS`/`PM`/`APC`. The window is `ESCAPE_SCAN_WINDOW = 4 * 1024` (`:22`)
        on each side; when neither step finds a safe point inside it, the front keeps the UTF-8
        boundary alone and the parser recovers from the partial bytes exactly as it did before this
        unit. Chosen over reaching into the parser, whose state is not exposed (the same assumption
        S4 records), and over an unbounded rescan, which would let one trim cost the whole 8 MiB
        buffer. The cap, the drop-from-the-front policy and the byte accounting of data under the
        cap are unchanged (`trim_pending`, `:619-625`, moves only the front index) and are pinned by
        `a_buffer_at_the_cap_keeps_every_byte`,
        `a_buffer_over_the_cap_drops_only_the_oldest_bytes` and
        `a_cap_trim_stops_looking_for_a_terminator_after_the_window`.
     5. S5's two affordances introduce no upstream string, so both labels are deliberate
        divergences and reuse wording this crate already ships, with no help text: `"Refresh"`
        (`crates/paseo-ui/src/ui/explorer.rs:147`), the word the git pane's control uses
        (`crates/paseo-ui/src/ui/git.rs:179`), and `"Close"`
        (`crates/paseo-ui/src/ui/diff.rs:225`), the file viewer's label
        (`crates/paseo-ui/src/ui/file_view.rs:32`). No upstream TypeScript pane has either control
        (`odd/tasks/rune-files-diff-git.md` S10 #11). The close control is drawn only while a
        comparison is ready, so a loading or failed comparison has no release control; the
        comparison the user closed reopens only through the Diff panel button, because
        `ShellState::close_diff` (`crates/paseo-ui/src/ui/shell.rs:411-417`) clears
        `subscribed_diff` and sets `diff_closed` (`:85`) while `show_panel(Panel::Diff)`
        (`:402-407`) clears that marker again: closing therefore sticks across polls and reconnects
        (pinned by `the_diff_panel_opens_the_comparison_again_after_a_close` and
        `a_reconnect_does_not_resurrect_a_comparison_the_user_closed`). `DiffState::close`
        (`crates/paseo-ui/src/diff/state.rs:143-159`) also forgets the endpoints, so the state has
        nothing to reissue after a reconnect.
     6. S5's compare controls introduce six strings and one deliberate deferral. The preset labels
        are the endpoint names T6 orders them by -- `"HEAD..Worktree"`, `"Index..Worktree"`,
        `"HEAD..Index"`, `"Empty..Worktree"` (`crates/paseo-ui/src/ui/diff.rs::preset_label`) -- and
        the two toggles are `"Merge base"` and `"Ignore whitespace"` (`:23,25`), each with a tooltip
        that says what it does (`"Compare from the merge base of the two sides"`,
        `"Ignore whitespace-only changes"`). No upstream TypeScript control carries these labels, and
        none of the four endpoint kinds had a name on screen before this unit, so there is nothing to
        reuse; the wording follows the wire schema's own field names (`mergeBase`,
        `ignoreWhitespace`, `crates/paseo-proto/src/diff.rs`). Free-text revision input is a
        deliberate deferral, not a divergence: the presets reach all four `DiffEndpoint` kinds, and a
        rev entry field needs its own commit-ish validation, refusal surface and debounce, which S5
        does not assign to this unit. `DiffEndpoint::Rev` is already carried end to end
        (`crates/paseo-proto/src/diff.rs:15-20`, `crates/paseo-daemon/src/modern_diff.rs:189-215`), so
        a later unit adds the control and no wire change.
     7. `mergeBase` is offered only while the preset's *base* is a revision, and that is daemon
        behavior, not a preference: `crates/paseo-daemon/src/modern_diff.rs:117-125` answers
        `DiffErrorCode::InvalidCompare` with "a merge base needs a revision as the base" for any other
        base, and a head that is not a revision is compared through the commit the checkout is built
        on (`:125-135`), so only the base constrains the flag. `ComparePreset::takes_merge_base`
        (`crates/paseo-ui/src/diff/state.rs:94-96`) therefore hides the toggle for `Index..Worktree`
        and `Empty..Worktree` instead of disabling it: a control the user can never turn on is noise,
        and `CompareSelection::select` (`:137-142`) drops the flag on the way to those presets so no
        click can send a request the daemon refuses (pinned by
        `the_merge_base_toggle_is_offered_only_for_a_revision_base` and
        `a_merge_base_only_applies_to_a_revision_base`). The toolbar itself needed two rows and stays
        mounted through every diff state: one row with presets and flags measured 1341 points of
        content in a 908-point pane (1180-point window, sidebar open), which clipped `Close` and made
        it unclickable -- the T5 close test failed on exactly that -- so `toolbar`
        (`crates/paseo-ui/src/ui/diff.rs:227-234`) is now a column of a compare row and a view row
        (both at most ~660 points), and `diff_pane` (`:186-211`) keeps it above the idle, loading and
        failed labels so a compare can be switched again while one loads. This is not S10 #12's
        toolbar overlap advisory (`odd/tasks/rune-files-diff-git.md:169`), which is about the shell's
        title bar and stays out of scope.
     8. S5's shell banner introduces no user-visible string and no dismiss control. The banner
        repeats `AppState::last_error` exactly as discovery or the daemon produced it
        (`crates/paseo-ui/src/ui/shell.rs:885-901`): no label, no prefix, no rewording, and that
        message is the only text it draws, so there is nothing to list as a new string. Its
        producers are the `RpcError` arm (`crates/paseo-ui/src/state.rs:433`), an unmatched cancel
        failure (`:916`) and the discovery/endpoint failures in `setup`
        (`crates/paseo-ui/src/ui/app.rs:379,388`); only `Connected` clears it
        (`crates/paseo-ui/src/state.rs:350`). It mounts no element at all without an error, so the
        existing scenes keep the exact layout they had (pinned by
        `a_shell_without_an_error_renders_no_banner` over every entry of `ui::app::SCENES`), and it
        sits between the title/facts header and the panel body
        (`crates/paseo-ui/src/ui/shell.rs:848-850`) inside `main_pane`, so the same row appears on
        the timeline, files, diff and git panels and above the terminal split (pinned by
        `the_error_banner_stays_visible_on_every_panel_and_scene`). No dismiss control is offered,
        on purpose: `last_error` carries no identity beyond its text and has no clearing event other
        than a new session, so a dismissal remembered as the dismissed string would hide a repeat of
        the same failure -- the common case, because a retried request reports the same message --
        with no way back until a different string arrived. The banner instead stays up across a
        socket loss and goes away exactly when the error does (pinned by
        `a_daemon_error_is_shown_verbatim_in_the_shell`,
        `the_error_banner_disappears_when_the_connection_returns` and
        `a_daemon_error_outlives_the_socket_and_clears_when_the_connection_returns`). The diff pane's
        own failure label is a different source (`DiffState::apply_refused` sets
        `DiffUpdate::Failed`), so the banner never repeats it.
     9. S8's e2e lands as a new integration target, `crates/paseo-ui/tests/e2e_reconnect.rs`, not in
        `tests/e2e_panes.rs`, and it needs no `[[test]]` entry: `crates/paseo-ui/Cargo.toml` declares
        only a `[[bin]]` (`fake-claude`, `:56-59`), so Cargo auto-discovers every `tests/*.rs` as its
        own target and the manifest is unchanged. `tests/e2e_panes.rs` and
        `tests/daemon_client.rs::reconnects_cleanly_after_daemon_restart` are read as the harness
        models and stay untouched. The e2e carries two scenarios because the terminal half cannot be
        the daemon restart: PTYs live in the daemon process (`TerminalManager` is in-memory,
        `crates/paseo-daemon/src/terminal/manager.rs:86,106`, and nothing under `home` holds them), so
        a restart destroys them and the re-attach legitimately answers `Terminal not found`
        (`crates/paseo-daemon/src/ws.rs:576-577`). The terminal scenario therefore drops the socket
        under a live daemon (`ClientCommand::Disconnect`, then a fresh `ClientHandle` on the same
        endpoint) and asserts the directory re-subscribe, the single re-attach and the replay that
        replaces the kept screen. Consequence: the terminal's recovery across a daemon *restart* is a
        recorded gap, not a passing assertion; what the pane does there is `AttachFailed` with the
        daemon's message, which the e2e does not exercise because a restarted daemon cannot be
        expected to replay a screen it no longer holds.
    10. The e2e asserts no keystroke round-trip on the new socket. The host shell is not a
        deterministic fixture: the local `fish` answers the attach with terminal queries (`[6n`,
        `OSC 11;?`, `[0c` right after the replay's `restore_frames`, `crates/paseo-daemon/src/ws.rs:688`),
        and a keystroke typed before its prompt reaches the line editor is swallowed or delayed -- the
        same test typed `echo reconnect-ok` immediately after the replay and produced zero output
        frames for 30 s on one run and the echoed command on another. So the terminal scenario types
        nothing: after the re-attach it compares the screen against the one the pane held before the
        drop (equal, and non-empty, which can only come from the daemon's replay because
        `TerminalState::reattach` resets the parser before it asks,
        `crates/paseo-ui/src/terminal/state.rs:403-419`). The keystroke round-trip on a first socket
        stays covered by `crates/paseo-ui/tests/e2e_terminal.rs`. The live-after-reconnect proof for a
        re-subscription is asserted where it is deterministic: the explorer, the file stream (a
        mutation on disk answers `FileChanged` on the new subscription id) and the comparison (a
        revision bump after the same mutation).
    11. S3's "a stale answer is never merged" stays pinned at unit level only. The e2e can observe the
        new stream ids (`DaemonEvent::FileSubscribed`, `DiffEvent::Subscribed`) and the panes' public
        data, but a frame the dead socket would have to resend is not reproducible through the public
        interface of a real daemon, so the rule keeps T1's guarantee
        (`crates/paseo-ui/src/state/tests.rs::a_lost_socket_never_merges_its_late_answers_into_the_panes`)
        and the e2e adds the id-level half: both new sockets name their own file and comparison
        streams.
    12. A compare chosen while the socket is down is kept, not sent: `ShellState::open_comparison`
        (`crates/paseo-ui/src/ui/shell.rs:430-439`) records the selection through
        `DiffState::open_compare` for its side effect, discards the commands the offline client
        would drop (`crates/paseo-ui/src/data/client.rs:575`), and calls `DiffState::invalidate()` so
        `reconnect_needed` is re-armed and the reconnect's `reissue` subscribes it exactly once; it
        returns `false` offline, so no caller reports a request it did not make. Before this batch
        the three compare controls reached `open_comparison` with no online check: the request was
        dropped, `invalidate()` had already run at the loss, and the pane stayed on "Loading" until
        another compare change. Pinned by
        `crates/paseo-ui/src/ui/tests.rs::a_compare_chosen_offline_is_subscribed_once_after_the_reconnect`.
    13. Closing B2's race: `DiffState` counts the `SubscribeDiff` answers it is owed
        (`subscribe_in_flight`) instead of holding one bool, and adopts only the answer that brings
        the count to zero, so a compare picked while the previous one is in flight shows the last
        request's stream while the earlier `Subscribed`/`Refused` is ignored; `close()` and
        `invalidate()` reset the count, `open_compare` and `reissue` add one ask each. The earlier
        answer's stream is *not* released: `DiffState::apply`/`apply_subscribed` return no
        `ClientCommand` and their caller (`AppState::apply_event`, `crates/paseo-ui/src/state.rs`) is
        outside this batch's surfaces, so no `UnsubscribeDiff` can be emitted there. The decision and
        its bound: the leak ends with the connection, because the daemon keeps diff subscriptions in
        the per-socket `SocketState` (`crates/paseo-daemon/src/ws.rs:189-209,1073-1117`) and drops it
        when that socket closes; the leaked stream also has no slot recorded here, so none of its
        frames is merged. Releasing it eagerly needs a command-returning `apply`, i.e. an edit to
        `crates/paseo-ui/src/state.rs`. Pinned by
        `diff/state/tests.rs::two_compares_in_flight_adopt_the_last_answers_stream` (the state holds
        the last answer's id: `close` names `diff-b`) and
        `a_refusal_of_a_replaced_compare_does_not_replace_the_last_answer`.
    14. `skip_continuation` (`crates/paseo-ui/src/terminal/state.rs`) is capped at
        `MAX_CONTINUATION_BYTES = 3`, the most continuation bytes a UTF-8 character carries after its
        lead byte. It used to scan to the end of the buffer, so a cap trim whose front landed in a
        long run of `0x80..=0xBF` bytes kept nothing and emptied the whole 8 MiB buffer. The cap, the
        drop-from-the-front policy and the two-step boundary rule (item 4) are unchanged; only the
        UTF-8 step is bounded now. Pinned by
        `terminal/state/tests.rs::a_cap_trim_stops_a_run_of_continuation_bytes_at_three`, whose RED
        retained 0 bytes.
    15. `GitState` counts its outstanding status and checks asks (`status_in_flight`, `pr_in_flight`)
        instead of two booleans and adopts only the answer that brings each count to zero, so two
        refreshes of one workspace no longer lose the fresher report to the staler one; one private
        `adopt` helper does the counting for both, `refresh`/`reissue` add one ask each and
        `invalidate()` resets both counts. Small enough to stay inside this batch
        (`crates/paseo-ui/src/git/state.rs` only, no client change), so it is done rather than
        deferred. Pinned by
        `git/state/tests.rs::two_refresh_pairs_in_flight_adopt_the_last_answers`.
    16. The shell error banner truncates on screen: `error_banner`
        (`crates/paseo-ui/src/ui/shell.rs:893-910`) draws the message with `.max_lines(3)`, so an
        error longer than three lines is cut in the pane while its text stays verbatim (this crate
        adds no rewording and no ellipsis). Recorded as the review's A3 note; a taller banner needs a
        scroll or expand affordance, which S5 does not assign.
    17. A failed terminal re-attach is never retried, the review's A4 note: the re-attach is driven
        by the session's `stale` flag and `on_attach_failed` clears it
        (`crates/paseo-ui/src/terminal/state.rs`), so a terminal the daemon reports as gone
        (`Terminal not found` after a daemon restart, S9 item 9) keeps its failure label and the pane
        waits for the user to select or create another one. Deliberate: a retry would repeat a
        request the daemon already answered, and the restart case cannot succeed because PTYs do not
        survive the daemon. Documented, not changed in this batch.

S10. Closure: full verification, a probe against a real daemon, an independent read-only review of the complete diff, one bounded correction batch and one scoped recheck, then the closing Log entry and `docs: record ...` commit. Expected Risk: `none`, or item 3 (contracts others consume) only if a client-visible contract changes; the closing entry names which one and why.
    Outcome, observed: the independent read-only review of `534b49f28..HEAD` reported two blockers
    (`B1`: a compare chosen while offline was lost and the diff pane stayed on "Loading"; `B2`: two
    compares in flight adopted the earlier `Subscribed` and dropped the last one) and four
    non-blocking notes (`A1`: unbounded `skip_continuation`; `A2`: two in-flight git refreshes lost
    the fresher answer; `A3`: the banner's `.max_lines(3)` truncates long errors on screen; `A4`: a
    failed re-attach is never retried). One bounded correction batch applied them (Log L12): `B1`,
    `B2`, `A1` and `A2` are fixed, `A3` and `A4` are recorded as deliberate in S9 items 16 and 17.
    Scoped recheck, run in `crates/paseo-ui` after the batch: `cargo fmt --check` exit 0; `cargo test
    --no-fail-fast` 302 passed, 0 failed (290 unit, 7 loopback, 1 e2e headless, 1 e2e panes, 2 e2e
    reconnect, 1 e2e terminal); `cargo clippy --all-targets` exit 0 with no code warning (only the
    pre-existing manifest warning that `tests/e2e_headless.rs` is in two targets); `cargo build`
    exit 0. T8's e2e half is committed as `6124a97e1`.
    Risk: none. No new wire family and no contract change: `mergeBase:true` is an existing
    daemon-supported field (`crates/paseo-daemon/src/modern_diff.rs:117-125`) that the UI now sends,
    the reconnect re-subscriptions reuse the existing request messages, the corrected answer
    counting and the bounded UTF-8 skip are client-side, and no dependency was added.

## Tasks

T1. Pane state invalidation on connection loss and generation guards. S2, S3, S8. Route: delegated (gentle-ai-worker). Status: done (`696a9ce02`).
    Files: `crates/paseo-ui/src/state.rs`, `crates/paseo-ui/src/explorer/state.rs`, `crates/paseo-ui/src/files/state.rs`, `crates/paseo-ui/src/diff/state.rs`, `crates/paseo-ui/src/terminal/state.rs`, their `state/tests.rs` modules.

T2. Shell re-issue of the explorer, file, git and diff requests after `Connected`, without duplicates. S3, S8. Route: delegated (gentle-ai-worker). Status: done (`d92fe342e`).
    Files: `crates/paseo-ui/src/ui/shell.rs`, `crates/paseo-ui/src/ui/tests.rs`.

T3. Terminal directory and active-terminal re-attach, with the screen replaced by the replay. S3, S4, S8. Route: delegated (gentle-ai-worker). Status: done (`2a5e0b589`).
    Files: `crates/paseo-ui/src/ui/shell.rs`, `crates/paseo-ui/src/ui/tests.rs`, `crates/paseo-ui/src/terminal/state.rs`, `crates/paseo-ui/src/terminal/state/tests.rs`, `crates/paseo-ui/src/state.rs`, `crates/paseo-ui/src/state/tests.rs`.

T4. Pending cap trims at a UTF-8 and escape-sequence boundary. S4. Route: delegated (gentle-ai-worker). Status: done (`b25534023`).
    Files: `crates/paseo-ui/src/terminal/state.rs`, `crates/paseo-ui/src/terminal/state/tests.rs`.

T5. Explorer refresh and diff close affordances. S5. Route: delegated (gentle-ai-worker). Status: done (`8f067a37f`).
    Files: `crates/paseo-ui/src/ui/shell.rs`, `crates/paseo-ui/src/ui/explorer.rs`, `crates/paseo-ui/src/ui/diff.rs`, `crates/paseo-ui/src/explorer/state.rs`, `crates/paseo-ui/src/diff/state.rs`, `crates/paseo-ui/src/ui/shell/tests.rs`.

T6. Diff compare controls: base and head, `mergeBase` and `ignoreWhitespace`, one subscription per compare. S5. Route: delegated (gentle-ai-worker). Status: done (`a028603cd`).
    Files: `crates/paseo-ui/src/ui/diff.rs`, `crates/paseo-ui/src/ui/shell.rs`, `crates/paseo-ui/src/diff/state.rs`, `crates/paseo-ui/src/diff/state/tests.rs`, `crates/paseo-ui/src/ui/tests.rs`.

T7. Shell banner for `AppState::last_error`, cleared on `Connected`. S5. Route: delegated (gentle-ai-worker). Status: done (`e62ce6f9e`).
    Files: `crates/paseo-ui/src/ui/shell.rs`, `crates/paseo-ui/src/ui/app.rs`, `crates/paseo-ui/src/state.rs`, `crates/paseo-ui/src/ui/tests.rs`, `crates/paseo-ui/src/state/tests.rs`.

T8. Reconnect end-to-end proof against a restarted live daemon, then closure. S1, S6, S7, S8, S9, S10. Route: delegated (gentle-ai-worker). Status: done (`6124a97e1`) for the e2e half; the closure's correction batch is in progress (in review, uncommitted).
    Files: `crates/paseo-ui/tests/e2e_reconnect.rs` (new integration target; `crates/paseo-ui/tests/e2e_panes.rs` and `crates/paseo-ui/tests/daemon_client.rs` are reused as harness models and are not edited), `odd/tasks/rune-reconnect-advisories.md`.

## Log

L1 (user request, verbatim; indented so the linter does not read its lines as log entries):

    Message 1: "Necesito que me digas todo lo ultimo que se hizo en este proyecto, y que es lo siguiente
    pendiente, podes utilizar subagentes para delegar tareas como corresponda y analizar de forma
    completa lo proximo a implementar."

    Message 2: "Dale recorda hacer uso de la skill de feature-ledger a traves de aperture por las dudas,
    pero si continua con lo que decis."

    The assistant proposal the user approved, quoted as context: "Reconexión y resuscripción más los
    advisories diferidos... Es una fase chica o mediana (unas 6 a 8 unidades), sin protocolo ni
    dependencias nuevas y con bajo riesgo."

    Both messages are reproduced verbatim in S1 as well.

L2 (baseline, observed 2026-12-04 on Linux; rustc 1.100.1 and cargo 1.100.1 via rustup): the working
    tree was dirty only with CRLF-only churn on 242 files (`git diff --ignore-cr-at-eol` was empty
    beforehand) and was clean after `git checkout -- .`; HEAD `40ef200e7` on `rust-rewrite`.
    Root workspace: `cargo fmt --check` exit 0; `cargo test --workspace --no-fail-fast` 1191 passed,
    5 failed. The five failures are all in `paseo-daemon`, Windows-specific and out of scope:
    `git::tests::a_write_argv_refuses_every_other_shape`,
    `git::tests::an_untracked_list_skips_an_empty_or_escaping_path` (expects no `H:/abs.txt`),
    `terminal::manager::tests::normalization_resolves_dots_without_touching_the_root` (`H:/proj` vs
    `H:\\proj`), `terminal::manager::tests::a_batch_script_runs_with_a_spaced_path_and_metacharacter_arguments`,
    `tests/terminals.rs` `capture_serves_the_requested_lines_and_counts_every_one`.
    `crates/paseo-ui`, run from inside the crate: `cargo test --no-fail-fast` exit 0 with 247 passed and
    0 failed (237 unit, 7 loopback, 1 e2e headless, 1 e2e panes, 1 e2e terminal); `cargo clippy
    --all-targets` exit 0 with 0 warnings; `cargo build` exit 0; `cargo fmt --check` exit 0.
    The three root `-p paseo-ui` forms fail by construction, each exit 101 with
    ``error: package ID specification `paseo-ui` did not match any packages`` and
    ``help: a package with a similar name exists: `paseo-cli` ``, because `paseo-ui` is excluded from the
    root workspace (`Cargo.toml:10-12`): observed for `cargo test -p paseo-ui --no-fail-fast`,
    `cargo clippy -p paseo-ui --all-targets` and `cargo build -p paseo-ui`. The crate-local commands
    above are the observed green ones and the header's runner names them.

L3 (exploration, read-only; facts carry `path:line`):
    - Client loop: `Connecting` → `Connected` at `crates/paseo-ui/src/data/client.rs:696,711`, then
      `drive_session` at `:714`; `Disconnected` at `:727-729`; backoff `:735-738`; `ReconnectPolicy`
      1 s → 15 s cap at `:44-48,109-114`. `send_bootstrap` `:936-970` resends `session.events`,
      `fetch_workspaces`, `fetch_agents` and the retained timeline subscription
      (`desired_timeline_agents` `:491,965-972`). `SessionState::begin_session` `:634-639` clears
      terminal slots, terminal requests and diff frames. `handle_offline_command` `:506-583` records
      only `SetTimelineSubscription`; explorer/file/diff/checkout/`FetchTimeline`/attach/resize are a
      no-op arm `:568-582`.
    - UI side: `apply_connection_loss` `crates/paseo-ui/src/state.rs:311-315` sets the status and calls
      `terminal.drop_attachments()` only; the `Connected` branch `:333-341` clears `last_error` at `:339`
      and returns `commands_on_reconnect` `:691-708`, which emits only `SetTimelineSubscription` +
      `FetchTimeline`.
    - Blocking markers: `sync_panes` `crates/paseo-ui/src/ui/shell.rs:396-455` returns early when the
      connection is not online (`:400`) and never resets `subscribed_explorer` (`:76,411`),
      `subscribed_git` (`:78,422`) or `subscribed_diff` (`:80,438`); `sync_terminals` `:474-490` against
      `subscribed_terminals` (`:88,480`); `sync_terminal_view` `:509-545` re-attaches only while
      `terminal.active.is_none()` (`:518-527`), while `drop_attachments`
      `crates/paseo-ui/src/terminal/state.rs:376-382` keeps `active` and the screen. `ui/app.rs` `poll`
      `:395-420` drives the `sync_*` calls.
    - Pane state: explorer `pending` `crates/paseo-ui/src/explorer/state.rs:59`, `generation` `:61`,
      `apply` `:129-141` drops other generations, `open_scope` `:74` and `refresh` `:113` bump it,
      untouched on disconnect. Files `subscription_id` `crates/paseo-ui/src/files/state.rs:69` is never
      cleared on disconnect; staleness by `subscription_id` `:157-161` and `request_id` `:104-111`.
      Diff `subscription_id`/`slot`/`revision` `crates/paseo-ui/src/diff/state.rs:42-44`,
      `apply_revision` `:106-111`, `DiffState::close` exists but is test-only. Git filters by cwd
      `crates/paseo-ui/src/git/state.rs:58,70`. Terminal `slot` `crates/paseo-ui/src/terminal/state.rs:41`,
      `replaying` `:45`, `drop_attachments` `:376-382`.
    - `last_error` producers: field `crates/paseo-ui/src/state.rs:273`, set at `:422` and `:905`, and
      from `crates/paseo-ui/src/ui/app.rs:379,388`; cleared only at `:339`; no banner anywhere in the
      shell.
    - Tests: `crates/paseo-ui/tests/daemon_client.rs:438-480` `reconnects_cleanly_after_daemon_restart`
      restarts an in-process `DaemonHarness` on the same address and asserts only `Connected`/`Disconnected`;
      e2e harnesses `crates/paseo-ui/tests/e2e_panes.rs:59-107` (`pump_until` `:140-166`),
      `tests/e2e_headless.rs:192-348`, `tests/e2e_terminal.rs:76-135`. No test asserts pane
      re-subscription after a reconnect.
    - Daemon: a fresh `SocketState` per socket (`crates/paseo-daemon/src/ws.rs:118-210`, allocated
      `:189-209`) owns timelines, event subscriptions, terminal directories, terminal streams, checkout
      diffs, files and modern diffs (`:1073-1117`), all dropped with the socket, so file, diff and
      terminal subscriptions must be re-established; PTYs are process-wide
      (`crates/paseo-daemon/src/state.rs:231,336`), so PTY sessions survive a socket drop and replay only
      after a new subscribe (`terminal_resync` `ws.rs:796`, `restore_frames` `:688`).
    - Assumption, unverified: terminal viewport ownership is silently replaced by the next claimant
      (`crates/paseo-ui/src/terminal/session.rs:49-50`, `resize_claim` `:249-253`). Unverified: whether
      the daemon prunes its diff and file caches when a socket closes.

L4 (T1 delivered, commit `696a9ce02`; evidence summarized from the unit's report):
    - RED, state level: the new tests in `crates/paseo-ui/src/state/tests.rs` and the four pane
      `state/tests.rs` modules failed before the implementation. Seven assertion REDs on
      `a_lost_socket_never_merges_its_late_answers_into_the_panes` (late explorer listing, late file
      read, late version change, late subscription, late revision, late status, and the
      `invalidated` revision counter) plus one compile RED, `error[E0599]` for the missing
      `invalidate()`/`reconnect_needed()`/`reissue()` API the tests call.
    - GREEN: `cargo test --no-fail-fast` in `crates/paseo-ui`: 246 unit passed, 256 passed in total,
      0 failed; `cargo clippy --all-targets` 0 warnings; `cargo fmt --check` and `cargo build` exit 0.
    - Delivered: `invalidate()` on `ExplorerState`/`FileState`/`DiffState`/`GitState`, called from
      `AppState::apply_connection_loss` (`crates/paseo-ui/src/state.rs:314-322`), each with
      `reconnect_needed()` and an idempotent `reissue()` returning the commands a new socket must
      receive. `reissue()` clears the flag, so a pane reports one pending reissue, not a persistent
      state; the S3 display marker this leaves out is recorded in S9 item 1.

L5 (T2 delivered, uncommitted at the time of writing; the parent supplies the hash after the commit):
    - Tests first, in the existing shell module `crates/paseo-ui/src/ui/tests.rs` (the crate has no
      `ui/shell/tests.rs`; `ui/shell.rs` keeps its tests in `ui/tests.rs`): a fixture
      (`shell_with_pane_data`, `:720-780`) drives the shell's own `sync_panes` over the demo scene,
      answers the root and the expanded `src` listing, opens `src/main.rs`, subscribes the diff and
      applies one revision and one repository status, so every pane holds data from the first
      socket. `drop_socket` (`:786-794`) and `connect` (`:796-805`) then deliver `Disconnected` and
      `Connected`.
    - RED, observed before the implementation:
      `cargo test --lib --no-fail-fast ui::tests::` exit 101 with 20 passed, 2 failed:
      `a_reconnect_reissues_every_pane_resource_once` panicked on
      `assert!(state.sync_panes(), "the reconnect repaints the panes")` (`ui/tests.rs:856`), i.e.
      after Disconnected then
      Connected the shell emitted no pane request at all, and the preserve test
      `the_first_connect_requests_every_pane_resource_once` panicked on its own leftover outbox
      (a bug in the new test, corrected before the implementation; its assertion set is unchanged).
    - GREEN, observed after `sync_panes` gained `reissue_panes`
      (`crates/paseo-ui/src/ui/shell.rs:464-494`, called at `:411` before the `subscribed_*` scope
      checks): `cargo test --lib --no-fail-fast ui::tests::` 22 passed, 0 failed. The reconnect
      emits exactly `read-directory .`, `read-directory src`, `checkout-status`,
      `checkout-pr-status`, `read-file src/main.rs`, `subscribe-file src/main.rs`, `subscribe-diff`,
      in that order, all for the selected workspace; a second `sync_panes` returns `false` and queues
      nothing. Nothing is reissued while the socket is down (`sync_panes` returns early, and
      `handle_offline_command` would drop the command anyway). `a_reconnect_keeps_every_pane_visible`
      pins that the tree keeps its three rows, the viewer its text, the git surface its branch and the
      comparison its one rendered file, so the shell must not reopen panes to reissue them.
      `a_reconnect_after_a_workspace_switch_asks_only_for_the_new_scope` pins that a switch made while
      offline opens the new scope once and asks nothing for the workspace the panes left, because
      `reissue_panes` only fires for a pane whose `subscribed_*` marker still names the selected
      workspace.
    - Preserve: `the_first_connect_requests_every_pane_resource_once` pins the untouched first-connect
      sequence (`read-directory .`, `checkout-status`, `checkout-pr-status`, then a settled no-op) and
      passed before and after the change; `reconnect_needed()` is `false` on a fresh pane, so the new
      block is inert until a socket drops.
    - Verification, all in `crates/paseo-ui`, all exit 0: `cargo fmt --check`; `cargo test
      --no-fail-fast` 250 unit + 7 loopback + 1 e2e headless + 1 e2e panes + 1 e2e terminal = 260
      passed, 0 failed (baseline 256, plus the 4 new tests); `cargo clippy --all-targets` no code
      warning (only the pre-existing manifest warning that `tests/e2e_headless.rs` is in two targets);
      `cargo build`. `client.rs` and every terminal path are untouched, so T3 keeps
      `sync_terminals`/`sync_terminal_view` exactly as they were.

L6 (T3 delivered, uncommitted at the time of writing; the parent supplies the hash after the commit):
    - Tests first. State: three tests in `crates/paseo-ui/src/terminal/state/tests.rs`
      (`a_reattach_asks_for_the_visible_terminal_once_and_drops_the_stale_screen`,
      `a_reattach_leaves_an_exited_terminal_alone`,
      `a_terminal_that_never_lost_its_socket_is_not_reattached`) plus
      `crates/paseo-ui/src/state/tests.rs::every_new_daemon_session_bumps_the_socket_epoch`. Shell:
      four tests in `crates/paseo-ui/src/ui/tests.rs` on the T2 fixture, carried by the new
      `shell_with_attached_terminal` (`:869-920`): a 20x100 viewport at 8x16 point cells, one
      directory answer, the first socket's `stale screen` row, then `drop_socket` and `connect`.
    - RED, observed before the implementation, `cargo test --lib --no-fail-fast ui::tests::` exit
      101 with 23 passed and 3 failed:
      `a_reconnect_resubscribes_the_directory_and_reattaches_the_visible_terminal_once` panicked on
      `assert!(state.sync_terminals(), "the reconnect asks for the terminal directory again")`
      (`ui/tests.rs:1127`): after `Disconnected` then `Connected` no `SubscribeTerminals` is
      emitted, because `subscribed_terminals` still names the workspace;
      `a_reconnect_replaces_the_kept_screen_with_the_replay` panicked on
      `assert_eq!(..., "", "the re-attach drops the stale screen the reconnect kept")`
      (`ui/tests.rs:1177`, left `"stale screen"`): no `AttachTerminal` is asked for, so no replay
      arrives and the stale screen survives; the same missing directory request failed
      `a_terminal_the_fresh_directory_no_longer_lists_is_not_reattached` (`ui/tests.rs:1218`). The
      preserve test `the_first_connect_attaches_the_newest_terminal_once` passed before the change,
      on the same tree with no implementation.
    - RED, compile, at state level: `cargo test --lib --no-fail-fast` exit 101 with 8 errors, four
      `error[E0599]: no method named `reattach` found for struct `TerminalState`` and four
      `error[E0609]: no field `socket_epoch` on type `AppState``.
    - GREEN, observed after the implementation, in `crates/paseo-ui`: `cargo test --lib
      --no-fail-fast` 258 unit passed, 0 failed. Full crate `cargo test --no-fail-fast` 258 unit +
      7 loopback + 1 e2e headless + 1 e2e panes + 1 e2e terminal = 268 passed, 0 failed (T2's 260
      plus the 8 new tests). `cargo clippy --all-targets` no code warning (only the pre-existing
      manifest warning that `tests/e2e_headless.rs` is in two targets); `cargo fmt --check` and
      `cargo build` exit 0.
    - Delivered: `TerminalSession::stale` (`crates/paseo-ui/src/terminal/state.rs:48`) set by
      `drop_attachments` and cleared by attach, attach failure, exit and a vanished directory entry;
      `TerminalState::reattach` (`:390-414`) emits exactly one `AttachTerminal` at the viewport size
      for the active, non-exited, stale session, drops the parsed screen and the queued bytes, and
      never detaches, so a second call in the same drop returns nothing. `AppState::socket_epoch`
      (`crates/paseo-ui/src/state.rs:260`) counts daemon sessions, incremented on `Connected` only.
      The shell resets `subscribed_terminals`, `claimed_terminals` and the pending resize for a new
      session (`note_socket`, `crates/paseo-ui/src/ui/shell.rs:537-546`, called from `sync_terminals`
      and `sync_terminal_view`) and re-attaches through `reattach_terminal` (`:548-568`), which runs
      only while the connection is online and therefore never burns the re-attach offline.
    - Preserve: `the_first_connect_attaches_the_newest_terminal_once` (`ui/tests.rs:1076`) pins the
      untouched first connect (one `SubscribeTerminals`, the directory's newest terminal attached at
      the measured size, no duplicate on a second poll); the re-attach path returns nothing unless a
      socket went away, pinned by `a_terminal_that_never_lost_its_socket_is_not_reattached`; the
      existing `ui::terminal::tests` debounce/claim, open, close and exit tests and the state
      select/replay/legacy-restore tests pass unchanged, which is the differential evidence for the
      shared `sync_terminal_view` parse of the measured size.
    - T4 should know: the pending cap still trims from the front of `TerminalSession::pending`
      (`crates/paseo-ui/src/terminal/state.rs`, `on_output` and `MAX_PENDING_BYTES`), untouched here.
      `reattach` clears `pending` and resets the screen before the replay, and bytes that arrive
      while `replaying` still wait for `ReplayStep::End`, so a boundary-aware trim must not change
      either invariant; its tests can reuse `attach`/`text` from `terminal/state/tests.rs` and need
      no shell fixture.

L7 (T4 delivered, uncommitted at the time of writing; the parent supplies the hash after the commit):
    - Tests first, in `crates/paseo-ui/src/terminal/state/tests.rs`, all on `TerminalEvent::Output`
      against the public `TerminalSession::pending` field: `a_cap_trim_keeps_the_front_on_a_character_boundary`
      (`:557`), `a_cap_trim_skips_the_rest_of_a_control_sequence` (`:574`),
      `a_cap_trim_skips_the_rest_of_a_control_string` (`:591`),
      `a_cap_trim_stops_looking_for_a_terminator_after_the_window` (`:604`), plus the two preserve
      tests `a_buffer_at_the_cap_keeps_every_byte` (`:617`) and
      `a_buffer_over_the_cap_drops_only_the_oldest_bytes` (`:632`).
    - RED, observed before the implementation, `cargo test --lib --no-fail-fast terminal::state::tests`
      exit 101 with 23 passed and 3 failed:
      `a_cap_trim_keeps_the_front_on_a_character_boundary` panicked at `tests.rs:565` on
      `assert_eq!(&kept[..1], b"a", "the front starts on a whole character, not on a continuation
      byte")` with `left: [172], right: [97]`, i.e. the old trim left the euro sign's last
      continuation byte at the front; `a_cap_trim_skips_the_rest_of_a_control_sequence` panicked at
      `:582` with `left: 8388608, right: 8388601`, the old trim dropped only the four bytes of the
      excess and kept `;5;196m`, the tail of a `CSI`; `a_cap_trim_skips_the_rest_of_a_control_string`
      panicked at `:599` with `left: 8388608, right: 8388595`, the same fragment inside an `OSC`
      string. The two preserve tests and the bounded-scan test passed on the old code, which is the
      differential pin for the cap, the drop-from-the-front policy and the bounded fallback.
    - GREEN, observed after the implementation: `cargo test --lib --no-fail-fast
      terminal::state::tests` 26 passed, 0 failed; the whole crate `cargo test --no-fail-fast` 264
      unit + 7 loopback + 1 e2e headless + 1 e2e panes + 1 e2e terminal = 274 passed, 0 failed
      (baseline 268 plus the 6 new tests); `cargo clippy --all-targets` no code warning (only the
      pre-existing manifest warning that `tests/e2e_headless.rs` is in two targets); `cargo fmt
      --check` and `cargo build` exit 0.
    - Delivered: `trim_pending` (`crates/paseo-ui/src/terminal/state.rs:619-625`) replaces the
      inline drain in `on_output` (`:164`), `safe_front` (`:639-652`) applies the two-step rule,
      `skip_continuation` (`:655-661`) moves past `0b10xxxxxx` bytes, and `scan_control` (`:682-729`)
      with `enum Scan` (`:665-676`) is the bounded `ESC` state machine (`Escape`, `Control`, `Osc`,
      `String`, `Ground`). `ESCAPE_SCAN_WINDOW = 4 * 1024` (`:22`) bounds both directions; the
      decision and its alternatives are recorded in S9 item 4. The parser, the cap value and the
      shell are untouched.
    - Deviations: none beyond the design decision in S9 item 4; no new string and no dependency.

L8 (T5 delivered, uncommitted at the time of writing; the parent supplies the hash after the commit):
    - Tests first, all driving the controls through the keys the panes mount, in
      `crates/paseo-ui/src/ui/tests.rs` (the crate still has no `ui/shell/tests.rs`, and
      `ui/diff/tests.rs`/`ui/explorer/tests.rs` only test pure helpers, so the runtime tests live
      in `ui/tests.rs`): `the_explorer_refresh_control_relists_the_root_and_every_expanded_directory`
      (`:1260`), `the_diff_close_control_releases_the_stream_and_keeps_the_pane_closed` (`:1309`),
      `the_diff_panel_opens_the_comparison_again_after_a_close` (`:1349`) and
      `a_reconnect_does_not_resurrect_a_comparison_the_user_closed` (`:1390`), plus the state test
      `crates/paseo-ui/src/diff/state/tests.rs::a_closed_comparison_is_not_reissued_after_a_reconnect`
      (`:234`). The three shell tests reuse the T2 fixture `shell_with_pane_data` (`:741`), whose
      comparison already carries the daemon's `diff-sub-1`; a new `runtime_with(ShellState)` helper
      (`:48`) mounts a prepared shell so a click can reach it.
    - RED, compile, observed before any key or control existed: `cargo test --lib --no-fail-fast
      ui::tests::` exit 101 with 3 errors, `error[E0432]: unresolved import
      super::explorer::REFRESH_KEY` and `... super::diff::CLOSE_KEY` (`ui/tests.rs`, imports) and
      `error[E0599]: no method named close_diff found for struct ShellState` (`:1392`), i.e. the
      controls the unit adds did not exist.
    - RED, assertions, observed with the two keys, both controls and a naive `close_diff` (dispatch
      `DiffState::close` only) in place: `cargo test --lib --no-fail-fast ui::tests::` exit 101 with
      28 passed and 2 failed. `the_diff_panel_opens_the_comparison_again_after_a_close` panicked on
      `assert!(rt.state.sync_panes(), "asking for the diff panel subscribes the comparison again")`
      (`ui/tests.rs:1364`): the marker `subscribed_diff` still named the workspace, so nothing ever
      subscribed the comparison again after a close. `a_reconnect_does_not_resurrect_a_comparison_the
      _user_closed` panicked at `:1405` with the whole outbox, which still held
      `SubscribeDiff { cwd: "/workspace/paseo-rustico", base: Rev { rev: "HEAD" }, head: Worktree,
      merge_base: false, ignore_whitespace: false }` after `Disconnected` then `Connected`: a
      closed comparison was resurrected by the reconnect. `cargo test --lib --no-fail-fast
      diff::state::tests` exit 101 with 8 passed and 1 failed:
      `a_closed_comparison_is_not_reissued_after_a_reconnect` panicked on
      `assert!(!state.reconnect_needed(), "a comparison the user closed has nothing to
      re-subscribe")` (`diff/state/tests.rs:241`), because `close` kept `cwd`/`base`/`head` and
      `invalidate` therefore still queued a `SubscribeDiff`. The two tests that only drive the
      controls passed on that naive wiring, which is why the gate and the state fix carry the
      assertion REDs above.
    - GREEN, observed after the implementation, in `crates/paseo-ui`: `cargo test --lib
      --no-fail-fast` 269 unit passed, 0 failed; `cargo test --no-fail-fast` 269 unit + 7 loopback +
      1 e2e headless + 1 e2e panes + 1 e2e terminal = 279 passed, 0 failed (baseline 274 plus the 5
      new tests); `cargo clippy --all-targets` no code warning (only the pre-existing manifest
      warning that `tests/e2e_headless.rs` is in two targets); `cargo fmt --check` and `cargo build`
      exit 0.
    - Delivered: the explorer header gained its `Refresh` control (`crates/paseo-ui/src/ui/explorer.rs:147-155`,
      key `paseo_explorer_refresh` at `:25`) which calls the existing `ExplorerState::refresh` and
      dispatches what it returns, so one press asks for `read-directory .` plus one request per
      expanded directory; the diff toolbar gained a right-aligned `Close` control
      (`crates/paseo-ui/src/ui/diff.rs:225-230`, key `paseo_diff_close` at `:50`) which calls
      `ShellState::close_diff` (`crates/paseo-ui/src/ui/shell.rs:411-417`); `close_diff` clears
      `subscribed_diff`, sets `diff_closed` (`:85`) and dispatches the one `UnsubscribeDiff` the
      state returns, and `DiffState::close` (`crates/paseo-ui/src/diff/state.rs:143-159`) now also
      forgets `cwd`/`base`/`head`/`ignore_whitespace`, so the state has nothing to reissue after a
      reconnect. `sync_panes` skips its diff block while `diff_closed` is set (`:477-489`) and opens
      through the new `ShellState::open_comparison` (`:419-431`), which the Diff panel button's
      `show_panel(Panel::Diff)` (`:402-407`) re-arms by clearing `diff_closed`: closing sticks
      across polls and reconnects, and the comparison reopens only when the user asks for the panel.
    - Preserve: `the_first_connect_requests_every_pane_resource_once` pins the untouched first
      connect (`read-directory .`, `checkout-status`, `checkout-pr-status`, then a settled no-op)
      and `a_reconnect_reissues_every_pane_resource_once` still emits exactly one
      `subscribe-diff` among the reissued panes, both green before and after the change; the
      explorer refresh state tests (`a_refresh_still_replaces_the_tree_and_forgets_the_old_generation`,
      `a_stale_answer_is_dropped`) and the diff close tests (`closing_unsubscribes`,
      `a_refusal_and_a_close_still_release_the_stream`) pass unchanged. The three offline scenes
      still render and were probed headless on this machine (see the next line). No part of
      `sync_panes` that an unnamed caller uses changed: the only behavior difference is the new
      `!diff_closed` term, which is false on every path that existed before a close, and
      `show_panel` only differs for `Panel::Diff`.
    - Probes, observed: `cargo run -- --scene files --snap /tmp/t5-files.png` exits 101 with
      ``error: `cargo run` could not determine which binary to run ... available binaries:
      fake-claude, paseo-ui``, because the crate ships two binaries; the working form
      `cargo run --bin paseo-ui -- --scene files --snap /tmp/t5-files.png` exits 0 ("1 frames at 60
      fps", 490 instances) and draws `Files · Refresh · Hidden` plus the open `src/main.rs`. The
      same form for `--scene diff` (exit 0, 618 instances, `Unified/Split/Wrap/Prev hunk/Next hunk`
      with `Close` at the right edge) and `--scene git` (exit 0, 482 instances, unchanged) rendered;
      the three PNGs are `/tmp/t5-files.png`, `/tmp/t5-diff.png` and `/tmp/t5-git.png`.
    - Deviations: S9 item 5 records the two reused strings and the reopen gesture; no dependency and
      no new wire family.
    - T6 should know: the diff toolbar is `crates/paseo-ui/src/ui/diff.rs::toolbar` (`:192-232`),
      which already right-aligns one action after `el().grow(1.0)`, so compare controls belong
      before that spacer next to `Unified`/`Split`/`Wrap`. Opening a compare should go through
      `ShellState::open_comparison` (`crates/paseo-ui/src/ui/shell.rs:419-431`) instead of calling
      `state.app.diff.open` directly: it keeps `subscribed_diff` naming the workspace (so
      `sync_panes` does not replace the user's compare with `HEAD`..worktree) and clears
      `diff_closed`. `DiffState` keeps no public base/head accessor any more after a close, so the
      controls need their own selection state; `DiffState::open` already releases the previous
      subscription (`crates/paseo-ui/src/diff/state.rs:65-75`).

L9 (T6 delivered, uncommitted at the time of writing; the parent supplies the hash after the commit):
    - Tests first. State, `crates/paseo-ui/src/diff/state/tests.rs`:
      `every_preset_names_its_two_endpoints`, `a_merge_base_compare_is_subscribed_and_reissued_with
      _its_flag`, `a_replacement_compare_releases_the_previous_stream`,
      `a_merge_base_only_applies_to_a_revision_base` and `the_whitespace_toggle_reaches_the_compare`.
      Runtime, `crates/paseo-ui/src/ui/tests.rs` (still the home of the shell tests; the crate has no
      `ui/shell/tests.rs`), on the T2/T5 fixture `shell_with_pane_data` and its `click`:
      `the_first_open_compares_head_against_the_worktree` (preserve),
      `the_compare_preset_selector_resubscribes_the_selected_comparison`,
      `selecting_the_same_compare_again_does_not_resubscribe`,
      `the_ignore_whitespace_toggle_changes_the_open_comparison`,
      `the_merge_base_toggle_is_offered_only_for_a_revision_base` and
      `a_reconnect_resubscribes_the_selected_compare`, plus the helper `subscribed_compare`, which
      reads `(base, head, merge_base, ignore_whitespace)` out of one batch.
    - RED, compile, observed before any control or state existed: `cargo test --lib --no-fail-fast`
      exit 101 with 5 errors — `error[E0432]: unresolved imports super::Compare,
      super::ComparePreset, super::CompareSelection` (the `use super::` line of
      `diff/state/tests.rs`), the same error for `super::diff::IGNORE_WHITESPACE_KEY`,
      `super::diff::MERGE_BASE_KEY` and `super::diff::preset_key` plus
      `crate::diff::state::ComparePreset` (the import block of `ui/tests.rs`), and two
      `error[E0599]: no method named open_compare found for struct DiffState`
      (`diff/state/tests.rs`, the two new call sites): no compare control, and no way to open a
      compare that carries the flags.
    - RED, assertions, observed with the controls mounted and both flags still hardcoded off on the
      wire: `cargo test --lib --no-fail-fast` exit 101 with 277 passed and 4 failed.
      `diff::state::tests::a_merge_base_compare_is_subscribed_and_reissued_with_its_flag` panicked
      at `diff/state/tests.rs:299` ("the two flags reach the daemon", left
      `merge_base: false, ignore_whitespace: false`, right `true, true`);
      `diff::state::tests::opening_subscribes_with_both_endpoints` panicked at `:89` on
      `assert!(ignore_whitespace)`, because the 4-argument `open` now delegates to `open_compare`
      and lost the flag on the way; `ui::tests::the_ignore_whitespace_toggle_changes_the_open_
      comparison` panicked at `ui/tests.rs:1519` with the whole outbox, which held
      `SubscribeDiff { merge_base: false, ignore_whitespace: false }` after the toggle
      asked for `ignore_whitespace: true`; and
      `ui::tests::the_merge_base_toggle_is_offered_only_for_a_revision_base` panicked at `:1551`
      with the same shape (left `(Rev { rev: "HEAD" }, Worktree, false, false)`, right
      `(Rev { rev: "HEAD" }, Worktree, true, false)`). Switching presets, refusing to resubscribe
      the same compare and reconnecting the selected compare already passed on that naive wiring,
      which is why the flag assertions carry the RED above.
    - RED, toolbar geometry, observed while wiring: with every control in the single toolbar row the
      row measured 1341 points of content inside a 908-point pane (1180-point window), and the last
      two controls were clipped to 17 and 0 points of visible width. Two tests failed on that alone,
      including T5's own `the_diff_close_control_releases_the_stream_and_keeps_the_pane_closed`
      (`ui/tests.rs:1321`, left `[]`, right `[UnsubscribeDiff { subscription_id: "diff-sub-1" }]`):
      a click on an off-screen control reaches nothing. The two-row toolbar in S9 item 7 is the fix.
    - RED, controls reachable while loading: `the_ignore_whitespace_toggle_changes_the_open_comparison`
      then panicked in `click` with `missing element paseo_diff_ignore_whitespace`, because the
      toolbar was drawn only in the `DiffUpdate::Ready` branch, so the pane lost its own controls the
      moment a compare started loading. `diff_pane` now mounts the toolbar in every state
      (S9 item 7).
    - GREEN, observed after the implementation, in `crates/paseo-ui`: `cargo test --lib
      --no-fail-fast` 280 unit passed, 0 failed; `cargo test --no-fail-fast` 280 unit + 7 loopback +
      1 e2e headless + 1 e2e panes + 1 e2e terminal = 290 passed, 0 failed (baseline 279 plus the 11
      new tests); `cargo clippy --all-targets` no code warning (only the pre-existing manifest
      warning that `tests/e2e_headless.rs` is in two targets — adding a fourth bool to `DiffState`
      first raised `clippy::struct_excessive_bools`, so the endpoints and both flags now live in one
      `Opened { cwd, compare }` field); `cargo fmt --check` and `cargo build` exit 0.
    - Delivered: `Compare { base, head, merge_base, ignore_whitespace }`, `ComparePreset` with
      `ALL`, `endpoints` and `takes_merge_base`, and `CompareSelection` with `select`,
      `toggle_merge_base`, `toggle_ignore_whitespace` and `compare`
      (`crates/paseo-ui/src/diff/state.rs:37-172`); `DiffState::open_compare`
      (`:231-254`) releases the previous stream, stores one `Opened` and subscribes the compare;
      `reissue` (`:338-357`) replays that stored compare, flags included, so a reconnect
      re-subscribes what the user selected; `close` (`:303-316`) forgets it. `DiffState::open` keeps
      its 4-argument signature and delegates, so `crates/paseo-ui/src/state/tests.rs` and
      `crate::ui::app::scene_diff` are untouched. The shell holds one `compare: CompareSelection`
      (`crates/paseo-ui/src/ui/shell.rs:71`), `select_compare_preset` / `toggle_merge_base` /
      `toggle_ignore_whitespace` funnel into `request_compare` (`:454-468`), which does nothing when
      the selection equals the comparison already open, and `open_comparison` (`:421-426`) now takes
      a `&Compare`; `sync_panes` opens `self.compare.compare()` instead of a hardcoded
      `HEAD`..worktree (`:519-521`). The toolbar is a column of `compare_row` (the four preset
      buttons and `Close`) and `view_row` (modes, wrap, hunks, then `Merge base` when the base is a
      revision and `Ignore whitespace`), with `preset_key`/`preset_label` and the two `*_KEY`
      constants in `crates/paseo-ui/src/ui/diff.rs:70-88,237-324`.
    - Preserve: `the_first_open_compares_head_against_the_worktree` and
      `a_reconnect_reissues_every_pane_resource_once` pin the untouched first open and the reconnect
      sequence (still one `subscribe-diff`, `HEAD`..worktree, both flags false) and passed before and
      after the change; `the_diff_close_control_releases_the_stream_and_keeps_the_pane_closed`,
      `the_diff_panel_opens_the_comparison_again_after_a_close`,
      `a_reconnect_does_not_resurrect_a_comparison_the_user_closed`,
      `a_reconnect_keeps_every_pane_visible` and the four diff state tests that predate this unit
      pass unchanged, which is the differential evidence for the shared `DiffState::open` path.
    - Probe, observed: `cargo run --bin paseo-ui -- --scene diff --snap /tmp/t6-diff.png` exits 0
      ("1 frames at 60 fps", 722 instances) and the PNG shows two toolbar rows that both fit the
      default 1120x720 window with the sidebar open: `HEAD..Worktree | Index..Worktree | HEAD..Index
      | Empty..Worktree` with `Close` at the right edge, then `Unified | Split | Wrap | Prev hunk |
      Next hunk` with `Merge base` and `Ignore whitespace` right-aligned; nothing is clipped and the
      `0/2 hunks` counter, the two files and the composer sit below them unchanged.
    - Risks: a `Button` of the default neutral variant paints no pressed fill (only `Ghost`
      variants do, `rune-kit` `controls/actions.rs:348-353`), so the selected preset and both
      toggles are distinguishable only through the accessibility `checked` state — the pre-existing
      `Unified`/`Split` buttons already behave that way, and this unit follows `mode_button` instead
      of changing the shared button styling.
    - T7 should know: the diff pane now renders its toolbar above the idle, loading and failed
      labels instead of only over a ready comparison, so a shell banner for `AppState::last_error`
      that also lives in the main pane has to share that vertical space with the diff toolbar's two
      rows (54 points at the default window) and must not repeat a diff failure the pane already
      shows through `state_label`.

L10 (T7 delivered, uncommitted at the time of writing; the parent supplies the hash after the commit):
    - Tests first: four runtime tests in `crates/paseo-ui/src/ui/tests.rs` (still the home of the
      shell tests) and one state test in `crates/paseo-ui/src/state/tests.rs` --
      `a_daemon_error_is_shown_verbatim_in_the_shell` (`:1603`),
      `the_error_banner_stays_visible_on_every_panel_and_scene` (`:1633`),
      `the_error_banner_disappears_when_the_connection_returns` (`:1663`),
      `a_shell_without_an_error_renders_no_banner` (`:1703`, preserve) and
      `a_daemon_error_outlives_the_socket_and_clears_when_the_connection_returns`
      (`state/tests.rs:1724`, preserve). The panel/scene test loops over `ui::app::SCENES`, so a
      scene added later is covered without touching this unit.
    - RED, compile, observed before the banner existed: `cargo test --lib --no-fail-fast` exit 101
      with `error[E0432]: unresolved imports super::shell::ERROR_BANNER_KEY,
      super::shell::ERROR_BANNER_TEXT_KEY` at `ui/tests.rs:11`.
    - RED, assertions, observed with only the two key constants in place: `cargo test --lib
      --no-fail-fast` exit 101 with 282 passed and 3 failed, every one on the missing element --
      `a_daemon_error_is_shown_verbatim_in_the_shell` on "the failed request raises the banner",
      `the_error_banner_stays_visible_on_every_panel_and_scene` on "the banner shows on the Timeline
      panel" and `the_error_banner_disappears_when_the_connection_returns` on "the seeded error
      raises the banner". Re-verified against the final test text with the view wiring removed:
      `cargo test --lib --no-fail-fast ui::tests::` 37 passed, 3 failed, the same three, panicking at
      `ui/tests.rs:1623`, `:1641` and `:1669`. The
      preserve test passed on the old code, which is the differential pin for the untouched scenes.
    - Gotcha, hit while wiring: `Runtime::frame` re-runs the view only after a handler change or
      `Runtime::invalidate`, so a test that assigns `rt.state.app.last_error` directly must call
      `rt.invalidate()` before its frame or the tree keeps the previous shape. The live path needs
      nothing extra: `ui::app::poll` returns `true` and asks for a frame.
    - GREEN, observed after the implementation, in `crates/paseo-ui`: `cargo test --lib
      --no-fail-fast` 285 unit passed, 0 failed; `cargo test --no-fail-fast` 285 unit + 7 loopback +
      1 e2e headless + 1 e2e panes + 1 e2e terminal = 295 passed, 0 failed (baseline 290 plus the 5
      new tests); `cargo clippy --all-targets` no code warning (only the pre-existing manifest
      warning that `tests/e2e_headless.rs` is in two targets); `cargo fmt --check` and `cargo build`
      exit 0.
    - Delivered: `ERROR_BANNER_KEY` (`crates/paseo-ui/src/ui/shell.rs:109`) and
      `ERROR_BANNER_TEXT_KEY` (`:111`) with the private `error_banner` builder (`:885-901`), which
      returns `None` without an error and otherwise draws one danger-filled row (`k.c.danger.bg`)
      and the message in `k.c.danger.fg` with `.max_lines(3)`; `main_pane` appends it between the
      title/facts header and the panel body (`:848-850`), so no panel, scene or terminal split loses
      it. `crates/paseo-ui/src/state.rs`, `crates/paseo-ui/src/ui/app.rs`, `sidebar.rs` and
      `ui/mod.rs` are untouched: the banner reads the existing field, and the key constants live in
      `ui::shell`, so no module line changed.
    - Preserve: `a_shell_without_an_error_renders_no_banner` asserts every entry of `ui::app::SCENES`
      seeds no error and mounts neither the banner nor its text, so the scene instances are the ones
      the previous units pinned; `demo_scene_renders_projects_workspaces_agents_and_connection`,
      `offline_and_empty_scenes_render_their_connection_state`, the T5/T6 control tests and the
      reconnect tests pass unchanged. The banner row is the only element the change adds, and it is
      absent whenever `last_error` is `None`.
    - No probe: no deterministic scene seeds `last_error` (`crates/paseo-ui/src/state/fixtures.rs`
      sets none) and `setup` returns before it resolves an endpoint when the process is headless
      (`crates/paseo-ui/src/ui/app.rs:372-374`), so `--snap` cannot produce an error; `--scene chat`
      is not a scene either (`SCENES` lists demo, streaming, offline, empty, terminal, files, diff
      and git). The banner is covered by the headless runtime tests above only, and no probe was
      faked.
    - S3 marker: closed as far as the outage goes and recorded in S9 item 1 -- the sidebar pill
      already says "Connecting"/"Offline" on every panel while the socket is down, and the short
      window between `Connected` and the answers landing stays a deviation because the "answer
      pending" flags are private to modules outside this unit's edit surfaces.
    - T8 should know: `Runtime::invalidate()` is how a directly mutated `rt.state` reaches the tree,
      and the banner needs no new scene to be exercised headlessly.

L11 (T8 e2e delivered, uncommitted at the time of writing; the parent supplies the hash after the
    commit. Closure is still pending, so this entry has no `Risk:` line):
    - Tests first, in the new integration target `crates/paseo-ui/tests/e2e_reconnect.rs` (no
      `[[test]]` entry was needed and `Cargo.toml` is unchanged; S9 item 9 has the reason). Its
      harness copies the `tests/e2e_panes.rs` one (`Daemon::start` `:59-107`, `pump_until`
      `:140-166`, `Scratch`, `seed`, `run_git`) because two integration targets share no module
      without a helper file, and extends it with the restart of `tests/daemon_client.rs:438-480`:
      `Daemon::stop` returns `(home, addr)` through a `spawn_blocking(runtime.shutdown_timeout)` and
      the next `Daemon::start` gets that same `addr` as `RunOptions.listen`; `pump_until` and the new
      `tick` also run `sync_terminals`/`sync_terminal_view`, which is what the terminal test needs.
      Two tests:
      `every_pane_resubscribes_and_recovers_when_the_daemon_restarts` (explorer root plus an
      expanded `pkg`, the open `notes.txt`, a `HEAD`..worktree comparison and the repository status
      on a real scratch git repository; then stop, observe `Disconnected`, restart on the same
      address and home, observe `Connected`, and assert one re-subscription per pane, new stream ids,
      the same visible data, and -- after modifying the file on disk -- a `FileChanged` on the new
      file stream and a comparison revision bump) and
      `the_terminal_resubscribes_and_replays_across_a_socket_drop` (a real PTY: the pane creates and
      attaches the workspace terminal, the socket is dropped under the live daemon, and the new
      socket re-subscribes the directory once, re-attaches once and replaces the kept screen with the
      daemon's replay; S9 item 9 explains why this half is not a daemon restart and item 10 why no
      keystroke is typed).
    - Everything asserted goes through the public interface: `ShellState`/`AppState` accessors, the
      emitted `DaemonEvent`s the test records before folding them in (`Wire::absorb`:
      `Connected`/`Disconnected`, `Explorer` listing paths, `FileSubscribed`/`FileChanged` ids,
      `DiffEvent::Subscribed`/`Revision`, `CheckoutStatus`, terminal `Directory`/`Attached`/`Replay`),
      and the public `TerminalSession` screen. No private field, no fake daemon and no invented
      answer.
    - RED method, as the task asked: with T1-T7 committed the test is expected to pass, so RED was
      observed by temporarily neutralizing `reissue_panes` at its one call site in `sync_panes`
      (`crates/paseo-ui/src/ui/shell.rs:492`, replaced by `let mut changed = false;` for the run only).
      Observed: `cargo test --test e2e_reconnect` exit 1 with 1 passed and 1 failed in 30.85 s;
      `every_pane_resubscribes_and_recovers_when_the_daemon_restarts` panicked at
      `tests/e2e_reconnect.rs:346` on `the panes never reached the expected state: every pane
      re-subscribed`, and the counters recorded at the deadline were `connected 1`, `explorer []`,
      `file_subscribed []`, `diff_subscribed []`, `checkout 0`, `revisions []`: the new socket carried
      `Connected` and nothing else, i.e. no pane had re-subscribed at all. The terminal test passed on
      that run, which is correct: it pins T3's separate `note_socket`/`reattach_terminal` path. The
      probe was reverted byte for byte (`cp` back, `git diff` empty, `grep reissue_panes(&cwd)
      src/ui/shell.rs:492` back in place), and the test file was restored from the pre-probe copy
      (`cmp` clean), so no neutralizing edit survives.
    - GREEN, observed after the restore, in `crates/paseo-ui`: `cargo test --test e2e_reconnect` 2
      passed, 0 failed in 1.94 s; `cargo test --no-fail-fast` 285 unit + 7 loopback + 1 e2e headless +
      1 e2e panes + 2 e2e reconnect + 1 e2e terminal = 297 passed, 0 failed (baseline 295 plus the two
      new tests); `cargo fmt --check`, `cargo clippy --all-targets` (no code warning; only the
      pre-existing manifest warning that `tests/e2e_headless.rs` is in two targets) and `cargo build`
      exit 0.
    - Flakiness, observed: three consecutive `cargo test --test e2e_reconnect` runs, each 2 passed and
      0 failed, 1.94 s of test time and 2.06 s, 2.05 s, 2.05 s wall clock. The single 30 s runs are
      the RED probes above (the pump's own `TIMEOUT`), never a green run.
    - Preserve/differential: no production file changed (`git diff` is empty for `crates/paseo-ui/src`
      and `Cargo.toml`), so `tests/e2e_panes.rs`, `tests/daemon_client.rs` (including
      `reconnects_cleanly_after_daemon_restart`) and `tests/e2e_terminal.rs` run unchanged and stay
      green inside the 297. What the new target pins for the untouched paths: the first socket still
      issues exactly one root listing, one listing for the expanded directory, one `SubscribeFile`,
      one `SubscribeDiff` and one `CheckoutStatus` (`first_socket_streams`), and the first terminal
      socket still asks for the directory and attaches once (`attach_terminal`), which is the same
      shape `the_first_connect_requests_every_pane_resource_once` and
      `the_first_connect_attaches_the_newest_terminal_once` pin at shell level.
    - No production defect surfaced: the duplicate and omission classes the test can see (two
      subscriptions, no subscription, a stale id reused, a screen left stale) are all absent in the
      runs above. Two daemon behaviors the e2e had to account for, neither a bug: creating a terminal
      pushes a second directory message on top of the subscribe answer
      (`TerminalEvent::Changed` -> `terminal_directory_updates`, `crates/paseo-daemon/src/ws.rs`), so
      the first socket asserts "at least one" directory message while the reconnected one asserts
      exactly one; and the replay is a snapshot of the daemon's visible screen, so the client's screen
      can be shifted by one blank row relative to it, which is why the comparison is over the non-blank
      rows (`active_screen_text`).
    - Deviations and gaps: S9 items 9, 10 and 11 (new target instead of `e2e_panes.rs` and no
      `[[test]]` entry; the terminal half is a socket drop because a restart destroys the PTY, and no
      keystroke is typed into the host shell; the stale-answer rule stays unit-pinned). T8's `Files:`
      line still names `tests/e2e_panes.rs`, which this unit deliberately did not touch; the parent
      may correct that line when it writes the closure.

L12 (the closure's single correction batch, uncommitted at the time of writing; the parent supplies
    the hash after the commit):
    - Verdict of the independent read-only review of `534b49f28..HEAD`: two blockers and four
      non-blocking notes. `B1`: a compare chosen while offline was lost and the diff pane stayed on
      "Loading", because the three compare controls reached `ShellState::open_comparison` with no
      online check, `DiffState::open_compare` cleared `reconnect_needed`, the client dropped the
      request (`crates/paseo-ui/src/data/client.rs:575`) and nothing re-armed the reissue. `B2`: two
      compares in flight adopted the earlier `Subscribed` and dropped the last one, so the pane showed
      the replaced compare's frames under the new selection and the last stream leaked. `A1`:
      `skip_continuation` was unbounded, so a cap trim could empty the whole 8 MiB buffer. `A2`: two
      in-flight git refreshes for one cwd accepted the first answer and dropped the fresher one.
      `A3`: the banner's `.max_lines(3)` truncates a long error on screen, its text verbatim. `A4`: a
      failed re-attach is never retried.
    - Disposition: `B1`, `B2`, `A1` and `A2` fixed; `A3` and `A4` recorded as deliberate in S9 items
      16 and 17.
    - Tests first, five new tests: `ui/tests.rs::a_compare_chosen_offline_is_subscribed_once_after
      _the_reconnect`, `diff/state/tests.rs::two_compares_in_flight_adopt_the_last_answers_stream`,
      `diff/state/tests.rs::a_refusal_of_a_replaced_compare_does_not_replace_the_last_answer`,
      `terminal/state/tests.rs::a_cap_trim_stops_a_run_of_continuation_bytes_at_three` and
      `git/state/tests.rs::two_refresh_pairs_in_flight_adopt_the_last_answers`.
    - RED, observed before the fixes, each on the finding's own assertion, all in `crates/paseo-ui`:
      `cargo test --lib --no-fail-fast diff::state::tests` exit 101 with 14 passed and 2 failed --
      `two_compares_in_flight_adopt_the_last_answers_stream` panicked at `diff/state/tests.rs:394`
      with `left: 1, right: 0` on "frames of the replaced compare never reach the pane" (the earlier
      stream was adopted, so its slot's revision landed) and
      `a_refusal_of_a_replaced_compare_does_not_replace_the_last_answer` panicked at `:430` on "the
      refusal of a replaced compare is not shown";
      `cargo test --lib --no-fail-fast terminal::state::tests` exit 101 with 26 passed and 1 failed --
      `a_cap_trim_stops_a_run_of_continuation_bytes_at_three` panicked at `terminal/state/tests.rs:624`
      with "the trim keeps the cap minus at most three skipped bytes, kept 0" (the whole buffer was
      dropped); `cargo test --lib --no-fail-fast git::state::tests` exit 101 with 6 passed and 1 failed
      -- `two_refresh_pairs_in_flight_adopt_the_last_answers` panicked at `git/state/tests.rs:156`
      with `left: Repo(CheckoutStatusGit { ... current_branch: Some("older") ... }), right: Loading`
      (the staler answer was adopted); `cargo test --lib --no-fail-fast
      ui::tests::a_compare_chosen_offline` exit 101 with 0 passed and 1 failed -- panicked at
      `ui/tests.rs:1605` with an outbox of three `SubscribeDiff`s, one per offline click, that the
      client would have dropped.
    - GREEN, observed after the fixes: the focused commands above report 16, 27, 7 and 41 passed
      (`ui::tests::`) with 0 failed; then the scoped recheck, in `crates/paseo-ui`: `cargo fmt
      --check` exit 0; `cargo test --no-fail-fast` 290 unit + 7 loopback + 1 e2e headless + 1 e2e
      panes + 2 e2e reconnect + 1 e2e terminal = 302 passed, 0 failed (baseline 297 plus the 5 new
      tests); `cargo clippy --all-targets` exit 0 with no code warning (only the pre-existing manifest
      warning that `tests/e2e_headless.rs` is in two targets); `cargo build` exit 0.
    - Delivered: `DiffState`'s `subscribe_pending` bool became `subscribe_in_flight: u16`
      (`crates/paseo-ui/src/diff/state.rs`), counted by one private `adopt_answer` gate shared by
      `apply_subscribed` and `apply_refused`, added to by `open_compare`/`reissue` and reset by
      `close`/`invalidate` (S9 item 13); `ShellState::open_comparison`
      (`crates/paseo-ui/src/ui/shell.rs:430-439`) keeps the selection, discards the offline commands
      and calls `invalidate()` so the reconnect reissues it once (S9 item 12); `skip_continuation`
      (`crates/paseo-ui/src/terminal/state.rs:661-668`) steps at most
      `MAX_CONTINUATION_BYTES = 3` bytes (S9 item 14); `GitState`'s two bools became
      `status_in_flight`/`pr_in_flight`, counted by one private `adopt` helper
      (`crates/paseo-ui/src/git/state.rs`, S9 item 15). No wire change, no `client.rs` change, no
      dependency and no new user-visible string.
    - Preserve, green inside the 302 and unchanged by this batch:
      `the_compare_preset_selector_resubscribes_the_selected_comparison`,
      `selecting_the_same_compare_again_does_not_resubscribe`,
      `the_ignore_whitespace_toggle_changes_the_open_comparison`,
      `the_merge_base_toggle_is_offered_only_for_a_revision_base`,
      `a_reconnect_resubscribes_the_selected_compare`,
      `the_diff_close_control_releases_the_stream_and_keeps_the_pane_closed`,
      `a_reconnect_does_not_resurrect_a_comparison_the_user_closed`,
      `a_reconnect_reissues_every_pane_resource_once`,
      `diff/state/tests.rs::a_connection_loss_drops_the_slot_and_keeps_the_files_visible`,
      `a_closed_comparison_is_not_reissued_after_a_reconnect`, `a_refusal_and_a_close_still_release
      _the_stream`, `git/state/tests.rs::a_connection_loss_drops_the_pending_answers_and_keeps_the
      _report`, the three T4 cap-boundary tests and both `tests/e2e_reconnect.rs` scenarios. They pin
      the shared paths this batch touched: `DiffState::open`/`close`/`invalidate`/`reissue`,
      `GitState`'s four entry points and `open_comparison`'s three callers.
    - Deviations: none new. The one gap the batch could not close inside its surfaces is recorded in
      S9 item 13: releasing a subscribed stream whose answer arrives after the user replaced it needs
      a command-returning `DiffState::apply`, i.e. an edit to `crates/paseo-ui/src/state.rs`.
    - Risk: none (S10).
