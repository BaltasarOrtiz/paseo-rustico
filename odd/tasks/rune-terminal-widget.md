# Rune terminal pane over the local daemon PTY

Objective: Deliver an in-app terminal in the native Rune UI (`crates/paseo-ui`) that attaches to the local daemon's PTY terminals, parses the ANSI stream, renders it as a fixed-cell grid, forwards keystrokes and owns resize, replay and scrollback.
Branch: rust-rewrite. Delivery: one conventional commit per work unit, local only; no push, PR or merge without explicit user word.
Test runner: `C:\Users\Baltasar\.cargo\bin\cargo.exe test --workspace --no-fail-fast` and `C:\Users\Baltasar\.cargo\bin\cargo.exe test --manifest-path crates/paseo-ui/Cargo.toml` (plus `fmt --check`, `clippy --all-targets`, and the headless `paseo-ui.exe --snap/--tree/--script` probe).

## Specs

S1. Scope, quoted verbatim from the handoff brief and the scope question:

    Phase definition (handoff, section 3.2, verbatim):

    "**Fase recomendada: terminal widget en Rune.** El daemon YA sirve terminales; la UI tiene cero
    código de terminal. Evidencia: `crates/paseo-daemon/src/terminal/{manager,session,activity}.rs` (PTY in-daemon
    con `portable_pty`, decisión deliberada documentada en `guidelines/08-terminal.md` §13), `paseo_proto::terminal`
    (`Create/Subscribe/Input/Resize/Capture/Kill/Rename/List/Restore`, `TerminalStreamExit`, `TerminalsChanged`) y
    `paseo_proto::binary::TerminalFrame`, despacho en `crates/paseo-daemon/src/ws.rs:629,1095,1800` y capability
    `terminal_chunked_replay` (`ws.rs:196-200`). Contrato de render en `guidelines/08-terminal.md` §7 y §9,
    `docs/terminal-rendering.md`, `docs/terminal-worker.md`; componente upstream en `packages/app`.
    Es una fase entera, no un ítem: grid propio, mapping de teclas→escapes, replay/restore, capture, resize como
    interacción y no layout, y presupuesto de performance."

    Scope question answer (verbatim): "Terminal widget en Rune (recomendado)"

S2. Daemon terminal wire contract the pane must consume, with evidence:
    - Envelope: every protocol payload travels as `{"type":"session","message":{...}}`; `hello` goes bare
      (`crates/paseo-proto/src/envelope.rs:14-51`). Output bytes never travel as JSON
      (`crates/paseo-proto/src/terminal.rs:1-6`).
    - Capability `terminal_chunked_replay` selects chunked replay; without it the daemon sends one legacy
      `0x05` Restore (`crates/paseo-daemon/src/ws.rs:195-206,698-701`). `crates/paseo-ui/src/data/client.rs:504-546`
      currently advertises only `owned_subscriptions`, `timeline_notifications`, `provider_subagents`,
      `projected_subagent_timeline`.
    - `subscribe_terminal_request` returns `{terminalId, slot:u8, subscriptionId?, error}` and the slot is the only
      address in binary frames (`crates/paseo-proto/src/terminal.rs:296-350`, `crates/paseo-daemon/src/ws.rs:617-620`).
      Without a subscription the daemon emits zero output frames (`ws.rs:742-755`).
    - Replay: `0x06` JSON metadata `{rows,cols,retainedHistoryLines}`, then `0x07` chunks of exactly 64 KiB, then
      `0x08` empty (`crates/paseo-daemon/src/ws.rs:702-718`, `crates/paseo-proto/src/binary.rs:18-38`). This daemon
      hardcodes `retainedHistoryLines: 0` and replays only the current screen for every restore mode except `live`
      (`ws.rs:684-719`), and never emits `0x04` Snapshot (`binary.rs:116-174`).
    - No sequence numbers exist for terminals; ordering is per-socket and recovery after `Lagged` is a directory
      resync plus a fresh `visible-snapshot` per attached stream (`crates/paseo-daemon/src/ws.rs:762-765,795-822`).
    - `terminal_stream_exit` always omits `error` for a normal PTY exit, and the terminal also disappears from
      `terminals_changed` (`crates/paseo-daemon/src/ws.rs:756-793`). `terminals_changed` is both the subscribe reply
      and every later push, and its payload replaces the whole cache (`crates/paseo-proto/src/terminal.rs:170-199`).
    - Resize ownership: `intent:"claim"` (the default) takes viewport ownership, `intent:"update"` applies only while
      this socket owns it (`crates/paseo-daemon/src/ws.rs:670-682`). Passive rendering must never claim
      (`guidelines/08-terminal.md:145-149`).
    - Current gap: the client drops every binary frame (`crates/paseo-ui/src/data/client.rs:801`).

