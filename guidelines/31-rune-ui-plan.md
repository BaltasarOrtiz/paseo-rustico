# 31 — Native UI plan (Rune)

Rune (`github.com/anomalyco/rune`, MIT) is a GPU-rendered Rust UI framework with its own
renderer, text stack, layout and springs, targeting macOS, Windows, Linux, iOS and the web,
with a headless mode an agent can drive. It replaces React Native + Expo + Electron for the
new client.

## 1. Why Rune and not another stack

| Option | Verdict |
| --- | --- |
| Rune | Chosen. Token-driven theming, layout, motion with interruptible springs, text shaping, markdown/mermaid/math/syntax crates, and headless PNG/tree/script tooling for automated QA. |
| Tauri 2 | Rejected. It bundles a webview, so the UI stays web and the whole rendering layer is still HTML/CSS. Not a Rust UI. |
| egui | Rejected. Immediate mode, weak accessibility, weak text and layout; wrong shape for a chat app. |
| Slint | Rejected. Declarative DSL, smaller ecosystem, no agent headless tooling. |
| Dioxus | Rejected. Web-shaped, renderer is still a webview or a young custom backend. |

Rune's headless mode is the deciding factor for a project of this size: every screen can be
rendered to PNG, dumped as an element tree, and driven by scripted input from a test or an
agent. That is what makes a rewrite of a 560k-LOC UI tractable at all.

## 2. Platform reality check

| Platform | Today (Expo/Electron) | Rune today | Plan |
| --- | --- | --- | --- |
| macOS desktop | Electron | Native | Replace |
| Windows desktop | Electron | Native (MSVC or GNU) | Replace |
| Linux desktop | Electron | Native (Vulkan/X11/Wayland) | Replace |
| Web | Expo web export | WebGPU canvas + DOM a11y mirror | Replace |
| iPad / tablet web | Expo web | Native iOS / web | Replace |
| iPhone | Expo + native modules | iOS layer host | Phase 2 |
| Android phone | Expo + 304 Kotlin files + F-Droid | winit Android at stage 0 | **Keep Expo until Rune Android ships** |

Android is the one hard gap. Paseo ships F-Droid and Play builds from Gradle with native
modules (enriched markdown, two-way audio). Rune's Android host exists as a stage-0 build and
is not a usable target today. The plan therefore keeps the existing Expo app as the phone
client and treats Rune as the desktop, web, and tablet client. Both clients speak the same
protocol to the same Rust daemon, so this is a deployment split, not a fork.

## 3. Crate structure

```text
crates/paseo-ui-kit/
  tokens.rs        Paseo design tokens mapped onto rune_kit::Kit
  theme/           light + dark themes as data (Theme::from_json), Paseo accents
  glyphs.rs        icon catalog
  components/      buttons, rows, chips, badges, fields, select, menu, tabs, toast
  layout/          rails, panes, sheets, split, resizable
crates/paseo-ui/
  main.rs          App::new + window/host bootstrap, dev hot reload
  state/           app state, one struct per domain area
  route/           typed route model equivalent to the expo-router tree
  data/            daemon client (paseo-proto over tokio-tungstenite), per-host runtimes
  screens/         chat, files, diff, terminals, settings, schedules, usage, onboarding
  widgets/         timeline, composer, terminal, diff view, file tree, command palette
  headless.rs      tooling entry: --snap, --tree, --script
```

`paseo-ui` depends on `paseo-proto` and, for local endpoint discovery, `paseo-store`. It
never links the daemon in production (the daemon is a dev-dependency of the in-process
integration tests); it is a client, so the same binary runs against a local or remote daemon.

### 3.1 Shipped vertical slice (2026-12-02)

What T1-T7 actually landed, and where it diverges from the layout above:

