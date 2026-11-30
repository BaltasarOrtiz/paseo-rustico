# Provider parity P4.2 - Codex history, rewind and the recorded races

Objective: close the remaining provider parity of the Rust daemon - serve Codex thread history through
`fetch_agent_timeline`, map `thread/compacted`, emit Claude usage on failed turns, gate notification rows on
the `timeline_notifications` client capability, mirror the native Codex thread archive, and serve
`agent.rewind.request` for Codex conversation rewind (the only client path to `thread/fork` and
`thread/rollback`).
Branch: `rust-rewrite`. Delivery: one commit per work unit, local only; no push, PR or merge without
explicit user word.
Test runner: `cargo test --workspace`; cargo at `C:\Users\Baltasar\.cargo\bin\cargo.exe`, rustfmt at
`C:\Users\Baltasar\.cargo\bin\rustfmt.exe`.

## Specs

S1. Scope, quoted verbatim from the handoff:

    **Opcion recomendada - P4.2: cerrar la paridad pendiente de los dos providers.** Sin dependencias nuevas.

    - **Codex historial**: `thread/read`, `thread/turns/list`, `thread/items/list` (`thread-history.ts:97-209`)
      para servir `fetch_agent_timeline` de codex con el mismo shape que Claude, y `thread/compacted`.
    - **Codex fork/rollback/thread archive**: `thread/fork` (`app-server-transport.ts:105-149`),
      `thread/rollback` (`{threadId, numTurns}`), `thread/archive`/`thread/unarchive`, con la UI/wire que ya
      existan en `paseo-proto` (si el request no existe, decidilo con evidencia y registralo en S10).
    - **Claude paridad**: `usage_updated` en turnos fallidos de Claude; gate `timeline_notifications` por
      capabilities del handshake para las filas `notification`.
    - **Carreras ya registradas** (solo si entran limpias): ruteo por `threadId` de todas las notificaciones,
      cancel vs `turn/completed` encolado, `turn/start` cancelable, `close` polleado, archive con turno colgado.

    User answer to the single scope question: "P4.2 completo (Recomendada)".

    Upstream reference is read-only: `H:\GitHub Projects\paseo-upstream-client`. `codex-app-server-agent.ts`
    lives in `packages/server/src/server/agent/providers/`.

S2. Codex history transport (`providers/codex/thread-history.ts` unless noted):
    - Mode probe: `thread/read { threadId, includeTurns: false }` answers
      `{ thread: { historyMode?: "legacy"|"paginated", status?: unknown, ... } }` (:36-45, :99); a missing
      `historyMode` means `legacy` (:89-95). The probe is only a discriminator: `thread/read` never serves the
      timeline rows of a legacy thread without `includeTurns: true`.
    - Legacy body: `thread/read { threadId, includeTurns: true }` answers
      `{ thread: { status?, turns: [{ id?, startedAt?, completedAt?, status?, items: unknown[] }] } }`
      (:47-67, :148-156). Rows inherit the turn's `startedAt`/`completedAt` and `turnId` (:184-192).
    - Paginated body: `thread/items/list { threadId, limit, sortDirection: "asc", cursor }` answers
      `{ data: [{ turnId, item, startedAtMs?, completedAtMs? }], nextCursor? }` (:69-83, :204-209); rows use
      their own `startedAtMs`/`completedAtMs` (:222-229). Page size starts at 100 (:6) and the loop continues
      while `nextCursor` is not null; a repeated cursor throws (:230-236). An oversized reply
      (`CodexAppServerResponseTooLargeError`) halves `limit` down to 1 and then fails (:210-219); the single
      legacy read has the same mapping (:240-254).
    - `thread/turns/list { threadId, limit: 1, sortDirection: "desc", itemsView: "notLoaded" }` is only a
      latest-turn status probe when the caller asked for it (:85-87, :140-146, :169-181); a failed probe is
      swallowed (:177-181).
    - Provider status mapping: `thread.status.type === "active"` -> `running`; otherwise the latest turn's
      `completed|failed|interrupted` -> `completed|failed|canceled`; otherwise none (:103-127).
    - Item types arrive PascalCase and are normalized to camelCase before matching (:1523-1547).