S3. Emulator and screen model:
    - Parse with `vt100 = "0.18"`, the same crate and version the daemon uses for its own screen
      (`crates/paseo-daemon/Cargo.toml:17`, `crates/paseo-daemon/src/terminal/session.rs:86-94`). Writing a second VT
      parser would diverge from the daemon's interpretation of the same bytes; the phase reuses `vt100` and records
      that choice as the divergence register entry 1.
    - The pane owns exactly one `vt100::Parser` per attached terminal with `SCROLLBACK_ROWS = 10_000` to match the
      daemon's retention (`crates/paseo-daemon/src/terminal/session.rs:11-12`). On every replay begin the parser is
      reset before the snapshot bytes are fed, because the daemon reports `retainedHistoryLines: 0`
      (`crates/paseo-daemon/src/ws.rs:706`).
    - Bytes may split a multibyte character across chunks: decoding is a streaming UTF-8 decoder, never
      `from_utf8` per chunk, and chunks are fed in order to the parser without being concatenated by the transport
      (`docs/terminal-performance.md:22`).
    - Screen reads expose a window of `rows` rows starting at an app-owned scrollback offset clamped to
      `[oldest, bottom]`; every cell reports contents plus bold, italic, underline, inverse, fg and bg.
    - No lifetime byte log and no second cell grid beyond the parser's screen
      (`guidelines/08-terminal.md:32-33`).

S4. Render contract with Rune's grid primitive:
    - One `rune::grid(cols, cell_w, cell_h, rows)` element per visible screen, never one element per row or cell;
      `grid` is Rune's purpose-built terminal primitive (`crates/rune/src/el/grid.rs:1-10,162-171` in the pinned
      checkout `C:\Users\Baltasar\.cargo\git\checkouts\rune-c9b805e9ed8a3730\4f64f82`).
    - Row model: `GridRow::new` plus byte-range `Span`s for fg/weight/underline, `GridRow::fill` for backgrounds and
      selection, `GridRow::cell` for double-width cells, `GridRow::shape` for the cursor and for shapes the spans
      cannot express (`el/grid.rs:70-106`). Rows are `Rc<GridRow>` and reused unchanged so a row shapes once
      (`el/grid.rs:25-26`, `runtime/paint/grid.rs:143-166`).
    - The grid stays viewport-fixed and scrolling re-emits the visible row window, because moving a grid invalidates
      every row cache (`runtime/paint/grid.rs:61-66`, `runtime/paint/shift.rs:134-140`).
    - Cursor: a fill on the cursor cell plus an inverted span, or a `GridRow::shape` rect for a translucent cursor;
      `El::grid_caret` is accessibility-only and draws nothing (`el/grid.rs:173-183`). Blink uses `Tx::wake_after`
      (`el/tx.rs:246`).
    - Cell metrics: `cell_w` from `rune::text::advance("M", mono)` and `cell_h` from the mono line height
      (`rune-text/src/measure.rs:532-536`, `rune-core/src/tok.rs:99-133`), with OpenMono as the mono family
      (`crates/paseo-ui/src/fonts.rs:5-12`) so bold uses the real Bold face.
    - Colors: the opencode theme has no ANSI palette (`themes/opencode/src/lib.rs:134-233` exposes only `Palette`),
      so the pane defines the 16 ANSI colors plus the 256-color cube in `ui/terminal_palette.rs`, derived from
      `Kit.c` tokens where they map cleanly and recorded as divergence register entry 2.
    - Hosted inside the existing main pane (`crates/paseo-ui/src/ui/shell.rs:263-289`) with
      `rune_kit::SplitPane` alongside the timeline (`crates/rune-kit/src/shell/split_pane.rs:178-206`).

S5. Input contract:
    - Keystrokes are encoded to bytes by the pane, not by a browser: printable text as UTF-8, Ctrl+letter as
      `0x01..0x1a`, Alt as an ESC prefix, Enter `\r`, Backspace `0x7f`, Tab `\t`, Escape `0x1b`.
    - Navigation keys switch between normal and application cursor mode (`CSI A` vs `ESC O A`) according to the
      parser's DECCKM state, and F1-F12 plus Insert/Delete/Home/End/PageUp/PageDown emit their standard sequences.
    - Paste wraps in bracketed-paste guards `ESC[200~ ... ESC[201~` only when the parser reports bracketed paste
      enabled, and sanitizes embedded `ESC[201~` (`H:\GitHub Projects\paseo-upstream-client\packages\app\src\terminal\runtime\terminal-paste.ts:19-29`).
    - Input travels as `terminal_input` JSON `{type:"input",data}` (`crates/paseo-proto/src/terminal.rs:361-403`);
      binary `0x02` is an equivalent path and is not used in this phase.
    - Kitty keyboard protocol, mouse reporting and IME composition are out of scope and recorded as divergence
      register entry 3.

S6. Lifecycle and resize:
    - Terminals are listed and watched per workspace with `subscribe_terminals_request`; `terminals_changed`
      replaces the cached list (`crates/paseo-proto/src/terminal.rs:142-199`).
    - Selecting a terminal sends `subscribe_terminal_request` with `restore: {mode:"visible-snapshot", size}` and the
      size measured from layout, so the daemon replays at the grid the pane will actually render
      (`crates/paseo-daemon/src/ws.rs:592-604`, `docs/terminal-rendering.md:15`). Deselecting or losing workspace focus
      sends `unsubscribe_terminal_request`.
    - Create, kill and rename use their request/response pairs; `create_terminal_response` always carries both
      `terminal` and `error` with one null (`crates/paseo-proto/src/terminal.rs:236-248`). Refusal strings are shown
      verbatim to the user.
    - Resize is interaction, not layout: measure on layout change, debounce 100 ms
      (`H:\GitHub Projects\paseo-upstream-client\packages\app\src\components\terminal-resize-debouncer.ts:8-46`), and send
      `intent:"claim"` only when the pane is focused or the user interacts; otherwise `intent:"update"`.
    - Exit closes the stream, clears the pane's parser and shows a "Terminal exited" state without retrying.

