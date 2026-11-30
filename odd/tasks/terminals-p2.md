# Terminals P2 - PTY support over the client socket

Objective: serve real terminals over the session socket - create, list, close, attach, stream bytes, resize, capture and rename - on top of an in-process ConPTY/PTY manager, so the app's terminal panes work against this daemon.
Branch: `rust-rewrite`. Delivery: one commit per work unit, local only; slices of about 400 authored lines grouped by task, no PR, push or merge without explicit user word.
Test runner: `cargo test --workspace --no-fail-fast`; cargo at `C:\Users\Baltasar\.cargo\bin\cargo.exe`, rustfmt at `C:\Users\Baltasar\.cargo\bin\rustfmt.exe`.

## Specs

S1. Scope, quoted verbatim from the two scope questions and their answers:

    Question 1: "¿Vamos por P2 terminales, autorizando la dependencia de PTY, o por el resto de la paridad sin dependencias nuevas (#21, #27, #23)?"
    Answer 1 (verbatim): "P2 terminales con PTY (Recomendada)"

    Question 2: "¿Autorizás también `vt100` como emulador de pantalla, o vamos solo con `portable-pty` y replay de bytes crudos?"
    Answer 2 (verbatim): "portable-pty + vt100 (Recomendada)"

S2. Client to server terminal messages, exact type strings and fields, taken from
    `packages/protocol/src/messages.ts` in `H:\GitHub Projects\paseo-upstream-client`:
    1. `list_terminals_request` (`:3342-3347`): `cwd?`, `workspaceId?`, `requestId`.
    2. `subscribe_terminals_request` (`:3349-3354`): `requestId?`, `cwd?`, `workspaceId?`.
    3. `unsubscribe_terminals_request` (`:3356-3360`): `cwd?`, `workspaceId?` and no `requestId`.
    4. `create_terminal_request` (`:3362-3381`): `cwd`, `workspaceId?`, `name?`, `agentId?`,
       `command?`, `args?: string[]`, `size?: {rows, cols}`, `requestId`.
    5. `terminal.rename.request` (`:3383-3388`): `terminalId`, `title`, `requestId`.
    6. `subscribe_terminal_request` (`:3417-3433`): `terminalId`, `requestId`,
       `restore?: {mode: "live"|"visible-snapshot"|"full-snapshot", scrollbackLines?, size?}`.
    7. `unsubscribe_terminal_request` (`:3435-3438`): `terminalId`, no `requestId`.
    8. `terminal_input` (`:3457-3461`): `terminalId`, `message` (`{type:"input",data}` or
       `{type:"resize",rows,cols,intent?}` or `{type:"mouse",...}`).
    9. `kill_terminal_request` (`:3463-3467`): `terminalId`, `requestId`.
    10. `capture_terminal_request` (`:3469-3476`): `terminalId`, `start?`, `end?`,
        `stripAnsi` (default `true`), `requestId`.

S3. Server to client terminal messages, exact payloads (`messages.ts`):
    1. `list_terminals_response` (`:7311-7318`): `cwd?`, `terminals: TerminalInfo[]`, `requestId`.
    2. `terminals_changed` (`:7320-7329`): `subscriptionId?`, `requestId?`, `workspaceId?`, `cwd?`,
       `terminals[]`. It is the declared reply of `subscribe_terminals_request`
       (`packages/server/src/server/session/owned-subscriptions/replies.ts:33`).
    3. `create_terminal_response` (`:7331-7338`): `terminal: TerminalInfo | null`, `error: string | null`,
       `requestId`.
    4. `terminal.rename.response` (`:7340-7347`): `requestId`, `success`, `error: string | null`.
    5. `subscribe_terminal_response` (`:7349-7365`): success `{terminalId, slot, subscriptionId?,
       error: null, requestId}` or failure `{terminalId, error, requestId}`.
    6. `kill_terminal_response` (`:7367-7374`): `terminalId`, `success`, `requestId`.
    7. `capture_terminal_response` (`:7376-7384`): `terminalId`, `lines: string[]`, `totalLines`,
       `requestId`.
    8. `terminal_stream_exit` (`:7386-7394`): `subscriptionId?`, `terminalId`, `error?` where `error`
       means an observation failure, never a PTY exit code.
    9. `TerminalInfoSchema` (`:7260-7269`): `createdAt?`, `isScript?`, `id`, `name`, `cwd`,
       `workspaceId?`, `title?`, `activity?`.

S4. Terminal bytes never travel as JSON. `TerminalFrame` is `[opcode][slot][payload]`
    (`packages/protocol/src/binary-frames/terminal.ts:77-103`), already modelled in
    `crates/paseo-proto/src/binary.rs:18-135`. Opcodes: `Output 0x01`, `Input 0x02`, `Resize 0x03`,
    `Snapshot 0x04`, `Restore 0x05`, `ReplayBegin 0x06`, `ReplayData 0x07`, `ReplayEnd 0x08`.
    `Resize` payload is JSON `{rows, cols, intent?}`; `ReplayBegin` payload is JSON
    `{rows, cols, retainedHistoryLines}`; replay data chunks are at most 64 KiB
    (`terminal-replay.ts:24`). A client that advertised `terminal_chunked_replay`
    (`packages/protocol/src/client-capabilities.ts`) gets `ReplayBegin/Data/End`; an older socket gets
    a single `Restore` frame with the concatenated bytes (`terminal-restore.ts:66-103`). `Snapshot`
    is not emitted by the daemon upstream either. Slots are `0..=255` (`terminal-session-controller.ts:43`).

