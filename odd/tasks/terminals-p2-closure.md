# Terminals P2 closure - activity, attention and the workspace archive

Objective: close the remaining P2 terminal gaps - terminal activity and `terminal_attention_required`, killing a workspace's terminals when the workspace is archived (on the message the app actually sends), and the recorded advisory sweep - on the existing daemon, with no new dependency.
Branch: `rust-rewrite`. Delivery: one commit per work unit on the existing feature branch, local only; no push, PR or merge without explicit user word. Slices: T1-T2 (activity and attention), T3 (archive), T4-T5 (advisories and closure).
Test runner: `cargo test --workspace --no-fail-fast`; cargo at `C:\Users\Baltasar\.cargo\bin\cargo.exe`, rustfmt at `C:\Users\Baltasar\.cargo\bin\rustfmt.exe`.

## Specs

S1. Scope, quoted verbatim from the handoff option and the two answers:

    Handoff option: "Attention de terminales: emision de `terminal_attention_required` con
    `reason: \"finished\"|\"needs_input\"`, `shouldNotify`, `title`/`body`, y la suscripcion de directorio que lo
    entrega a clientes legacy."
    Handoff option: "Archivar workspace mata sus terminales: `killTerminalsForWorkspace` en el camino de
    archive, con el push de directorio correspondiente."
    Handoff option: "Advisories de terminales: `stripAnsi` con efecto real o documentado como no-op, `is_within`
    case-insensitive en Windows, resolucion de workspace por prefijo mas largo, y limpieza de los
    comentarios viejos de `close_items`. #27 y #23 si entran limpios."

    Question 1: "Por donde vamos en esta fase?"
    Answer 1 (verbatim): "Cerrar P2 (Recomendada)"

    Question 2: "Incluyo la implementacion de `archive_workspace_request` en esta fase?"
    Answer 2 (verbatim): "Incluir archive_workspace_request (Recomendado)"

S2. Terminal activity model, exact wire shape.
    1. States are `["idle", "working", "attention"]` and attention reasons are
       `["finished", "needs_input"]` (`packages/protocol/src/terminal-activity.ts:3-4`).
    2. `TerminalActivitySchema` is `{state, attentionReason?|null, changedAt}`, and `changedAt` is a
       `number` of epoch milliseconds, not a string (`terminal-activity.ts:9-16`).
    3. `TerminalInfoSchema.activity: TerminalActivitySchema.nullable().optional()`
       (`packages/protocol/src/messages.ts:7260-7269`); both `list_terminals_response` (`:7315`) and
       `terminals_changed` (`:7327`) carry it.
    4. The client derives its bucket as `needs_input` -> `needs_input`, `finished` -> `attention`,
       `working` -> `running` (`terminal-activity.ts:20-30`).
    5. Unknown is not idle: a plain shell starts at `null` and shows no indicator
       (`packages/server/src/terminal/activity/terminal-activity-tracker.ts:13-14`). The Rust
       `TerminalInfo.activity` stays absent while unknown, and `TerminalInfo` no longer claims activity is
       untracked (`crates/paseo-proto/src/terminal.rs:12-14`).

S3. `terminal_attention_required`, exact payload and delivery.
    1. Payload (`messages.ts:7396-7409`): `subscriptionId?`, `serverId?`, `terminalId`, `cwd`,
       `workspaceId?`, `reason: "finished"|"needs_input"`, `title`, `body`, `shouldNotify`.
    2. `title` is `terminalAttentionTitle(reason)`: `needs_input` -> `Terminal needs input`, anything else
       -> `Terminal finished` (`packages/server/src/server/websocket-server.ts:234-236`). `body` is the
       terminal's display name (`:3270-3271`).
    3. A transition produces `finished` when the tracker goes `working -> idle`, and `needs_input` when it
       enters `attention` (`terminal-activity-tracker.ts:22-36`,
       `websocket-server.ts:220-232`). The tracker rules are: `set("idle")` from `working` becomes
       `idle+finished`; a second `set("idle")` while `finished` is ignored; `set("attention")` becomes
       `idle+needs_input`; `clearAttention()` only clears a reason; `interrupt()` clears only from
       `working` and never produces `finished` (`terminal-activity-tracker.ts:22-55`).
    4. Delivery: a client that subscribed to the event by name receives it; a legacy client falls back to its
       terminal directory subscription (`websocket-server.ts:3236-3249`). The message is never delivered on
       the per-terminal `subscribe_terminal` stream.
    5. Rust reuses the feed and its owned-subscription tagging: `state.push_events` (`crates/paseo-daemon/src/state.rs:176`),
       `pushed_to` and `tagged` (`crates/paseo-daemon/src/ws.rs:880-925`), the same path
       `agent_attention_required` already uses (`crates/paseo-daemon/src/attention.rs:55-85`).
    6. The activity change must re-emit `terminals_changed` for every directory subscription, the way upstream
       does (`packages/server/src/terminal/terminal-manager.ts:232-244`), through the existing
       `TerminalEvent::Changed` path (`crates/paseo-daemon/src/ws.rs:308-341`).