```text
crates/paseo-ui/
  src/fonts.rs          Inter + OpenMono v1.001 (SIL OFL, bundled) via AppSpec::fonts/families
  src/data/             discovery (pid -> PASEO_LISTEN -> config -> 127.0.0.1:6767, ws:// only)
  src/data/client.rs    ClientHandle on tokio-tungstenite, no TLS, hello + subscriptions + RPCs
  src/state.rs          pure AppState: connection, five-bucket status, project grouping
  src/state/timeline.rs projected timeline reducer (tail/head, tool upsert, seq catch-up)
  src/state/fixtures.rs deterministic demo/streaming/offline/empty scenes
  src/ui/theme.rs       rune_theme_opencode::kit adapter + Paseo status-dot semantics
  src/ui/shell.rs       ShellState, SplitView + Toolbar, AppSpec (fonts, setup, poll, scenes)
  src/ui/sidebar.rs     connection pill, project sections, workspace/agent rows with dots
  src/ui/timeline.rs    projected timeline view (markdown, tools, todos, compaction, head)
  src/ui/composer.rs    TextArea + Send/Stop
  src/ui/app.rs         live bridge (client thread + poll drain) and --scene fixtures
  tests/                daemon client loopback tests + e2e headless shell test
```

Divergences from sections 3-7, recorded rather than silently absorbed:

- There is no `paseo-ui-kit` crate yet. The slice uses `rune-kit` components and the OpenCode
theme kit directly; the Paseo token table (section 4) is not implemented, and mono is OpenMono
rather than IBM Plex Mono.
- The route tree (section 7) is deferred: the slice is one split view (sidebar + agent pane),
with no URL/host segments, terminal, file tree, diff, palette or settings screens.
- The timeline uses a plain scroll viewport with `ScrollSpec::stick_bottom`, not the growth stack
of section 6; virtualization waits for real session sizes.
- The composer sends `send_agent_message_request` and cancels with `cancel_agent_request`, but
permission decisions stay read-only behind a banner in this slice.
- `--snap`, `--tree` and `--script` are Rune's own flags, verified against the real binary;
there is no committed golden corpus yet.

Verification for the slice: `fmt`, `clippy -D warnings`, and unit + loopback + e2e headless
tests in `crates/paseo-ui`, plus the root workspace suite; a real offscreen PNG and element
tree from `paseo-ui.exe --scene demo`.

### 3.2 Shipped terminal slice (2026-12-02)

What the terminal phase added on top of 3.1, and where it diverges from section 5:

```text
crates/paseo-ui/src/terminal/
  screen.rs     vt100 0.18 parser wrapper: 10 000-row scrollback window, replay reset, modes
  project.rs    row projection: merged fg spans (bold/italic/underline), bg fill runs, inverse, wide cells
  keys.rs       pure key and paste encoding: control bytes, Alt, DECCKM, F1-F12, bracketed paste
  state.rs      directory per workspace, sessions, bounded flush, attach/detach, rename, attention
crates/paseo-ui/src/data/terminal.rs   binary frame decode, replay steps and the terminal event stream
crates/paseo-ui/src/ui/terminal_palette.rs  16 ANSI colours plus the xterm-256 cube, both themes
crates/paseo-ui/src/ui/terminal.rs    one rune::grid pane, header, keys, wheel and page scroll, Bottom
crates/paseo-ui/tests/e2e_terminal.rs a real PTY driven through an in-process daemon
```

Divergences from section 5, recorded rather than absorbed:

- The emulator is `vt100` on the client, the same crate and version the daemon runs, instead of
  `alacritty_terminal` in a worker: there is no Snapshot frame and no daemon-side history replay
  (`retainedHistoryLines` is 0), so the pane's scrollback starts empty on every reattach.
- Selection, copy, search, hyperlinks, reflow, mouse reporting, IME and the kitty keyboard
  protocol are not implemented; input is a fixed mapping table.
- The 16 ANSI colours and the 256-colour cube live in `ui/terminal_palette.rs` because the
  OpenCode theme ships no ANSI palette; only the default foreground and background come from it.
- Rune's grid clips each row's text, so overhanging marks do not bleed into the next row the way
  `docs/terminal-rendering.md` requires, and a wide glyph is correct only while its advance is
  exactly two cells.
- Scrollback is app-owned and a scrolled-back session does not follow new output.

Verification for the terminal slice: 138 tests in `crates/paseo-ui` (132 unit, 4 loopback,
1 e2e headless, 1 e2e terminal), `fmt --check` clean, `clippy --all-targets` 0 warnings, the root
workspace suite clean, and `paseo-ui.exe --scene terminal` rendering 174 layout nodes,
527 glyphs and 584 instances into a 153,003-byte PNG.

### 3.3 Shipped files, diff and git slice (2026-12-02)

What the fourth phase added on top of 3.2, and where it diverges from section 7:

