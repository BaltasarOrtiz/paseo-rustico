# Provider parity P4.3 - turn loop hardening and the advisories that fit

Objective: settle the four recorded Codex turn-loop races (9b-9e) and close the P4.2 advisories that fit
without a new dependency or a loop redesign (#22, #24, #25, #26), leaving Claude rewind and the rest
recorded with reasons.
Branch: `rust-rewrite`. Delivery: one commit per work unit, local only; no push, PR or merge without explicit user word.
Test runner: `cargo test --workspace`; cargo at `C:\Users\Baltasar\.cargo\bin\cargo.exe`, rustfmt at
`C:\Users\Baltasar\.cargo\bin\rustfmt.exe`.

## Specs

S1. Scope, quoted verbatim from the scope question and its answer:

    Option: "P4.3 sin rewind de Claude (Recomendada)"
    Description: "Carreras 9b-9e en codex/session.rs + los advisories que entran limpios (#22 backoff/negative cache, #24 turnId en compaction, #25 wording, #26 tests faltantes). Sin dependencias nuevas. Claude rewind queda como fase propia con su ledger."

    User answer (verbatim): "P4.3 sin rewind de Claude (Recomendada)"

S2. Race 9b - a delivered cancel must not beat an already queued `turn/completed` for the same turn.
    `event_loop`'s select is `biased` with the cancel arm first (`crates/paseo-daemon/src/codex/session.rs:707-720`),
    and `Interrupt::AlreadyIdle` returns `Canceled` (`:714`) even though the completion is already sitting in
    the `events` channel (the same channel is drained with `try_recv` in the close arm, `:721-725`). When a
    terminal notification for the same turn is queued at the moment the cancel is observed, the turn settles
    `Completed` with the notification's own status and usage. `settle_turn` (`:842-858`) stays the only
    mapper; the existing test `a_completed_turn_survives_the_child_exiting_right_after_it` (`:2099`) stays green.

S3. Race 9c - `turn/start` honours a cancel while in flight and leaves no orphan turn.
    `drive_turn` awaits `request_with_timeout("turn/start", ...)` with no cancel arm (`:548-554`; timeout
    `TURN_START_TIMEOUT` 90 s at `:40`), while every setup call goes through `setup_request`, which selects on
    the cancel (`:485-498`). A cancel that arrives during `turn/start` must settle the turn `Canceled`, and when
    the child did start the turn the daemon must clean it up (interrupt the native turn once its id is known, or
    close the child) so the next turn never receives its notifications. The exact cleanup mechanism is chosen by
    the implementation and recorded in S12.

S4. Race 9d - the pinned `close` future is never polled after it completed.
    `let close = transport.closed(); tokio::pin!(close);` (`:701-702`), and the close arm (`:721-725`) can
    consume a queued notification and `continue` (`:729-731`), re-polling a completed `async fn`, which panics
    with "resumed after completion". After the close arm resolves, the loop drains the queued notifications once
    and ends with the close reason; the arm is never re-entered. `transport.is_closed()` / `close_reason()`
    (`crates/paseo-daemon/src/codex/transport.rs:475-483`) are the synchronous re-checks available.

S5. Race 9e - a turn of an agent archived during its cancel wait settles `Canceled`, never `Failed`.
    `cancel_turn` polls `CANCEL_WAIT` (5 s, `crates/paseo-daemon/src/runner.rs:37`) and returns `true` even when
    the turn is still registered (`runner.rs:208-231`); `archive` then closes the transport
    (`crates/paseo-daemon/src/removal.rs:107`) and the turn wakes on a closed transport as `Failed`
    (`session.rs:721-725`), so `finish_turn` overwrites the just-archived `Idle` record with `Error`, sets
    `requires_attention`/`last_error` and emits `TurnFailed` after `agent_archived`
    (`runner.rs:783-796, :849-855`). An archived agent's turn must settle `Canceled` without resurrecting the
    record (`Error`, `requires_attention`, `last_error`, `turn_failed`). The `active_turn` guard in
    `finish_turn` (`:797-818`) must not be bypassed by the fix.

S6. Advisory #22 - a failed Codex history read backs off.
    `snapshot_for` returns the previous reading on `Err` and caches nothing
    (`crates/paseo-daemon/src/codex/history.rs:46-67`); `CachedCodexHistory` holds only `{snapshot, stale}`
    (`crates/paseo-daemon/src/state.rs:35-40`), so every watcher tick re-acquires the child (one per second per
    watcher). A failed read records a retry-after window on the cached entry and serves the previous or empty
    reading inside it without re-acquiring; `history::invalidate` (`history.rs:93-102`) clears the window, so a
    settled turn, an archive, a delete or a rewind still forces a read. The concrete window is a named constant
    recorded in S12.

S7. Advisory #24 - the compaction row carries its `turnId`.
    `TimelineItem::Compaction` has three fields (`crates/paseo-proto/src/timeline.rs:217-226`);
    `thread/compacted` carries the `turnId` in hand (`session.rs:738-743`), and both row builders drop it
    (`session.rs:1014-1020`, `codex/history.rs:324-328`). Rule: an additive field `turn_id: Option<String>`
    serialized as `turnId` with `#[serde(default, skip_serializing_if = "Option::is_none")]`, populated on both
    producers; a row without it keeps today's bytes. Upstream's compaction item has no such field, so this is a
    deliberate divergence recorded in S12.

S8. Advisory #25 - the pre-acknowledgement refusal.
    Upstream refuses a rewind of a prompt the provider has not acknowledged with "Cannot rewind before the
    provider acknowledges the submitted prompt" (`agent-manager.ts:4392-4394`). The daemon answers every unknown
    id with "Codex could not find user message <id> in the current thread"
    (`crates/paseo-daemon/src/codex/rewind.rs:113-115`). When the target id is a caller id this daemon sent and
    whose acknowledgement is still outstanding, the answer is upstream's exact string; otherwise the current
    wording stays. If the correlation cannot be made deterministic from the sent-message record plus the history
    projection, the unit stops and reports instead of guessing, and the finding is re-recorded in S12.

S9. Advisories still out, recorded with their reason (nothing here is silently dropped):
    1. #21 - the Codex fetch is awaited on the socket's own loop (`crates/paseo-daemon/src/ws.rs:951`, inside the
       per-socket `select!`); moving it off-loop needs a per-socket reply channel, which is a loop redesign
       outside this phase.
    2. #23 - `update_thread_archive(..., archived=false)` has no caller (`session.rs:337-378`); removing or
       routing it is a cleanup with no observable behavior change and no proof to offer, so it stays.
    3. #27 - `retain_visible` filters after paging (`ws.rs:1529-1549`), so a page made only of notification rows
       comes back empty with cursors past it; fixing it changes paging semantics and deserves its own unit.
    4. Claude rewind, conversation and files (P4.2 S10 #1): upstream forks the transcript through the SDK-only
       `forkSession` (`providers/claude/rewind.ts:123-140`) and rewinds files through
       `enableFileCheckpointing`/`query.rewindFiles` (`agent.ts:621`, `rewind.ts:142-152`); the daemon drives
       the bare CLI, so a conversation fork needs a hand-written `.jsonl` writer, a per-turn anchor resolver and
       a per-agent epoch mint.
    5. P2 terminals (ConPTY, new dependency), P7 relay/hub, Codex provider subagents and images (P4.2 S10 #3).

S10. Architecture and build rules: only the five existing crates; no new dependencies; MSRV 1.89;
    `#![forbid(unsafe_code)]`; `clippy::all` + `clippy::pedantic` clean, at most 100 lines per function
    including `#[cfg(test)]` functions; wire shapes mirror upstream and omit absent optionals; every settlement
    path reuses `runner::cancel_turn`, `runner::finish_turn`, `session::settle_turn`,
    `session::forget`/`disconnect` and `history::invalidate`, and no second copy of persistence or settlement
    is introduced; the Claude path is untouched.

S11. Tests, RED-first: each race gets a deterministic unit test that pins the interleaving (a queued terminal
    notification against a cancel; a cancel during `turn/start`; a close after a queued notification; an archive
    outliving the cancel wait) at the level where the state lives, plus the fake-codex end-to-end case where the
    wire is observable. Advisories: a failed-read backoff unit test, a compaction `turnId` serialization test on
    both producers, one test per refusal wording, and the missing cases of #26 (`fileChange`, `mcpToolCall`,
    `webSearch`, the timestamp fallbacks, the repeated-cursor guard, and an `agent.rewind.request`/
    `agent.rewind.response` round trip plus the proto catalog). Every test asserts the observable effects
    (emitted messages, persisted record, returned value), not just a branch. Both probes
    (`parity-probe-p42-parity.mjs` 14/14 and `parity-probe-p41-codex.mjs` 17/17) still pass.
    Exception, observed: race 9d has no reproducible interleaving. The events channel is fed only by the
    transport read loop, which pushes every notification before it terminates the transport, so at the
    select the queued note always wins over the close. The pre-fix shape was probed with
    `a_notification_queued_when_the_child_exits_still_reaches_the_turn` and passed, so no RED exists; the
    guard removes the impossible re-poll by construction and the test pins the drain contract.

S12. Deliberate divergences, filled with evidence as each unit lands (never silently):
     1. The compaction row carries an additive `turnId`; upstream's row shape has none. Clients ignore
        unknown keys, and a row without the turn keeps today's bytes (T6).
     2. A child this daemon closed itself settles the turn `Canceled`, not `Failed` (T4). Upstream reaches
        the same result by cancelling the run with a reason; the daemon has no reason channel, so the close
        reason is the signal.
     3. A cancel that races the `turn/start` acknowledgement gets `INTERRUPT_TIMEOUT` (2 s) for the ack to
        land and is then interrupted from the loop; upstream cancels the run and lets the provider interrupt.
        When the ack never lands the child is closed, the same cleanup a cancelled setup call uses (T2).
     4. The failed-read window is `HISTORY_RETRY_BACKOFF` (5 s), the daemon's own bound: upstream reads off
        the socket path and has no equivalent timer (T5).
     5. The close future is rebuilt each step instead of pinned, so a spent close is impossible by
        construction; no behaviour changes (T3).
     6. `agent.rewind.request` and `agent.rewind.response` were missing from `KnownMessage::TYPES`, so a
        malformed one was not reported as such; listed in T8. No wire change.

S13. Closure: full verification at the head of the branch, both probes, independent read-only review of the
    complete diff, one bounded correction batch, scoped recheck. High-risk items expected to fire: item 4
    (turn-loop concurrency), item 1 if the archive settlement writes the record, item 3 for the additive
    timeline field.

S14. Delivery: the parent owns git; one conventional commit per unit with explicit paths; `.gitignore` is never
    staged; commits carry no AI attribution; no push, PR or merge.

## Tasks

T1. Race 9b: a queued completion survives a cancel. S1, S2, S10, S11. Route: inline. Status: done (`fada0b71e`).
    Files: `crates/paseo-daemon/src/codex/session.rs`.

T2. Race 9c: a cancel during `turn/start` settles canceled with no orphan turn. S1, S3, S10, S11. Route: inline.
    Status: done (`d93e69854`). Files: `crates/paseo-daemon/src/codex/session.rs`.

T3. Race 9d: the pinned close future is not polled after completion. S1, S4, S10, S11. Route: inline.
    Status: done (`43f267a25`). Files: `crates/paseo-daemon/src/codex/session.rs`.

T4. Race 9e: an archived turn settles canceled. S1, S5, S10, S11. Route: inline. Status: done (`92cdbfb90`).
    Files: `crates/paseo-daemon/src/runner.rs`, `crates/paseo-daemon/src/removal.rs`,
    `crates/paseo-daemon/src/codex/session.rs`.

T5. Advisory #22: a failed history read backs off. S1, S6, S10, S11. Route: inline. Status: done (`93b3b4035`).
    Files: `crates/paseo-daemon/src/codex/history.rs`, `crates/paseo-daemon/src/state.rs`.

T6. Advisory #24: the compaction row carries its turnId. S1, S7, S10, S11. Route: inline. Status: done (`2531f9ebc`).
    Files: `crates/paseo-proto/src/timeline.rs`, `crates/paseo-daemon/src/codex/session.rs`,
    `crates/paseo-daemon/src/codex/history.rs`.

T7. Advisory #25: the pre-acknowledgement rewind refusal. S1, S8, S10, S11. Route: inline. Status: done (`c7fdf2040`).
    Files: `crates/paseo-daemon/src/codex/rewind.rs`, `crates/paseo-daemon/src/state.rs`.

T8. Advisory #26: the missing mapping, cursor and wire tests. S1, S11. Route: inline. Status: done (`6f6090280`).
    Files: `crates/paseo-daemon/src/codex/history.rs`, `crates/paseo-proto/src/lifecycle.rs`,
    `crates/paseo-proto/src/session.rs`.

T9. Closure: full verification, both probes, review, ledger record. S9, S11, S12, S13, S14. Route: inline.
    Status: done (`fdaaae9c3`). Files: `odd/tasks/provider-p43-hardening.md`,
    `guidelines/33-client-parity-findings.md`.

## Log

L1 (user request, verbatim):

    Usa la skill de feature ledger del mcp de aperture y comenza con>

    # Handoff — Paseo daemon Rust rewrite, fase siguiente (P4.3 hardening y paridad restante, o P2 terminales)

    Sos el orquestador de la fase siguiente. Leé todo este brief antes de actuar. Respondé en español
    rioplatense (voseo), corto, una pregunta por vez, y esperá. Todo artefacto que escribas (código,
    comentarios, commits, docs, feature documents, prompts de subagentes) va en inglés.

    ## 1. Estado del repositorio (verificá, no confíes)

    - Repo: `H:\GitHub Projects\paseo-rustico`, branch `rust-rewrite`, HEAD `52f7c37ad`.
    - `cargo fmt --all --check` limpio; `cargo clippy --workspace --all-targets` 0 warnings;
      `cargo test --workspace --no-fail-fast` **984 passed / 0 failed / 0 ignored** (56 líneas `test result: ok`).
    - 23 commits desde `22ecb61f1`, 10 desde `6f136e698`, nada pusheado, sin PR. Nunca pushees, abras PR ni
      mergees sin palabra explícita del usuario.
    - `.gitignore` tiene un cambio preexistente sin commitear (agrega `.atl/`). **Nunca lo stages.** Nunca
      `git add -u` ni `git add .`: solo paths explícitos, y commiteá con `git -c core.safecrlf=false commit`,
      mensajes convencionales, sin `Co-Authored-By` ni atribución de IA.
    - `cargo` y `rustfmt` no están en el PATH: usá `C:\Users\Baltasar\.cargo\bin\cargo.exe` y
      `C:\Users\Baltasar\.cargo\bin\rustfmt.exe`.
    - Solo existen cinco crates: `paseo-model`, `paseo-proto`, `paseo-store`, `paseo-daemon`, `paseo-cli`.
      No crees crates nuevos por reflejo.
    - Engram: `mem_current_project` y después `mem_context(project: "paseo-rustico")`. P4.2 está en `#4819`
      (cierre de fase) y `#4820` (session summary). Espejá decisiones y cierre ahí además del feature document.
    - Referencia upstream (solo lectura salvo scripts de probe): `H:\GitHub Projects\paseo-upstream-client`.
      `packages/protocol/src/messages.ts` manda en el wire; `codex-app-server-agent.ts` vive en
      `packages/server/src/server/agent/providers/`, no un directorio más arriba.

    ## 2. Qué se entregó en P4.2 (no lo re-descubras)

    Documento: `odd/tasks/provider-p42-parity.md` (leelo entero, en especial `## Specs` S8/S9/S10 y `## Log`
    L4-L14). Sección `### P4.2` al final de `guidelines/33-client-parity-findings.md`.

    Commits `7f5ac24f9..52f7c37ad`:

    - `81650d042` historial Codex por `fetch_agent_timeline`: `codex/history.rs`, probe de modo, legacy
      (`thread/read includeTurns:true`) y paginado (`thread/items/list`, limit 100, asc, cursor con guarda),
      mapeo de items a las filas existentes, caché por agente en `state.codex_timelines` invalidada en settle,
      archive/delete y rewind.
    - `dbb578caa` `thread/compacted` + `contextCompaction` emparejados en una fila (contadores por turno).
    - `57e0ad959` Claude reporta usage en turno exitoso (`turn_completed`) y emite `usage_updated` antes de
      `turn_failed`.
    - `e718fe66a` gate `timeline_notifications` en fetch y en vivo; un socket legacy nunca ve `notification`.
    - `97eceeb2b` `archive_agent_request` archiva el thread nativo (best effort) y el resume auto-desarchiva
      con un reintento.
    - `5131fe605` wire nuevo `agent.rewind.request`/`response` y rewind de conversación Codex por `thread/fork`
      con `beforeTurnId`, adopción del fork, `session::disconnect` + epoch nuevo; `files`/`both` rechazados.
    - `446f2a842` ruteo de toda notificación Codex por `threadId`.
    - `52f7c37ad` corrección del blocker del review (lectura vacía de historial, ver L13).
    - Review de cierre: **1 blocker corregido** y 10 advisories; 2 corregidas, el resto en S10 #21-#27.

    - **Probe reutilizable**: `parity-probe-p42-parity.mjs` + `run-p42-probe.ps1` (puerto 6882) **14/14**;
      `parity-probe-p41-codex.mjs` + `run-p41-probe.ps1` (puerto 6881) sigue **17/17**. Plantilla: sockets raw
      con `{type:"session",message:{...}}` en ambas direcciones (`hello` y `ping` van pelados), home aislado,
      `FAKE_CODEX_CAPTURE`, kill por el PID dueño del puerto y verificación de que no sobreviva ningún `fake-*`.
    - **El fake-codex creció** (`tests/fixtures/fake_codex.rs`): historial legacy/paginado
      (`FAKE_CODEX_HISTORY_MODE`), `thread/fork` a `thread-2` (`FAKE_CODEX_EMPTY_FORK` para fork vacío),
      `thread/archive`/`unarchive` con marcador en disco, y prompts `!approve`, `!fail`, `!slow`, `!warn`,
      `!compact`. Ojo: las env vars son del proceso, por eso cada test serializa con el mutex `CAPTURE`.
    - **Invariantes nuevas**: `session::forget` cierra el child *y* tira la caché de historial; para rewind se
      usa `session::disconnect` + `history::invalidate` para no perder la base del epoch. Una lectura de
      historial vacía es válida y debe reemplazar a una más larga con epoch nuevo.

    ## 3. Huecos que siguen abiertos (del roadmap y de S10)

    1. **Terminales (P2)** sin implementar: `list_terminals` devuelve vacío y `close_items` responde
       `success: false` para terminales. En Windows exige ConPTY y probablemente `portable-pty`; rompe "sin
       dependencias nuevas" y necesita autorización explícita antes de escribir código.
    2. **Relay/Hub (P7)** sin implementar.
    3. **Carreras 9b-9e** (S10 #18), preexistentes: cancel vs `turn/completed` ya encolado; `turn/start` no
       cancelable; el future `close` pineado; archive con turno que excede el wait de 5 s liquidando `Failed`.
    4. **Advisories de S10 #21-#27**: el fetch de historial Codex se awaitea en el loop del socket (hasta 10 s
       por request, 64 páginas), sin backoff ni negative cache; la fila de compaction no lleva `turnId`;
       wording del pre-ack de rewind; huecos de tests (guarda de cursor repetido, mapeos de item restantes,
       serialización de los mensajes nuevos, page sólo-notifications).
    5. **Claude rewind** sigue fuera (S10 #1): el wire ya existe; falta la conducta del provider, y `files`
       necesita un mecanismo de checkpoint que hoy no existe.
    6. **Codex provider subagents e imágenes**: items `collabAgentToolCall`/`subAgentActivity`/`imageView`
       se descartan (S10 #3); el cliente tiene flag `provider_subagents`, el daemon no lo reclama.

    ## 4. Alcance propuesto (confirmalo una sola vez antes de escribir)

    **Opción recomendada — P4.3: hardening del turn loop y paridad restante.** Sin dependencias nuevas.

    - **Carreras 9b-9e** con rediseño acotado del `event_loop` de `codex/session.rs`: drenar un
      `turn/completed` encolado antes de creer el cancel; `turn/start` cancelable con limpieza del turno
      huérfano; no volver a pollear `close` después de completarse; que un turno archivado liquide `Canceled`.
    - **Advisories #21-#27** que entren limpias: lectura de historial fuera del loop del socket o con presupuesto
      menor y backoff, `turnId` en la compaction, wording del pre-ack, y los tests faltantes (incluida la
      serialización de `agent.rewind.request`/`response`).
    - **Claude rewind de conversación** (no `files`): el wire ya está, `supports_rewind_conversation` pasa a true
      para claude, `supports_rewind_files`/`both` quedan false con razón en S10. Evidencia upstream:
      `providers/claude/agent.ts:390-409, 1668-1760, 2592-2660`.

    **Opción alternativa — P2: terminales.** Create/list/close/stream sobre el ws. Es la feature visible más
    grande que falta, pero en Windows exige ConPTY y probablemente una dependencia nueva (p. ej.
    `portable-pty`): hay que pedir autorización explícita antes de escribir código y el riesgo de plataforma es
    alto.

    **La única pregunta de alcance** (después de verificar baseline y lanzar Wave 0):
    "¿Vamos por P4.3 (carreras 9b-9e, advisories que entren limpias y rewind de conversación de Claude), o por
    P2 terminales aceptando la dependencia de PTY?" Esperá la respuesta.

    ## 5. Método de trabajo y delegación (obligatorio)

    ### Unidades y commits
    1. Una unidad = una conducta independiente, con su código, tests y docs juntos.
    2. Vos escribís `odd/tasks/<fase>.md` **antes del primer edit de código**, sos dueño de todos los commits
       (1 commit convencional por unidad, paths explícitos), corrés la suite completa, el probe y la review.
    3. RED-first obligatorio: test que falla con evidencia, implementación, `rustfmt --edition 2021` solo en tus
       archivos, `cargo clippy -p <crate> --all-targets` 0 warnings, tests focalizados.
    4. Upstream manda en nombres, schemas y semántica; citá `archivo:línea`. Toda divergencia deliberada va a
       S10 con su razón. No inventes variantes de wire: si falta una, decilo y decidilo.
    5. Cada unidad nueva con historial/rewind debe reusar `session::remember_thread`, `session::disconnect`,
       `history::invalidate`, `runner::cancel_turn` y `finish_turn`; no dupliques persistencia ni settlement.

    ### Delegación a subagentes
    Vos orquestás y escribís inline lo pequeño; un subagente toma una unidad solo por una razón nombrada:
    paralelismo real con superficies disjuntas, o el backstop de contexto. Dos writers en la misma crate se
    pisan el `cargo build`: **serializá por crate**. `paseo-daemon` es una sola crate, así que los writers van
    uno por vez; el paralelismo solo aplica a exploración read-only.

    - **Wave 0 (siempre, read-only, en paralelo)**: 3 agentes `explore`, citas `path:line`, máximo ~2k tokens
      cada uno, sin tocar el repo, cerrando con `## Key Learnings`:
      a) rewind de Claude upstream: `agent.ts:390-409, 1668-1760, 2592-2660`, qué estado necesita (turn anchors,
         SDK, archivos), cómo interactúa con `agent.rewind.request` y con la sesión persistida;
      b) mapa Rust exacto de las cuatro carreras: `codex/session.rs` (`event_loop`, `ensure_loaded`,
         `setup_request`), `removal.rs` (archive/cancel wait), `runner.rs` (`cancel_turn`, `finish_turn`) y el
         fetch en `ws.rs::handle_text`;
      c) inventario de S10 #21-#27 contra el código y los tests actuales, más qué cubre hoy el fake-codex y qué
         habría que agregarle (fork vacío, cursor repetido, page sólo-notifications).
    - **Writers**: uno por unidad, en serie. Cada prompt de writer debe incluir, sin excepción:
      1. `Repo`, branch, y "el parent es dueño de git: nunca corras git mutante ni commitees".
      2. "Leé primero `odd/tasks/<fase>.md` hasta `## Log`; tu unidad es Tn, specs Sn".
      3. La unidad con conducta esperada y la cita upstream exacta.
      4. **`## Allowed edit surfaces`** con paths explícitos (nunca `.`, nunca un root, nunca un path absoluto),
         y nada fuera de eso; si necesita otro archivo, que pare y lo reporte.
      5. Invariantes que debe reusar (ver §2) y qué no puede duplicar.
      6. Test-first con RED observado y la lista mínima de casos.
      7. **Verificación exacta** con los binarios completos (`cargo test -p paseo-daemon --lib`,
         `--test codex_runner`, `--test claude_runner`, `--test permissions`, `--test removal`, `clippy ...`,
         `fmt --check`) y "no corras la suite completa ni tests que bindeen loopback; eso lo hace el parent".
      8. Formato de reporte: archivos, API pública, RED/GREEN con conteos, divergencias para S10.
      9. Cierre con `## Key Learnings` de 1-5 oraciones factuales.
    - **Reviewer**: subagente `general` read-only, sobre el rango de commits, con lentes explícitas
      (correctitud de protocolo, ciclo de vida, seguridad, regresión de Claude, compat de wire, tests que
      prueban lo que dicen). Blocker = defecto causado por el cambio o spec incumplida que reproduce con input
      realista; preexistente o fuera de dominio = advisory. Un solo batch de corrección acotado y un recheck
      limitado a esos blockers; nada de re-review completo.
    - **Padre**: revisa cada diff contra su superficie antes de commitear, corre `fmt`, `clippy --workspace` y la
      suite completa, rerunea los probes cuando cambia el wire, y actualiza docs y Engram.
    - Parallel writers solo con superficies estrictamente disjuntas y declaradas; acá no aplica porque todo es
      `paseo-daemon`: **serializá**.

    ## 6. Trampas de este entorno Windows

    - **Sandbox**: tests que bindean/conectan loopback fallan con WinError `10013` en sandbox, y `git commit`
      falla en `.git/index.lock`. Probá sandboxed para `fmt`/`clippy`/`cargo build`/tests unitarios; usá
      `BypassSandbox: true` para loopback, probe y commits.
    - **`read_file` trunca**: `guidelines/33-client-parity-findings.md` pasa las 2.800 líneas. Nunca lo leas
      entero y lo reescribas; `edit` puntual sobre el final.
    - **PowerShell 5.1**: `;` en vez de `&&`; nada de backticks dentro de template literals.
    - **Procesos en probes**: matá el daemon por el PID dueño del puerto
      (`Get-NetTCPConnection -LocalPort <port>`) y verificá que no sobreviva ningún `fake-*`. Nunca corras el
      `codex` ni el `claude` reales.
    - **`serde_json` ordena claves**: compará valores parseados, nunca strings JSON crudos.
    - **Frames**: `{type:"session", message:{...}}` en ambas direcciones; `hello` y `ping` van pelados. Un frame
      mal envuelto no da error, simplemente no se contesta.
    - **Sockets owned**: un push nuevo necesita `status.<payload status>` como nombre de suscripción y su
      `subscriptionId` en el payload, o el cliente real no lo ve y los tests legacy no lo detectan.
    - **`clippy::pedantic` + `too_many_lines` (100 líneas)** aplica también a funciones `#[cfg(test)]`.
    - **Tests del fake-codex**: un test a la vez por binario (mutex `CAPTURE`), porque las env
      (`FAKE_CODEX_CAPTURE`, `FAKE_CODEX_HISTORY_MODE`, `FAKE_CODEX_EMPTY_FORK`) son del proceso.

    ## 7. Primer paso

    1. Engram: `mem_current_project` y después `mem_context(project: "paseo-rustico")`; leé `#4819` y el feature
       doc `odd/tasks/provider-p42-parity.md` hasta `## Log`.
    2. Baseline: `git status --short`, `git rev-parse --short=9 HEAD`, `cargo fmt --all --check`,
       `cargo clippy --workspace --all-targets`, `cargo test --workspace --no-fail-fast` (debe dar 984 passed).
    3. Wave 0 en paralelo, read-only (los tres exploradores del punto 5).
    4. Recién ahí hacé la única pregunta de alcance y esperá.