S4. The activity route, its environment and the user interrupt.
    1. `POST /api/terminal-activity` on the daemon's own listener, deliberately outside the bearer auth:
       loopback remote only (`127.0.0.1`, `::1`, `::ffff:127.0.0.1`), body
       `{terminalId, token, state}` with `state` one of `["running", "idle", "needs-input"]`
       (`packages/server/src/server/bootstrap.ts:258-298, 820-825`).
    2. Mapping: `running` -> `working`, `idle` -> `idle`, `needs-input` -> `attention`
       (`bootstrap.ts:264-268`).
    3. Answers: non-loopback `403 {"error":"Forbidden"}`; invalid body
       `400 {"error":"Invalid terminal activity report"}`; bad or unknown token, or a terminal that cannot
       be updated, `403 {"error":"Forbidden"}`; success `204` with no body; failure
       `500 {"error":"Failed to update terminal activity"}` (`bootstrap.ts:279-313`).
    4. Each terminal gets its own token, and every create bakes three variables into the shell:
       `PASEO_TERMINAL_ID`, `PASEO_ACTIVITY_TOKEN` and `PASEO_TERMINAL_ACTIVITY_URL`
       (`packages/server/src/terminal/terminal-manager.ts:370-380`, merged into the PTY env at
       `packages/server/src/terminal/terminal.ts:738-746`). The URL is `http://<host>:<port>/api/terminal-activity`
       built from the bound listen target (`bootstrap.ts:247-256`); this daemon already holds that value as
       `DaemonState.listen` (`crates/paseo-daemon/src/state.rs:158-159`).
    5. A user interrupt (Ctrl-C or Escape) clears a working terminal without producing `finished`
       (`packages/server/src/terminal/terminal.ts:188, 1092-1095`; tracker `:50-55`). The Rust input path is
       `apply_terminal_input` (`crates/paseo-daemon/src/ws.rs:1541-1544`).
    6. The hook that reports is an installed CLI call (`packages/cli/src/commands/hooks.ts:92-115`): a 500 ms
       POST that fails silently. This phase injects the environment an installed hook reads; it does not
       install hooks nor add a Rust `hooks` subcommand (S7).

S5. Archiving a workspace kills its terminals, on the message the app sends.
    1. The app archives with `archive_workspace_request` and waits for `archive_workspace_response` with
       no client timeout (`packages/client/src/daemon-client.ts:3343-3357`,
       `packages/app/src/workspace/workspace-archive.ts:162`). This daemon models neither message and drops
       unknown frames (`crates/paseo-daemon/src/ws.rs:1547`), so archiving a workspace from the app is
       unanswered today.
    2. Request `{type:"archive_workspace_request", workspaceId, requestId}`
       (`messages.ts:3015-3019`). Response `{type:"archive_workspace_response",
       payload:{requestId, workspaceId, archivedAt: string|null, error: string|null, canceled?}}`
       (`messages.ts:5167-5176`).
    3. Behaviour: an unknown workspace fails with `Workspace not found: <workspaceId>`
       (`packages/server/src/server/session.ts:8389-8392`). Success answers the registry's `archivedAt`
       (`:8445-8455`). Any failure answers `archivedAt: null` and the error message, falling back to
       `Failed to archive workspace` (`:8456-8470`). An undo answers `canceled: true` with
       `Workspace archive was undone` (`:8431-8441`).
    4. Order: the terminals of the workspace die inside the workspace teardown, concurrently with agent
       archival and strictly before the workspace record is archived; the workspace remove update is
       emitted last (`packages/server/src/server/workspace-archive-service.ts:740-783, 181-274`).
    5. `killTerminalsForWorkspace` selects by `workspaceId` (a terminal without one is never selected),
       detaches the stream first so `terminal_stream_exit` leaves, then kills and waits
       (`workspace-archive-service.ts:830-881`).
    6. The Rust teardown is `crates/paseo-daemon/src/worktrees.rs:450-485` today: it writes the registry,
       pushes `workspace_update` Remove, archives agents and removes the directory, and never touches
       `state.terminals`. Both entry points share one teardown; the terminal kill happens before the registry
       write and reuses `TerminalManager` and `TerminalEvent::Changed` (`crates/paseo-daemon/src/terminal/manager.rs:268-283`).

S6. Advisories, each resolved with evidence.
    1. `stripAnsi`: upstream reads the xterm buffer's plain text (`translateToString(true).trimEnd()`) and only
       then applies `stripAnsi` (`packages/server/src/terminal/terminal-capture.ts:54-58`), so the visible
       buffer is already plain and both values return the same lines. This daemon does the same and says so in
       the doc comment; a test pins that both values return the plain screen. No ANSI path is invented.
    2. Path containment: `is_within` is a bare `Path::starts_with` with no normalisation and no test
       (`crates/paseo-daemon/src/terminal/manager.rs:330-334`). It compares path components and folds case on
       Windows, and a test pins both.
    3. Workspace resolution follows upstream: resolve both paths, an exact match wins (preferring a
       non-archived record), otherwise the longest non-archived cwd that is a path prefix of the resolved cwd,
       skipping the user home (`packages/server/src/server/resolve-workspace-id-for-path.ts:17-60`). Today the
       daemon demands an exact two-way match (`crates/paseo-daemon/src/ws.rs:361-384`), so a terminal created
       in a subdirectory is refused with `workspaceId is required`.
    4. Stale prose: `crates/paseo-daemon/tests/close_items.rs:3-5` still says a terminal always reports
       `success: false`, and the test name at `:124` says the same while asserting a nonexistent id. Both
       corrected; behaviour unchanged.
    5. #27: `retain_visible` filters after the page is built (`crates/paseo-daemon/src/ws.rs:2234, 2273-2278`),
       so a page whose rows are all notifications answers empty with cursors past it. The filter moves before
       paging, and a test pins a `Notification`-only page.
    6. #23: `update_thread_archive(..., archived=false)` is a dead branch with no caller
       (`crates/paseo-daemon/src/codex/session.rs:331-378`, only caller `crates/paseo-daemon/src/removal.rs:112`
       passes `true`). The unarchive branch is removed rather than kept unexercised.