S5. Directory subscription. `subscribe_terminals_request` registers an owned subscription named
    `terminal-directory:<key>` (`terminal-session-controller.ts:361`), where the key is
    `${workspaceId}::${cwd}` or `terminal-host` when no cwd
    (`packages/protocol/src/terminal-subscription-key.ts:6-13`). The first `terminals_changed` carries
    the request's `requestId`; later ones do not (`terminal-session-controller.ts:405-419`). Every
    change re-emits the full aggregated list for each matching subscription, so the client replaces its
    cache instead of patching it (`:329-342`). `unsubscribe_terminals_request` releases the slot for the
    same key and is never answered (`:215-218`).

S6. Create. Upstream refuses an `agentId` with `Agent-backed terminals are no longer supported for agent
    ${agentId}` (`terminal-session-controller.ts:588-597`), refuses a request with no resolvable active
    workspace with `workspaceId is required` (`:600-611`), and refuses an unknown workspace with
    `Workspace ${workspaceId} is not active or does not exist` (`:613-616`). Without a manager the
    answer is `Terminal manager not available` (`:575-584`). The default name is `Terminal ${n+1}`
    (`terminal-manager.ts:365`). The successful payload carries `id`, `name`, `cwd`, `workspaceId`,
    `title` when known and `activity` (`:627-641`). `cwd` must be absolute
    (`terminal-manager.ts:325,362`). The default shell is `ComSpec || COMSPEC || C:\Windows\System32\cmd.exe`
    on Windows and `SHELL || /bin/sh` elsewhere (`default-terminal-shell.ts:8-12`); the terminal runs with
    `TERM=xterm-256color` and `TERM_PROGRAM=kitty` (`terminal.ts:385-387`). A `.cmd` or `.bat` target runs
    as `cmd.exe /d /s /c <line>` because ConPTY ignores `PATHEXT` (`terminal.ts:298-344`).

S7. Close. `kill_terminal_request` answers `success: true` only when a terminal with that id was tracked and
    killed, and always answers (`terminal-session-controller.ts:280-286,820-842`).
    `close_items_request` reports per terminal `{terminalId, success}` (`messages.ts:5869-5878`) and must
    stop answering `false` unconditionally (`crates/paseo-daemon/src/close_items.rs:35-43`).

S8. Stream attach. `subscribe_terminal_request` allocates a slot, binds the socket to
    `terminal-output:<terminalId>` (`terminal-session-controller.ts:740-761`), answers
    `{terminalId, slot, subscriptionId, error: null, requestId}` (`:782-791`) and then sends the restore
    cut for the requested mode. `live` sends no snapshot; `full-snapshot` sends the whole retained
    history; `visible-snapshot` defaults to 200 scrollback lines capped at 500
    (`terminal-restore.ts:19-20,36-55`). An unknown terminal answers
    `{terminalId, error: "Terminal not found", requestId}` (`:726-737`), and slot exhaustion answers
    `No terminal stream slots available` (`:762-780`). `terminal_stream_exit` ends an observation on PTY
    exit or on an unreadable snapshot (`:1014-1016,1089-1095`). `unsubscribe_terminal_request` releases
    the slot and is never answered (`:225-226`).

S9. Input and resize. Input arrives either as a JSON `terminal_input` `{type:"input",data}` or as a binary
    `Input` frame decoded as UTF-8, and both write to the PTY (`terminal-session-controller.ts:253-263,
    797-812`). Resize arrives as `{type:"resize",rows,cols,intent?}` in either channel; `claim` takes
    ownership, `update` is ignored from a non-owner, and a missing intent means `claim`
    (`terminal-size-ownership.ts:11-38`). Passive rendering must never send a claim
    (`guidelines/08-terminal.md:145-149`). `mouse` frames are accepted and ignored
    (`terminal.ts:1106-1109`).

S10. Capture and rename. `capture_terminal_request` answers `lines`, `totalLines` and the request id, with
     `[]` and `0` for an unknown terminal, never an error (`terminal-session-controller.ts:844-902`);
     negative `start`/`end` count from the end (`terminal-capture.ts:29`); `stripAnsi` defaults to `true`.
     `terminal.rename.request` trims the title and refuses empty with `Title is required`, longer than 200
     with `Title is too long`, an unknown id with `Terminal not found` and a missing manager with
     `Terminal manager not available` (`:684-708`).

S11. Out of scope, named so it is not silently dropped:
     1. The detached terminal worker process, its launcher, its records, its protocol versions and its
        restart survival (`guidelines/08-terminal.md:3-27,117-133`). PTYs live in the daemon process here.
     2. `terminal_attention_required`, terminal activity buckets, OSC 633 command-finished detection and the
        activity hook URL (`guidelines/08-terminal.md:151-159`). `TerminalInfo.activity`, `title` auto
        tracking from OSC and `isScript` are therefore absent or minimal.
     3. Snapshot opcode `0x04` (not emitted upstream either) and terminal mouse forwarding (ignored upstream).
     4. Killing a workspace's terminals when the workspace is archived.
     5. P7 relay/hub, Claude rewind, Codex provider subagents and images, #27 and #23.

S12. Architecture and build rules. Only the five existing crates; no crate is created. Exactly two new
     dependencies, both authorized by S1: `portable-pty = "0.9"` for the PTY and `vt100 = "0.18"` for the
     screen, both MIT, both added to `crates/paseo-daemon/Cargo.toml` only. MSRV 1.89 stays;
     `unsafe_code = "forbid"` stays; `clippy::all` + `clippy::pedantic` clean; at most 100 lines per
     function including `#[cfg(test)]`; wire shapes mirror S2-S3 and omit absent optionals. Terminal
     state lives in a new `crate::terminal` module wired from `lib.rs`, `state.rs`, `ws.rs`,
     `close_items.rs` and `server.rs`. The socket gains one outbound queue; the existing feed, notice and
     outbox paths stay the only ones that write the socket. `cancel_turn`, `finish_turn`,
     `settle_turn`, `session::disconnect` and `history::invalidate` are untouched by this feature; no
     second persistence or settlement path is introduced.