```text
crates/paseo-ui/src/data/{explorer,files,diff,git}.rs   wire: requests, answers, pushes, diff frame assembly
crates/paseo-ui/src/explorer/state.rs   listings, lazy expansion, 200-entry pages, hidden toggle, refresh
crates/paseo-ui/src/files/state.rs      open file, highlight budget, text/image/binary, version subscription
crates/paseo-ui/src/diff/state.rs       comparison subscription, revision ordering, rune-kit files
crates/paseo-ui/src/diff/patch.rs       rebuilds the unified patch the daemon never sends
crates/paseo-ui/src/git/state.rs        repository status, branch, dirt, forge checks
crates/paseo-ui/src/ui/{explorer,file_view,diff,git}.rs   the four panes
crates/paseo-ui/tests/e2e_panes.rs      a real repository through a real daemon
```

Divergences from the original plan, recorded rather than absorbed:

- The daemon sends no highlight runs and ignores the `highlight` field, so highlighting is
  client-side through `rune-kit`'s syntax highlighter, capped at 1 MiB and 100 000 characters.
- There is no file search request in the daemon; the explorer is list-only and the tree is lazy.
- The explorer has no server pagination, so the client pages at 200 entries per directory.
- The diff arrives as structured hunks in binary frames (`0x40`-`0x42`); the client rebuilds the
  unified patch and parses it with `rune_kit::diff::parse`, because `FileDiff` cannot be built
  outside its crate.
- The explorer draws flattened rows instead of `rune_kit::Tree`: the tree needs a model owned by
  the shell state, and the 200-entry page bounds the rows anyway.
- Images draw through `El::pixels_fit` over `rune::ImageCache`; Rune has no image element, and a
  decode that fails after starting falls back to the text notice.
- Every surface is read-only: no file write, no git commit/push/switch, no review comments.
- A scene probe renders each pane deterministically: `--scene files`, `--scene diff`, `--scene git`.

Verification for the slice: 247 tests in `crates/paseo-ui` (237 unit, 7 loopback, 1 e2e headless,
1 e2e terminal, 1 e2e panes), `fmt --check` clean, `clippy --all-targets` 0 warnings, and the three
scene probes exit 0 with their content asserted from `--tree` (PNGs of 125,007 / 151,535 / 128,299
bytes). Deferred advisories live in the feature ledger's S10 7-13.

## 4. Design token mapping

Paseo's design system (`guidelines/17-app-ui-architecture.md`, section "Design system") is
expressed today as a token table with light/dark variants, a density scale, and alignment
rails. `rune-kit` expects a `Kit` with `Palette`, `Elevation`, `Type`, `Radius`, `Motion`
and `Glyphs`.

Translation rules:

- Colour tokens map 1:1 into `Palette` in OKLCH so Rune can animate them in OKLab; the
  design system's semantic names (background, surface, border, muted, accent) are preserved as
  the accessor names.
- Spacing and radius scales map onto `Radius` plus explicit numeric constants, because Paseo's
  density scale is stricter than `Metric` defaults.
- Motion: Paseo's durations map onto `motion::SNAPPY` (0.25/0), `DEFAULT` (0.3/0), `CALM`
  (0.4/0). Any place where the app currently uses Reanimated with a spring must be re-tuned,
  not copied: Rune springs take (duration, bounce), and its retargeting keeps velocity.
- Typography maps to `Type` with Inter (UI) and IBM Plex Mono (code), which is the same pairing
  Rune's own OpenCode theme uses.
- Every component that exists in `rune-kit` is used directly (Button, Switch, Select, Menu,
  SegmentedControl, Collapsible, Keybind, Divider, Progress, ContextMenu). Only
  Paseo-specific components are written in `paseo-ui-kit`.

## 5. Terminal

This is the largest single piece. Current Paseo renders with xterm.js inside a web view and
keeps the authoritative grid in a headless xterm on the daemon side.

Status: the first slice shipped on 2026-12-02; see 3.2 for its shape. The plan below is kept as
the original target, with what shipped and what remains.

- Daemon side: planned `alacritty_terminal` in the terminal worker with Snapshot frames. Shipped
  differently: the daemon keeps `portable_pty` and `vt100` in process (`guidelines/08-terminal.md`
  section 13) and replays only the visible screen, so no Snapshot frame exists.