S7. Out of scope, named so it is not silently dropped.
    1. P7 relay/hub; Claude conversation rewind; Codex provider subagents and `imageView`.
    2. Installing agent hooks into agent configs, and a Rust `paseo hooks` subcommand: this phase bakes the
       environment an installed hook already reads (S4.4).
    3. OSC 633 auto title, `isScript`, the detached terminal worker, scrollback replay and the `Snapshot`
       opcode (already recorded in `odd/tasks/terminals-p2.md` S11 and S14).
    4. The Codex advisories: the post-turn cached snapshot served by the 1 s poll, the unbounded deferred
       fetches that outlive a socket, and the `cached_snapshot` doc block glued to the wrong function.
    5. Workspace archive undo: `workspace.archive.undo.request` and the `canceled` answer.

S8. Architecture and build rules. Only the five existing crates; no new dependency. MSRV 1.89,
    `unsafe_code = "forbid"`, `clippy::all` + `clippy::pedantic` clean, at most 100 lines per function
    including `#[cfg(test)]`. Wire shapes mirror S2-S5 and omit absent optionals. The socket never awaits a
    provider read; every new owned family is added to `release()` in `crates/paseo-daemon/src/ws.rs` so
    `subscription.release.request` releases it. Reuse `TerminalManager`/`TerminalEvent` for every terminal
    push, `state.push_events` + `pushed_to`/`tagged` for the announcement, and the existing workspace
    teardown for the archive; no second persistence, settlement or dispatch path.

S9. Tests, RED-first. Proto: one round-trip test per new message and catalog entry. Tracker: one test per
    transition in S3.3, including the ignored second idle and the interrupt. Route: 400 for a bad body, 403 for
    a bad token and for an unknown terminal, 204 for a good report, and the activity visible in the directory.
    Environment: a spawned shell prints `PASEO_TERMINAL_ACTIVITY_URL`, `PASEO_TERMINAL_ID` and
    `PASEO_ACTIVITY_TOKEN`. Attention: a hook `idle` after `running` announces `finished` with the title
    and body, a hook `needs-input` announces `needs_input`, an interrupt announces nothing, and the copy
    carries the `subscriptionId` of the socket that named the event. Archive: the request answers with
    `archivedAt`, an unknown id answers `Workspace not found: ...`, the workspace's terminals are killed and
    their streams get `terminal_stream_exit`, and a sibling workspace's terminals survive. Advisories: the
    capture test (S6.1), the containment test (S6.2), the longest-prefix test (S6.3) and the #27 page test.
    No test runs the real `codex` or `claude`; a shell like `cmd.exe /d /s /c` is the controlled child.
    Loopback tests run outside the sandbox; unit tests run sandboxed. The P2 probe grows checks for attention
    and archive, and the P4.1/P4.2 probes still pass.

S10. Deliberate divergences, filled with evidence as each unit lands (never silently):
     1. `shouldNotify` is `true` on every copy instead of being elected per client: this daemon tracks no
        presence or focus, the same reason `agent_attention_required` does it
        (`crates/paseo-daemon/src/attention.rs:1-11`).
     2. A legacy socket hears the announcement on the global feed, because this daemon's legacy path is the
        feed, not a directory-subscription filter (`crates/paseo-daemon/src/ws.rs:880-925`). The directory
        fallback of S3.4 is therefore broader here.
     3. `archive_workspace_request` never answers `canceled`: this daemon has no archive undo.
     4. Path containment folds case on Windows while upstream compares resolved strings
        (`resolve-workspace-id-for-path.ts:22-45`); recorded as the authorized advisory fix.
     5. A workspace's terminals are killed with the in-process kill path, with no graceful-then-forced wait
        (`workspace-archive-service.ts:865-880`): the PTYs are this daemon's own children.
     6. `changedAt` stays epoch milliseconds, as upstream's number, instead of this daemon's RFC-3339
        timestamps.
     7. No hook installation and no Rust `hooks` subcommand: only the environment is injected.

S11. Closure: full verification at the head of the branch (`fmt --all --check`, `clippy --workspace
     --all-targets`, `cargo test --workspace --no-fail-fast`), the P2 probe with its new attention and
     archive checks plus the P4.1/P4.2 probes, an independent read-only review of the complete diff, one bounded
     correction batch and a scoped recheck. High-risk items expected to fire: item 3 (the wire grows and an
     archive contract is added), item 4 (the activity mutex across the socket, the hook route and the terminal
     threads), item 5 (new child environment), item 2 (a loopback route outside the bearer auth), item 1 (an
     archive destroys records and processes).

## Tasks

T1. Terminal activity and attention wire, and the archive workspace message pair. S2, S3, S5, S7, S8, S9, S10.
    Route: inline. Status: done (`af3a9b12c`).
    Files: `crates/paseo-proto/src/terminal.rs`, `crates/paseo-proto/src/session.rs`,
    `crates/paseo-proto/src/binary.rs`.

T2. Activity tracking, the hook route, the shell environment and the announcement. S2, S3, S4, S8, S9, S10.
    Route: inline. Status: done (`893b4c81f`).
    Files: `crates/paseo-daemon/src/terminal/manager.rs`, `crates/paseo-daemon/src/terminal/session.rs`,
    `crates/paseo-daemon/src/terminal/mod.rs`, `crates/paseo-daemon/src/server.rs`,
    `crates/paseo-daemon/src/ws.rs`, `crates/paseo-daemon/src/state.rs`,
    `crates/paseo-daemon/tests/terminals.rs`, `crates/paseo-daemon/tests/terminal_stream.rs`.