S13. Tests, RED-first. Proto: one serialization test per new message and its catalog entry. Manager: a
     spawn-and-exit test with a controlled program, resize, capture lines with negative indices, replay
     for each restore mode, and title tracking. Socket: create, list, close, directory pushes, attach
     with a slot, output frames, input round trip, resize ownership, stream exit, capture, rename, and
     `close_items` with `success: true`. #21: a fake-codex test that holds `thread/items/list` open and
     proves another request on the same socket is answered first. No test runs the real `codex` or
     `claude`; a shell like `cmd.exe /d /s /c` (or `/bin/sh -c`) is the controlled child. Loopback tests
     run outside the sandbox; unit tests run sandboxed.

S14. Deliberate divergences, filled with evidence as each unit lands (never silently):
     1. PTYs live in the daemon process, not in a detached worker. Consequence: a daemon restart or crash
        closes every shell and the screen is not restored after a restart. Authorized by S1; the upstream
        invariant is `guidelines/08-terminal.md:189`.
     2. The screen is `vt100` (`Parser` + `Screen`) instead of headless xterm and `@xterm/addon-serialize`;
        replay and capture come from `contents_formatted`/scrollback, so exact cell-level fidelity of
        the addon (SGR mouse mode, Kitty/Win32 input modes) is not reproduced.
     3. No activity tracking, no `terminal_attention_required`, no auto title from OSC 633 and no
        `isScript`; `activity` is omitted from `TerminalInfo`.
     4. The directory subscription is stored per socket instead of in the upstream owned-subscription
        registry, because this daemon keys event subscriptions by host id and has no
        `owned-subscriptions` module.
     5. `serial2` is pinned to `0.2.30` as a resolver constraint. `portable-pty` pulls it only for serial
        ports, which this daemon never opens; 0.2.31+ uses `windows-sys 0.61` raw-dylib bindings that need
        `dlltool`, which the GNU toolchain here does not ship (the build failed with
        "error calling dlltool 'dlltool.exe': program not found"). 0.2.30 uses `winapi 0.3`.
     6. Every PTY's initial ConPTY `ESC[6n` (and `ESC[c`, `ESC[5n`, OSC 10/11/12) is answered by the daemon
        as a terminal would, with upstream's exact replies (`terminal.ts:812-851`). Without it every shell
        blocks on startup; observed as an empty screen and a live child.
     7. A replay restores the visible screen, not the scrollback: `vt100` exposes no formatted history, so
        `full-snapshot` and `visible-snapshot` send the same bytes and `ReplayBegin.retainedHistoryLines`
        is `0`. Upstream retains 10 000 rows (`guidelines/08-terminal.md:31-47`).
     8. A PTY's death is detected by polling `Child::try_wait` every 20 ms, not by EOF on the master:
        ConPTY keeps the output pipe open while the master lives, so EOF never arrives. The reader
        thread holds a `Weak<Terminal>` so a killed terminal drops its master and the thread exits.
     9. A `.cmd`/`.bat` target becomes a generated batch file under `$PASEO_HOME/terminal-scripts`
        and runs as `cmd.exe /d /s /c <script>`. The line is escaped for cmd.exe inside the file
        (quotes, `%%`, no line breaks or double quotes in an argument). Upstream passes an escaped
        line to `cmd /c` directly (`windows-command.ts:87-100`); portable-pty re-quotes any argument,
        so a direct line is corrupted. An argument carrying a double quote is refused, not split.
     10. `create_terminal_request` refuses a `cwd` that is not an existing directory instead of letting
         portable-pty fall back to the user's home directory while reporting the requested one.

S15. Closure: full verification at the head of the branch (`fmt --all --check`, `clippy --workspace
     --all-targets`, `cargo test --workspace --no-fail-fast`), a new terminal probe against the real
     daemon driving the real socket, both existing probes still green, an independent read-only review of
     the complete diff, one bounded correction batch, a scoped recheck. High-risk items expected to fire:
     item 4 (concurrent socket and PTY threads), item 5 (two new dependencies and spawned child
     processes), item 1 if a restart discards shells, item 3 because the wire grows.

S16. Delivery. The parent owns git: one conventional commit per unit with explicit paths; `.gitignore` is
     never staged; commits carry no AI attribution; no push, PR or merge without explicit user word.

## Tasks

T1. Terminal wire: terminal messages, TerminalInfo, directory and stream payloads, replay helpers. S1,
    S2, S3, S4, S12, S13. Route: inline. Status: done (`9ecf7d08a`).
    Files: `crates/paseo-proto/src/terminal.rs`, `crates/paseo-proto/src/binary.rs`,
    `crates/paseo-proto/src/session.rs`.