S3. History rows -> `TimelineItem` (`codex-app-server-agent.ts:2213-2253`, `threadItemToTimeline`):
    - `userMessage` -> `UserMessage { text, messageId: item.id, clientMessageId: clientId|client_id|clientUserMessageId }`
      (:1906-1924, :2202-2211).
    - `agentMessage` -> `AssistantMessage { text, messageId: item.id }` (:2202-2211).
    - `reasoning` -> `Reasoning` (:1897-1904); `plan` -> `Todo` (:1887-1895).
    - `commandExecution`, `fileChange`, `mcpToolCall`, `webSearch` -> `ToolCall` through the same mappers the
      live stream already uses (`tool-call-mapper.ts`; :2213-2253).
    - `contextCompaction` -> `Compaction { status: "completed" }` (:2245-2249).
    - `imageView`/`imageGeneration` and MCP result images become assistant markdown items upstream
      (:2229-2230, :2255-2287); the Rust `AssistantMessage` is text-only, so those are dropped and recorded
      in S10.
    - `collabAgentToolCall`/`subAgentActivity` rewrite an earlier spawn row upstream (:2289-2321, :2370-2391);
      provider subagents are a client capability this daemon does not claim (`provider_subagents`,
      `client-capabilities.ts`), so those items are dropped and recorded in S10.
    - Ordering is the upstream row order, one append per item, no reordering (:2392-2406); timestamps prefer
      `item.timestamp|createdAt|created_at`, else the row's `startedAt` for user rows and `completedAt`
      otherwise (:1939-1962).
    - Upstream caps projected content (`limitAgentTimelineItemContent`, :2400-2401); the Rust daemon has no
      cap today, so a cap is recorded in S10 rather than invented here.
    - `seq`/`epoch` are daemon-side: upstream mints `seq` in its timeline store and an `epoch` per rehydration
      (`agent-timeline-store.ts:44-49, :147-162`). The Rust daemon already numbers source rows and mints a new
      epoch when a read no longer extends the cached rows (`history/mod.rs:110-118`); a Codex read reuses that
      rule.
    - A history read is authoritative and replaces the rows the client held; no merge with live rows.

S4. `thread/compacted`: payload `{ threadId, turnId? }` (:2595-2600, parsed at :3106-3114); a non-current
    thread is ignored; the handler emits `{ type: "compaction", status: "completed" }` with its `turnId`
    (:7249-7267). The `contextCompaction` item completion is the other channel for the same event, and the two
    are deduplicated with counters that consume each other (item first :6610-6615, notification first
    :7259-7260) and reset per turn (:7096-7097).

S5. Claude usage on failed turns (`providers/claude/agent.ts`): the `result` line's `usage` becomes an
    `AgentUsage` with `input_tokens`, `cache_read_input_tokens` -> `cached_input_tokens`, `output_tokens` and
    `total_cost_usd` (:2374-2387). Upstream emits `usage_updated` before `turn_failed` when usage exists, for
    both a `success`+`is_error` turn (:5441-5443) and any other failed subtype (:5465-5472), and passes usage
    on `turn_completed` for a successful turn (:5480). The Rust path (`runner.rs:680-704`) returns
    `Outcome::Completed(None)` for success and `Outcome::Failed(text)` without usage, and `finish_turn`
    (;runner.rs:738-807`) emits no `UsageUpdated` for Claude, so both the failed-turn and the success-turn
    usage are missing. The fix keeps the existing vocabulary: `AgentStreamEvent::UsageUpdated` before the
    terminal event, `TurnCompleted.usage` on success.

S6. `timeline_notifications` gate: the capability string is `timeline_notifications`
    (`client-capabilities.ts:42-45`). `supportsTimelineItem` (`session.ts:1584-1590`) drops a `notification`
    row per source that does not advertise it, on the live stream (:1621-1637) and on fetch
    (:5589, :8796, :9131`). The Rust daemon reads exactly one client capability today, `owned_subscriptions`
    (`ws.rs:148-151`), and serves rows unfiltered (`ws.rs:1444-1533`). The gate is per socket: a socket that
    did not advertise it (including a legacy socket with no `capabilities`) must not receive
    `TimelineItem::Notification` rows, in both the fetch response and the live timeline updates. No other row
    type is gated.

S7. Codex native thread archive (`codex-app-server-agent.ts` unless noted): `thread/archive { threadId }` and
    `thread/unarchive { threadId }` (:8571-8575); both responses are unused. Archiving is best-effort (errors
    logged, not thrown) while a failed unarchive propagates (`agent-manager.ts:6815-6837`). Ordering:
    close the agent runtime -> mark archived -> native archive -> discard retained state
    (`agent-manager.ts:2506-2521`); unarchive closes the runtime first, restores natively, then rewrites the
    record (:3180-3189`). Resuming an archived thread fails with `session <id> is archived. Run
    codex unarchive <id>...` and the daemon auto-unarchives and retries the resume (:162-168, :4595-4609).
    The Rust daemon serves `archive_agent_request` and deletes/archives the record only (`removal.rs:76-131`).
    There is no client-facing unarchive request in the protocol (`agent.fork_context` is client-side,
    `messages.ts:2201-2207`), so unarchive ships as the resume-time recovery only. `thread/archive` must use
    the thread id in the record before the record is archived, and its failure must not fail the archive.

S8. Rewind (the only client path to `thread/fork` and `thread/rollback`):
    - Wire (`messages.ts`): `agent.rewind.request { agentId, messageId, mode: "conversation"|"files"|"both",
      requestId }` (:2312-2320) and `agent.rewind.response { requestId, agentId, ok, error }` (:2322-2330).
      `agent.timeline.replacement` is `{ agentId, epoch }` and the app refreshes the timeline on it
      (`session.ts:5519-5533`; `app/src/contexts/session-context.tsx:285-305`). The Rust proto has none of
      the three; they are added here because otherwise the Codex fork/rollback calls would be unreachable dead
      code. `supports_rewind_conversation/files/both` already exist in the agent snapshot (`agents.rs:77-81`,
      hardcoded false at :95-97) and stay the client gate.
    - Provider capability: Codex is conversation-only upstream (`codex-app-server-agent.ts:291-293`:
      conversation true, files false, both false). Claude supports all three upstream
      (`claude/agent.ts:407-409`) but its rewind is out of this phase; its snapshot keeps false and S10 records
      the gap.
    - Flow (`agent-manager.ts:4377-4441, codex/rewind.ts:51-113`): require the agent; cancel an in-flight run
      with reason `rewind` (:4397-4399); reject a user row whose provider has not acknowledged the prompt
      ("Cannot rewind before the provider acknowledges the submitted prompt", :4392-4394); resolve
      `messageId` to a user turn of the current thread ("Codex could not find user message <id> in the current
      thread", :60-64) and compute `numTurns = userTurnCount - target.index` ("... is outside the current
      thread", :65-69); fork with the parent's `cwd`, `model`, `serviceTier`, `config` and
      `developerInstructions` re-passed because Codex does not carry them, plus `excludeTurns: true` and
      `persistExtendedHistory: true` (:72-84).
    - Path choice: when `thread/rollback` is unavailable or the thread is `paginated`, one `thread/fork` with
      `beforeTurnId: target.turnId` (:86-99); otherwise fork then `thread/rollback { threadId: forked.id,
      numTurns }` (:101-113). Codex 0.156 removed rollback (`CODEX_THREAD_ROLLBACK_REMOVED_VERSION`,
      :230-232, :4049`), and the transport has no version handshake, so this daemon always takes the
      fork-with-`beforeTurnId` path; S10 records it as a deliberate divergence.
    - Result: the forked thread id becomes the agent's persisted `session_id` (:5547-5559`, `rewind.ts`
      `setThreadId`); the history is re-read and the client is told to replace its timeline with the new
      `epoch` (`agent-manager.ts:4408-4419`). Rewind is chat-only: file edits stay on disk (`rewind.ts:107-108`).
    - A `files`/`both` request on Codex answers `ok: false` with a reason; it never pretends to rewind files.
      The exact wording is recorded in S10.