T3. Archive a workspace: answer, tear down, and kill its terminals. S1, S5, S8, S9, S10.
    Route: inline. Status: done (`0fe098663`).
    Files: `crates/paseo-daemon/src/worktrees.rs`, `crates/paseo-daemon/src/ws.rs`,
    `crates/paseo-daemon/src/terminal/manager.rs`, `crates/paseo-daemon/tests/terminals.rs`,
    `crates/paseo-daemon/tests/terminal_stream.rs`.

T4. Advisory sweep: capture prose, path containment, workspace resolution, stale test prose, #27 and #23.
    S6, S8, S9. Route: inline. Status: done (`08d7b650d`).
    Files: `crates/paseo-daemon/src/terminal/session.rs`, `crates/paseo-daemon/src/terminal/manager.rs`,
    `crates/paseo-daemon/src/terminal/mod.rs`, `crates/paseo-daemon/src/ws.rs`,
    `crates/paseo-daemon/src/codex/session.rs`, `crates/paseo-daemon/tests/terminals.rs`,
    `crates/paseo-daemon/tests/close_items.rs`.

T5. Closure: full verification, the probes, the review and the ledger record. S9, S10, S11.
    Route: inline. Status: done (`6f59a2f54`, `b40f75fcf`). Files: `odd/tasks/terminals-p2-closure.md`,
    `guidelines/08-terminal.md`, `guidelines/33-client-parity-findings.md`.

## Log