- Client side: planned a `TerminalGrid` painted through Rune text. Shipped: `rune::grid` renders the
  whole screen as one element with per-run fills, rows are shaped once and reused while unchanged,
  and `vt100 0.18` parses client-side so client and daemon agree by construction.
- Input: planned a fixture-tested mapping table. Shipped: `terminal/keys.rs`, tested but not yet
  driven by a corpus captured from real programs.
- Selection, copy, search, hyperlinks and reflow: not shipped.
- Performance: planned a measured input-to-paint latency. Partially shipped: output is buffered and
  flushed once per poll, because the daemon has no coalescer; there is no input-to-paint benchmark.

Risk: xterm.js is a mature emulator and `vt100` is narrower at the edges (OSC 8 hyperlinks, sixel,
kitty keyboard protocol, mouse protocols). The parity harness still needs a corpus of real
application sessions (vim, htop, tmux, claude, codex) captured from the Node worker; the e2e proof
covers a shell prompt and a printed line, nothing more.

## 6. Chat and timeline

- The timeline widget is a `.growth()` stack inside a `.scroll()` viewport, virtualized by
  row, which is Rune's documented pattern for long lists.
- Streaming text uses Rune's growth reveal and text flights instead of the JS paced-reveal
  timer: the daemon still coalesces deltas over the same window, so the wire behaviour is
  unchanged, and the smoothness becomes a render-layer concern.
- Expand/collapse in the timeline uses presence transitions with a hold contract equivalent to
  the current one.
- Markdown: `rune-kit`'s `markdown` feature, plus `rune-mermaid` for diagrams and the
  `math` feature. Code blocks use `rune-highlights` (80 languages) and the diff view is a
  first-class kit component.

## 7. Screens and routes

The route tree is reproduced as a typed enum with the same segments and the same startup
restore semantics:

```text
/                                  host list
/h/:serverId                       host home
/h/:serverId/workspace/:workspaceId
/h/:serverId/agent/:agentId
/h/:serverId/terminal/:terminalId
/h/:serverId/settings/:section
/h/:serverId/schedules
/h/:serverId/usage
```

Each screen from `guidelines/18-app-feature-surfaces.md` gets a module. The sidebar, panes,
sheets, command palette, keyboard shortcut table, menus, and drag-reorder are rebuilt as
generic `paseo-ui-kit` primitives so the screens stay declarative.

## 8. Native capabilities that need explicit work

| Capability | Today | Rune plan |
| --- | --- | --- |
| Audio capture (voice) | `expo-two-way-audio` Kotlin/Swift | `rune-media` recording; VAD/ASR stays in the daemon |
| Push notifications | Expo push + daemon push tokens | `rune-notify` on desktop; mobile keeps Expo |
| Native text selection | custom RN module | Rune selection is built in |
| Enriched markdown renderer | 269 Kotlin + 149 Swift files | `rune-kit` markdown + `rune-edit` |
| In-app browser | Electron `<webview>` | Phase 2: Rune web host or system browser handoff |
| System tray / menus / shortcuts | Electron | `rune` tray, native menu, global shortcuts |
| File drag and drop | Electron | `rune` drag/drop and drag-out |

## 9. Headless QA

Rune's tooling replaces the Electron capture harness:

```sh
rune dev                       # hot reload loop
paseo-ui --snap out.png --tree out.json --script scenario.json
```

Every screen becomes a golden PNG plus an element-tree snapshot committed to the repo. The
agent loop is: change code, render, diff, inspect the tree. This is the reason the UI port is
scoped in weeks rather than quarters, and it is also why Rune was chosen over every
alternative above.

## 10. Sequencing and exit criteria

1. Shell + theme + navigation + one real screen (host list) against a live daemon.
2. Timeline and composer; a full agent conversation is readable and sendable.
3. Terminal widget with parity fixtures. The widget shipped (3.2); the captured-session parity
   corpus remains open.
4. Panes: files, diff and git shipped (3.3); review comments and in-diff commenting remain.
5. Command palette, shortcuts, menus, sheets.
6. Settings, schedules, usage, onboarding.
7. Web build, then iPad, then iPhone.

Exit for the UI phase: every workflow in `18-app-feature-surfaces.md` completes on Windows,
macOS, and web with headless goldens green, and a phone user on the Expo client sees no
behavioural difference.