S7. Performance budget:
    - Output is batched in the UI because the daemon has no coalescer: it broadcasts every 8 KiB read immediately
      (`crates/paseo-daemon/src/terminal/session.rs:530-543`) while the documented contract assumes at most one frame
      per 5 ms per terminal (`docs/terminal-performance.md:10,24-25`). The pane drains a bounded byte budget per
      poll and feeds the parser once, never once per frame.
    - Unchanged rows reuse their `Rc<GridRow>` and the grid is never moved; the authors' measured cost at 200x60 is
      2.46 ms for a full redraw and 0.40 ms for one changed row (`CHANGELOG.md:3213` in the pinned checkout).
    - A headless probe measures and records the rendered frame cost; a regression that rebuilds every row per frame
      is a defect, not a tuning item.

S8. Out of scope:
    - Selection and copy, mouse reporting, links, find, IME and kitty keyboard protocol.
    - Tab management beyond one active terminal per workspace, splits of multiple terminals, and terminal restore
      after a daemon restart (the daemon keeps PTYs in process, `crates/paseo-daemon/src/terminal/mod.rs:1-12`).
    - Files/diff/git panes, command palette, settings, schedules, usage screens, `paseo-ui-kit` and a Paseo token
      table; the shell keeps using `rune-theme-opencode` directly (`guidelines/31-rune-ui-plan.md` section 3.1).
    - Any TLS, any provider HTTP call, any real `claude`/`codex` process in tests or probes.

S9. Architecture and build rules:
    - Production dependencies of `crates/paseo-ui` stay `paseo-proto` + `paseo-store`; `paseo-daemon` remains a
      `[dev-dependencies]` entry for loopback and e2e tests (`crates/paseo-ui/Cargo.toml`). The only new production
      dependency is `vt100 = "0.18"`.
    - No TLS crate, no `serial2` bump, `#![forbid(unsafe_code)]`, `clippy::pedantic` clean with `too_many_lines = 100`
      applying to tests too, and `cargo fmt --check` enforced in both the root workspace and `crates/paseo-ui`.
    - Commits are conventional, with explicit paths, via `git -c core.safecrlf=false commit`; `.gitignore` is never
      staged and `git add .`/`git add -u` are never used.

S10. Tests (RED-first) and verification:
    - Every unit writes a failing test first, observes RED for the right reason, then implements.
    - Pure units (parser window, color map, key encoding, replay assembly, chunked UTF-8) are unit-tested with no
      socket and no window.
    - Wire units use the loopback daemon already exercised by `crates/paseo-ui/tests/daemon_client.rs`.
    - The end-to-end proof starts an in-process `paseo-daemon`, creates a PTY terminal running a harmless local
      command, drives the real client, the real `AppState` and the real Rune runtime headless, asserts the grid rows
      in the element tree, and renders a valid PNG before deleting it.
    - The binary probe runs the compiled `paseo-ui.exe` with a deterministic terminal scene through `--scene`,
      `--snap` and `--tree`.
    - Never `claude`, never `codex`: only the in-process daemon and local OS commands.

S11. Deliberate divergences, filled with evidence as each unit lands (never silently):
     1. The emulator reuses `vt100 0.18` instead of a hand-written VT parser, matching the daemon's own screen
        implementation.
     2. The 16 ANSI colors and the 256-color cube are defined in `ui/terminal_palette.rs` because the opencode theme
        ships no ANSI palette.
     3. Kitty keyboard protocol, mouse reporting, IME, selection and copy are deferred.
     4. Rune's grid clips each row's text, while upstream requires overhanging marks to bleed into neighbouring rows
        (`docs/terminal-rendering.md:29-35` vs `runtime/paint/grid.rs:104-115`); wide clusters render at the column's
        left edge without centring or scale-to-fit.
     5. The daemon replays only the visible screen, so the pane cannot show daemon-side scrollback; its own
        scrollback starts empty after every reattach.
     6. `RowModel` carries no width flag, so `GridRow::cell` is never used: a wide glyph stays in the row text
        and lands on its column only while its advance is exactly two cells, although the fills still cover both
        columns.
     7. A session scrolled back does not auto-follow new output; the offset stays until the user returns to the
        bottom, which the pane offers as an explicit control.
     8. The viewport size comes from `El::on_layout_tx` and is applied by `poll`, so the first resize claim can
        lag one frame behind layout.
     9. Create, kill, rename and capture exist on the command surface and are tested, but only create has a UI
        affordance: the Terminal button creates a shell when the directory is empty. There is no kill, rename or
        capture control in this phase.
    10. After a reconnect the socket's attachments are dropped and the pane keeps the parsed screen; nothing
        re-attaches automatically, so the user must close and reopen the pane.
    11. Ctrl and Shift are dropped for navigation keys: Ctrl+PageUp pages the local scrollback instead of reaching
        the program, and Shift+arrows lose their modifier. Only Alt is encoded as an ESC prefix.
    12. The 8 MiB pending cap drops bytes from the front, which can cut a UTF-8 character or an escape sequence;
        the parser recovers but the dropped bytes are gone.
    13. S7's frame-cost evidence is Rune's own report from the `--scene terminal` probe (first frame 73 ms, 0 frames
        over budget at 60 fps), not a dedicated benchmark; `TerminalScreen::generation` exists but the renderer
        re-projects every row every frame and relies on `Rc` reuse to skip re-shaping.