L1 (user request, verbatim):

    Acá va, listo para pegar en la sesión nueva.

    ---

    # Handoff — Paseo daemon Rust rewrite, fase siguiente (cerrar P2 o P7, o subagents de Codex)

    Sos el orquestador de la fase siguiente. Leé todo este brief antes de actuar. Respondé en español
    rioplatense (voseo), corto, una pregunta por vez, y esperá. Todo artefacto que escribas (código,
    comentarios, commits, docs, feature documents, prompts de subagentes) va en inglés.

    ## 0. Obligatorio antes de tocar nada: cargar la skill feature-ledger

    La skill ya está instalada como `aperture:feature-ledger`. Probalá primero el tool `skill` con ese id.
    Si no la resuelve, este camino funciona y es el autoritativo:

    1. `tools.aperture.aperture_get_skill({ name: "feature-ledger" })` para ver el manifiesto.
    2. `tools.opencode.read_mcp_resource({ server: "aperture", uri: "skill://personal/feature-ledger/SKILL.md" })`.
    3. Leé también `references/protocol.md`, `references/ledger-format.md`, `references/commits.md`,
       `references/closure.md`, `assets/ledger-template.md`.
    4. El linter: bajá `skill://personal/feature-ledger/scripts/ledger-check.mjs` a
       `C:\Users\Baltasar\AppData\Local\Temp\opencode\ledger\ledger-check.mjs` y corré
       `node ledger-check.mjs <archivo>` después de cada edición del ledger. Tiene que decir `OK`.

    Reglas duras que no se negocian: read-only hasta que el alcance esté autorizado; L1 del ledger es el
    pedido del usuario **verbatim**; toda afirmación sobre el upstream lleva `path:line`; RED observado antes
    del GREEN; una unidad = un commit convencional con su código, tests y docs; divergencia registrada en el
    momento; nunca anunciar una capacidad que no funciona; nada de push, PR ni merge sin palabra explícita.

    ## 1. Estado del repositorio (verificá, no confíes)

    - Repo: `H:\GitHub Projects\paseo-rustico`, branch `rust-rewrite`, HEAD **`38beecf83`**.
    - `cargo fmt --all --check` limpio; `cargo clippy --workspace --all-targets` 0 warnings;
      `cargo test --workspace --no-fail-fast` **1042 passed / 0 failed / 0 ignored**.
    - 13 commits en `c655c8a9d..38beecf83` (fase P2 terminales), nada pusheado, sin PR. Nunca pushees, abras
      PR ni mergees sin palabra explícita del usuario.
    - `.gitignore` tiene un cambio preexistente sin commitear (agrega `.atl/`). **Nunca lo stages.** Nunca
      `git add -u` ni `git add .`: solo paths explícitos, y commiteá con `git -c core.safecrlf=false commit`,
      mensajes convencionales, sin `Co-Authored-By` ni atribución de IA.
    - `cargo` y `rustfmt` no están en el PATH: usá `C:\Users\Baltasar\.cargo\bin\cargo.exe` y
      `C:\Users\Baltasar\.cargo\bin\rustfmt.exe`.
    - Solo existen cinco crates: `paseo-model`, `paseo-proto`, `paseo-store`, `paseo-daemon`, `paseo-cli`.
      No crees crates nuevos por reflejo.
    - Engram: `mem_current_project` y después `mem_context(project: "paseo-rustico")`. P2 está en **#4822**
      (cierre de fase) y **#4823** (session summary). P4.3 en #4821, P4.2 en #4819. Espejá decisiones y cierre ahí además del feature document.
    - Referencia upstream (solo lectura salvo scripts de probe):
      `H:\GitHub Projects\paseo-upstream-client`. `packages/protocol/src/messages.ts` manda en el wire.

    ## 2. Qué se entregó en P2 (no lo re-descubras)

    Documento: `odd/tasks/terminals-p2.md` (leelo entero, en especial `## Specs` S2-S16 y `## Log` L5-L10).
    Sección `### P2 — Terminals` al final de `guidelines/33-client-parity-findings.md` y `## 13` en
    `guidelines/08-terminal.md`.

    - `9ecf7d08a` wire completo de terminales en `paseo-proto` (18 mensajes en `KnownMessage::TYPES`).
    - `9c27b80d6` **#21 de P4.3 cerrado**: cola diferida por socket (`mpsc`) y el fetch de historial Codex
      corrido en una task; el poll de 1 s lee la caché en vez del child.
    - `47a4ffb64` manager de PTY (`portable-pty` + `vt100`): create/list/kill/`close_items`, suscripción de
      directorio (`terminal-directory:<workspaceId>::<cwd>`, `terminal-host` sin scope).
    - `0a7891c97` stream: slots `0..=255`, restore legacy (`Restore`) y chunked (`ReplayBegin/Data/End`),
      input JSON y binario, resize con ownership (`claim`/`update`), `terminal_stream_exit`, resync ante lag.
    - `1370a1270` capture con índices negativos y clamp, `terminal.rename.request` con las tres negativas,
      título por OSC 0/2.
    - `4faa5c2d4` `terminalCollection` reclamada.
    - `bf18e6c62` corrección de los **4 blockers** del review: quoting de `.cmd`/`.bat` por script generado,
      `subscription.release.request` libera terminales, cwd inexistente rechazado, reader con `Weak` (no
      fuga hilo/handles/pantalla).
    - **Dependencias nuevas**: `portable-pty 0.9`, `vt100 0.18`, y el pin `serial2 = "=0.2.30"` (el GNU
      toolchain no tiene `dlltool`; 0.2.31+ usa windows-sys 0.61 raw-dylib y el build falla).
    - **Probes** (repo upstream): `parity-probe-p2-terminals.mjs` + `run-p2-probe.ps1` (puerto 6883) **13/13**;
      `run-p42-probe.ps1` (6882) **14/14**; `run-p41-probe.ps1` (6881) **17/17**. Plantilla: sockets raw con
      `{type:"session",message:{...}}` en ambas direcciones (`hello` y `ping` van pelados), home aislado,
      kill por el PID dueño del puerto, verificación de que no sobreviva ningún `fake-*` ni el daemon.
    - **Invariantes nuevas**: el socket nunca awaitea una lectura de provider; cada familia owned nueva tiene
      que sumarse a `release()` en `ws.rs` o filtra slots; el reader de un PTY nunca tiene una referencia
      fuerte al `Terminal`; un `create` valida `cwd.is_dir()` antes de spawnear.

    ## 3. Huecos que siguen abiertos

    1. **Attention/activity de terminales**: `terminal_attention_required` no se emite, no hay buckets de
       actividad (`idle`/`working`/`attention`), ni detección OSC 633, ni `PASEO_TERMINAL_ACTIVITY_URL` en el
       shell. `TerminalInfo.activity` no viaja. El cliente sabe mostrarlo.
    2. **Archivar un workspace no mata sus terminales**: upstream llama `killTerminalsForWorkspace`
       (`workspace-archive-service.ts`); acá quedan huérfanos hasta que el daemon para.
    3. **Advisories del review de P2** (registradas, ninguna regresión reproducida): capture y replay cubren
       sólo la pantalla visible; `stripAnsi` se parsea y no se usa; la resolución de workspace exige match
       exacto de cwd (el app siempre manda `workspaceId`); `is_within` en Windows compara case-sensitive; el
       poll de Codex sirve un snapshot cacheado tras un turno; los fetches diferidos son unbounded y
       sobreviven al socket; el doc block de `cached_snapshot` quedó pegado a `snapshot_for`; el comentario de
       `close_items.rs` sigue diciendo que los terminales siempre fallan.
    4. **P7 relay/hub** sin implementar.
    5. **Claude rewind** (S9 #4 de P4.3): upstream forkea con `sdk.forkSession` (SDK-only) y `files` con
       `enableFileCheckpointing`/`query.rewindFiles`; el daemon maneja el CLI pelado.
    6. **Codex provider subagents e imágenes**: items `collabAgentToolCall`/`subAgentActivity`/`imageView`
       se descartan; el cliente tiene `provider_subagents`, el daemon no lo reclama.
    7. **Advisories de P4.3**: #27 (`retain_visible` filtra después del paging) y #23 (rama muerta de
       `update_thread_archive`).

    ## 4. Alcance propuesto (confirmalo una sola vez antes de escribir)

    **Opción recomendada — cerrar P2.** Dos unidades de conducta y un barrido de advisories:

    - **Attention de terminales**: emisión de `terminal_attention_required` con `reason: "finished"|"needs_input"`,
      `shouldNotify`, `title`/`body`, y la suscripción de directorio que lo entrega a clientes legacy.
    - **Archivar workspace mata sus terminales**: `killTerminalsForWorkspace` en el camino de archive, con el
      push de directorio correspondiente.
    - **Advisories de terminales**: `stripAnsi` con efecto real o documentado como no-op, `is_within`
      case-insensitive en Windows, resolución de workspace por prefijo más largo, y limpieza de los
      comentarios viejos de `close_items`. #27 y #23 si entran limpios.

    **Opción alternativa 1 — P7 relay/hub.** La feature de red más grande que falta; fase propia.

    **Opción alternativa 2 — Codex subagents e imágenes.** Bounded, sin dependencias nuevas: mapear
    `collabAgentToolCall`/`subAgentActivity`/`imageView` a filas del timeline y reclamar `provider_subagents`.

    **La única pregunta de alcance** (después de verificar baseline y lanzar Wave 0):
    "¿Vamos por cerrar P2 (attention de terminales, matar terminales al archivar un workspace y los
    advisories), por P7 relay/hub, o por los subagents e imágenes de Codex?" Esperá la respuesta.

    ## 5. Método de trabajo y delegación (obligatorio)

    ### Unidades y commits
    1. Una unidad = una conducta independiente, con su código, tests y docs juntos.
    2. Vos escribís `odd/tasks/<fase>.md` **antes del primer edit de código** (fases 0-3 de la skill), sos
       dueño de todos los commits (1 commit convencional por unidad, paths explícitos), corrés la suite
       completa, el probe y el review.
    3. RED-first obligatorio: test que falla con la razón correcta, implementación, `rustfmt --edition 2021`
       solo en tus archivos, `cargo clippy -p <crate> --all-targets` 0 warnings, tests focalizados. Si una
       unidad no tiene RED posible, decilo en el ledger con la excepción y probá el contrato.
    4. Upstream manda en nombres, schemas y semántica; citá `archivo:línea`. Toda divergencia deliberada va al
       registro de divergencias del ledger. No inventes variantes de wire.
    5. Reusá lo que ya existe: `TerminalManager`/`TerminalEvent` para cualquier push de terminal,
       `subscription.release.request` para toda familia owned nueva, `session::remember_thread`,
       `session::disconnect`, `history::invalidate`, `runner::cancel_turn`, `finish_turn`,
       `session::settle_turn`. No dupliques persistencia, settlement ni despacho de frames.

    ### Delegación a subagentes
    Vos orquestás y escribís inline lo pequeño; un subagente toma una unidad solo por una razón nombrada:
    paralelismo real con superficies disjuntas, o el backstop de contexto. Dos writers en la misma crate se
    pisan el `cargo build`: **serializá por crate**. `paseo-daemon` es una sola crate, así que los writers van
    uno por vez; el paralelismo solo aplica a exploración read-only.

    - **Wave 0 (siempre, read-only, en paralelo)**: 3 agentes `explore`, citas `path:line`, máximo ~2k tokens
      cada uno, sin tocar el repo, cerrando con `## Key Learnings`:
      a) attention/activity upstream: cómo se calcula la actividad y el `attentionReason`, qué endpoint recibe
         los hooks (`PASEO_TERMINAL_ACTIVITY_URL`), qué es OSC 633, cómo se arma `terminal_attention_required`
         (`shouldNotify`, `title`, `body`) y qué exige el cliente.
      b) archive de workspace: `killTerminalsForWorkspace` y el orden con `workspace_update`/`archive_agent_request`.
      c) inventario de los advisories de §3 contra el código y los tests actuales, y qué cubre hoy el probe P2.
    - **Writers**: uno por unidad, en serie. Cada prompt debe incluir, sin excepción:
      1. `Repo`, branch, HEAD esperado, y "el parent es dueño de git: nunca corras git mutante ni commitees".
      2. "Leé primero `odd/tasks/<fase>.md` hasta `## Log`; tu unidad es Tn, specs Sn".
      3. La unidad con conducta esperada y la cita upstream exacta.
      4. **`## Allowed edit surfaces`** con paths explícitos (nunca `.`, nunca un root, nunca un path
         absoluto), y nada fuera de eso; si necesita otro archivo, que pare y lo reporte.
      5. Invariantes que debe reusar y qué no puede duplicar.
      6. Test-first con RED observado y la lista mínima de casos.
      7. **Verificación exacta** con los binarios completos (`cargo test -p paseo-daemon --lib`,
         `--test terminals`, `--test terminal_stream`, `--test codex_runner`, `--test claude_runner`,
         `--test removal`, `clippy ...`, `fmt --check`) y "no corras la suite completa ni tests que bindeen
         loopback; eso lo hace el parent".
      8. Formato de reporte: archivos, API pública, RED/GREEN con conteos, divergencias para el registro.
      9. Cierre con `## Key Learnings` de 1-5 oraciones factuales.
    - **Reviewer**: subagente `general` read-only, sobre el rango de commits del feature, con lentes
      explícitas (correctitud de protocolo, ciclo de vida, seguridad, regresión de Codex/Claude, compat de
      wire, tests que prueban lo que dicen). Blocker = defecto causado por el cambio o spec incumplida que
      reproduce con input realista; preexistente o fuera de dominio = advisory. Un solo batch de corrección
      acotado y un recheck limitado a esos blockers.
    - **Padre**: revisá cada diff contra su superficie antes de commitear, corré `fmt`, `clippy --workspace` y
      la suite completa, reruneá el probe P2 y los de P4.1/P4.2 si cambia el wire, y actualizá docs y Engram.

    ## 6. Trampas de este entorno Windows

    - **Sandbox**: tests que bindean/conectan loopback fallan con WinError `10013` en sandbox, y `git commit`
      falla en `.git/index.lock`. Probá sandboxed para `fmt`/`clippy`/`cargo build`/tests unitarios; usá
      `BypassSandbox: true` para loopback, probes y commits.
    - **Herramientas**: no hay `dlltool` en el toolchain GNU. No subas `serial2` ni cambies el pin sin
      verificar; cualquier crate nuevo que traiga windows-sys 0.61 con raw-dylib va a romper el link.
    - **`read` trunca**: devuelve como máximo una página (2000 líneas / 50 KB). Nunca leas y reescribas un
      archivo grande: `guidelines/33-client-parity-findings.md` ya pasa las 2.800 líneas. Para agregar,
      appendé con `Bun.file`/`Bun.write` y verificá con `git diff --numstat` que solo haya líneas agregadas.
    - **PowerShell 5.1**: `;` en vez de `&&`; nada de backticks dentro de template literals; no uses `>` para
      escribir archivos (redirige en UTF-16).
    - **PTY**: ConPTY pregunta `ESC[6n` al arrancar y bloquea la shell si no le contestás; el daemon ya lo
      responde. ConPTY no hace EOF mientras el master vive: la salida se detecta con `Child::try_wait`.
      Cualquier `Arc<Terminal>` extra en un hilo nuevo vuelve a filtrar hilos y pantallas.
    - **`.cmd`/`.bat`**: portable-pty re-cotea los argumentos, así que el target se corre desde un script
      generado en `$PASEO_HOME/terminal-scripts/<id>.cmd`; un argumento con `"` se rechaza. No vuelvas a
      pasar una línea pre-escapada como un argumento.
    - **Sockets owned**: cualquier push nuevo necesita su `subscriptionId` en el payload y su familia en
      `release()`, o el cliente real no lo ve y `subscription.release.request` filtra estado.
    - **Procesos en probes**: matá el daemon por el PID dueño del puerto
      (`Get-NetTCPConnection -LocalPort <port>`) y verificá que no sobreviva ningún `fake-*`. Nunca corras el
      `codex` ni el `claude` reales.
    - **`serde_json` ordena claves**: compará valores parseados, nunca strings JSON crudos.
    - **Frames**: `{type:"session", message:{...}}` en ambas direcciones; `hello` y `ping` van pelados. Un
      frame mal envuelto no da error, simplemente no se contesta.
    - **`clippy::pedantic` + `too_many_lines` (100 líneas)** aplica también a funciones `#[cfg(test)]`;
      `struct_excessive_bools` castiga más de 3 bools en un struct.
    - **Tests del fake-codex**: un test a la vez por binario (mutex `CAPTURE`), porque las env son del proceso.

    ## 7. Primer paso

    1. Engram: `mem_current_project` y después `mem_context(project: "paseo-rustico")`; leé `#4822` y `#4823`.
    2. Cargá la skill feature-ledger como dice §0, incluido el linter.
    3. Baseline: `git status --short`, `git rev-parse --short=9 HEAD`,
       `cargo fmt --all --check`, `cargo clippy --workspace --all-targets`,
       `cargo test --workspace --no-fail-fast` (debe dar 1042).
    4. Leé `odd/tasks/terminals-p2.md` hasta `## Log` y `## 13` de `guidelines/08-terminal.md`.
    5. Wave 0 en paralelo, read-only (los tres exploradores del punto 5).
    6. Recién ahí hacé la única pregunta de alcance y esperá.