T2. A per-socket outbound queue, and the Codex history fetch off the socket loop (#21). S12, S13.
    Route: inline. Status: done (`9c27b80d6`).
    Files: `crates/paseo-daemon/src/ws.rs`, `crates/paseo-daemon/tests/codex_runner.rs`,
    `crates/paseo-daemon/tests/fixtures/fake_codex.rs`.

T3. Terminal manager and the collection RPCs: create, list, close, kill, directory subscription. S5, S6,
    S7, S12, S13, S14. Route: inline. Status: done (`47a4ffb64`).
    Files: `crates/paseo-daemon/Cargo.toml`, `crates/paseo-daemon/src/terminal/mod.rs`,
    `crates/paseo-daemon/src/terminal/manager.rs`, `crates/paseo-daemon/src/terminal/session.rs`,
    `crates/paseo-daemon/src/lib.rs`, `crates/paseo-daemon/src/state.rs`, `crates/paseo-daemon/src/ws.rs`,
    `crates/paseo-daemon/src/close_items.rs`, `crates/paseo-daemon/src/server.rs`,
    `crates/paseo-daemon/tests/terminals.rs`, `crates/paseo-daemon/tests/close_items.rs`.

T4. Stream attach: slots, restore modes, output frames, input, resize ownership, exit. S4, S8, S9, S12,
    S13. Route: inline. Status: done (`0a7891c97`).
    Files: `crates/paseo-daemon/src/terminal/mod.rs`, `crates/paseo-daemon/src/terminal/session.rs`,
    `crates/paseo-daemon/src/ws.rs`, `crates/paseo-daemon/tests/terminal_stream.rs`.

T5. Capture and rename. S10, S12, S13. Route: inline. Status: done (`1370a1270`).
    Files: `crates/paseo-daemon/src/terminal/session.rs`, `crates/paseo-daemon/src/ws.rs`,
    `crates/paseo-daemon/tests/terminals.rs`.

T6. Claim `terminalCollection` and record the feature. S6, S11, S14, S16. Route: inline.
    Status: done (`4faa5c2d4`).
    Files: `crates/paseo-daemon/src/state.rs`, `crates/paseo-daemon/tests/terminals.rs`,
    `guidelines/08-terminal.md`, `guidelines/33-client-parity-findings.md`.

T7. Closure: full verification, terminal probe, both existing probes, review, ledger record. S15, S16.
    Route: inline. Status: done (`bf18e6c62` and the closing docs commit).
    Files: `odd/tasks/terminals-p2.md`.

## Log

L1 (user request, verbatim):

    # Handoff — Paseo daemon Rust rewrite, fase siguiente (P2 terminales, o el resto de la paridad)

    Sos el orquestador de la fase siguiente. Leé todo este brief antes de actuar. Respondé en español
    rioplatense (voseo), corto, una pregunta por vez, y esperá. Todo artefacto que escribas (código,
    comentarios, commits, docs, feature documents, prompts de subagentes) va en inglés.

    ## 0. Obligatorio antes de tocar nada: cargar la skill feature-ledger

    La skill vive en el MCP de aperture. El tool `skill` NO la resuelve por id; este es el camino que
    funciona:

    1. `tools.aperture.aperture_get_skill({ name: "feature-ledger" })` para ver el manifiesto y los archivos.
    2. `tools.opencode.read_mcp_resource({ server: "aperture", uri: "skill://personal/feature-ledger/SKILL.md" })`.
    3. Leé también, con el mismo mecanismo:
       `references/protocol.md`, `references/ledger-format.md`, `references/commits.md`,
       `references/closure.md`, `assets/ledger-template.md`.
    4. El linter: bajá `skill://personal/feature-ledger/scripts/ledger-check.mjs` a
       `C:\Users\Baltasar\AppData\Local\Temp\opencode\ledger\ledger-check.mjs` y corré
       `node ledger-check.mjs <archivo>` después de cada edición del ledger. Tiene que decir `OK`.

    Reglas duras de la skill que no se negocian: read-only hasta que el alcance esté autorizado; L1 del
    ledger es el pedido del usuario **verbatim**; toda afirmación sobre el upstream lleva `path:line`;
    RED observado antes del GREEN; una unidad = un commit convencional con su código, tests y docs;
    divergencia registrada en el momento; nunca anunciar una capacidad que no funciona; nada de push, PR
    ni merge sin palabra explícita.

    ## 1. Estado del repositorio (verificá, no confíes)

    - Repo: `H:\GitHub Projects\paseo-rustico`, branch `rust-rewrite`, HEAD `c655c8a9d`.
    - `cargo fmt --all --check` limpio; `cargo clippy --workspace --all-targets` 0 warnings;
      `cargo test --workspace --no-fail-fast` **1001 passed / 0 failed / 0 ignored** (56 líneas
      `test result: ok`; lib `paseo-daemon` 367, `paseo-proto` 160, `codex_runner` 14, `claude_runner` 22,
      `removal` 12).
    - 15 commits en `8b3c35147..c655c8a9d` (fase P4.3), nada pusheado, sin PR. Nunca pushees, abras PR ni
      mergees sin palabra explícita del usuario.
    - `.gitignore` tiene un cambio preexistente sin commitear (agrega `.atl/`). **Nunca lo stages.** Nunca
      `git add -u` ni `git add .`: solo paths explícitos, y commiteá con
      `git -c core.safecrlf=false commit`, mensajes convencionales, sin `Co-Authored-By` ni atribución de IA.
    - `cargo` y `rustfmt` no están en el PATH: usá `C:\Users\Baltasar\.cargo\bin\cargo.exe` y
      `C:\Users\Baltasar\.cargo\bin\rustfmt.exe`.
    - Solo existen cinco crates: `paseo-model`, `paseo-proto`, `paseo-store`, `paseo-daemon`, `paseo-cli`.
      No crees crates nuevos por reflejo.
    - Engram: `mem_current_project` y después `mem_context(project: "paseo-rustico")`. P4.2 está en `#4819`
      y P4.3 en `#4821`. Espejá decisiones y cierre ahí además del feature document.
    - Referencia upstream (solo lectura salvo scripts de probe):
      `H:\GitHub Projects\paseo-upstream-client`. `packages/protocol/src/messages.ts` manda en el wire;
      `codex-app-server-agent.ts` vive en `packages/server/src/server/agent/providers/`.

    ## 2. Qué se entregó en P4.3 (no lo re-descubras)

    Documento: `odd/tasks/provider-p43-hardening.md` (leelo entero, en especial `## Specs` S5-S12 y
    `## Log` L4-L13). Sección `### P4.3` al final de `guidelines/33-client-parity-findings.md`.

    - `fada0b71e` **9b**: `codex/session.rs::event_loop` drena a una cola de pendientes lo que ya está
      encolado y lo procesa en orden antes de creer un `Interrupt::AlreadyIdle`; un `turn/completed`
      encolado liquida el turno con su status y usage. Los booleanos de cancel pasaron a `CancelPhase`
      (`Armed`/`Pending`/`Sent`/`Confirmed`) y el dispatch por notificación se movió a `handle_note`.
    - `d93e69854` **9c**: `start_native_turn` le da `INTERRUPT_TIMEOUT` (2 s) al ack de `turn/start`; si
      llega, el loop arranca en `CancelPhase::Pending` y espera `turn/started` para interrumpir; si no
      llega, cierra el child y liquida `Canceled`.
    - `43f267a25` **9d**: el `close` se construye dentro del `select!` en cada paso (no se pineа), así que
      un `close` gastado es imposible por construcción.
    - `92cdbfb90` **9e**: `TransportError::Closed` significa solo "el daemon cerró"; el turno liquida
      `Canceled` y no resucita el registro archivado con `Error`/`turn_failed`.
    - `93b3b4035` **#22**: `CachedCodexHistory` lleva `retry_after` (5 s); dentro de la ventana sirve la
      lectura previa sin volver a adquirir el child; `history::invalidate` limpia la ventana.
    - `2531f9ebc` **#24**: `TimelineItem::Compaction` ganó `turnId` aditivo (`skip_serializing_if`), llenado
      desde `thread/compacted`, desde `item/completed` y desde la fila de historial.
    - `c7fdf2040` **#25**: wording de pre-ack de rewind, keyed on `SentMessage.acknowledged`.
    - `6f6090280` **#26**: guarda de cursor repetido (`next_cursor`), mapeos `fileChange`/`mcpToolCall`/
      `webSearch`, fallbacks de timestamp, y round trip de `agent.rewind.request`/`response`. El test de
      catálogo encontró un hueco real de P4.2: los dos mensajes de rewind no estaban en
      `KnownMessage::TYPES`.
    - Correcciones del review: `e0649b431` (un pipe roto ya no reporta `Closed`, reporta salida del child),
      `1cc583861` (`SentMessage.acknowledged`, marcado en `turn/started`), `a0d45cfa7` (tests de la rama de
      gracia de 9c y del registro archivado tras un turno cancelado).
    - **Invariantes nuevas**: `Closed` = solo `CodexTransport::close`; el write loop reporta `Exited`; todo
      settlement pasa por `settle_turn`/`finish_turn`; un fork puede sacar filas del thread pero un prompt ya
      corrido sigue `acknowledged`.
    - Review de cierre: **0 blockers y 3 advisories**, las tres resueltas.
    - **Probes** (en el repo upstream): `parity-probe-p42-parity.mjs` + `run-p42-probe.ps1` (puerto 6882)
      **14/14**; `parity-probe-p41-codex.mjs` + `run-p41-probe.ps1` (puerto 6881) **17/17**. Plantilla:
      sockets raw con `{type:"session",message:{...}}` en ambas direcciones (`hello` y `ping` van pelados),
      home aislado, `FAKE_CODEX_CAPTURE`, kill por el PID dueño del puerto y verificación de que no
      sobreviva ningún `fake-*`.

    ## 3. Huecos que siguen abiertos

    1. **Terminales (P2)** sin implementar. Afirmación del handoff anterior, a verificar en Wave 0:
       `list_terminals` devuelve vacío y `close_items` responde `success: false` para terminales. En Windows
       exige ConPTY y probablemente `portable-pty`; rompe "sin dependencias nuevas" y necesita autorización
       explícita antes de escribir código.
    2. **Relay/Hub (P7)** sin implementar.
    3. **Advisories de P4.3** que quedaron: #21 (el fetch de historial Codex se awaitea en el loop del
       socket; pide un canal de respuesta por socket), #23 (`update_thread_archive(..., archived=false)` sin
       caller), #27 (`retain_visible` filtra después del paging; una página sólo-notifications vuelve vacía
       con cursores más allá).
    4. **Claude rewind** (S9 #4 de P4.3): upstream forkea con `sdk.forkSession` (SDK-only) y `files` con
       `enableFileCheckpointing`/`query.rewindFiles`; el daemon maneja el CLI pelado, así que conversación
       pide escribir el fork del `.jsonl` a mano, resolver anchors desde el transcript y mintear epoch por
       agente.
    5. **Codex provider subagents e imágenes**: items `collabAgentToolCall`/`subAgentActivity`/`imageView`
       se descartan; el cliente tiene `provider_subagents`, el daemon no lo reclama.

    ## 4. Alcance propuesto (confirmalo una sola vez antes de escribir)

    **Opción recomendada — P2: terminales.** Create/list/close/stream sobre el ws. Es la feature visible más
    grande que falta. En Windows exige ConPTY; **tenés que pedir autorización explícita para la dependencia
    (p. ej. `portable-pty`) antes de escribir una línea de código**, y el riesgo de plataforma es alto.

    **Opción alternativa — cerrar el resto sin dependencias nuevas.** #21 (fetch fuera del loop con canal de
    respuesta por socket), #27 (filtro antes del paging), #23 (rama muerta), y opcionalmente arrancar Claude
    rewind de conversación en su propio ledger.

    **La única pregunta de alcance** (después de verificar baseline y lanzar Wave 0):
    "¿Vamos por P2 terminales, autorizando la dependencia de PTY, o por el resto de la paridad sin
    dependencias nuevas (#21, #27, #23)?" Esperá la respuesta.

    ## 5. Método de trabajo y delegación (obligatorio)

    ### Unidades y commits
    1. Una unidad = una conducta independiente, con su código, tests y docs juntos.
    2. Vos escribís `odd/tasks/<fase>.md` **antes del primer edit de código** (skill feature-ledger, fases
       0-3), sos dueño de todos los commits (1 commit convencional por unidad, paths explícitos), corrés la
       suite completa, el probe y el review.
    3. RED-first obligatorio: test que falla con la razón correcta, implementación, `rustfmt --edition 2021`
       solo en tus archivos, `cargo clippy -p <crate> --all-targets` 0 warnings, tests focalizados.
       Si una unidad no tiene RED posible, decilo en el ledger con la excepción y probá el contrato.
    4. Upstream manda en nombres, schemas y semántica; citá `archivo:línea`. Toda divergencia deliberada va
       al registro de divergencias del ledger. No inventes variantes de wire: si falta una, decilo y decidilo.
    5. Reusá lo que ya existe: `session::remember_thread`, `session::disconnect`, `history::invalidate`,
       `runner::cancel_turn`, `finish_turn`, `session::settle_turn`. No dupliques persistencia ni settlement.

    ### Delegación a subagentes
    Vos orquestás y escribís inline lo pequeño; un subagente toma una unidad solo por una razón nombrada:
    paralelismo real con superficies disjuntas, o el backstop de contexto. Dos writers en la misma crate se
    pisan el `cargo build`: **serializá por crate**. `paseo-daemon` es una sola crate, así que los writers van
    uno por vez; el paralelismo solo aplica a exploración read-only.

    - **Wave 0 (siempre, read-only, en paralelo)**: 3 agentes `explore`, citas `path:line`, máximo ~2k tokens
      cada uno, sin tocar el repo, cerrando con `## Key Learnings`:
      a) terminales upstream: mensajes exactos en `packages/protocol/src/messages.ts` (create/list/close/
         stream, resize, payloads, `requestId`), qué hace el server (dónde vive el manager de terminales), qué
         espera el cliente, y qué exige Windows (ConPTY, shell por defecto, cwd, encoding);
      b) superficie Rust actual: dónde se responden `list_terminals` y `close_items`, cómo se registran las
         suscripciones owned (`status.<payload status>` y `subscriptionId`), cómo otros pushes por socket se
         enrutan, y qué haría falta para streamear sin bloquear el loop (comparar con #21);
      c) inventario exacto de #21/#23/#27 contra el código y los tests actuales: el punto de await del fetch
         en `ws.rs::handle_text`, el orden paging→`retain_visible`, y la rama muerta de `update_thread_archive`.
    - **Writers**: uno por unidad, en serie. Cada prompt de writer debe incluir, sin excepción:
      1. `Repo`, branch, HEAD esperado, y "el parent es dueño de git: nunca corras git mutante ni commitees".
      2. "Leé primero `odd/tasks/<fase>.md` hasta `## Log`; tu unidad es Tn, specs Sn".
      3. La unidad con conducta esperada y la cita upstream exacta.
      4. **`## Allowed edit surfaces`** con paths explícitos (nunca `.`, nunca un root, nunca un path
         absoluto), y nada fuera de eso; si necesita otro archivo, que pare y lo reporte.
      5. Invariantes que debe reusar y qué no puede duplicar.
      6. Test-first con RED observado y la lista mínima de casos.
      7. **Verificación exacta** con los binarios completos (`cargo test -p paseo-daemon --lib`,
         `--test codex_runner`, `--test claude_runner`, `--test permissions`, `--test removal`,
         `--test <nuevo>`, `clippy ...`, `fmt --check`) y "no corras la suite completa ni tests que bindeen
         loopback; eso lo hace el parent".
      8. Formato de reporte: archivos, API pública, RED/GREEN con conteos, divergencias para el registro.
      9. Cierre con `## Key Learnings` de 1-5 oraciones factuales.
    - **Reviewer**: subagente `general` read-only, sobre el rango de commits del feature, con lentes
      explícitas (correctitud de protocolo, ciclo de vida, seguridad, regresión de Codex/Claude, compat de
      wire, tests que prueban lo que dicen). Blocker = defecto causado por el cambio o spec incumplida que
      reproduce con input realista; preexistente o fuera de dominio = advisory. Un solo batch de corrección
      acotado y un recheck limitado a esos blockers; nada de re-review completo.
    - **Padre**: revisa cada diff contra su superficie antes de commitear, corre `fmt`, `clippy --workspace`
      y la suite completa, rerunea los probes cuando cambia el wire, y actualiza docs y Engram.

    ## 6. Trampas de este entorno Windows

    - **Sandbox**: tests que bindean/conectan loopback fallan con WinError `10013` en sandbox, y `git commit`
      falla en `.git/index.lock`. Probá sandboxed para `fmt`/`clippy`/`cargo build`/tests unitarios; usá
      `BypassSandbox: true` para loopback, probes y commits.
    - **`read` trunca**: devuelve como máximo una página (2000 líneas / 50 KB). Nunca leas y reescribas un
      archivo grande: `guidelines/33-client-parity-findings.md` tiene 2643 líneas. Para agregar, appendé con
      `Bun.file`/`Bun.write` (o `[IO.File]::AppendAllText` con UTF-8 sin BOM) y verificá con
      `git diff --numstat` que solo haya líneas agregadas. Si te equivocás, `git checkout -- <archivo>` restaura
      desde HEAD.
    - No uses `>` de PowerShell para escribir archivos: redirige en UTF-16.
    - **PowerShell 5.1**: `;` en vez de `&&`; nada de backticks dentro de template literals.
    - **Procesos en probes**: matá el daemon por el PID dueño del puerto
      (`Get-NetTCPConnection -LocalPort <port>`) y verificá que no sobreviva ningún `fake-*`. Nunca corras el
      `codex` ni el `claude` reales.
    - **`serde_json` ordena claves**: compará valores parseados, nunca strings JSON crudos.
    - **Frames**: `{type:"session", message:{...}}` en ambas direcciones; `hello` y `ping` van pelados. Un
      frame mal envuelto no da error, simplemente no se contesta.
    - **Sockets owned**: un push nuevo necesita `status.<payload status>` como nombre de suscripción y su
      `subscriptionId` en el payload, o el cliente real no lo ve y los tests legacy no lo detectan.
    - **`clippy::pedantic` + `too_many_lines` (100 líneas)** aplica también a funciones `#[cfg(test)]`.
      `struct_excessive_bools` castiga más de 3 bools en un struct: usá un enum de fases.
    - **Tests del fake-codex**: un test a la vez por binario (mutex `CAPTURE`), porque las env
      (`FAKE_CODEX_CAPTURE`, `FAKE_CODEX_HISTORY_MODE`, `FAKE_CODEX_EMPTY_FORK`) son del proceso.

    ## 7. Primer paso

    1. Engram: `mem_current_project` y después `mem_context(project: "paseo-rustico")`; leé `#4819` y `#4821`.
    2. Cargá la skill feature-ledger como dice §0, incluido el linter.
    3. Baseline: `git status --short`, `git rev-parse --short=9 HEAD`, `cargo fmt --all --check`,
       `cargo clippy --workspace --all-targets`, `cargo test --workspace --no-fail-fast` (debe dar 1001).
    4. Leé `odd/tasks/provider-p43-hardening.md` hasta `## Log` y el final de
       `guidelines/33-client-parity-findings.md`.
    5. Wave 0 en paralelo, read-only (los tres exploradores del punto 5).
    6. Recién ahí hacé la única pregunta de alcance y esperá.