S12. Closure:
    - Full verification across the root workspace (`fmt`, `clippy --workspace --all-targets`, `test --workspace
      --no-fail-fast`) and `crates/paseo-ui` (`fmt`, `clippy --all-targets`, `test`, `build`), plus the binary
      headless probe.
    - Independent read-only review of the complete diff, one bounded correction batch, one scoped recheck.
    - Docs update in `guidelines/31-rune-ui-plan.md` and this ledger's Log.
    - High-risk items expected to fire: (3) contracts others consume (daemon WS terminal wire), (4) concurrency
      (background WS task, binary frame demux, batching), (5) delivery/environment (new production dependency
      `vt100`, PTY spawning in tests).

## Tasks

T1. Terminal screen model: `vt100` parser wrapper, scrollback window, dirty-row tracking, streaming UTF-8. S3, S9, S10. Route: inline. Status: done (`f4a1e639b`).
    Files: `crates/paseo-ui/src/terminal/mod.rs`, `crates/paseo-ui/src/terminal/screen.rs`, `crates/paseo-ui/src/terminal/screen/tests.rs`, `crates/paseo-ui/src/lib.rs`, `crates/paseo-ui/Cargo.toml`.

T2. ANSI palette and cell-to-row projection: 16 ANSI colors, 256-color cube, attribute folding (bold, italic, underline, inverse), wide cells. S4, S11, S10. Route: inline. Status: done (`9c2e965fc`).
    Files: `crates/paseo-ui/src/ui/terminal_palette.rs`, `crates/paseo-ui/src/terminal/project.rs`, `crates/paseo-ui/src/terminal/project/tests.rs`, `crates/paseo-ui/src/ui/mod.rs`.

T3. Key and paste encoding: printable, control, Alt, navigation with DECCKM, F1-F12, bracketed paste with sanitization. S5, S11, S10. Route: inline. Status: done (`88bb41d04`).
    Files: `crates/paseo-ui/src/terminal/keys.rs`, `crates/paseo-ui/src/terminal/keys/tests.rs`.

T4. Wire layer: capability negotiation, terminal commands and events, binary frame demux by opcode and slot, replay assembly, legacy restore expansion, lag resync. S2, S6, S9, S10. Route: delegated. Status: done (`3f28854f1`).
    Files: `crates/paseo-ui/src/data/client.rs`, `crates/paseo-ui/src/data/terminal.rs`, `crates/paseo-ui/tests/daemon_client.rs`.

T5. Terminal domain state: terminal directory per workspace, attach/detach on selection, create/kill/rename results, exit and attention, scrollback offset, resize claim state. S6, S7, S10. Route: inline. Status: done (`841c968ec`).
    Files: `crates/paseo-ui/src/terminal/state.rs`, `crates/paseo-ui/src/terminal/state/tests.rs`, `crates/paseo-ui/src/state.rs`.

T6. Terminal pane view: grid rendering, focus and key handling, scrollbar and scroll offset, header with title and lifecycle, empty and exited states, split into the main pane, deterministic scene. S4, S5, S7, S8, S10. Route: delegated. Status: done (`d6a250159`).
    Files: `crates/paseo-ui/src/ui/terminal.rs`, `crates/paseo-ui/src/ui/terminal/tests.rs`, `crates/paseo-ui/src/ui/shell.rs`, `crates/paseo-ui/src/ui/app.rs`, `crates/paseo-ui/src/ui/mod.rs`.

T7. End-to-end headless proof and binary probe: in-process daemon with a real PTY command, real client and Rune runtime, grid assertions and PNG, plus the `--scene terminal` probe. S10, S12. Route: delegated. Status: done (`c14ac8f6e`).
    Files: `crates/paseo-ui/tests/e2e_terminal.rs`, `crates/paseo-ui/Cargo.toml`, `crates/paseo-ui/src/ui/app.rs`.

T8. Closure: full verification, probe, independent review, bounded correction, docs and ledger record. S1, S8, S9, S11, S12. Route: inline. Status: done (`3919ca8be`).
    Files: `odd/tasks/rune-terminal-widget.md`, `guidelines/31-rune-ui-plan.md`.

## Log