S9. Recorded races, only when they land cleanly:
    a) Route every notification by `threadId`, not only `turn/started`/`turn/completed`: upstream attaches
       `threadId` to `warning` and `thread/tokenUsage/updated` and routes all of them
       (`codex-app-server-agent.ts:6223-6231, 3038-3043, 3087-3098`).
    b) A cancel must not beat an already-queued `turn/completed` for the same turn.
    c) `turn/start` must honour a cancel while it is in flight.
    d) The pinned `close` future must not be polled after it completed.
    e) Archiving an agent whose turn outlives the cancel wait must settle that turn as cancelled, not failed.

S10. Divergences and gaps (living table, filled as units land). Every entry carries a status: `fixed`,
    `scope`, `accepted`. No entry is removed.

    | # | Status | Resolution |
    |---|--------|------------|
    | 1 | scope | Claude rewind (conversation and files) stays out; `supports_rewind_*` stays false for claude. |
    | 2 | accepted | Codex rewind always forks with `beforeTurnId`: no version handshake, and rollback is removed in 0.156. |
    | 3 | accepted | Image items and subagent/collab items of the Codex history are dropped (no image part, no `provider_subagents`). |
    | 4 | accepted | No `limitAgentTimelineItemContent` equivalent; rows are not truncated. |
    | 5 | scope | `thread/goal/*`, `thread/backgroundTerminals/*`, `collaborationMode/list`, `skills/list`, `config/read` stay out as in P4.1. |
    | 6 | accepted | The provider `thread.status` from `thread/read` is not written onto the agent record; the record owns its status. |
    | 7 | fixed | Notification rows are dropped per socket on both fetch and live delivery (`e718fe66a`); the capability is opt-in, so a legacy socket never sees one. |
    | 8 | fixed | A `files`/`both` rewind answers `ok: false` with "Rewind mode <mode> is not supported". |
    | 9 | accepted | A history page larger than the transport line cap fails the read; the limit is not halved like upstream (no typed oversized-reply error here). |
    | 10 | accepted | A Codex history plan item is a completed `plan` tool call (`codex-app-server-agent.ts:1207-1226`), not the `Todo` row the live `turn/plan/updated` path produces. |
    | 11 | accepted | Same-channel duplicate compactions are not dropped by item id; only the two channels pair. Counters are per turn, like upstream's, but upstream also drops a late completion for a stale item id. |
    | 12 | accepted | The Codex reading is cached until a turn settles, a rewind or an archive; the daemon owns the only writer of the thread, so no external change can slip in. |
    | 13 | accepted | Codex history rows are served on fetch and on a new epoch only; they are never replayed row by row through the one-second poll, because the live events already carried them. |
    | 14 | accepted | Claude usage carries the four token/cost fields; `contextWindowMaxTokens` and `contextWindowUsedTokens` need model metadata this daemon does not have. |
    | 15 | accepted | The fork params carry the mode preset (`approvalPolicy`, `sandbox`, `approvalsReviewer`) that upstream does not re-send; they are the values the parent thread started with. |
    | 16 | accepted | Rewind answers the request and lets the one-second timeline poll report the new epoch, instead of pushing `agent.timeline.replacement` inside the handler; watchers already receive it. |
    | 17 | accepted | Rewind disconnects the child instead of keeping the runtime and switching its thread id; the next turn resumes the forked thread on a fresh child. |
    | 18 | accepted | Races 9b-9e of S9 stay open: a cancel can still beat an already-queued completion, `turn/start` is not cancellable, the pinned `close` race and an archived turn outliving the cancel wait are pre-existing and each needs a turn-loop redesign rather than a local fix. |
    | 19 | accepted | The archive call runs on a throwaway app-server (`codex-app-server-agent.ts:8552-8587`), so a failed archive is logged, never returned. |
    | 20 | fixed | A successful empty history read now replaces a longer reading with a new epoch (review blocker): the fork of a rewind to the first message holds no rows, and the client must see that.
    | 21 | accepted | A Codex fetch is awaited on the socket's own loop, so inbound frames wait for up to the 10 s per-request timeout and the 64-page budget; upstream reads history off the socket path.
    | 22 | accepted | A failing history read retries on every poll with no backoff and no negative cache; the empty-reading fix removes the endless-stale loop, but a wedged child still costs one acquire per second per watcher.
    | 23 | accepted | `update_thread_archive(..., archived=false)` has no caller: unarchive is reached only through the resume recovery.
    | 24 | accepted | The compaction row carries no `turnId`; `TimelineItem::Compaction` has no turn field and clients match rows by `seq`.
    | 25 | accepted | A client id that never reached the thread fails as "Codex could not find user message <id> in the current thread" instead of the pre-acknowledgement wording; the shipped app hides that case.
    | 26 | accepted | Test gaps: the fetch gate is proven by a unit test on the filter only, the repeated-cursor guard and the remaining item-kind/timestamp mappings have no unit case, and the new wire messages have no serialization test of their own.
    | 27 | accepted | `retain_visible` filters after paging, so a page made only of notification rows comes back empty while its cursors still point past them; the client self-heals on the next fetch.

