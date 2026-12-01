# Terminal agent hooks - installing the loop that makes attention real

Objective: close the terminal attention loop end to end - a `paseo hooks <agent> <event>` subcommand that reports activity from the environment a terminal already bakes, agent hooks installed behind `enableTerminalAgentHooks`, and the flag reported truthfully on the wire.
Branch: `rust-rewrite`. Delivery: one conventional commit per work unit on the existing branch, local only; no push, PR or merge without explicit user word.
Test runner: `C:\Users\Baltasar\.cargo\bin\cargo.exe test --workspace --no-fail-fast`; rustfmt at `C:\Users\Baltasar\.cargo\bin\rustfmt.exe`.

## Specs

S1. Scope, quoted verbatim from the handoff option and the answer:

    Handoff option: "**Opción alternativa 1 — cerrar el loop de attention.** Instalar los hooks de agente y
    agregar el subcomando `paseo hooks <agent> <event>` al `paseo-cli` que postea a
    `PASEO_TERMINAL_ACTIVITY_URL` con el token, con timeout corto y fallo silencioso. Bounded, sin
    dependencias nuevas, y convierte la atención de terminales en una capacidad real de punta a punta."

    Question: "¿Vamos por P7 relay/hub, por instalar los hooks de agente y el subcomando `paseo hooks`, o por
    los subagents e imágenes de Codex?"
    Answer (verbatim): "Cerrar el loop de attention (Recomendada)"

S2. The CLI contract: `paseo hooks <agent> <event>`, and nothing else.
    1. Upstream defines the command with exactly two required positionals and no options,
       `new Command("hooks").description("Record agent hook activity").argument("<agent>", "Agent hook source")
       .argument("<event>", "Agent hook event")` (`packages/cli/src/commands/hooks.ts:21-27`), registered bare
       so it never connects to the daemon (`packages/cli/src/cli.ts:124`).
    2. All three environment variables are required and must be non-empty; otherwise the command is a silent
       no-op (`hooks.ts:54-61`): `PASEO_TERMINAL_ID`, `PASEO_ACTIVITY_TOKEN`,
       `PASEO_TERMINAL_ACTIVITY_URL`.
    3. The agent name is matched case-insensitively against the provider registry and the event is an exact,
       case-sensitive key; an unknown pair is also a silent no-op
       (`packages/server/src/terminal/agent-hooks/provider-registry.ts:72-73`, `hooks.ts:41-49`).
    4. The body is exactly `{ terminalId, token, state }` posted as `POST` with
       `content-type: application/json` to the environment URL (`hooks.ts:99-110`).
    5. The budget is 500 ms (an `AbortController` armed with `setTimeout(..., 500)`), and every failure is
       swallowed: no status inspection, no response parsing, no logging (`hooks.ts:100-116`).
    6. Nothing sets a non-zero exit code; a missing environment, an unknown pair, a refused POST and an aborted
       POST all exit 0 (`hooks.ts` has no `process.exit`/`process.exitCode`).
    7. The command must not resolve `PaseoHome`: it is driven only by the environment, so it must keep
       working when no home is resolvable and in any working directory (`cli.ts:124`).

S3. Event to state mapping, quoted from the providers.
    1. Claude (`packages/server/src/terminal/agent-hooks/claude/claude.ts:4-9`): `UserPromptSubmit: "running"`,
       `Stop: "idle"`, `StopFailure: "idle"`, `SessionEnd: "idle"`.
    2. Claude `Notification` is conditional (`claude.ts:28-35`): `needs-input` only when the stdin JSON
       carries `notification_type === "idle_prompt"`, otherwise nothing. The stdin read is a 100 ms race and
       is consumed only when the provider asks for it (`hooks.ts:63-90`).
    3. Codex (`packages/server/src/terminal/agent-hooks/codex/codex.ts:4-10`):
       `UserPromptSubmit/PreToolUse/PostToolUse: "running"`, `PermissionRequest: "needs-input"`,
       `Stop: "idle"`.
    4. The three states the route accepts are `running|idle|needs-input`, mapped by the daemon to
       `working|idle|attention` (`packages/server/src/server/bootstrap.ts:264-268`; the Rust route already
       does this at `crates/paseo-daemon/src/server.rs:400-418`).