L1 (user request, verbatim; indented so the linter does not read its lines as log entries):

    # Handoff — Paseo native UI (Rune), fase siguiente (terminal widget / advisories / panes)

    Sos el orquestador de la fase siguiente. Respondé en español rioplatense (voseo), corto, una pregunta por
    vez, y esperá. Todo artefacto que escribas (código, comentarios, commits, docs, feature documents, prompts de
    subagentes) va en inglés.

    ## 0. Obligatorio antes de tocar nada: cargar la skill feature-ledger

    Cargá la skill `aperture:feature-ledger`. Si no resuelve: `aperture_get_skill({ name: "feature-ledger" })`,
    después `read_mcp_resource` sobre `skill://personal/feature-ledger/SKILL.md` y sus `references/{protocol,
    ledger-format,commits,closure}.md` + `assets/ledger-template.md`. Bajá `scripts/ledger-check.mjs` a
    `C:\Users\Baltasar\AppData\Local\Temp\opencode\ledger\ledger-check.mjs` y corré
    `node ledger-check.mjs <archivo> --strict` después de CADA edición del ledger; tiene que decir `OK`.

    Reglas duras: read-only hasta que el alcance esté autorizado; L1 del ledger es el pedido del usuario
    **verbatim**; toda afirmación sobre el upstream lleva `path:line`; RED observado antes del GREEN; una unidad =
    un commit convencional con código, tests y docs; divergencia registrada en el momento; nunca anuncies una
    capacidad que no funciona; nada de push, PR ni merge sin palabra explícita.

    ## 1. Estado del repositorio (verificá, no confíes)

    - Repo `H:\GitHub Projects\paseo-rustico`, branch `rust-rewrite`, HEAD **`a39c06e80`**.
    - `git status --short` → sólo ` M .gitignore` (preexistente, `.atl/`): **nunca lo stages**. Nada pusheado, sin PR.
    - Baseline observado hoy: `cargo fmt --all --check` limpio (exit 0); `cargo clippy --workspace --all-targets`
      **0 warnings**; `cargo test --workspace --no-fail-fast` **1196 passed / 0 failed / 0 ignored** (60 suites).
    - `paseo-ui` está **excluido** del workspace raíz (`Cargo.toml:11-12`): `cargo test --workspace` NO lo cubre.
      Corré sus comandos dentro de `crates\paseo-ui` (usa `target/paseo-ui` vía `.cargo/config.toml`).
    - `cargo`/`rustfmt` no están en PATH: usá `C:\Users\Baltasar\.cargo\bin\cargo.exe` y `...\rustfmt.exe`.
      Toolchain: `rustc 1.100.1-x86_64-pc-windows-gnu` con MinGW-w64 en PATH; GPU headless DX12 (GTX 1070).
    - Crates: `paseo-model`, `paseo-proto`, `paseo-store`, `paseo-daemon`, `paseo-cli`, más `paseo-ui`
      (standalone, Rune rev pinneada `4f64f825d`).
    - Commits del rango `ba5871680..HEAD` → **14**; de la fase de UI `c6544a8ba..HEAD` → **13**.
    - Engram: `mem_current_project`, `mem_context(project: "paseo-rustico")`; leé **#4840** (cierre de la fase),
      **#4841** (session summary) y **#4834** (decisión Rune + OpenMono).
    - Referencia upstream (sólo lectura): `H:\GitHub Projects\paseo-upstream-client`; `packages/protocol/src/messages.ts`
      manda en el wire; el cliente vive en `packages/app`.
    - PowerShell 5.1: `;` en vez de `&&`, nunca `>` para escribir archivos (UTF-16). Commits con
      `git -c core.safecrlf=false commit`, paths explícitos, nunca `git add -u` ni `git add .`.

    ## 2. Qué se entregó en la fase Rune UI (no lo re-descubras)

    Ledger cerrado: `odd/tasks/rune-ui-vertical-slice.md`. Leé `## Specs` S1-S12, `## Tasks` T1-T7, `## Log`
    L1-L10 y sobre todo **S11 (divergencias)**. Docs actualizadas: `guidelines/31-rune-ui-plan.md` §3.1
    (estructura real de `crates/paseo-ui`) y §10 (sequencing).

    - `376a6a530` scaffold `crates/paseo-ui` + OpenMono v1.001 (SIL OFL) + Inter; sin `embedded-fonts`, sin TLS.
    - `94ccdb160` discovery local (`paseo.pid` → `PASEO_LISTEN` → `config.json` → `127.0.0.1:6767`, sólo `ws://`)
      y `ClientHandle` (tokio-tungstenite, hello + capabilities, suscripciones, RPCs, backoff).
    - `52f899dd1` reducer puro de timeline proyectado (tail/head, tool upsert, seq catch-up, replacement).
    - `8a53c9d51` tema opencode + status dots Paseo + split shell con sidebar de proyectos/workspaces/agentes.
    - `f91e2f84f` timeline en vivo (markdown, tools, todos, compactación, head streaming, Load older, banner de
      permisos) + composer (TextArea, Send/Stop) + puente `AppState`↔Rune (`setup`/`poll`, `--scene`, `--daemon`).
    - `801bd0adc` e2e headless: daemon in-process + provider falso (`[[bin]] fake-claude`, nunca `claude`/`codex`) +
      cliente real + Rune + PNG offscreen.
    - `8b9776389`, `c129e9872`, `058691e21` correcciones (abajo); `a39c06e80` cierre docs+ledger.

    Verificación de cierre observada: `paseo-ui` **64 tests** (59 unit + 4 loopback + 1 e2e), fmt limpio,
    clippy 0, build limpio; raíz 1196/0/0; probe real
    `paseo-ui.exe --scene demo --script [] --snap shell.png --tree tree.json --size 1120x720` → exit 0,
    153 layout nodes, 554 glyphs, PNG 156.874 B, árbol 165.493 B; `Cargo.lock` sin TLS (`NO_TLS`).

    Review independiente de `ba5871680..HEAD`: **FAIL** con 3 blockers reales, corregidos en UN batch acotado:
    (1) ids `ui-<contador>` chocaban con los recibos one-shot del daemon (`agent:messageId`) y perdían el primer
    prompt tras reiniciar → ahora pasa por `AppState::submit_draft` (uuid, `pending_drafts`, `Interrupt`);
    (2) `status == "error"` contaba como `Failed`, upstream sólo falla con error no leído;
    (3) faltaba `max_w(820.0)` centrado en timeline y composer. Además: prompt duplicado tras el echo (los
    `agent_stream` no traen `clientMessageId`), banner de permisos que reemplazaba la timeline, badge de estado del
    tool y `reasoning_open` desconectado.

    ## 3. Huecos que arrastrás

    **3.1 Advisories diferidas** (ledger S11 #10-#15, cada una con su repro):
    - `AppState::last_error` (TLS/discovery/RPC no matcheado) no se muestra en ningún banner.
    - Las filas no muestran branch (sólo directorio/provider·lifecycle).
    - Primer connect puede emitir `SetTimelineSubscription` + `FetchTimeline` duplicados.
    - El thread Tokio del WS nunca manda `Disconnect`; vive hasta salir del proceso.
    - Enviar mid-stream flushea el head y puede partir una respuesta en dos filas.
    - El fallback de reconciliación por texto es FIFO; un echo perdido + prompt idéntico repetido puede cruzar filas.

    **3.2 Fase recomendada: terminal widget en Rune.** El daemon YA sirve terminales; la UI tiene cero código de
    terminal. Evidencia: `crates/paseo-daemon/src/terminal/{manager,session,activity}.rs` (PTY in-daemon con
    `portable_pty`, decisión deliberada documentada en `guidelines/08-terminal.md` §13), `paseo_proto::terminal`
    (`Create/Subscribe/Input/Resize/Capture/Kill/Rename/List/Restore`, `TerminalStreamExit`, `TerminalsChanged`) y
    `paseo_proto::binary::TerminalFrame`, despacho en `crates/paseo-daemon/src/ws.rs:629,1095,1800` y capability
    `terminal_chunked_replay` (`ws.rs:196-200`). Contrato de render en `guidelines/08-terminal.md` §7 y §9,
    `docs/terminal-rendering.md`, `docs/terminal-worker.md`; componente upstream en `packages/app`.
    Es una fase entera, no un ítem: grid propio, mapping de teclas→escapes, replay/restore, capture, resize como
    interacción y no layout, y presupuesto de performance.

    **3.3 Fases posteriores** (no las arranques sin autorización): panes de files/diff/git (el daemon ya tiene
    `files.rs`, `explorer.rs`, `git.rs`, `modern_diff.rs`), command palette, rutas tipadas, settings/schedules/usage.
    Sigue sin existir `paseo-ui-kit` ni la tabla de tokens Paseo (ver `guidelines/31` §3.1); hoy se usa
    `rune-theme-opencode` directo.

    ## 4. Delegación

    Wave 0 read-only con explorers en paralelo, uno por pregunta (frames de terminal y restore/replay; componente
    de terminal upstream y sus gestos; primitivas de Rune para pintar una grilla de celdas con atributos;
    contrato de performance/backpressure). Recién después, UNA pregunta de alcance y esperá.
    Writers con `## Allowed edit surfaces` exactas, nunca `git add .`; todo artefacto en inglés; review
    independiente read-only al cierre del diff completo, un batch acotado de corrección y recheck acotado.
    Nunca corras `claude` ni `codex` reales en tests/probes; usá daemon in-process + provider falso. Nada de TLS.

    ## 5. Primer paso

    Leé el ledger y las secciones citadas, corré el baseline (`fmt`, `clippy --workspace --all-targets`,
    `test --workspace --no-fail-fast`, y los tres comandos de `paseo-ui`), y hacé UNA sola pregunta de alcance:
    ¿autorizo la fase del terminal widget en Rune (recomendada), o preferís primero el cleanup de los advisories
    S11 #10-#15, o los panes de files/diff/git?

L2 (baseline, verified not trusted): HEAD `a39c06e80`, `git status --short` shows only ` M .gitignore` (pre-existing, never staged). `cargo fmt --all --check` exit 0; `cargo clippy --workspace --all-targets` exit 0 with 0 warnings; `cargo test --workspace --no-fail-fast` exit 0 with no failing suite. In `crates/paseo-ui`: `fmt --check` exit 0, `clippy --all-targets` exit 0 with 0 warnings (only the known duplicate-target manifest warning recorded as S11 #16 of the previous ledger), `test --no-fail-fast` 64 passed / 0 failed (59 unit + 4 loopback + 1 e2e), `build` exit 0.

L3 (exploration, read-only; four parallel explorers, full reports under `%TEMP%\opencode\wave0`):
    - Wire: the slot is a `u8` per socket, lowest free, and the only address in binary frames (`crates/paseo-daemon/src/ws.rs:617-620`); output requires an explicit subscription (`ws.rs:742-755`); chunked replay is `0x06` + 64 KiB `0x07` chunks + `0x08` (`ws.rs:702-718`); `visible-snapshot` and `full-snapshot` are identical and `retainedHistoryLines` is hardcoded 0 (`ws.rs:684-719`); there are no sequence numbers; lag recovery is a full resync (`ws.rs:795-822`); `0x04` is never emitted.
    - Current client gap: `Message::Binary(_)` is discarded in `handle_ws_message` (`crates/paseo-ui/src/data/client.rs:801`), and `build_hello` advertises no terminal capability (`client.rs:504-546`).
    - Upstream UI: one pane, two renderers (xterm.js DOM island and a headless-xterm native grid); attach sends a claim-size resize first and then subscribes with `visible-snapshot`; resize is debounced 100 ms with OR-accumulated claim flags; input is queued up to 512 entries while attaching; a tab switch keeps the stream and workspace blur detaches.
    - Rune: `rune::grid` exists at the pinned rev and renders a whole screen as one element with per-run fills, pinned wide cells and a vector overlay (`crates/rune/src/el/grid.rs:1-10,70-106,162-183`); measured 200x60 cost 62.5 ms -> 2.46 ms for a full redraw; moving the grid invalidates every row cache; there is no selection/copy and no per-cell hit testing, and rows clip their own text.
    - Performance: the documented 5 ms coalescer (`docs/terminal-performance.md:10,24-25`) does not exist in the daemon; each 8 KiB read is broadcast immediately (`crates/paseo-daemon/src/terminal/session.rs:530-543`), so batching must live in the UI.

L4 (scope authorized): the user chose the terminal widget phase ("Terminal widget en Rune (recomendado)"). Ledger opened before the first source write.

L5 (T1 done `f4a1e639b`): added `vt100 = "0.18"` and `terminal::screen::TerminalScreen` around the daemon's own parser: ordered byte feeding that survives UTF-8 and escape sequences split across chunks, replay reset, clamped scrollback window over 10 000 retained rows, generation counter, and the DECCKM/bracketed-paste/cursor-visibility/alternate-screen modes the input and render layers need. RED observed: 0 passed / 11 failed against stubs. GREEN observed: 11 passed / 0 failed; crate `fmt --check` clean, `clippy --all-targets` 0 warnings, `test --no-fail-fast` 70 passed (59 unit before the unit + 11 new).

L6 (T2 done `9c2e965fc`): added `ui::terminal_palette` (16 ANSI colours for both themes, exact xterm 6x6x6 cube and 24 greys, theme-supplied defaults) and `terminal::project` (row text padded to one entry per non-continuation column, merged foreground spans carrying bold/italic/underline, merged background fill runs, inverse folded by swapping fg and bg, double-width cells covering two columns). RED observed: 0 passed / 11 failed after strengthening three assertions that had passed vacuously against all-transparent stubs. GREEN observed: 8 projection + 4 palette tests passed; full crate 82 passed; `clippy --all-targets` 0 warnings.

L7 (T3 done `88bb41d04`): added `terminal::keys` with `InputModes`, `Modifiers`, `KeyPress` and pure encoders: UTF-8 characters, control letters and the control punctuation set, Alt as an ESC prefix (including on special keys), Enter/Backspace/Tab/BackTab/Escape, arrows and Home/End switching between `CSI` and `SS3` on DECCKM, Insert/Delete/PageUp/PageDown, F1-F12, and paste that normalizes newlines, strips an embedded `ESC[201~` and wraps only when bracketed paste is enabled. RED observed: 0 passed / 10 failed against stubs. GREEN observed: 10 passed / 0 failed; `fmt` clean; `clippy --all-targets` 0 warnings.
L8 (T4 done `3f28854f1`, delegated writer): added `data::terminal` with `decode_frame` over the `[opcode][slot][payload]` layout (0x01 Output, 0x05 Restore, 0x06 ReplayBegin JSON, 0x07 ReplayData, 0x08 ReplayEnd, every other family rejected), `ReplayStep` and one `TerminalEvent` stream; the client now advertises `terminal_chunked_replay`, demuxes binary frames through a slot map, expands a legacy restore into begin/data/end, and exposes subscribe/list/create/attach/detach/input/resize/kill/rename/capture as commands with per-request contexts so a response or an unmatched `RpcError` names its terminal. RED observed by the writer: 92 passed / 12 failed against stubs. GREEN observed: 112 library tests, 4 loopback, 1 e2e, 0 failed; parent spot check re-ran the full crate suite.

L9 (correction, `73cc86b2d`): the T3 entry claimed `clippy --all-targets` reported 0 warnings; it did not. `src/terminal/keys.rs` produced eight pedantic warnings (`struct_excessive_bools` on `Modifiers`, `similar_names` on the `mods`/`modes` bindings, `doc_markdown`) that a narrow log filter hid. Fixed by renaming the bindings, justifying the four independent modifier flags and correcting the module docs. The Ledger keeps the wrong claim above so the miss stays visible.

L10 (T5 done `841c968ec`): added `terminal::state` with `TerminalState`: directory slices keyed by workspace scope, sessions with their own parser and desired size, output buffered per terminal and flushed under a per-poll budget (256 KiB default, 8 MiB hard cap), replay begin resetting the parser and replay end restoring the layout size, legacy restore keeping the current geometry, vanished terminals retired, rename titles applied only on confirmation, attention recorded, and select/detach/create/kill/rename/input/resize/scroll returning `ClientCommand`s. `AppState` gained the `terminal` field and routes `DaemonEvent::Terminal` into it. RED observed: 0 passed / 13 failed against the stub module. GREEN observed: 13 passed; full crate 125 library + 4 loopback + 1 e2e passed; `clippy --all-targets` 0 warnings. `AppState` lost its `Clone` derive because a live terminal parser is not cheaply cloneable and nothing in the crate cloned it.

L11 (T6 done `d6a250159`, delegated writer): added `ui::terminal` with `TerminalPane` (row `Rc<GridRow>` cache keyed by the projected `RowModel` plus the cursor row, cell metrics from `advance("M", mono)` and the mono line height, viewport size recorded from `El::on_layout_tx`) and the pane itself: one `rune::grid` for the screen, header with title and lifecycle, empty and exited states, keyboard and paste translated from `rune::KeyEvent` through `terminal::keys`, wheel and page scrolling with a Bottom control, and `rune_kit::SplitPane` sharing the main pane with the timeline behind a toolbar toggle. `ShellState` gained `terminal_open`, `terminal_ratio` and `terminal_pane`; `poll` now flushes terminal output once per frame and dispatches the resulting commands; the `terminal` scene is built through the real `TerminalState` API. RED observed by the writer: 126 passed / 5 failed (grid mounted, key queues input, page up, exited state, empty state); a colour test was strengthened until it also failed on the rendered row. GREEN observed: 131 library tests, 4 loopback, 1 e2e. The parent then closed the S6 gap the writer left open (closing the pane only toggled a flag): `toggle_terminal` now dispatches `TerminalState::detach`, with `closing_the_pane_detaches_the_stream`; final counts 132 library + 4 loopback + 1 e2e passed, `fmt --check` clean, `clippy --all-targets` 0 warnings, `cargo build` clean, and a `--scene terminal` probe rendered a 152,216-byte PNG with 174 layout nodes and 584 instances. Framework gaps recorded in S11 entries 6-8.

L12 (T7 done `c14ac8f6e`, delegated writer): `tests/e2e_terminal.rs` starts an in-process daemon on a scratch home, subscribes the directory, creates a terminal, attaches it, folds replay and output through `AppState::terminal`, types `echo e2e-ok` into the real `cmd.exe` PTY, waits for the printed row, asserts it through `Runtime::accessibility_tree()` (Rune's `--tree` dump drops grid `TextRun` nodes), renders a PNG over 10 KB with a valid signature, kills the terminal and deletes every artifact. RED observed: no such test target, then a probe proven to fail because it bypassed `TerminalState::select`. GREEN observed: 1 passed, repeated four times; crate total 138 (132 unit, 4 loopback, 1 e2e headless, 1 e2e terminal). The test clears `AppSpec::setup` because `rune::is_headless()` reads process arguments and `setup` would otherwise dial the machine's real daemon.

L13 (review and bounded correction, `3919ca8be`): the independent read-only review of `a39c06e80..3919ca8be` returned **FAIL** with one blocker and eight important findings. Blocker: nothing dispatched `SubscribeTerminals` or `ListTerminals` and nothing called `TerminalState::create`, so the Terminal button could only ever open "No terminal selected."; the e2e sent those commands by hand and could not catch it. The batch fixed: the directory subscription per selected workspace plus create-on-open (`sync_terminals`, `attach_terminal`), the scope error shown in the empty state, a 100 ms resize debounce with one claim per terminal, output kept during a replay and applied after `End`, replay geometry clamped to 1000x1000, retirement computed against every scope instead of one, attachments dropped on disconnect, `apply` returning unit instead of an always-empty command vector, the attention reason mapped from the enum instead of a serde round-trip, an explicit binary-frame branch, and the cursor hidden while scrolled back. Deferred with evidence in S11 entries 9-13. RED observed for the new tests: the two shell tests (`opening_the_terminal_subscribes_and_creates_when_none_exists`, `resizing_is_debounced_and_the_first_resize_claims_the_pty`) and the four state tests failed before the fix. Scoped recheck: `ui::terminal::tests` 9 passed, `terminal::state` 17 passed, full crate 138 + 4 + 1 + 1 passed, `fmt --check` clean, `clippy --all-targets` 0 warnings, `cargo build` clean, and the production call sites are `shell.rs:352` (subscribe), `shell.rs:264` (create), `shell.rs:389` (auto-attach).

L14 (closure, this commit): root workspace `fmt --all --check` exit 0, `clippy --workspace --all-targets` exit 0 with 0 warnings, `test --workspace --no-fail-fast` exit 0 with no failing suite; `crates/paseo-ui` 138 + 4 + 1 + 1 tests, `fmt` clean, `clippy --all-targets` 0 warnings, `build` exit 0. Real binary probe `paseo-ui.exe --scene terminal --snap ... --tree ... --size 1180x720`: exit 0, 174 layout nodes, 527 glyphs, 584 instances, PNG 153,003 B with signature `89504e470d0a1a0a`, tree 198,644 B, scratch removed. The previous ledger recorded the probe as `--script []`; on this build `--script` treats its argument as a path and `[]` fails with os error 2, so the probe ran without it. Docs updated: `guidelines/31-rune-ui-plan.md` gained section 3.2 and rewrote section 5 and the step 3 of section 10. Risk line: item 3 (wire contract others consume), item 4 (background socket task, binary demux, batching), item 5 (new production dependency `vt100`, PTY spawning in tests).