L2 (baseline, verified not trusted): HEAD `52f7c37ad`, branch `rust-rewrite`; working tree carries only the
pre-existing ` M .gitignore`; `cargo fmt --all --check` clean; `cargo clippy --workspace --all-targets`
0 warnings; `cargo test --workspace --no-fail-fast` 984 passed / 0 failed / 0 ignored.

L3 (exploration, read-only): the four races are localized with reusable state - `biased` select with the cancel
first and `Interrupt::AlreadyIdle => Canceled` (`session.rs:707-720`, `:714`), `turn/start` awaited bare
(`:548-554`), `closed()` a single-shot future re-polled (`:701-725`), `cancel_turn` returning `true` after
its 5 s poll and archive closing the transport (`runner.rs:218-230`, `removal.rs:107`). Advisories: #22 needs a
retry-after field on `CachedCodexHistory` (`state.rs:35-40`); #24 is an additive proto field; #25 needs the
sent-message correlation; #26's fixture serves only four item kinds over two hard-coded pages, so the new modes
must be set and reset inside `start_with_history` (`tests/codex_runner.rs:36, :70-80`, `static CAPTURE`).
Claude rewind is SDK-only upstream (`rewind.ts:123-140`, `agent.ts:621`) and is out by S9 #4.


L4 (T1 delivered, commit `fada0b71e`): the cancel path no longer answers `Canceled` on
`Interrupt::AlreadyIdle` while the child's own completion is queued. `event_loop` now drains every
notification already waiting for this thread into a pending queue and processes them in order before the
cancel is believed; the per-note dispatch moved into `handle_note`, and the cancel booleans became the
`CancelPhase` enum, so no function passes 100 lines. RED: the new test answered `left: Canceled, right:
Completed(None)`; GREEN: lib 354, `codex_runner` 14, clippy 0, fmt clean.