S11. Architecture and build rules: only the five existing crates; no new dependencies; MSRV 1.89;
    `#![forbid(unsafe_code)]`; `clippy::all` + `clippy::pedantic` clean; at most 100 lines per function
    including `#[cfg(test)]` functions; wire shapes mirror upstream and omit absent optionals; the Claude path
    changes only where S5 says so and its existing tests stay green.

S12. Tests, RED-first:
    - Unit: history item -> row mapping (every item kind, timestamps, ids, unknown item); cursor loop, repeated
      cursor, oversized reply halving; `thread/compacted` dedup in both orders; Claude result -> usage mapping
      and `UsageUpdated` ordering before `TurnFailed`; capability filter on fetch and on live rows; native
      archive/unarchive request shapes and the `is archived` recovery; rewind target resolution, `numTurns`,
      fork params, persisted thread id and epoch replacement; each race of S9.
    - Integration with `fake-codex`: history fetch over a legacy and a paginated thread; compaction row;
      archive request captured on `archive_agent_request`; unarchive on resume; a rewind round trip that
      returns the fork id and replaces the timeline epoch; a `files` refusal.
    - Probe under `H:\GitHub Projects\paseo-upstream-client`: extend the P4.1 probe pattern with history
      fetch, a compaction row, a rewind round trip and a notification-row gate check.

S13. Delivery: parent owns git; one conventional commit per unit with explicit paths; `git add` never takes
    `.gitignore`; commits close with the Risk line. No push, PR or merge.

## Tasks

| ID | Specs | Route | Status |
|----|-------|-------|--------|
| T1 | S2, S3, S11, S12 | inline | done `81650d042` |
| T2 | S4 | inline | done `dbb578caa` |
| T3 | S5 | inline | done `57e0ad959` |
| T4 | S6 | inline | done `e718fe66a` |
| T5 | S7 | inline | done `97eceeb2b` |
| T6 | S8 | inline | done `5131fe605` |
| T7 | S9 | inline | done `446f2a842` (9a only; 9b-9e recorded) |
| T8 | S12, S13 | inline | in progress |

## Log