S4. Installation, marker-based and idempotent.
    1. The wrapper is env-gated and execs the CLI; it embeds no reporting logic
       (`packages/server/src/terminal/agent-hooks/agent-hook-installer.ts:136-150`). Exact strings:
       POSIX `if [ -n "$PASEO_TERMINAL_ID" ]; then "${PASEO_HOOK_CLI:-paseo}" hooks <agent> <event>; fi`
       and Windows (Codex only) `if defined PASEO_TERMINAL_ID (if defined PASEO_HOOK_CLI ("%PASEO_HOOK_CLI%"
       hooks <agent> <event>) else (paseo hooks <agent> <event>)) else (exit /b 0)`.
    2. Marker matching is the literal substring `hooks claude` / `hooks codex`, so the placement rules
       depend on the exact spelling (`claude/claude.ts:11-36`, `codex/codex.ts:12-31`).
    3. Claude: directory `.claude`, file `settings.json`, override `CLAUDE_CONFIG_DIR`, events
       `[UserPromptSubmit, Stop, StopFailure, SessionEnd, Notification]`; each event is an array of
       `{ matcher: "", hooks: [ { type: "command", command: <posix>, timeout: 10 } ] }` appended after the
       user's entries; written as `JSON.stringify(config, null, 2) + "\n"`, with no `commandWindows`
       field (`claude/claude-settings.ts:33-53`).
    4. Codex: directory `.codex`, file `hooks.json`, override `CODEX_HOME`, events
       `[UserPromptSubmit, PreToolUse, PostToolUse, PermissionRequest, Stop]`; same shape plus
       `commandWindows` and `timeout: 10` (`codex/codex-settings.ts:44-58`).
    5. Boot install happens only when `enableTerminalAgentHooks` is true; enabling installs live, disabling
       uninstalls live, and shutdown never uninstalls (`terminal-agent-hook-setting.ts:20-41`,
       `docs/terminal-activity.md:105`). Installation preserves every user entry and never duplicates its own
       (`docs/terminal-activity.md:105`; tests `claude/claude.test.ts:73-86`).
    6. A config directory that does not exist is created; an unreadable or invalid existing file is an error
       that is logged and never aborts the daemon.

S5. The setting is real on the wire and on disk.
    1. `enableTerminalAgentHooks` is persisted in `config.json` and defaults to false
       (`server/daemon-config-store.ts:40,300,328`; `docs/terminal-activity.md:90`).
    2. The Rust wire shape already carries `enableTerminalAgentHooks` in `DaemonConfigPayload`, hardcoded
       to false at `crates/paseo-daemon/src/ws.rs:1988`; it must report the persisted value in every
       projection (`get_daemon_config_response`, `set_daemon_config_response`, `daemon_config_changed`,
       `crates/paseo-daemon/src/ws.rs:1963-1995`).
    3. It is mutable through `set_daemon_config_request`: the patch type is `DaemonConfigPatch`
       (`crates/paseo-store/src/config.rs:186-198`), and merge, persist, swap, broadcast then answer in that
       order (`crates/paseo-daemon/src/ws.rs:2036-2057`).
    4. A live change reconciles installation after the swap; a failed install or uninstall is logged, leaves
       the persisted value as the operator asked, and never fails the request or the daemon.

S6. The shell can find the CLI.
    1. Upstream sets `PASEO_HOOK_CLI` in the terminal environment and prepends the CLI directory to
       `PATH` (`packages/server/src/terminal/terminal.ts:389-392,410-422`), because the installed wrapper
       falls back to bare `paseo` only when it is absent.
    2. The Rust create path already bakes `PASEO_TERMINAL_ID`, `PASEO_ACTIVITY_TOKEN` and
       `PASEO_TERMINAL_ACTIVITY_URL` (`crates/paseo-daemon/src/terminal/manager.rs:206-210`); it must also
       bake `PASEO_HOOK_CLI` with `std::env::current_exe()` when that resolves, and never invent a value
       it cannot resolve.

S7. Out of scope, named so it is not silently dropped.
    1. The OpenCode plugin provider (`opencode/opencode-plugin.ts:73-82`): this daemon cannot launch
       OpenCode, so installing a plugin that only a runtime it does not run could fire would be a capability
       claim with no consumer.
    2. An `https://` hook URL: the daemon's own route is plain HTTP on loopback, and no TLS client is
       added.
    3. Worker-hosted terminals and `PASEO_HOOK_CLI` propagation to them: this daemon has no worker host.
    4. P7 relay/hub, Claude rewind, Codex provider subagents and images, OSC 633 auto title.
    5. Running the real `claude` or `codex` in any test or probe.

S8. Architecture and build rules. Only the five existing crates; no new crate and no new dependency. The
    CLI writes `hooks.rs` beside `main.rs` and uses only `std` for the POST: a `TcpStream` connect with
    the remaining budget, an HTTP/1.1 request with `Content-Length` and `Connection: close`, and a read
    that ignores the answer. The daemon adds `agent_hooks.rs` whose pure functions take resolved paths so
    tests never need the process environment; the module is the only writer of agent config files. MSRV
    1.89, `unsafe_code = "forbid"`, `clippy::all` + `clippy::pedantic` clean, at most 100 lines per
    function including `#[cfg(test)]`. No blocking call is added to a socket handler beyond the existing
    config write, and the install/uninstall after a swap runs best-effort with a log on failure.