L2 (baseline, verified not trusted): HEAD `c655c8a9d`, branch `rust-rewrite`; working tree carries only the
pre-existing ` M .gitignore`; `cargo fmt --all --check` clean; `cargo clippy --workspace --all-targets`
0 warnings; `cargo test --workspace --no-fail-fast` **1001 passed / 0 failed / 0 ignored** (sum of the 56
`test result: ok` lines: lib 367, proto 160, claude_runner 22, codex_runner 14, removal 12, plus the
integration binaries).

L3 (exploration, read-only): the terminal surface is empty on purpose. `list_terminals_request` answers
`ListTerminalsResponse::empty` inline (`crates/paseo-daemon/src/ws.rs:953-957`), `close_items` reports
`success: false` per terminal (`crates/paseo-daemon/src/close_items.rs:35-43`), and `paseo-proto` models only
the listing plus the binary frames (`crates/paseo-proto/src/terminal.rs:13-57`,
`crates/paseo-proto/src/binary.rs:18-157`); no daemon code references `TerminalFrame`. The socket runs one task
per connection, so `handle_text` awaits the whole handler (`ws.rs:369,819-823`) and has no per-socket queue;
three daemon-wide broadcasts feed it (`state.rs:172-176`, `ws.rs:295-301`), and owned pushes are named by
`event_name` and tagged by `pushed_to`/`tagged` (`ws.rs:396-447`). Upstream terminal wire, subscription
names, replay contract and Windows requirements are recorded in S2-S10 with `path:line`. The Codex history
fetch is the recorded #21 await point (`ws.rs:369` -> `:1495` -> `codex/history.rs:161`), and `retain_visible`
still filters after paging (`ws.rs:1529-1549`); `TimelineItem::Notification` never reaches a projection today,
so #27 stays latent (`codex/session.rs:1106` is its only producer).