L5 (T2 delivered, commit `d93e69854`): `turn/start` is now `start_native_turn`: a cancel that races the
acknowledgement gets `INTERRUPT_TIMEOUT` for the ack to land and, when it does, the loop starts in
`CancelPhase::Pending` so the turn is interrupted on `turn/started` instead of killing the child; when the
ack never lands the child is closed and the turn settles `Canceled`, as a cancelled setup call does. A
first cut that closed the child on any cancel-at-ack broke four existing interrupt tests; the grace period
is the result of that observation. RED: `a_cancel_while_turn_start_never_answers_closes_the_child` timed
out (Elapsed); GREEN: lib 355, `codex_runner` 14, `removal` 12, clippy 0, fmt clean.

L6 (T3 delivered, commit `43f267a25`): the loop no longer pins `transport.closed()`; it builds the future
inside the select, so once the client is closed the future answers immediately, the queued notifications
are read first and a spent close is never polled again. No RED exists: the transport read loop pushes every
notification before it terminates the transport, so the pre-fix shape passed the new
`a_notification_queued_when_the_child_exits_still_reaches_the_turn` test when probed (recorded in S11).
GREEN: lib 356, `codex_runner` 14, clippy 0, fmt clean.

L7 (T4 delivered, commit `92cdbfb90`): a transport the daemon closed itself settles the turn
`Canceled`. `transport.close()` is what archive and delete use when their cancel wait expires, and the
event loop now reads `TransportError::Closed` as the daemon's own cancel instead of a child crash, so the
archived record is not resurrected with `Error`, `requires_attention`, `last_error` or `turn_failed`. A real
child exit still fails. RED: `closing_the_child_from_the_daemon_settles_the_turn_canceled` answered
`Failed("... client is closed")`; the first attempt closed the child while `turn/start` was still in
flight and proved nothing, so the test now waits for the interrupt. GREEN: lib 357, `codex_runner` 14,
`claude_runner` 22, `removal` 12, clippy 0, fmt clean.