L2 (baseline, verified not trusted): HEAD `38beecf83`, branch `rust-rewrite`; working tree carries only the
pre-existing ` M .gitignore`; `cargo fmt --all --check` clean; `cargo clippy --workspace --all-targets`
0 warnings; `cargo test --workspace --no-fail-fast` **1042 passed / 0 failed / 0 ignored** (57
`test result: ok` lines).

L3 (exploration, read-only, Wave 0): activity is a four-value model (`idle|working|attention` plus
`finished|needs_input`) produced only by agent-hook POSTs and by a user interrupt, never by output volume
(`docs/terminal-activity.md:9`, `terminal-activity.ts:3-16`); the hook route is
`POST /api/terminal-activity`, loopback-only with a per-terminal token (`bootstrap.ts:258-313`); OSC 633
parses only `D` and feeds script-runtime exit detection, never attention (`terminal.ts:870-884`). Attention
travels to a modern client only through an explicit event subscription, with the directory subscription as the
legacy fallback (`websocket-server.ts:3236-3249`); activity reaches both through `terminals_changed`, which
is re-emitted on every activity change (`terminal-manager.ts:232-244`). Archive: the app sends
`archive_workspace_request` (`daemon-client.ts:3343-3357`) and this daemon does not model it, so the gap is
bigger than killing terminals; upstream kills a workspace's terminals inside the teardown, before the record is
archived (`workspace-archive-service.ts:740-883`). Advisories: `stripAnsi` is parsed and dropped
(`crates/paseo-daemon/src/ws.rs:456-472`) and upstream's buffer text is already plain
(`terminal-capture.ts:54-58`); `is_within` has no test (`crates/paseo-daemon/src/terminal/manager.rs:330-334`);
#27 filters after paging (`crates/paseo-daemon/src/ws.rs:2234`); #23 is a dead branch
(`crates/paseo-daemon/src/codex/session.rs:331-378`). The P2 probe asserts terminal CRUD, replay and capture,
nothing about attention or archive (`parity-probe-p2-terminals.mjs:15-29`).