L1 (user request, verbatim):

    # Handoff — Paseo daemon Rust rewrite, fase siguiente (P4.2 cierre de paridad, o P2 terminales)

    Sos el orquestador de la fase siguiente. Leé todo este brief antes de actuar. Respondé en español
    rioplatense (voseo), corto, una pregunta por vez, y esperá. Todo artefacto que escribas (código,
    comentarios, commits, docs, feature documents, prompts de subagentes) va en inglés.

    ## 1. Estado del repositorio (verificá, no confíes)

    - Repo: `H:\GitHub Projects\paseo-rustico`, branch `rust-rewrite`, HEAD `6f136e698`.
    - `cargo fmt --all --check` limpio; `cargo clippy --workspace --all-targets` 0 warnings;
      `cargo test --workspace --no-fail-fast` **959 passed / 0 failed / 0 ignored**.
    - 13 commits desde `22ecb61f1`, nada pusheado, sin PR. Nunca pushees, abras PR ni mergees sin palabra
      explícita del usuario.
    - `.gitignore` tiene un cambio preexistente sin commitear (agrega `.atl/`). **Nunca lo stages.** Nunca
      `git add -u` ni `git add .`: solo paths explícitos, y commiteá con `git -c core.safecrlf=false commit`,
      mensajes convencionales, sin `Co-Authored-By` ni atribución de IA.
    - `cargo` y `rustfmt` no están en el PATH: usá `C:\Users\Baltasar\.cargo\bin\cargo.exe` y
      `C:\Users\Baltasar\.cargo\bin\rustfmt.exe`.
    - Solo existen cinco crates: `paseo-model`, `paseo-proto`, `paseo-store`, `paseo-daemon`, `paseo-cli`.
      No crees crates nuevos por reflejo.
    - Engram MCP disponible: `mem_current_project`, después `mem_context(project: "paseo-rustico")`. La fase
      P4.1 está en `#4817` (feature doc y cierre de S10) y `#4818` (session summary). Espejá decisiones y
      cierre ahí además del feature document local.
    - Referencia upstream (solo lectura salvo scripts de probe): `H:\GitHub Projects\paseo-upstream-client`.
      `packages/protocol/src/messages.ts` manda en el wire; `packages/server/src/server/agent/providers/`
      en la conducta (ojo: `codex-app-server-agent.ts` está un directorio más abajo que lo que dicen algunas
      citas viejas del feature doc; los números de línea son correctos).

    ## 2. Qué se entregó en P4.1 (no lo re-descubras)

    Documento: `odd/tasks/provider-p41-codex.md` (leelo entero, en especial `## Specs` S10 y `## Log` L4-L12).
    Sección `### P4.1` al final de `guidelines/33-client-parity-findings.md`.

    Commits `c915be989..6f136e698`:

    - `c915be989` transporte JSON-RPC NDJSON sobre `codex app-server` long-lived
      (`crates/paseo-daemon/src/codex/transport.rs`), genérico sobre `AsyncRead`/`AsyncWrite` + `spawn_app_server`.
    - `c7853f316` registro del provider: modos del manifest (`auto`, `auto-review` default, `full-access`),
      modelos dinámicos vía `model/list` cacheados 30 min, `PASEO_CODEX_BINARY`.
    - `378cd2acc` turno: un child por agente en `DaemonState.codex_sessions`, `thread/start`, `thread/resume`
      solo si `thread/loaded/list` no lo tiene, `turn/start` como ack, timeline, usage, `turn/interrupt`.
    - `6c74d53fa` MCP: solo `thread/start.config.mcp_servers.paseo` con bearer, más `enabled_tools` y
      `tools.<tool>.approval_mode` por servidor.
    - `fe2a5d32b` permisos: cinco métodos del child mapeados a `agent_permission_request`/`resolved`,
      pendientes aislados por `(agentId, permissionId)`.
    - `99f7fe4d4` fake `codex app-server` (`tests/fixtures/fake_codex.rs`) y seis e2e (`tests/codex_runner.rs`).
    - `e944906cd` corrección de review (2 blockers).
    - `47d7e031a` normalización de thinking.
    - `df859a66a`, `a12055daa`, `97079e3cd`, `97156b197`, `6f136e698` docs y cierre de S10.

    - **S10 cerrada**: 16 ítems corregidos en código, 2 obsoletos, 3 fuera de alcance por S7 y el resto
      aceptados con razón (tabla en S10). Lo aceptado está ahí con su motivo, no lo reabras sin evidencia nueva.
    - **Review de cierre**: 0 blockers, 8 advisories. Cinco quedaron registradas en `L12`: archive con un turno
      que excede el wait de 5 s puede liquidar `Failed`; el ruteo por `threadId` cubre solo `turn/started` y
      `turn/completed` (upstream rutea toda notificación, `codex-app-server-agent.ts:6223-6231`); el future
      `close` pineado puede pollearse después de completarse (carrera preexistente); la rama de cancel puede
      ganarle a un `turn/completed` ya encolado y `turn/start` no es cancelable (preexistente); y la fila
      `notification` ignora el gate `timeline_notifications` (patrón preexistente para toda fila con gate).
    - **Hueco de Claude anotado, fuera de P4.1**: upstream emite `usage_updated` en turnos Claude fallidos y el
      path Rust no. `AgentStreamEvent::UsageUpdated` hoy solo lo emite Codex.
    - **Probe reutilizable**: `parity-probe-p41-codex.mjs` + `run-p41-probe.ps1` en `paseo-upstream-client`,
      17/17 en puerto 6881. Es la plantilla: sockets raw con `{type:"session",message:{...}}` en ambas
      direcciones (`hello` y `ping` van pelados), cliente real solo donde hace falta, `fake-codex` como child,
      home aislado, `FAKE_CODEX_CAPTURE`, y kill por el PID dueño del puerto.

    Huecos estructurales que siguen abiertos en el daemon (del roadmap original, fuera de P4.1):

    1. **Terminales (P2)** sin implementar: `list_terminals` devuelve vacío y `close_items` responde
       `success: false` para terminales.
    2. **Relay/Hub (P7)** sin implementar.
    3. **Codex sin historial**: `fetch_agent_timeline` no devuelve nada para codex; `thread/fork`,
       `thread/rollback`, `thread/archive`/`unarchive` y `thread/compacted` fuera de alcance por S7.
    4. El gate de capabilities (`timeline_notifications`) y las carreras de cancel/close del punto 2.

    ## 3. Alcance propuesto (confirmalo una sola vez antes de escribir)

    **Opción recomendada — P4.2: cerrar la paridad pendiente de los dos providers.** Sin dependencias nuevas.

    - **Codex historial**: `thread/read`, `thread/turns/list`, `thread/items/list` (`thread-history.ts:97-209`)
      para servir `fetch_agent_timeline` de codex con el mismo shape que Claude, y `thread/compacted`.
    - **Codex fork/rollback/thread archive**: `thread/fork` (`app-server-transport.ts:105-149`),
      `thread/rollback` (`{threadId, numTurns}`), `thread/archive`/`thread/unarchive`, con la UI/wire que ya
      existan en `paseo-proto` (si el request no existe, decidilo con evidencia y registralo en S10).
    - **Claude paridad**: `usage_updated` en turnos fallidos de Claude; gate `timeline_notifications` por
      capabilities del handshake para las filas `notification`.
    - **Carreras ya registradas** (solo si entran limpias): ruteo por `threadId` de todas las notificaciones,
      cancel vs `turn/completed` encolado, `turn/start` cancelable, `close` polleado, archive con turno colgado.

    **Opción alternativa — P2: terminales.** Create/list/close/stream de terminales sobre el ws.
    Es la feature visible más grande que falta, pero en Windows exige ConPTY y probablemente una dependencia
    nueva (p. ej. `portable-pty`), lo que rompe la regla de "sin dependencias nuevas": habría que pedir
    autorización explícita antes de escribir código, y el riesgo de plataforma es alto.

    **La única pregunta de alcance** (después de verificar baseline y lanzar Wave 0):
    "¿P4.2 completo (historial Codex, fork/rollback/archive de thread, paridad de Claude y las carreras
    registradas), o vamos por P2 terminales aceptando la dependencia de PTY?" Esperá la respuesta.

    ## 4. Método de trabajo y delegación (obligatorio)

    ### Unidades y commits
    1. Una unidad = una conducta independiente, con su código, tests y docs juntos.
    2. Vos escribís `odd/tasks/<fase>.md` **antes del primer edit de código**, sos dueño de todos los commits
       (1 commit convencional por unidad, paths explícitos), corrés la suite completa, el probe y la review.
    3. RED-first obligatorio: test que falla con evidencia, implementación, `rustfmt --edition 2021` solo en tus
       archivos, `cargo clippy -p <crate> --all-targets` 0 warnings, tests focalizados.
    4. Upstream manda en nombres, schemas y semántica; citá `archivo:línea`. Toda divergencia deliberada va a
       S10 con su razón. No inventes variantes de wire: si falta una, decilo y decidilo.

    ### Delegación a subagentes
    Vos orquestás y escribís inline lo pequeño; un subagente toma una unidad solo por una razón nombrada:
    paralelismo real con superficies disjuntas, o el backstop de contexto. Dos writers en la misma crate se
    pisan el `cargo build`: **serializá por crate**. `paseo-daemon` es una sola crate, así que los writers de
    esta fase van uno por vez; el paralelismo solo aplica a exploración read-only.

    - **Wave 0 (siempre, read-only, en paralelo)**: 3 agentes `explore`, uno por área, con citas `path:line`,
      máximo ~2k tokens cada uno, sin tocar el repo, cerrando con `## Key Learnings`:
      a) inventario del historial Codex (`thread/read`, `thread/turns/list`, `thread/items/list`) y su mapeo a la
         timeline y a `fetch_agent_timeline`;
      b) fork/rollback/archive de thread: params, resultado, efectos en `thread/loaded/list` y persistencia;
      c) mapa Rust de `history/`, `paseo-proto/src/lifecycle.rs` + `timeline.rs`, `session.rs`, `removal.rs` y
         los gates de capabilities en `ws.rs`.
    - **Writers**: uno por unidad, en serie. Cada prompt de writer debe incluir, sin excepción:
      1. `Repo`, branch, y "el parent es dueño de git: nunca corras git mutante ni commitees".
      2. "Leé primero `odd/tasks/<fase>.md` hasta `## Log`; tu unidad es Tn, specs Sn".
      3. La unidad con conducta esperada y la cita upstream exacta.
      4. **`## Allowed edit surfaces`** con paths explícitos (nunca `.`, nunca un root, nunca un path absoluto),
         y nada fuera de eso; si necesita otro archivo, que pare y lo reporte.
      5. Invariantes que debe reusar: helpers existentes (`update_agent`, `finish_turn`, `announce_request`,
         `settle_request`, `codex::session::forget`, `runner::mcp_injection_enabled`) y qué no puede duplicar.
      6. Test-first con RED observado y la lista mínima de casos.
      7. **Verificación exacta** con los binarios completos (`cargo test -p paseo-daemon --lib`,
         `--test codex_runner`, `--test claude_runner`, `--test permissions`, `clippy ...`, `fmt --check`) y
         "no corras la suite completa ni tests que bindeen loopback; eso lo hace el parent".
      8. Formato de reporte: archivos, API pública, RED/GREEN con conteos, divergencias para S10.
      9. Cierre con `## Key Learnings` de 1-5 oraciones factuales.
    - **Reviewer**: subagente `general` read-only, sobre el rango de commits, con lentes explícitas
      (correctitud de protocolo, ciclo de vida, seguridad, regresión de Claude, compat de wire, tests que
      prueban lo que dicen). Blocker = defecto causado por el cambio o spec incumplida que reproduce con input
      realista; preexistente o fuera de dominio = advisory. Un solo batch de corrección acotado y un recheck
      limitado a esos blockers; nada de re-review completo.
    - **Padre**: revisa cada diff contra su superficie antes de commitear, corre `fmt`, `clippy --workspace` y la
      suite completa, rerunea el probe cuando cambia el wire, y actualiza docs y Engram.
    - Parallel writers solo con superficies estrictamente disjuntas y declaradas; acá no aplica porque todo es
      `paseo-daemon`: **serializá**.

    ## 5. Trampas de este entorno Windows

    - **Sandbox**: tests que bindean/conectan loopback fallan con WinError `10013` en sandbox, y `git commit`
      falla en `.git/index.lock`. Probá sandboxed para `fmt`/`clippy`/`cargo build`/tests unitarios; usá
      `BypassSandbox: true` para loopback, probe y commits.
    - **`read_file` trunca**: `guidelines/33-client-parity-findings.md` pasa las 2.560 líneas. Nunca lo leas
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

    ## 6. Primer paso

    1. Engram: `mem_current_project` y después `mem_context(project: "paseo-rustico")`; leé `#4817` y el feature
       doc `odd/tasks/provider-p41-codex.md` hasta `## Log`.
    2. Baseline: `git status --short`, `git rev-parse --short=9 HEAD`, `cargo fmt --all --check`,
       `cargo clippy --workspace --all-targets`, `cargo test --workspace --no-fail-fast` (debe dar 959 passed).
    3. Wave 0 en paralelo, read-only (los tres exploradores del punto 4).
    4. Recién ahí hacé la única pregunta de alcance y esperá.