L4 (scope authorized, verbatim answers): "P2 terminales con PTY (Recomendada)" and
"portable-pty + vt100 (Recomendada)". Dependencies `portable-pty 0.9.0` (MIT) and `vt100 0.18.1` (MIT,
MSRV 1.85) are authorized by these answers and by no other statement.

L5 (T1 delivered, commit `9ecf7d08a`): the terminal wire is modelled in `paseo-proto`. `terminal.rs` now holds
`TerminalInfo`, `TerminalSize`, the directory subscription pair (`subscribe_terminals_request`,
`unsubscribe_terminals_request`, `terminals_changed`), create, attach (`RestoreMode` kebab-case), input with
`TerminalClientMessage` (input, resize with `ResizeIntent`, mouse as `Other`), kill, capture with
`stripAnsi` defaulting to `true`, rename and `terminal_stream_exit`; `binary.rs` gained the
`restore`/`replay_begin`/`replay_data`/`replay_end` frame builders. `session.rs` lists all 17 new types in
`KnownMessage::TYPES`, maps each in `message_type` and returns the request id of the seven that carry one.
RED, observed by mutation: removing `"terminal_input"` from `TYPES` failed
`the_terminal_family_is_in_the_catalog` with "terminal_input is missing from TYPES"; restored. GREEN: proto
174 passed (was 160), clippy 0, fmt clean. `ListTerminalsResponse::empty` stays as a thin wrapper so the
existing dispatch arm keeps compiling until T3.