L4 (T1 delivered, commit `af3a9b12c`): `TerminalInfo.activity` is on the wire with `TerminalActivityState`
(`idle|working|attention`), `TerminalAttentionReason` (`finished|needs_input`) and an epoch-millisecond
`changedAt`; `terminal_attention_required` carries the upstream payload; `archive_workspace_request` /
`archive_workspace_response` are modelled with both nullable fields always present and `canceled` optional.
RED, observed by mutation: dropping `"terminal_attention_required"` from `TYPES` made
`the_terminal_family_is_in_the_catalog` panic at `session.rs:2164` ("terminal_attention_required" is not
modelled); restored. GREEN: proto 181 passed (was 174), workspace 1049 passed / 0 failed (was 1042), clippy 0,
fmt clean. `Terminal::info()` answers `activity: None` so the daemon keeps building until T2 tracks it; no
capability is claimed before it works.

L5 (T2 delivered, commit `893b4c81f`): `crates/paseo-daemon/src/terminal/activity.rs` holds the tracker
(`set`, `interrupt`, `snapshot`, with upstream's transitions), the title table and the announcement;
`Terminal` carries a token and the tracker, `info()` serves the snapshot, each create bakes
`PASEO_TERMINAL_ID`, `PASEO_ACTIVITY_TOKEN` and `PASEO_TERMINAL_ACTIVITY_URL` into the child,
`POST /api/terminal-activity` (loopback, per-terminal token, `204`/`400`/`403`) applies a report, and
an activity change re-emits the directory while a finished or needs-input transition sends
`terminal_attention_required` on the feed, tagged with the `subscriptionId` of an owned socket that named
the event. RED, observed before the implementation: the five new integration tests failed because the shell
carried no environment ("no PASEO_ACTIVITY_TOKEN appeared in ... %PASEO_ACTIVITY_TOKEN%"). GREEN:
`terminals` 18 (was 12), lib 385 (was 378), workspace 1062 passed / 0 failed (was 1049), clippy 0, fmt
clean. `shouldNotify` is true on every copy per S10.1.

L6 (T3 delivered, commit `0fe098663`): `archive_workspace_request` is answered. The handler resolves the
workspace id, runs the existing teardown scoped to it, and answers `archive_workspace_response` with the
record's `archivedAt` or the plain-string error, including upstream's `Workspace not found: <id>`. The
teardown now kills the workspace's PTYs (`TerminalManager::kill_for_workspace`) before `archive_registry`,
so an attached stream receives `terminal_stream_exit` and every directory subscription re-emits an empty
list, while a sibling workspace's terminal survives. RED, observed before the implementation: all three new
tests failed with "timed out waiting for a frame", because the message was dropped as unknown. GREEN:
`terminals` 22 (was 18), workspace 1066 passed / 0 failed (was 1062), clippy 0, fmt clean. `canceled` is
never sent (S10.3) and the kill has no grace period (S10.5).

L7 (T4 delivered, commit `08d7b650d`): `is_within` compares components and folds case on Windows;
workspace resolution takes an exact match first and otherwise the longest active workspace whose
directory contains the request, skipping the home, so a terminal created in a subdirectory is no longer
refused; `visible_page` drops the rows a socket cannot show before paging; `archive_thread` replaces
the dead `update_thread_archive(..., false)` branch; `capture_lines` documents that `stripAnsi`
cannot change a plain screen and a test pins both values; the stale `close_items` doc and test name are
corrected. RED observed twice: `containment_compares_components_and_folds_case_on_windows` panicked on
the case assertion, and `a_terminal_in_a_subdirectory_belongs_to_the_workspace_that_contains_it`
answered "workspaceId is required"; #27's RED was observed by writing `visible_page` with the old
order, which left the page empty (left 0, right 1). `stripAnsi` and #23 had no RED: the capture
behaviour already matched upstream and being explicit about it is the fix the advisory asked for, while
#23 removes dead code. GREEN: workspace 1070 passed / 0 failed (was 1066), `terminals` 24, clippy 0,
fmt clean.

L8 (T5 delivered, commits `6f59a2f54` and `b40f75fcf`, plus the earlier docs commits): closure. The
independent read-only review ran over `38beecf83..45f4cae24` with its own probes and reported **0 blockers
and 7 advisories**. Four were defects of this change and were fixed in one batch (`6f59a2f54`): the
interrupt test could not fail because the frame reader swallowed the announcement (it now scans every frame
before its list request and asserts a positive control, a directory push, so the silence is proven), path
resolution never normalized dots and dropped upstream's archived exact match (both now implemented and
pinned), a wildcard IPv6 bind baked an IPv4 URL (it now maps `::` to `[::1]` as upstream does), and the
loopback gate of the unauthenticated route had no test (a unit test covers v4, v6, the v4-mapped form and
two remote peers). Three advisories are recorded rather than changed: the filtered page copies the
projection only when a socket hides notifications and such a row exists (mitigated; the residual O(n) is
the price of correct cursors), the token compare is not constant time (upstream's is not either), and the
capture test cannot distinguish a future ANSI-stripping implementation because the screen text is already
plain. The pre-existing remove-update ordering in `run_archive` is recorded as an advisory of its own.

Final verification at `b40f75fcf`: `cargo fmt --all --check` clean; `cargo clippy --workspace
--all-targets` 0 warnings; `cargo test --workspace --no-fail-fast` **1072 passed / 0 failed / 0 ignored**
(was 1042 at the baseline, +30 for this feature); `run-p2-probe.ps1` **17 of 17** on port 6883 (the
original thirteen plus the activity environment, the finished announcement, the activity snapshot and the
archive), `run-p42-probe.ps1` **14 of 14** and `run-p41-probe.ps1` **17 of 17** unchanged. Commits of the
feature: `af3a9b12c` (T1), `893b4c81f` (T2), `0fe098663` (T3), `08d7b650d` (T4), `45f4cae24`
(docs), `6f59a2f54` (review fixes), `b40f75fcf` (this record). Nothing is pushed and no PR was opened.
    Risk: item 1 (an archive destroys workspace records and running processes), item 2 (a loopback route
    outside the bearer auth, gated by a per-terminal token), item 3 (the wire grows and a new archive
    contract is served), item 4 (the activity mutex is shared by the socket, the HTTP route and the
    terminal threads), item 5 (every child now carries three new environment variables).