L2 (baseline verified, not trusted): `git status --short` shows only ` M .gitignore` (pre-existing, never
staged). `git rev-parse --short=9 HEAD` = `6f136e698`; `git log 22ecb61f1..HEAD` = 13 commits. `cargo fmt
--all --check` exit 0; `cargo clippy --workspace --all-targets` 0 warnings; `cargo test --workspace
--no-fail-fast` exit 0 with every `test result: ok` line and no `FAILED`.

L3 (Wave 0, read-only, three explorers):
    - Codex history: `thread/read` is a mode probe (`includeTurns: false`) or the legacy body (`true`);
      paginated history is `thread/items/list` with `sortDirection: "asc"`, `limit` 100, `nextCursor`; a
      repeated cursor throws and an oversized reply halves the limit; `seq`/`epoch` are daemon-side; live
      assistant text is per-delta while history is one item per message; `thread/compacted` and the
      `contextCompaction` item are deduplicated by two counters.
    - Fork/rollback/archive: `thread/fork` re-passes cwd/model/serviceTier/config/developerInstructions and
      `excludeTurns: true`; `thread/rollback { threadId, numTurns }` is removed in 0.156 so upstream forks with
      `beforeTurnId`; archive is best-effort and unarchive fatal; the only client wire is `agent.rewind.request`
      and `agent.timeline.replacement`, neither of which exists in `paseo-proto`; there is no client unarchive
      request.
    - Rust map: `history/mod.rs:66` gates every non-claude provider to an empty snapshot; the projection layer
      is provider-neutral; `runner.rs:691` drops Claude usage; only `owned_subscriptions` is read from the
      handshake; `state.timelines` is keyed by transcript path and stat; the fake codex has no history, fork,
      rollback or archive handler.