L6 (T2 delivered, commit `9c27b80d6`): the socket no longer awaits a Codex read. `serve_messages` owns an
unbounded `SessionMessage` queue drained by its own `select!` arm, `fetch_timeline` spawns the Codex
`fetch_agent_timeline_request` and answers through that queue, and the one-second poll reads
`codex::history::cached_snapshot` instead of the child, skipping the tick while the cache is cold. RED,
observed by mutation: with the arm awaiting inline the new test timed out at `common/mod.rs:236`
("timed out waiting for a frame"), because the held read owned the socket task. The fake gained
`FAKE_CODEX_HOLD_HISTORY`, armed by a file so the subscription's own read is unaffected. GREEN:
`codex_runner` 15 passed (6 consecutive runs), lib 367, clippy 0, fmt clean. `agent.timeline.set_subscription`
still awaits its cold read once: it populates socket state, so moving it needs a socket-state redesign; it is
recorded here rather than silently dropped.

L7 (T3 delivered, commit `47a4ffb64`): the daemon owns PTYs. `crates/paseo-daemon/src/terminal` adds
`TerminalManager` (a registry behind `Mutex<HashMap>` plus a `broadcast` of `TerminalEvent`),
`Terminal` (writer, master, `vt100` screen, child), `default_shell`, and the `.cmd`/`.bat` `cmd.exe /d /s
/c` wrap. `ws.rs` answers `list_terminals_request` from the registry, `create_terminal_request` with
upstream's refusal order and strings, `kill_terminal_request`, and `subscribe_terminals_request` /
`unsubscribe_terminals_request` as a per-socket directory keyed like upstream
(`terminal-directory:<workspaceId>::<cwd>`, `terminal-host` when unscoped); a `TerminalEvent::Changed`
re-emits the whole directory, never one push per output chunk. `close_items` kills for real, and
`server::run` shuts the PTYs down on stop. Dependencies: `portable-pty 0.9`, `vt100 0.18`, and the
`serial2 = "=0.2.30"` resolver pin recorded in S14 #5.
RED observed twice: (a) the first PTY test failed with "no output reached the screen" and a live child,
which exposed ConPTY's unanswered `ESC[6n`; the emulator now answers the console queries and the same test
passes; (b) mutation, replacing the list arm with an empty list failed
`a_created_terminal_is_listed_and_close_items_kills_it` with `left: 0, right: 1`. GREEN: lib 373
(was 367), `terminals` 8 (was 3), workspace 1027 passed / 0 failed, clippy --workspace 0, fmt clean.