L8 (T5 delivered, commit `93b3b4035`): `CachedCodexHistory` carries `retry_after`; a failed read records
`Instant::now() + HISTORY_RETRY_BACKOFF` (5 s), serves the previous or empty reading inside the window
without touching the child, and `history::invalidate` clears the window so a settled turn, archive, delete
or rewind still reads. RED: with the short-circuit disabled the second look renewed the window
(`a_failed_read_backs_off_until_the_reading_is_invalidated` failed); GREEN: lib 358, clippy 0, fmt clean.

L9 (T6 delivered, commit `2531f9ebc`): `TimelineItem::Compaction` gained an additive `turnId`
(`skip_serializing_if`), populated from `thread/compacted`'s and `item/completed`'s `turnId` through the one
`compaction_row` builder and from the history row's turn. Claude's compaction stays without one. RED: with
the notification site passing `None`, `a_compaction_row_carries_the_turn_it_belongs_to` failed
`left: None, right: Some("turn_1")`; the proto round trip is new coverage. GREEN: lib 360, proto 158,
clippy 0, fmt clean.

L10 (T7 delivered, commit `c7fdf2040`): an id the daemon sent for the agent but the thread does not hold
yet is refused with upstream's exact "Cannot rewind before the provider acknowledges the submitted prompt"
(`agent-manager.ts:4392-4394`); an id the thread holds, or one nobody sent, keeps the current wording. The
decision lives in `resolve_or_refuse`, so the three wordings are one unit under test. RED: with the
pre-acknowledgement arm disabled the wording test failed; GREEN: lib 361, clippy 0, fmt clean.