L4 (scope answer, user, verbatim): "P4.2 completo (Recomendada)". Decision recorded here: `thread/fork` and
`thread/rollback` are served through the new `agent.rewind.request` wire plus
`agent.timeline.replacement`, because the Rust proto has no other client path to them; the missing wire is
required, not optional. Claude rewind stays out (S10 #1).

L5 (T1 delivered, commit `81650d042`): `codex/history.rs` reads the thread over the agent's live
app-server (starting one when there is none), probes `thread/read { includeTurns: false }` for the mode, then
takes `thread/read { includeTurns: true }` for a legacy thread or `thread/items/list` pages (`limit` 100,
`sortDirection: "asc"`, cursor loop with a repeat guard) for a paginated one. Items map to the existing rows:
user, assistant, reasoning, plan-as-tool-call, the four tool kinds through the live mappers, compaction;
unknown, image and subagent items are dropped. Readings are cached per agent in `state.codex_timelines` and
invalidated when a turn settles, on archive/delete and on rewind; `ws::read_snapshot` dispatches Codex to the
async reader, and the poll only reports a new epoch for Codex, never replays rows the live events already
carried. RED: with the provider dispatch removed the fetch served zero rows (`left: []`); GREEN: lib 345,
`codex_runner` 8, clippy 0, fmt clean.

L6 (T2 delivered, commit `dbb578caa`): `thread/compacted` is routed by thread id and emits the compaction
row, and the `contextCompaction` item completion is the same row: the two channels pair with per-turn
counters so exactly one row is shown (`codex-app-server-agent.ts:6606-6615, 7255-7260`). `item/completed`
now checks the item type before the tool mapper, so a compaction is not mistaken for a tool. RED: with both
channels disabled the stream carried zero compaction rows; GREEN: the pairing unit test and the end-to-end
`!compact` test pass.

L7 (T3 delivered, commit `57e0ad959`): the Claude `result` line's `usage` is parsed into `AgentUsage`
(`input_tokens`, `cache_read_input_tokens` -> `cached_input_tokens`, `output_tokens`, `total_cost_usd`), a
successful turn now carries it on `turn_completed`, and a failed turn emits `usage_updated` immediately
before `turn_failed` (`providers/claude/agent.ts:5441-5443, 5465-5472`). RED: with the success path left as
`Completed(None)` the completed turn came back without usage; GREEN: lib 347, `claude_runner` 22, clippy 0,
fmt clean, full suite green.


L8 (T4 delivered, commit `e718fe66a`): the hello now reads `timeline_notifications` beside `owned_subscriptions`; the flag lives on `SocketState` and filters notification rows in the fetch response (`retain_visible`) and in both live paths (the one-second row poll and the turn-event feed). A legacy socket advertises nothing, so it must not receive one, exactly as upstream gates older clients
(`client-capabilities.ts:42-45`, `session.ts:1584-1590`). RED: with the gate disabled the legacy socket received the warning row; GREEN: the unit test on the filter and the two-socket end-to-end test pass.

L9 (T5 delivered, commit `97eceeb2b`): `archive_agent_request` reads the thread id, closes the child, then archives the native thread on a throwaway app-server (best effort, logged on failure) before writing the archived record; a resume that answers "is archived" triggers `thread/unarchive` and one retry (`agent-manager.ts:2506-2521, 6815-6837`, `codex-app-server-agent.ts:162-168, 4595-4609`). RED: without the native call no `thread/archive` reached the fake; GREEN: the end-to-end test proves the archive request, the unarchive on the next prompt and that the thread is reused, never restarted.

L10 (T6 delivered, commit `5131fe605`): `agent.rewind.request`/`agent.rewind.response` are new proto messages (payload wrapper included), the agent snapshot advertises `supportsRewindConversation` for Codex, and `codex/rewind.rs` resolves the user message to its turn, forks with `beforeTurnId`, re-sends the parent config, adopts the fork as the persisted thread, disconnects the child and marks the reading stale so the next fetch mints a new epoch (`codex/rewind.ts:51-113`, `agent-manager.ts:4377-4441`). Files and both are refused. RED: with the handler stubbed the response came back `ok: false`; GREEN: four unit tests on target resolution, the round trip and the refusal, clippy 0, fmt clean.

L11 (T7 delivered, commit `446f2a842`): the event loop now drops every notification whose `threadId` is another thread, not only `turn/started`/`turn/completed`/`thread/compacted` (`codex-app-server-agent.ts:6223-6231`). RED: with the guard disabled another thread's warning became a row; GREEN: the new unit test and the warning dedupe test pass. S9 b-e stay open and are recorded in S10 #18.

L12 (probe, 14 of 14): `parity-probe-p42-parity.mjs` + `run-p42-probe.ps1` on port 6882 against the real daemon driving `fake-codex`: history rows in order, the legacy read after the mode probe, one compaction row, the notification gate on two sockets, the fork params (thread, `beforeTurnId`, `excludeTurns`, `persistExtendedHistory`, cwd, model and MCP config), the persisted fork, the replaced epoch with fewer rows, the files refusal, the native archive, and a clean shutdown with no surviving child.

L13 (independent review, one blocker): the review of `7f5ac24f9..446f2a842` reported **1 blocker and 10
advisories**. The blocker was change-caused: a successful but empty history read was collapsed into the same
	extit{return what we had} branch as a failed read, so a rewind to the first user message (whose fork holds
zero items) kept serving the pre-rewind rows and epoch forever and never moved the client. Fixed in the same
batch: `read_rows` returns `Result`, an empty reading builds its own snapshot (a new epoch when it replaces a
longer one) and is cached, and only a failed read keeps the previous reading; the end-to-end test
`rewinding_to_the_first_message_replaces_the_timeline_with_an_empty_one` proves it, including that the empty
reading is cached. Two advisories were fixed too: the live compaction check normalizes the item type first
(PascalCase items were dropped from that channel, still one row from `thread/compacted`), and the resume-time
unarchive tolerates "no archived rollout found". The rest are recorded in S10 #21-#27. Verdicts: protocol
correctness sound after the blocker, lifecycle sound, security clean (no token in argv, dry archive child, the
gate cannot be upgraded mid-socket), Claude bytes change only by the two recorded additive usage fields, wire
compatibility clean. Final state: `fmt` clean, `clippy --workspace --all-targets` 0 warnings,
`cargo test --workspace --no-fail-fast` 984 passed / 0 failed, probe P4.2 14/14, P4.1 probe still 17/17.

L14 (state at closure): `fmt` clean, `clippy --workspace --all-targets` 0 warnings, `cargo test --workspace --no-fail-fast` green, probe 14/14, nothing pushed.