L8 (T4 delivered, commit `0a7891c97`): the socket streams terminal bytes. `subscribe_terminal_request`
allocates the lowest free slot in `0..=255`, answers `{terminalId, slot, subscriptionId?, error: null}`,
queues the restore in `SocketState.outbox` so it leaves after the answer, and refuses with
"Terminal not found" or "No terminal stream slots available". A legacy attach that carries `restore.size`
claims the viewport. `unsubscribe_terminal_request` releases the slot without answering. Output rides
binary `Output` frames from `TerminalEvent::Output`; JSON `terminal_input` and binary `Input`/`Resize`
frames are applied; `claim` takes viewport ownership and `update` is ignored from a non-owner; a PTY death
sends `terminal_stream_exit` and drops the stream; a lagged socket gets a fresh directory and a fresh screen.
RED observed: `a_terminal_that_exits_ends_its_stream` timed out for 20 s with no exit event, because
ConPTY never EOFs while the master is held; `wait_loop` polls `try_wait` and the same test passes. The
attach and replay paths had no runnable RED of their own (the handlers did not exist); their tests assert
the decoded frames. GREEN: `terminal_stream` 5 (3 consecutive runs), lib 374, workspace 1033 passed /
0 failed, clippy --workspace 0, fmt clean.

L9 (T5 delivered, commit `1370a1270`): `capture_terminal_request` serves the screen's lines with
upstream's index resolution (`terminal-capture.ts:15-59`: negative counts from the end, clamped, empty when
start > end), and `terminal.rename.request` trims the title and refuses with "Title is required",
"Title is too long" (201 characters), "Terminal not found" and success otherwise, announcing a
`TerminalEvent::Changed` so every directory subscription re-reads the entry. The title the shell reports
through OSC 0/2 now reaches `TerminalInfo.title` through `vt100::Callbacks::set_window_title`.
RED observed by mutation: with `resolve_capture_index` ignoring the request, the capture test kept
receiving the first line and failed "capture never saw the output". GREEN: `terminals` 10, lib 375,
clippy --workspace 0, fmt clean.

L10 (T7 delivered, commit `bf18e6c62` plus the closing docs): the independent read-only review ran over
`c655c8a9d..HEAD` with its own probes and reported **4 blockers and 8 advisories**. All four blockers
were change-caused and fixed in one batch: (B1) the `.cmd`/`.bat` wrap handed portable-pty a pre-escaped
line, which portable-pty re-quoted, so a spaced path never started and `&` in an argument executed; the
target now becomes a generated script file and the arguments are quoted for a batch line, with a double
quote refused; (B2) `subscription.release.request` ignored the new terminal families, leaking slots and
directories, and now drops them by id; (B3) a non-existent cwd silently started the shell in the user's
home while reporting the requested cwd, and is now refused; (B4) the reader thread held a strong
`Arc<Terminal>`, so every killed terminal leaked a thread, a ConPTY pair and a screen, and it now holds a
`Weak` so dropping the master ends it. RED observed for B2 by mutation (removing the retain made the
released stream keep streaming) and for B1/B3/B4 by their new tests failing first. Advisories: capture
serves the visible screen only and `stripAnsi` has no effect, both now in S14; workspace resolution needs
an exact cwd match and Windows path comparison is case-sensitive (documented, app always sends
`workspaceId`); #21's cached poll, unbounded deferred fetches, a merged doc block and stale
`close_items` test prose remain recorded as advisories, none of them a reproduced regression.
Recheck, limited to the four blockers: `cargo test --workspace --no-fail-fast` **1042 passed / 0 failed**,
`clippy --workspace --all-targets` 0 warnings, `fmt --all --check` clean, `run-p2-probe.ps1` **13 of 13**
after the fixes, `run-p42-probe.ps1` **14 of 14** and `run-p41-probe.ps1` **17 of 17** unchanged.
    Risk: item 4 (concurrent socket, PTY reader and waiter threads), item 5 (two new dependencies and
    spawned child processes), item 1 (a daemon restart closes every shell), item 3 (the wire grew).