S9. Tests, RED-first.
    1. CLI: one test per provider/event from S3 producing the exact state; unknown agent and unknown event
       produce nothing; a missing or empty environment variable produces no POST and exit 0; the POST body,
       method and content type are asserted against a local listener that serves one request; an unreachable
       or refusing URL exits 0 within the budget; `Notification` with `idle_prompt` posts
       `needs-input` and any other notification posts nothing; `--help` names the two positionals.
    2. Installer: one test per provider asserting the exact file path (honouring the environment override),
       the exact wrapper strings, `timeout: 10`, idempotency under a second install, preservation of a
       user's own hook entry, and uninstall removing only the marker entries.
    3. Setting: a config round-trip, the projection reporting the persisted value instead of false, a patch
       turning it on and off, and a live patch installing and uninstalling against a temporary config
       directory.
    4. Env: a spawned shell prints `PASEO_HOOK_CLI`.
    5. End to end: with the setting enabled and the installed Claude config in a temporary directory, invoking
       the built `paseo hooks claude UserPromptSubmit` with a terminal's environment makes the terminal
       `working`; `Stop` makes it `idle` with `finished` and emits `terminal_attention_required`.
    6. The probe (in the upstream checkout, next to the existing ones) drives the real binary: boots with the
       setting enabled, asserts the written config files, creates a terminal, runs the hook command with that
       terminal's environment, and asserts the directory activity and the announcement.
    7. Loopback tests run outside the sandbox; unit tests run sandboxed. The suite must go from 1072 to more
       with zero failures, and the P2, P4.1 and P4.2 probes must stay green.

S10. Deliberate divergences, filled with evidence as each unit lands (never silently):
     1. No OpenCode plugin install (S7.1), while the CLI still answers an unknown `opencode` pair as a
        silent no-op, which is upstream's behavior for an unknown provider
        (`provider-registry.ts:72-73`).
     2. The hook URL must be `http://`; anything else is a silent no-op. Upstream's `fetch` also speaks
        HTTPS, but this daemon's route is plain HTTP on loopback and no TLS client is added.
     3. The POST is a hand-written HTTP/1.1 exchange over `std::net::TcpStream` instead of `fetch`, with the
        same 500 ms budget, the same body, and the same silence about the answer.
     4. The CLI pins exit 0 for every failure path, including a provider or stdin error. Upstream leaves that
        path unspecified (`hooks.ts` has no try/catch), and a hook must never break the agent that spawned it.
     5. Claude receives upstream's POSIX wrapper and no `commandWindows` equivalent, because Claude's hook
        schema has none (`claude-settings.ts:33-53`); on Windows that wrapper needs a POSIX shell, which is
        upstream's inherited behavior and is stated in the docs.
     6. `enableTerminalAgentHooks` is persisted flat at the top level of `config.json`, consistent with
        this daemon's `mcp` and `relay` blocks, while upstream nests it under `daemon.`; the wire field
        is the existing top-level `enableTerminalAgentHooks`.
     7. Shutdown does not uninstall, matching upstream, so hooks stay on disk until the setting is disabled.
     8. A rewritten agent configuration is re-serialized by `serde_json` without `preserve_order`, so its
        keys are sorted; upstream keeps insertion order. Recorded by the review and not changed: fixing it
        needs a workspace-wide `serde_json` feature.

S11. Closure: full verification at the head of the branch (`fmt --all --check`, `clippy --workspace
     --all-targets`, `cargo test --workspace --no-fail-fast`), the new hooks probe plus the P2, P4.1 and
     P4.2 probes, an independent read-only review of the complete diff, one bounded correction batch and a
     scoped recheck. High-risk items expected to fire: item 1 (hooks are written into and removed from the
     user's agent configuration), item 3 (a persisted setting and a new CLI contract), item 5 (writes outside
     the Paseo home and a new child environment variable).

## Tasks

T1. The `paseo hooks` subcommand: argument parsing, the provider map, the stdin rule and the POST. S1, S2, S3, S8, S9, S10.
    Route: inline. Status: done (`1c6dbec24`).
    Files: `crates/paseo-cli/src/main.rs`, `crates/paseo-cli/src/hooks.rs`, `crates/paseo-cli/tests/hooks.rs`.

T2. Persist and serve `enableTerminalAgentHooks` instead of the hardcoded false. S5, S8, S9.
    Route: inline. Status: done (`1fc450af2`).
    Files: `crates/paseo-store/src/config.rs`, `crates/paseo-daemon/src/ws.rs`,
    `crates/paseo-daemon/tests/daemon_config.rs`.

T3. Install, reconcile and uninstall the Claude and Codex hooks, and bake `PASEO_HOOK_CLI`. S4, S5, S6, S7, S8, S9, S10.
    Route: inline. Status: done (`1bd813d6a`).
    Files: `crates/paseo-daemon/src/agent_hooks.rs`, `crates/paseo-daemon/src/lib.rs`,
    `crates/paseo-daemon/src/server.rs`, `crates/paseo-daemon/src/ws.rs`,
    `crates/paseo-daemon/src/terminal/manager.rs`, `crates/paseo-daemon/tests/agent_hooks.rs`,
    `crates/paseo-daemon/tests/terminals.rs`.