L11 (T8 delivered, commit `6f6090280`): the missing #26 cases landed - the repeated-cursor guard (extracted
as `next_cursor`), `fileChange`/`mcpToolCall`/`webSearch` mappings, the item-then-turn timestamp fallbacks
and millisecond conversion, and the `agent.rewind.request`/`response` round trip plus their catalog entry.
The catalog test found a real P4.2 gap: both rewind types were missing from `KnownMessage::TYPES`, so
`is_malformed_known` did not recognize them; listed now, no wire change. The fetch gate has no reachable
case of its own: the fetch serves provider history rows, which never carry `notification`. GREEN: proto
160, lib 364, clippy --workspace 0, fmt clean.

L12 (independent review, `52f7c37ad..f1469f730`): **no blocker, three advisories**, all recorded here and
settled in one bounded batch. The reviewer confirmed 9b against upstream's settlement order, 9c's 2 s grace
inside the 5 s archive wait, 9d's rebuilt close with no lost wakeup, single settlement on every path, the
Claude bytes unchanged apart from the additive field, and wire compatibility. Advisory 1 was change-caused:
`TransportError::Closed` came from both `CodexTransport::close` and a failed write in `write_loop`, so a
child that died mid-write could settle `Canceled` instead of `Failed`; the write loop now reports the child
as exited and only `close` reports `Closed` (`e0649b431`). Advisory 2: `sent_messages` is cumulative, so a
prompt a fork discarded after its turn ran still read as unacknowledged; `SentMessage` gained `acknowledged`,
`turn/started` marks the oldest outstanding prompt, and the predicate now requires it unacknowledged
(`1cc583861`). Advisory 3 was coverage: the 9c grace branch (cancel during `turn/start`, ack inside the
window, interrupt on `turn/started`) and the archived record after a canceled turn (record stays archived and
`Idle`, no attention, no `last_error`, no `turn_failed`, `turn_canceled` still emitted) now have tests
(`a0d45cfa7`). The reviewer also noted T4's file list was stale: the fix lives in `session.rs`, and
`finish_turn` needed no change.

L13 (state at closure): `fmt --all --check` clean, `clippy --workspace --all-targets` 0 warnings,
`cargo test --workspace --no-fail-fast` **1001 passed / 0 failed / 0 ignored**, `run-p42-probe.ps1`
**14 of 14** and `run-p41-probe.ps1` **17 of 17**, nothing pushed, no PR. Open and recorded in S9: #21, #23,
#27, Claude rewind, P2 terminals, P7.
    Risk: item 4 (turn-loop concurrency), item 1 (archived-record settlement), item 3 (additive timeline
    field and catalog).