T4. Closure: docs, the hooks probe, full verification, the review and the ledger record. S9, S10, S11.
    Route: inline. Status: done (`1b852c481`).
    Files: `guidelines/08-terminal.md`, `guidelines/33-client-parity-findings.md`,
    `odd/tasks/terminal-agent-hooks.md`.

## Log

L1 (user request, verbatim):

    # Handoff — Paseo daemon Rust rewrite, fase siguiente (P7 relay/hub, hooks de agente, o Codex subagents)

    Sos el orquestador de la fase siguiente. Leé todo este brief antes de actuar. Respondé en español
    rioplatense (voseo), corto, una pregunta por vez, y esperá. Todo artefacto que escribas (código,
    comentarios, commits, docs, feature documents, prompts de subagentes) va en inglés.

    ## 0. Obligatorio antes de tocar nada: cargar la skill feature-ledger

    La skill está instalada como `aperture:feature-ledger`. Probá primero el tool `skill` con ese id.
    Si no la resuelve, este camino es el autoritativo:

    1. `tools.aperture.aperture_get_skill({ name: "feature-ledger" })` para ver el manifiesto.
    2. `tools.opencode.read_mcp_resource({ server: "aperture", uri: "skill://personal/feature-ledger/SKILL.md" })`.
    3. Leé también `references/protocol.md`, `references/ledger-format.md`, `references/commits.md`,
       `references/closure.md`, `assets/ledger-template.md`.
    4. El linter: bajá `skill://personal/feature-ledger/scripts/ledger-check.mjs` a
       `C:\Users\Baltasar\AppData\Local\Temp\opencode\ledger\ledger-check.mjs` y corré
       `node ledger-check.mjs <archivo>` después de cada edición. Tiene que decir `OK`.

    Reglas duras: read-only hasta que el alcance esté autorizado; L1 del ledger es el pedido del usuario
    **verbatim**; toda afirmación sobre el upstream lleva `path:line`; RED observado antes del GREEN; una
    unidad = un commit convencional con su código, tests y docs; divergencia registrada en el momento; nunca
    anunciar una capacidad que no funciona; nada de push, PR ni merge sin palabra explícita.

    ## 1. Estado del repositorio (verificá, no confíes)

    - Repo: `H:\GitHub Projects\paseo-rustico`, branch `rust-rewrite`, HEAD **`d3eaa8c67`**.
    - `cargo fmt --all --check` limpio; `cargo clippy --workspace --all-targets` 0 warnings;
      `cargo test --workspace --no-fail-fast` **1072 passed / 0 failed / 0 ignored**.
    - 13 commits en `38beecf83..d3eaa8c67` (fase de cierre de P2), nada pusheado, sin PR. Nunca pushees,
      abras PR ni mergees sin palabra explícita.
    - `.gitignore` tiene un cambio preexistente sin commitear (agrega `.atl/`). **Nunca lo stages.** Nunca
      `git add -u` ni `git add .`: solo paths explícitos, y commiteá con `git -c core.safecrlf=false commit`,
      mensajes convencionales, sin `Co-Authored-By` ni atribución de IA.
    - `cargo` y `rustfmt` no están en el PATH: usá `C:\Users\Baltasar\.cargo\bin\cargo.exe` y
      `C:\Users\Baltasar\.cargo\bin\rustfmt.exe`.
    - Solo existen cinco crates: `paseo-model`, `paseo-proto`, `paseo-store`, `paseo-daemon`, `paseo-cli`.
      No crees crates nuevos por reflejo.
    - Engram: `mem_current_project` y después `mem_context(project: "paseo-rustico")`. El cierre de P2 está en
      **#4824** (architecture) y **#4825** (session summary); P2 terminales en #4822/#4823. Espejá decisiones y
      cierre ahí además del feature document.
    - Referencia upstream (solo lectura salvo scripts de probe):
      `H:\GitHub Projects\paseo-upstream-client`. `packages/protocol/src/messages.ts` manda en el wire.

    ## 2. Qué se entregó en el cierre de P2 (no lo re-descubras)

    Documento: `odd/tasks/terminals-p2-closure.md` (leelo entero, en especial `## Specs` S2-S11 y `## Log`
    L4-L8). Sección `### P2 closure — activity, attention and the workspace archive` al final de
    `guidelines/33-client-parity-findings.md`; `## 13` de `guidelines/08-terminal.md` actualizado.

    - `af3a9b12c` wire: `TerminalInfo.activity` (`{state, attentionReason?, changedAt}` con `changedAt` en
      **epoch milliseconds**), `terminal_attention_required` con el payload de upstream, y
      `archive_workspace_request`/`_response`.
    - `893b4c81f` conducta: tracker por terminal con las transiciones de upstream, y **dos productores**:
      `POST /api/terminal-activity` (loopback, token por terminal, `204`/`400`/`403`) y el interrupt del
      usuario (Ctrl-C o Escape, no anuncia). Cada create hornea `PASEO_TERMINAL_ID`, `PASEO_ACTIVITY_TOKEN` y
      `PASEO_TERMINAL_ACTIVITY_URL` en el shell. La actividad viaja en `terminals_changed`; el announce va por
      el feed con `subscriptionId` en los sockets owned.
    - `0fe098663` archive: la app archiva con `archive_workspace_request`
      (`packages/client/src/daemon-client.ts:3343-3357`) y el daemon lo descartaba en silencio; ahora usa el
      teardown compartido y mata los PTY del workspace **antes** de archivar la fila
      (`workspace-archive-service.ts:774-783`), así que los streams reciben `terminal_stream_exit` y el
      directorio se vacía.
    - `08d7b650d` advisories: `is_within` compara componentes y pliega mayúsculas en Windows; resolución por
      exacto y después prefijo más largo con normalización de `.`/`..` y fallback al exacto archivado; #27
      filtra antes del paging; #23 (rama muerta de unarchive) borrada.
    - `6f59a2f54` correcciones del review (4 advisories reales), `45f4cae24`/`b40f75fcf`/`d3eaa8c67` docs.
    - **Probes**: `parity-probe-p2-terminals.mjs` + `run-p2-probe.ps1` (puerto 6883) ahora **17 checks**;
      `run-p42-probe.ps1` (6882) **14/14**; `run-p41-probe.ps1` (6881) **17/17**.
    - **Review de cierre**: 0 blockers, 7 advisories; 4 corregidas, 3 registradas.

    ## 3. Huecos que siguen abiertos

    1. **P7 relay/hub** sin implementar. Es la feature de red más grande que falta.
    2. **Instalación de hooks de agente y subcomando `paseo hooks`**: hoy el daemon sólo hornea el entorno que
       un hook instalado lee (S10.7 del ledger). Sin un hook instalado que ejecute
       `paseo hooks <agent> <event>` (`packages/cli/src/commands/hooks.ts:92-115`), la actividad real nunca
       llega en uso normal: sólo la produce un POST directo. El `paseo-cli` de este repo no tiene ese
       subcomando.
    3. **Claude rewind** de conversación: upstream forkea con `sdk.forkSession` (SDK-only) y `files` con
       `enableFileCheckpointing`/`query.rewindFiles`; acá hay que escribir el fork del `.jsonl` a mano.
    4. **Codex provider subagents e imágenes**: `collabAgentToolCall`/`subAgentActivity`/`imageView` se
       descartan; el cliente tiene `provider_subagents`, el daemon no lo reclama.
    5. **Advisories registrados del cierre de P2**: el page filtrado copia la proyección cuando un socket
       esconde notificaciones y hay alguna (mitigado, coste O(n) residual); la comparación del token no es
       constant-time (upstream tampoco); el test de `stripAnsi` no distingue una implementación futura porque
       el texto del screen ya es plano; el `remove` update de `run_archive` se emite antes de `archived_agents`
       y `git worktree remove` corre inline en el loop del socket (ambos preexistentes).

    ## 4. Alcance propuesto (confirmalo una sola vez antes de escribir)

    **Opción recomendada — P7 relay/hub.** La última pieza estructural de red; fase propia y grande. Antes de
    escribir código, Wave 0 tiene que mapear el protocolo del hub upstream (`packages/server/src/server/hub/`,
    `execution-session`, las operaciones con permiso `hub.execute`) y qué espera el cliente.

    **Opción alternativa 1 — cerrar el loop de attention.** Instalar los hooks de agente y agregar el
    subcomando `paseo hooks <agent> <event>` al `paseo-cli` que postea a `PASEO_TERMINAL_ACTIVITY_URL` con el
    token, con timeout corto y fallo silencioso. Bounded, sin dependencias nuevas, y convierte la atención de
    terminales en una capacidad real de punta a punta.

    **Opción alternativa 2 — Codex subagents e imágenes.** Bounded, sin dependencias nuevas: mapear
    `collabAgentToolCall`/`subAgentActivity`/`imageView` a filas del timeline y reclamar `provider_subagents`.

    **La única pregunta de alcance** (después de verificar baseline y lanzar Wave 0):
    "¿Vamos por P7 relay/hub, por instalar los hooks de agente y el subcomando `paseo hooks`, o por los
    subagents e imágenes de Codex?" Esperá la respuesta.

    ## 5. Método de trabajo y delegación (obligatorio)

    ### Unidades y commits
    1. Una unidad = una conducta independiente, con su código, tests y docs juntos.
    2. Vos escribís `odd/tasks/<fase>.md` **antes del primer edit de código** (fases 0-3 de la skill), sos
       dueño de todos los commits (1 commit convencional por unidad, paths explícitos), corrés la suite
       completa, el probe y el review.
    3. RED-first obligatorio: test que falla con la razón correcta, implementación, `rustfmt --edition 2021`
       sólo en tus archivos, `cargo clippy -p <crate> --all-targets` 0 warnings, tests focalizados. Si una
       unidad no tiene RED posible, decilo en el ledger con la excepción y probá el contrato.
    4. Upstream manda en nombres, schemas y semántica; citá `archivo:línea`. Toda divergencia deliberada va al
       registro de divergencias. No inventes variantes de wire.
    5. Reusá lo que ya existe: `TerminalManager`/`TerminalEvent` para cualquier push de terminal,
       `subscription.release.request` para toda familia owned nueva, `state.push_events` + `pushed_to`/`tagged`
       para eventos, `session::remember_thread`, `session::disconnect`, `history::invalidate`,
       `runner::cancel_turn`, `finish_turn`, `session::settle_turn`, y `worktrees::run_archive` para cualquier
       archive. No dupliques persistencia, settlement ni despacho de frames.

    ### Delegación a subagentes
    Vos orquestás y escribís inline lo pequeño; un subagente toma una unidad sólo por una razón nombrada:
    paralelismo real con superficies disjuntas, o el backstop de contexto. Dos writers en la misma crate se
    pisan el `cargo build`: **serializá por crate**. `paseo-daemon` es una sola crate, así que los writers van
    uno por vez; el paralelismo sólo aplica a exploración read-only.

    - **Wave 0 (siempre, read-only, en paralelo)**: 3 agentes `explore`, citas `path:line`, máximo ~2k tokens
      cada uno, sin tocar el repo, cerrando con `## Key Learnings`. Para P7: (a) el protocolo del hub upstream
      (mensajes, sesiones de ejecución, permisos `hub.execute`, relay de sockets); (b) qué implementa hoy el
      daemon y qué falta para relayar; (c) qué espera el cliente y qué cubre el probe existente.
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
      explícitas (protocolo, ciclo de vida, seguridad, regresión de Codex/Claude, compat de wire, tests que
      prueban lo que dicen). Blocker = defecto causado por el cambio o spec incumplida que reproduce con input
      realista; preexistente o fuera de dominio = advisory. Un solo batch de corrección acotado y un recheck
      limitado a esos blockers.
    - **Padre**: revisá cada diff contra su superficie antes de commitear, corré `fmt`, `clippy --workspace` y
      la suite completa, reruneá `cargo build` antes de los probes y los tres probes cuando cambia el wire, y
      actualizá docs y Engram.

    ## 6. Trampas de este entorno y de este código

    - **Sandbox**: tests que bindean/conectan loopback fallan con WinError `10013` en sandbox, y `git commit`
      falla en `.git/index.lock`. Usá `BypassSandbox: true` para loopback, probes y commits.
    - **Herramientas**: no hay `dlltool` en el toolchain GNU. No subas `serial2` ni cambies el pin sin
      verificar; cualquier crate nuevo que traiga windows-sys 0.61 con raw-dylib rompe el link.
    - **`read` trunca**: máximo una página (2000 líneas / 50 KB). Nunca leas y reescribas un archivo grande:
      `guidelines/33-client-parity-findings.md` ya pasa las 2.900 líneas. Para agregar, appendé con
      `Bun.file`/`Bun.write` y verificá con `git diff --numstat` que sólo haya líneas agregadas.
    - **PowerShell 5.1**: `;` en vez de `&&`; no uses `>` para escribir archivos (redirige en UTF-16).
    - **Escribir tests Rust desde JS**: en template literals `${}` y `\` interpolan o rompen; usá `String.raw`
      o marcadores tipo `` y `replaceAll`, y en el Rust resultante escapá los backslashes de los paths
      (`r"H:\proj"`) porque un `\p` es un escape inválido.
    - **PTY**: ConPTY pregunta `ESC[6n` al arrancar y bloquea la shell si no le contestás; el daemon ya lo
      responde. ConPTY no hace EOF mientras el master vive: la salida se detecta con `Child::try_wait`.
      Cualquier `Arc<Terminal>` extra en un hilo nuevo vuelve a filtrar hilos y pantallas.
    - **`.cmd`/`.bat`**: portable-pty re-cotea los argumentos, así que el target se corre desde un script
      generado en `$PASEO_HOME/terminal-scripts/<id>.cmd`; un argumento con `$` se rechaza.
    - **Sockets owned**: un socket que anuncia `owned_subscriptions` escucha **sólo** los eventos que nombró
      con `session.events.set_subscription.request`; uno legacy escucha todo el feed. Un probe que espera un
      announce sin suscribirse va a timeoutear.
    - **Tests de "nunca emite X"**: `ask()`/`next_of()` de `tests/terminals.rs` descartan los frames que no
      matchean, así que una aserción de ausencia después de un `ask()` es vacua. Escaneá con `next_raw()` /
      `try_next_json()` y agregá un control positivo.
    - **Ruta de actividad**: `POST /api/terminal-activity` queda fuera del bearer auth a propósito (loopback +
      token por terminal). Cualquier cambio ahí testea el predicado del peer, no sólo el happy path.
    - **Archive**: la app manda `archive_workspace_request`, no `paseo_worktree_archive_request`. Todo camino
      de archive pasa por `worktrees::run_archive`.
    - **Procesos en probes**: matá el daemon por el PID dueño del puerto
      (`Get-NetTCPConnection -LocalPort <port>`) y verificá que no sobreviva ningún `fake-*`. Nunca corras el
      `codex` ni el `claude` reales.
    - **`serde_json` ordena claves**: compará valores parseados, nunca strings JSON crudos.
   - **Frames**: `{type:"session", message:{...}}` en ambas direcciones; `hello` y `ping` van pelados. Un
      frame mal envuelto no da error, simplemente no se contesta.
    - **`clippy::pedantic` + `too_many_lines` (100 líneas)** aplica también a funciones `#[cfg(test)]`;
      `struct_excessive_bools` castiga más de 3 bools en un struct.
    - **Tests del fake-codex**: un test a la vez por binario (mutex `CAPTURE`), porque las env son del proceso.
    - **Probes**: el runner usa `target\debug\paseo.exe`, así que `cargo build` antes de correrlo. Si agregás
      checks, actualizá el número del cleanup en `run-p2-probe.ps1`.

    ## 7. Primer paso

    1. Engram: `mem_current_project` y después `mem_context(project: "paseo-rustico")`; leé `#4824` y `#4825`.
    2. Cargá la skill feature-ledger como dice §0, incluido el linter.
    3. Baseline: `git status --short`, `git rev-parse --short=9 HEAD`,
       `cargo fmt --all --check`, `cargo clippy --workspace --all-targets`,
       `cargo test --workspace --no-fail-fast` (debe dar 1072).
    4. Leé `odd/tasks/terminals-p2-closure.md` hasta `## Log` y la sección de cierre de P2 en
       `guidelines/33-client-parity-findings.md`.
    5. Wave 0 en paralelo, read-only (los tres exploradores del punto 5).
    6. Recién ahí hacé la única pregunta de alcance y esperá.

L2 (baseline, verified not trusted): HEAD `d3eaa8c67`, branch `rust-rewrite`; the working tree carries only
the pre-existing ` M .gitignore`; `cargo fmt --all --check` clean; `cargo clippy --workspace --all-targets`
0 warnings; `cargo test --workspace --no-fail-fast` **1072 passed / 0 failed / 0 ignored** (confirmed by
listing every test). The ledger linter answers `OK` on the previous ledger.

L3 (exploration, read-only, Wave 0 and the mapping): the upstream `hooks` command is two required
positionals with no options, registered bare so it never connects to the daemon
(`packages/cli/src/commands/hooks.ts:21-27`, `packages/cli/src/cli.ts:124`); it requires all three
environment variables and is otherwise a silent no-op, posts `{terminalId, token, state}` with a 500 ms
abort, and swallows every failure (`hooks.ts:54-116`). The event map lives in the providers
(`claude/claude.ts:4-9`, `codex/codex.ts:4-10`), and only Claude's `Notification` reads stdin, at most
100 ms, looking for `notification_type === "idle_prompt"` (`hooks.ts:63-90`). Installation is the env-gated
wrapper `if [ -n "$PASEO_TERMINAL_ID" ]; then "${PASEO_HOOK_CLI:-paseo}" hooks <agent> <event>; fi` and its
Windows twin for Codex, appended under `matcher: ""` with `timeout: 10`, marker-matched on the literal
`hooks <agent>` substring (`agent-hook-installer.ts:136-150`, `claude-settings.ts:33-53`,
`codex-settings.ts:44-58`). Claude writes `.claude/settings.json` (override `CLAUDE_CONFIG_DIR`) and
Codex writes `.codex/hooks.json` (override `CODEX_HOME`); installation is gated by
`enableTerminalAgentHooks`, reconciled at boot and on live change, and never removed at shutdown
(`terminal-agent-hook-setting.ts:20-41`, `docs/terminal-activity.md:105`). In Rust, the CLI is a single
`main.rs` with `daemon` and `config` subcommands and no HTTP client (`crates/paseo-cli/src/main.rs`), the
PTY create bakes the three activity variables (`crates/paseo-daemon/src/terminal/manager.rs:206-210`), the
activity route already maps the three states (`crates/paseo-daemon/src/server.rs:400-418`), and
`enableTerminalAgentHooks` is hardcoded false in the config projection
(`crates/paseo-daemon/src/ws.rs:1988`). The wire already carries the field, so this feature adds no
protocol message. The P7 exploration is recorded but stays out of scope: hub enrollment is HTTP then a
daemon-outbound WebSocket with `hub.execute`, and relay is a separate Noise transport.

L4 (scope decision): the user chose "Cerrar el loop de attention (Recomendada)" over P7 relay/hub and over
the Codex subagents. The ledger was opened from that answer, before any source edit.

L5 (T1 delivered, commit `1c6dbec24`): `paseo hooks <agent> <event>` exists as two required positionals
named `<agent>`/`<event>`, the provider map covers Claude's five events and Codex's five, only Claude's
`Notification` reads stdin (100 ms, only when stdin is not a terminal), the POST is a hand-written
HTTP/1.1 exchange with a 500 ms budget, and every failure exits 0 without touching `PaseoHome`. RED,
observed before the implementation: all 9 integration tests failed because clap answered "unrecognized
subcommand" and the binary exited non-zero; the first run also proved the `--help` case needs explicit
`value_name`. GREEN: 5 unit + 9 integration tests, clippy 0, fmt clean.

L6 (T2 delivered, commit `1fc450af2`): `enableTerminalAgentHooks` is a persisted field on
`DaemonConfig`, a patch field applied by `DaemonConfigPatch::apply`, and the value every config
projection serves instead of the hardcoded false. RED, observed as a compile error (no such field) and then
as the projection still answering false; GREEN: store 34 (was 31), `daemon_config` 10 (was 8), clippy 0.

L7 (T3 delivered, commit `1bd813d6a`): `agent_hooks.rs` installs and removes marker-based hooks for
Claude (`.claude/settings.json`, `CLAUDE_CONFIG_DIR`) and Codex (`.codex/hooks.json`, `CODEX_HOME`),
reconciles at boot and after a live patch only when the flag moved, and the terminal create bakes
`PASEO_HOOK_CLI` with the daemon's own executable. RED, observed before the implementation: the boot test
found no file and the live patch left the user's single entry instead of two; the `PASEO_HOOK_CLI` test
was first written with an `is_absolute` matcher that matched an unrelated prompt line, so it was hardened to
exact equality and the RED was observed by reverting the environment line (the variable did not appear).
GREEN: lib 394 (was 389), `agent_hooks` 3, `terminals` 24, `daemon_config` 10, clippy 0, fmt clean.

L8 (T4 delivered, commits `1b852c481` and this docs commit): closure. Full verification at
`1b852c481`: `cargo fmt --all --check` clean, `cargo clippy --workspace --all-targets` 0 warnings,
`cargo test --workspace --no-fail-fast` **1104 passed / 0 failed / 0 ignored** (1072 at the baseline,
+32). The new probe `parity-probe-hooks.mjs` with `run-hooks-probe.ps1` passed **10 of 10** on port 6884:
default installs nothing, enabling writes both files, the Claude wrapper is the exact upstream text, the
Codex wrapper carries the exact Windows twin, a created terminal exposes `PASEO_HOOK_CLI` and the activity
environment, the *installed Codex wrapper itself* runs under `cmd /c` and marks the terminal `working`,
the Claude hook then finishes it and announces `Terminal finished`, and disabling leaves the user's entry
alone. `run-p2-probe.ps1` stayed **17 of 17**, `run-p41-probe.ps1` **17 of 17**, `run-p42-probe.ps1`
**14 of 14**.

The independent read-only review of `d3eaa8c67..1bd813d6a` reported **1 blocker and 11 advisories**.
The blocker was real: the exact wrapper strings were never asserted, so a regression that dropped the env
gate would install a hook firing in every session and the suite would stay green; it is now asserted
byte-for-byte per provider, and the probe executes the installed Windows wrapper. Eight advisories were
defects of this change and were fixed in the same batch (`1b852c481`): the user's file is now written
atomically through `paseo_store::atomic::write_file_atomic`; the Codex marker also accepts the snake_case
`command_windows` twin; a stale wrapper is replaced instead of skipped; stdin is read only after the
environment gate and never from a terminal; name resolution shares the 500 ms budget; the budget is pinned
by a silent-peer test; the empty-variable and no-home cases are tested; and the absence tests carry a
positive control. Two are recorded rather than changed: the re-serialization sorts the user's JSON keys
(S10.8), and there is no in-repo end-to-end test for S9.5 because the probe covers the same ground with the
real binary and real environment (S9.6).

Final feature commits: `c12dde49d` (ledger), `1c6dbec24` (T1), `1fc450af2` (T2), `1bd813d6a` (T3),
`1b852c481` (review fixes), plus this `docs` commit. Nothing is pushed and no PR was opened.
    Risk: item 1 (hooks are written into and removed from the user's own agent configuration), item 3 (a
    persisted setting and a new CLI contract), item 5 (writes outside the Paseo home and a new child
    environment variable).
