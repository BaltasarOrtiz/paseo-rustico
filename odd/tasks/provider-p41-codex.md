# Codex provider P4.1 - second provider in the Rust daemon

Objective: add `codex` as a second fully servable provider - JSON-RPC NDJSON transport over a long-lived
`codex app-server` child, provider registration with dynamic models, turns built on `thread/start` +
`turn/start`, MCP injection with preapproval, and approval/elicitation mapping.
Branch: `rust-rewrite`. Delivery: one commit per work unit, local only; no push, PR or merge without explicit
user word.
Test runner: `cargo test --workspace`; cargo at `C:\Users\Baltasar\.cargo\bin\cargo.exe`, rustfmt at
`C:\Users\Baltasar\.cargo\bin\rustfmt.exe`.

## Specs

S1. Scope, quoted verbatim from the handoff:

    Alcance propuesto (confirmalo una sola vez antes de escribir)

    Opcion recomendada - P4.1: segundo provider, Codex. ... Slices sugeridos (cada uno una conducta
    independiente, con sus tests): S1 Transporte ... S2 Provider visible ... S3 Turno ... S4 MCP +
    preaprobacion ... S5 Permisos ... S6 Cierre.

    Fuera de alcance salvo pedido explicito: opencode, pi, acp, omp, bridge MCP stdio (--socket), hosts
    remotos, terminales, relay/hub, plugins, schedules. Tampoco "portar los 15k lineas": se porta la
    conducta que este daemon puede servir y toda divergencia va en S10.

    User answer to the single scope question: "Completo hasta S5 (Recomendada)".

S2. Transport (paths under `H:\GitHub Projects\paseo-upstream-client\packages\server\src\server\agent\`;
    `codex-app-server-agent.ts` = A, `providers/codex/app-server-transport.ts` = T,
    `providers/codex/app-server-startup.ts` = S):
    - Framing is newline-delimited JSON, one object per line, on the child's stdin/stdout (T:314,337,419).
      Outbound requests are `{ id: number, method: string, params?: unknown }` with no `jsonrpc` member
      (T:19-23,312); outbound notifications are `{ method, params? }` (T:31-34,336). Reading splits on LF
      only and strips a trailing CR (T:240-249).
    - Ids are monotonically increasing integers starting at 1 (T:231,311); only numeric ids are responses
      (T:193).
    - Stdout line cap 128 MiB (`CODEX_PROVIDER_LINE_BYTES`, T:11). Exceeding it fails the call, it never
      silently truncates.
    - Pending requests live in a map keyed by id with method and timeout; default 14 days (T:14),
      `initialize` 30 s (S:161), `turn/start` 90 s (A:175), `turn/interrupt` 2 s (A:176). Timeout text:
      `Codex app-server request timed out for <method>` (T:316-319).
    - Errors surface as a typed RPC error carrying message, code and data (T:57-66,447-454).
    - The child also sends requests; the client answers them (T:421,464-476). An unknown method answers
      `{}`, never an error (T:467); a handler failure answers `{ id, error: { message } }` (T:468-473).
    - stderr is kept as an 8 KiB tail for diagnostics only (T:17,259-264).
    - Close rejects every pending request with `Codex app-server client is closed`, closes stdin, then
      kills after a grace period (T:340-363).
    - Handshake: `initialize` with
      `{ clientInfo: { name: "codex_app_server_daemon", title: "Codex App Server Daemon", version: "0.0.0" }, capabilities: { experimentalApi: true, mcpServerOpenaiFormElicitation: true } }`
      (A:3688-3699,200-204), then the notification `initialized` with `{}` (S:160-166). Other requests are
      only sent after the handshake resolves.
    - Rust shape: a generic client over `AsyncRead`/`AsyncWrite` (`tokio::io::duplex` in tests) plus a
      spawn helper for `codex app-server` (A:8277-8305, stdio `["pipe","pipe","pipe"]`), so the protocol is
      unit-testable without a process. No new dependencies.

S3. Provider registration (`packages/protocol/src/provider-manifest.ts` = M):
    - `providers.rs` gains `CODEX: &str = "codex"`, `codex_modes()`, `codex_entry(binary)`, and a `snapshot`
      that returns `[claude_entry, codex_entry]` (today `providers.rs:183` pushes a single entry).
    - Modes come from the manifest entry (M:216-228) and `M:82-106` (`CODEX_MODES`). The writer must
      reconcile two observed facts and record the outcome in S10: the handoff says
      `defaultModeId: "auto-review"` while `DEFAULT_CODEX_MODE_ID = "auto"` (A:315), and
      `MODE_PRESETS` (A:371-392) also defines `read-only`, which the manifest may not offer. The manifest is
      authoritative for the wire.
    - Label, description, capability claims and the voice model come from M:216-228 and M:171-178.
    - Models and thinking are dynamic: `model/list` with `{}` (A:4064,8526), response
      `{ data?: [{ id, serviceTiers?, displayName?, description?, isDefault?, model?, defaultReasoningEffort?, supportedReasoningEfforts?: [{reasoningEffort?, description?}] }] }`
      (A:1036-1058), mapped as A:8623-8698: `id -> id`, `displayName -> label`,
      `description -> description`, `isDefault -> is_default`,
      `defaultReasoningEffort -> default_thinking_option_id`,
      `supportedReasoningEfforts[].reasoningEffort -> thinking option ids with {id, label: id, description}`.
      `context_window_max_tokens` has no source in the response; pick a value consistent with the manifest or
      record the divergence in S10.
    - The probe runs against a dedicated short-lived child (A:8504-8550) and its result is cached for the
      daemon process. A failed probe leaves the entry `Ready` when the binary exists, with an empty model
      list, and must never panic or block a snapshot for more than a few seconds. Verify upstream caching
      (`catalogRefreshTimeoutMs`) and mirror it or record the divergence in S10.
    - Binary resolution mirrors `find_claude` (`providers.rs:54-68`): configured path, then `PATH`, with
      Windows candidates `codex.exe`, `codex.cmd`, `codex` (A:8279-8282 launches `codex app-server`).
      Env override `PASEO_CODEX_BINARY`, read in `paseo-cli/src/main.rs:87-90` beside the existing
      `PASEO_CLAUDE_BINARY`, threaded through `RunOptions` and `DaemonState`.
    - `lifecycle.rs:91-93` accepts `codex`; unknown ids keep failing with `Unsupported provider: {id}`.
      Mode validation is per provider (`lifecycle.rs:114-117`, `agent_config.rs:72-77`);
      `ws.rs:1644-1648` serves the provider's own modes; `tools/providers.rs:198-206` resolves the entry for
      the requested id.
    - Thinking-option validation for codex: the dynamic catalog is unavailable at validation time, so a
      non-empty thinking id is accepted; recorded in S10.

S4. Turn (A:4877-4954,4711-4765,6091-6134):
    - The first prompt creates the thread with `thread/start`, params
      `{ model, cwd, approvalPolicy?, sandbox?, developerInstructions?, config?, ephemeral?, approvalsReviewer? }`
      (A:6091-6115); the thread id is `response.thread.id` (A:6070-6074). A later prompt reuses it;
      `thread/resume` is sent only when `thread/loaded/list` does not include it (A:4588-4594).
    - `turn/start` is an acceptance ack only (A:4947); the native turn id arrives with `turn/started` and
      completion with `turn/completed` (A:6960-7030).
    - Notification mapping must reuse the timeline variants this daemon already has; the writer confirms the
      exact Rust variants in `crates/paseo-proto/src/timeline.rs` before writing and records a missing one in
      S10 instead of inventing a wire shape: `item/agentMessage/delta` -> assistant message chunk with
      `messageId` (A:6879-6891); `item/reasoning/summaryTextDelta` -> reasoning (A:6912-6916);
      `item/started|completed` -> tool call running/completed (A:7468-7691); command execution ->
      `name: "shell"` (TCM:690-722); file change -> `"apply_patch"` (TCM:961-1017); MCP tool ->
      `"<server>.<tool>"` (TCM:605-617,1019-1042); web search -> `"web_search"`; `turn/plan/updated` -> todo
      (A:7100-7126); `thread/tokenUsage/updated` -> usage (A:7131-7138); `turn/completed` ->
      completed|failed|canceled (A:7005-7022); `warning` -> notification (A:7052-7064);
      `turn/diff/updated` is deliberately dropped (A:6345-6349).
    - Cancel uses `turn/interrupt` with `{ threadId, turnId }` and a 2 s timeout (A:5599-5606), waiting for
      the native turn id when `turn/start` was accepted but `turn/started` has not arrived (A:5582-5596);
      `turn/completed` status `interrupted` is the canceled settlement.
    - Long-lived supervisor per agent for codex only; the Claude one-shot path (`runner.rs:478-573`) stays
      byte-identical. Persistence records the thread id in
      `PersistenceHandle { provider: "codex", session_id: threadId }`.
    - `thread/start` carries mode-derived `approvalPolicy`/`sandbox`/`approvalsReviewer` per `MODE_PRESETS`
      (A:371-392): `auto` -> on-request/workspace-write/user, `auto-review` ->
      on-request/workspace-write/auto_review, `full-access` -> never/danger-full-access/user. Reasoning
      effort is never on `thread/start`; it goes as `turn/start.effort` (A:4734-4743).

S5. MCP injection and preapproval:
    - Injection is a `thread/start.config.mcp_servers` key, never argv (A:6125-6130,964-987). The daemon
      injects the `paseo` server with the same URL and bearer it already builds for Claude
      (`runner.rs:316-326`) under the same gate
      `mcp.enabled && mcp.inject_into_agents && is_paseo_tool_policy_enabled` (`runner.rs:399-406`).
    - Preapproval translates `agent.config.tool_policy.preapproved` into per-server
      `{ enabled_tools, default_tools_approval_mode: "prompt", tools: { <tool>: { approval_mode: "approve" } } }`
      (`options.ts:67-90`, applied at `A:6132`). An empty list keeps the shape upstream produces
      (`mcp_servers: {}`); a grant that is not an MCP server/tool pair must not be written as one, and the
      chosen handling is recorded in S10.
    - The capability token must never appear in argv, logs, persisted state or timeline.

S6. Permissions (A:4412-4431,7904-8093,5246-5344):
    - Child-initiated requests to serve: `item/commandExecution/requestApproval` (A:7905-7916),
      `item/fileChange/requestApproval` (A:7959-7966), `item/tool/requestUserInput` and its legacy alias
      `tool/requestUserInput` (A:8001-8008), `mcpServer/elicitation/request` (A:8052-8063).
    - Names and kinds follow upstream: `CodexBash`/tool, `CodexFileChange`/tool,
      `request_user_input`/question, `CodexMcpElicitation`/tool (A:7928-7929,7982-7983,8014-8015,8075-8076).
      Request ids are `permission-<approvalId|itemId>` (A:7923,7967,8009).
    - They surface through the existing `agent_permission_request` / `agent_permission_resolved` path used by
      `permissions.rs:405-551`, with the agent's own provider id, not a hardcoded `claude`.
    - Decisions map back literally: tool/file `{ decision: "accept"|"cancel"|"decline" }` with
      `allow` -> accept, `deny` + `interrupt` -> cancel, otherwise decline (A:709-715,5278-5286); question
      `{ answers: { <id>: { answers: [label] } } }` (A:5302-5330), deny answers `{ answers: {} }`;
      elicitation `{ action: "accept"|"cancel"|"decline", content: accept ? {} : null, _meta: null }`
      (A:5288-5295), auto-declined for `mode: "url"` or a non-empty `requestedSchema.required`
      (A:8064-8070).
    - `serverRequest/resolved` cancels the matching pending elicitation (A:6201-6218); a turn that ends, a
      cancel, or a child exit clears pending permissions without emitting bogus resolutions.
    - `approval_policy` follows the agent mode (S4); an explicit provider option wins over the preset
      (A:4768-4794).

S7. Out of scope: `opencode`, `pi`, `acp`, `omp`, any stdio MCP bridge, remote hosts, terminals, relay/hub,
    plugins, schedules, `thread/fork`, `thread/rollback`, `thread/archive`, `thread/goal/*`,
    `thread/backgroundTerminals/*`, `collaborationMode/list`, `skills/list`, `config/read`, legacy
    `codex/event/*` notifications, and Codex history reading. New crates are forbidden.

S8. Architecture and build rules:
    - Crate boundaries unchanged; only the five existing crates. No new dependencies. MSRV 1.89,
      `#![forbid(unsafe_code)]`, `clippy::all` + `clippy::pedantic` clean, max 100 lines per function
      including `#[cfg(test)]` functions.
    - Provider identity stays `String` (`paseo-model/src/agent.rs:59`); no new enum is introduced here.
    - Nothing in the Claude path may change behavior; its tests stay green untouched.

S9. Tests (RED-first):
    - `paseo-daemon` unit: transport framing (LF split, CR strip, partial lines, oversized line), id
      sequence, pending timeout, child request dispatch (known method, unknown `{}`, handler failure), close
      rejects pending, handshake order.
    - `paseo-daemon` unit: codex entry from a `model/list` payload (default flag, thinking options,
      ordering), probe failure path, mode validation, preapproval translation, permission decision mapping.
    - `paseo-daemon` integration with `fake-codex` (new `[[bin]]`, same pattern as `fake-claude`): the
      snapshot lists both providers; `create_agent` with `provider: "codex"`; one turn produces assistant
      text and a completed status; a command approval round-trips; the thread start params carry the injected
      MCP server and the mode's approval policy; cancel interrupts; child exit fails the turn.
    - Probe under `H:\GitHub Projects\paseo-upstream-client` against the daemon plus fake codex, following
      `parity-probe-p63-live-config.mjs` (`{type:"session",message:{...}}` frames, `hello`/`ping` bare).

S10. Divergence closure (P4.1 follow-up). Every recorded divergence is closed. `fixed` means the code now
    matches upstream and the log carries the evidence; `scope` means S7 keeps it out of this phase; `accepted`
    means a deliberate deviation whose reason is recorded here. No item remains open.

    | # | Status | Resolution |
    |---|--------|------------|
    | 1 | scope | Codex transcript history stays out (S7); live stream rows are the contract. |
    | 2 | scope | No `thread/fork`, `rollback`, thread archive, goals, background terminals, collaboration modes or skills. |
    | 3 | accepted | The catalog is not loaded when a setting is written; an unknown id is rejected by the app-server at turn start. |
    | 4 | accepted | `model/list` carries no context window; the model has no size field to read. |
    | 5 | accepted | The daemon never writes url-less server entries; skipping the grant is safer than upstream. |
    | 6 | fixed | Modes/default reconciled against the manifest, which is authoritative for the wire. |
    | 7 | fixed | Every former "skipped" item is enumerated below with a status. |
    | 8 | accepted | `ThinkingOption` has no description field; the client ignores one. |
    | 9 | accepted | `ProviderEntry` has no capability or voice fields, so they are not on the wire. |
    | 10 | accepted | 400k context cap: no source in `model/list`. |
    | 11 | accepted | `is_default` comes from the payload; `config/read` is out of scope. |
    | 12 | fixed | Thinking ids are trimmed and the literal `default` clears the level (`47d7e031a`). |
    | 13 | accepted | In-memory 30 minute cache; a disk cache is an optimization, and `read-only` is not offered by the manifest. |
    | 14 | accepted | Implementation note (binary threaded through `run_with_codex`), not a behaviour difference. |
    | 15 | accepted | Failed probe keeps `Ready` with an empty catalog; a missing binary is `Unavailable`. |
    | 16 | fixed | Stale: T3 landed, `codex` turns are served. |
    | 17 | fixed | Codex `warning` emits a `notification` timeline row, deduplicated per session (`57079e3cd`). |
    | 18 | fixed | Live `usage_updated` event added; the completed turn keeps its usage. |
    | 19 | fixed | Verified: the app reducer renders live rows without `seq`/`epoch`. |
    | 20 | accepted | No model means the Codex default, because `config/read` is out of scope. |
    | 21 | fixed | Stale: T4 landed, `config` carries the MCP server. |
    | 22 | accepted | `fileChange` uses the first change's path and diff; `mcpToolCall` uses the free-form `unknown` detail. |
    | 23 | accepted | Codex reports no cost; `serviceTier` `default` equals upstream's null resolution. |
    | 24 | scope | `thread/compacted` and legacy `codex/event/*` stay out (S7). |
    | 25 | accepted | Gate closed emits no `mcp_servers` key at all. |
    | 26 | accepted | Config carries only `mcp_servers`, not upstream's provider options or custom config. |
    | 27 | accepted | Non-pair grants are skipped with a warning; order and duplicates otherwise match upstream. |
    | 28 | accepted | `thread/resume` carries no config, exactly like upstream. |
    | 29 | fixed | Question running/completed/canceled rows and denied tool rows, including a declined MCP elicitation, are emitted; upstream's `metadata` is folded into the row's detail (`57079e3cd`, `bb8d3b946`). |
    | 30 | accepted | No per-item pending-detail cache; the file-change row has a fixed title and an unknown detail. |
    | 31 | accepted | Silent clear on turn end/cancel/exit matches upstream. |
    | 32 | accepted | Answers are read from `header` then the question text, a superset of upstream. |
    | 33 | accepted | True-only flags are copied and `allowOther` is not injected; Codex uses `isOther`. |
    | 34 | accepted | `approvalId` then `itemId` derivation matches upstream. |
    | 35 | accepted | Missing or non-numeric `requestId` falls back defensively; a numeric id that matches nothing cancels nothing. |
    | 36 | fixed | An early-resolution buffer closes the registration race; it is bounded at 32 process-wide and keyed by state, agent and child request id, and dropped on install/clear (`57079e3cd`). |
    | 37 | fixed | Only matched answers are sent; every first option is the fallback only when none matched. |
    | 38 | fixed | Thread setup is bounded at 30 s (a deliberate daemon bound, upstream leaves the 14-day default) and honours the cancel by closing the child. |
    | 39 | fixed | `turn/started`/`turn/completed` are ignored when they name another thread. |
    | 40 | fixed | The queue is drained before a turn starts and after it settles. |
    | 41 | fixed | Archive closes the child and keeps the thread id, so the next turn resumes it. |
    | 42 | fixed | Command and file-change output deltas attach to the completed call. `Accepted`: empty `displayName`/`description` fall back to id/label (avoids a blank label), an empty thinking list stays `[]` and `developerInstructions` is never sent because the agent model has neither. |
    | 43 | fixed | The citation note is recorded in this section's preamble and in guideline 33. |

S11. Closure:
    - Section `### P4.1` appended to `guidelines/33-client-parity-findings.md` with `edit`, never a rewrite.
    - Full workspace verification, probe, independent read-only review of the complete diff, one bounded
      correction batch, then a scoped recheck. Risk items 5 (new subprocess, binary resolution, PATH) and 2
      (approval policy, capability token, sandbox) are assumed to fire.

## Tasks

T1. Codex transport: generic NDJSON JSON-RPC client, pending map with ids and timeouts, child-request
    dispatch, ordered close, spawn helper. S2, S8, S9. Route: delegated (writer, serial - same crate as T2).
    Status: done (`c915be989`). Files: `crates/paseo-daemon/src/codex/transport.rs`, `crates/paseo-daemon/src/codex/mod.rs`,
    `crates/paseo-daemon/src/lib.rs`.

T2. Provider registration: `codex` const, modes from the manifest, dynamic `model/list` probe with cache,
    `codex_entry`, two-entry snapshot, lifecycle/agent_config/ws/tools acceptance, `PASEO_CODEX_BINARY`,
    provider id in permission payloads. S3, S8, S9. Route: delegated. Status: done (`c7853f316`).
    Files: `crates/paseo-daemon/src/providers.rs`, `lifecycle.rs`, `agent_config.rs`, `ws.rs`,
    `tools/providers.rs`, `permissions.rs`, `state.rs`, `server.rs`, `crates/paseo-cli/src/main.rs`.

T3. Codex turn: long-lived supervisor, `thread/start`/`thread/resume`/`turn/start`,
    notification-to-timeline mapping, usage, `turn/interrupt`, persistence handle, Claude path untouched.
    S4, S8, S9. Route: delegated. Status: done (`378cd2acc`). Files: `crates/paseo-daemon/src/codex/session.rs`,
    `codex/mod.rs`, `runner.rs` (dispatch only), `paseo-proto/src/timeline.rs` only if a variant is genuinely
    missing (documented in S10).

T4. MCP injection and preapproval: `config.mcp_servers.paseo` under the existing gate, `applyCodexToolPolicy`
    equivalent, token never in argv/logs. S5, S8, S9. Route: delegated. Status: done (`6c74d53fa`).
    Files: `crates/paseo-daemon/src/codex/session.rs` (thread start config builder),
    `crates/paseo-daemon/src/codex/policy.rs`.

T5. Permissions: four child request handlers, request ids, names and kinds, decision mapping, elicitation
    auto-decline, `serverRequest/resolved`, clearing on end/exit. S6, S8, S9. Route: delegated.
    Status: done (`fe2a5d32b`). Files: `crates/paseo-daemon/src/codex/permissions.rs`, `codex/mod.rs`,
    `crates/paseo-daemon/src/permissions.rs`.

T6. Closure: `fake-codex` binary, integration tests, probe, guideline 33, feature doc, full verification,
    independent review, Engram mirror. S9, S11. Route: inline (parent) plus read-only reviewer plus a delegated
    writer for fixture and tests. Status: done (`99f7fe4`, corrections `e944906cd`). Files: `crates/paseo-daemon/tests/fixtures/fake_codex.rs`,
    `crates/paseo-daemon/Cargo.toml`, `crates/paseo-daemon/tests/*`.

T7. Close the S10 divergences: fixed 17, 18, 12, 29, 36, 37, 38, 39, 40, 41 and the output-delta half of 42;
    the rest are recorded as scope or accepted in S10. Route: delegated (three serial writers) plus an inline
    provider fix. Status: done (`57079e3cd`, `47d7e031a`). Files: `crates/paseo-proto/src/timeline.rs`,
    `crates/paseo-daemon/src/codex/{session,permissions}.rs`, `removal.rs`, `agent_config.rs`, `tools/agents.rs`,
    `tests/codex_runner.rs`.

## Log

L1 (user request, verbatim): the handoff "Handoff - Paseo daemon Rust rewrite, fase P4.1 (segundo provider:
Codex)", plus the answer to the single scope question: "Completo hasta S5 (Recomendada)".

L2 (baseline evidence, verified not trusted): `rust-rewrite` at `22ecb61f1`; `.gitignore` modified and
uncommitted (never staged). `cargo fmt --all --check` exit 0; `cargo clippy --workspace --all-targets`
0 warnings; `cargo test --workspace --no-fail-fast` exit 0 with **855 passed / 0 failed / 0 ignored**.

L3 (Wave 0 evidence, read-only, upstream `H:\GitHub Projects\paseo-upstream-client`):
- Transport: NDJSON, numeric ids, no outbound `jsonrpc`, 128 MiB stdout line cap, pending map with per-call
  timeouts (14 d default, 30 s initialize, 90 s turn/start, 2 s interrupt), unknown child request -> `{}`,
  handler failure -> `{ id, error: { message } }`, 8 KiB stderr tail, close rejects pending with
  `Codex app-server client is closed`.
- Handshake: `initialize` with clientInfo `codex_app_server_daemon` and capabilities
  `{experimentalApi:true, mcpServerOpenaiFormElicitation:true}`, then `initialized`; only then any other
  request.
- Turns: `turn/start` is an ack; native turn id and completion arrive via `turn/started` and
  `turn/completed`; `thread/resume` only when absent from `thread/loaded/list`; reasoning effort only on
  `turn/start.effort`; assistant text is per-delta items sharing one `messageId`.
- Permissions: five methods (command, file change, user input, legacy alias, MCP elicitation), literal names
  `CodexBash`, `CodexFileChange`, `request_user_input`, `CodexMcpElicitation`, decisions
  `{decision}`/`{answers}`/`{action, content, _meta}`, elicitation auto-declined for `url` mode or required
  schema fields, `serverRequest/resolved` cancels pending elicitations.
- Registration: manifest entry M:216-228, `CODEX_MODES` M:82-106, capabilities M:171-178.
- Facts to reconcile later (recorded, not resolved): `DEFAULT_CODEX_MODE_ID = "auto"` (A:315) vs the
  handoff's `auto-review`; `MODE_PRESETS` includes `read-only` (A:371-392); an empty preapproval list still
  injects `mcp_servers: {}` (`options.ts:67-94`).
- Rust map: six independent string gates (`lifecycle.rs:91`, `runner.rs:94`, `agent_config.rs:64`,
  `history/mod.rs:66`, `ws.rs:1644`, `tools/providers.rs:204`), singular
  `claude_binary`/`claude_config_dir` (`state.rs:183-185`), Claude-shaped permission transport
  (`permissions.rs:200-222`), `fake-claude` declared as a `[[bin]]` in `crates/paseo-daemon/Cargo.toml` and
  referenced via `env!("CARGO_BIN_EXE_fake-claude")`.

L4 (T1 delivered, commit `c915be989`): new `crates/paseo-daemon/src/codex/` module (registered in `lib.rs`)
with a transport generic over `AsyncRead`/`AsyncWrite` and a `spawn_app_server` helper. NDJSON framing with
LF-only split and CR strip, 128 MiB line cap, JSON-RPC ids from 1 assigned under the pending lock, pending
map with `DEFAULT_REQUEST_TIMEOUT` (14 d) and per-call override, `initialize` 30 s then `initialized`, child
request dispatch with `{}` for unknown methods and `{ id, error: { message } }` for handler failures, close
rejecting pending with `Codex app-server client is closed`, 8 KiB stderr tail. RED: unresolved imports before
the module existed. GREEN: `codex::` 16 passed, clippy `-p paseo-daemon --all-targets` 0 warnings, rustfmt
clean, lib builds. Divergences recorded for S10: unexpected-exit errors may carry `code: None` because the
read path terminates first (reason and stderr stay accurate); `TransportError::Io` keeps the OS message only
so the error stays `Clone`; `require_handshake` is a config knob used only by framing tests; `spawn_app_server`
is exercised by `fake-codex` in T6.

L5 (T2 delivered, commit `c7853f316`): codex is registered. `providers.rs` gained `CODEX`, `CODEX_MODES`
(`auto`, `auto-review`, `full-access`), `CODEX_DEFAULT_MODE = "auto-review"`, `find_codex`,
`codex_modes()`, the pure `codex_models_from_catalog(&Value)` mapping (`id`, `displayName` with upstream's
`gpt` word-boundary rule, `description`, `isDefault`, `defaultReasoningEffort`, deduped
`supportedReasoningEfforts`), `codex_entry`, the cached probe `codex_catalog` (30 min, cited from
`provider-refresh-schedule.ts:5`) and a two-entry `snapshot`. Probe = dedicated `spawn_app_server` +
handshake + `model/list {}` + close inside one 5 s budget. `DaemonState` gained `codex_binary` and
`codex_catalog` with an additive `new_with_codex`; `server::run_with_codex` keeps `run` intact;
`paseo-cli` reads `PASEO_CODEX_BINARY`. `lifecycle` accepts codex with per-provider mode catalogs,
`agent_config` validates mode/thinking per provider (codex: any non-empty id), `ws` serves
`codex_modes`, `tools/providers` resolves per id, `permissions` stamps the agent's own provider.
Reconciliation: the manifest default is `auto-review` (`provider-manifest.ts:221`) and upstream's
`DEFAULT_CODEX_MODE_ID = "auto"` is only the disabled-auto-review fallback (`:8491-8494`); `read-only`
exists only in `MODE_PRESETS` and is not advertised. RED: 31 compile errors for missing APIs. GREEN:
lib 273 passed, `tests/providers` 6 passed, daemon crate fully green, clippy 0, `fmt --all --check` exit 0,
`cargo build -p paseo-cli --bins` exit 0. Three out-of-surface test-only edits were required because codex
is now legal ( `tools/agents.rs`, `tools.rs`, `tests/claude_runner.rs` use `opencode` as the unsupported
case ) and were committed with the unit.

L6 (T3 delivered, commit `378cd2acc`): `codex/session.rs` (1496 lines including 14 duplex tests) owns one
long-lived app-server per agent, kept in `DaemonState.codex_sessions`. First prompt sends `thread/start`
with model, cwd and the mode preset (approvalPolicy/sandbox/approvalsReviewer), persists the thread id,
later prompts resume only when `thread/loaded/list` misses it. `turn/start` is an ack; the native id and
completion come from `turn/started`/`turn/completed`; deltas, tool items, plan updates and token usage map
onto the existing timeline; cancel sends `turn/interrupt` at 2 s, waiting for the native id when needed; a
child exit fails the turn with the stderr tail and drops the session. `runner.rs` only branches the provider,
reusing the busy guard, `state.turns`, `update_agent`, `TurnStarted` and `finish_turn`. `paseo-proto` gained
`AgentUsage` and an optional `TurnCompleted.usage` (omitted when absent, so Claude bytes did not change).
RED: 9 targeted failures observed by disabling each behaviour (missing approvalPolicy, no timeline event,
wrong settlement, no resume, no interrupt request, closed session not dropped); GREEN: lib 287 passed,
`claude_runner` 20 passed, `daemon_config` 8 passed, proto 154 passed, clippy 0, fmt clean.

L7 (T4 delivered, commit `6c74d53fa`): `codex/policy.rs` builds `thread/start.config` as a pure function.
`thread_config(mcp, policy)` returns `{}` or `{ mcp_servers: { paseo: { url, http_headers: { Authorization:
"Bearer <token>" } } } }`, then overwrites only the servers named by MCP grants with `enabled_tools`,
`default_tools_approval_mode: "prompt"` and `tools.<tool>.approval_mode: "approve"`. The gate expression was
extracted into `runner::mcp_injection_enabled` and is now shared by the Claude file path and the Codex body;
`mcp_agent_url` was factored out of `runtime_mcp_config` with identical output. `McpEndpoint` redacts the
token in `Debug`, the child argv is still just `<binary> app-server`, and a test pins that the token never
reaches it. RED: 6/7 policy tests failed against a stub, then the wiring tests failed with a `Null` config
and a missing endpoint. GREEN: lib 297 passed, `claude_runner` 20, `mcp` 22, clippy 0, fmt clean.


L8 (T5 delivered, commit `fe2a5d32b`): `codex/permissions.rs` installs five child-request handlers at session
creation and keeps pending state in `DaemonState.codex_permissions`, isolated from Claude's stdin writer.
Request ids are `permission-<approvalId|itemId>` (`permission-<uuid>` for elicitations), names `CodexBash`,
`CodexFileChange`, `request_user_input`, `CodexMcpElicitation`, and decisions map literally to
`{decision}`/`{answers}`/`{action, content, _meta}`. Elicitation with `mode: "url"` or a required schema is
declined without asking. `permissions.rs` extracted `announce_request`/`settle_request`/`forget_pending` so
both providers share the emitters while keeping separate pending maps; `answer` tries codex first. A
follow-up closed the transport gap: handlers now receive the inbound numeric request id, every pending codex
permission records it, and `serverRequest/resolved` cancels exactly the named elicitation (unknown id ->
nothing). RED: 61 compile errors first, then two behavioural failures on deny answers and multi-select.
GREEN: lib 315 passed, `permissions` 14, `claude_runner` 20, `owned_events` 4, clippy 0, fmt clean.

L9 (T6a delivered, commit `99f7fe4`; probe and review after it): `tests/fixtures/fake_codex.rs` speaks the
app-server protocol (handshake, `model/list`, thread lifecycle, turn notifications, approvals, interrupts)
and appends a capture file per interesting event. `tests/codex_runner.rs` adds six end-to-end WebSocket
tests: snapshot models, a streamed turn with thread persistence, thread reuse, the approval round trip, MCP
injection with preapproval and no token in argv, and cancel with `turn/interrupt`. `tests/common` gained
additive `start_with_codex` and `read_codex_capture`; no existing helper changed. GREEN: `codex_runner`
6 passed, lib 315, `claude_runner` 20, `permissions` 14, `providers` 6, clippy 0. The live probe
`parity-probe-p41-codex.mjs` + `run-p41-probe.ps1` (upstream repo, port 6881, isolated home,
`fake-codex`, `PASEO_CLAUDE_BINARY` pinned to `fake-claude`) passed **17 of 17** checks, including the
MCP server and preapproval in the captured `thread/start`, the empty argv, the `CodexBash` approval round
trip and the interrupt, with no daemon and no `fake-codex` surviving.

L10 (independent review, one bounded correction, scoped recheck): the review over `22ecb61f1..99f7fe4`
reported **2 blockers and 9 advisories**. Blockers, both change-caused lifecycle defects: (B1) the `biased`
select polled the child close before the notification queue, so a `turn/completed` written just before exit
was settled failed and its usage lost; (B2) `removal::delete` never dropped the Codex session, leaking the
child and its registry entry. Correction commit `e944906cd`: the notification branch is polled first and the
close branch drains `try_recv` before failing; `codex::session::forget` closes and removes the session and
`codex::permissions::clear_agent` withdraws its requests on delete; pending codex permissions are keyed by
`(agentId, permissionId)` so two agents cannot overwrite each other (A1); a late resolution keeps the codex
provider (A8); and the Claude unavailable-provider test the provider unit had replaced was restored (A6a).
Recheck verdicts: B1 FIXED, B2 FIXED, A1/A6a/A8 FIXED, no new defect in the touched code. Residual notes,
not defects: the delete test proves registry removal and transport close rather than OS reaping (process
death follows from the last handle dropping); `take_pending`'s agent-less branch is unreachable dead code;
the new `None -> continue` cannot hot-spin because the loop keeps the only sender alive. Advisories
recorded rather than fixed: per-question answer fallback, uninterruptible setup timeouts, thread-unfiltered
turn notifications, cross-turn event queue, archive keeping the child, missing permission timeline rows and
the label/description fallbacks. After the correction: `fmt` clean, `clippy --workspace` 0 warnings,
`cargo test --workspace --no-fail-fast` **937 passed / 0 failed / 0 ignored**.

L11 (user request, verbatim): "cerra las divergencias de S10". Outcome: the code changes land in
`57079e3cd` (event and lifecycle divergences: notification rows, live usage, thread filter, queue drain,
bounded/cancellable setup, archive releasing the child, output deltas, permission timeline rows, early
resolution buffer, matched-only answers) and `47d7e031a` (thinking trim/default). S10 was rewritten as a
closure table: 22 items fixed, 2 stale items removed, 6 out of scope by S7 and the rest accepted with their
reason. The fake-codex, unit and end-to-end suites stay green (959 passed / 0 failed), clippy 0, fmt clean.

L12 (closure review, 0 blockers): the independent review of `df859a66a..a12055daa` reported no blockers and 8
advisories, and verified the two new wire variants (additive, upstream-shaped, Claude bytes unchanged), the
setup bound and cancel path (no double settle, no leaked pending request), archive and delete, the permission
row order and single terminal row, the matched-only answers, and the thinking normalization on the settings
endpoints. Three advisories were fixed in the same pass: a denied MCP elicitation now emits its failed
`CodexMcpElicitation` row like upstream, `create_agent` normalizes the Codex thinking id so the first turn
never sends `default` or a blank effort (and a blank no longer errors, matching upstream's "unset"), and the
S10 #36 wording now states the buffer's real process-wide bound. Advisories recorded rather than fixed: an
archived agent whose turn outlives the 5 s cancel wait can settle `Failed` (narrow, needs the wait to
expire); thread routing stops at `turn/started`/`turn/completed` and not every notification (latent while
no child threads exist); the pinned `close` future can be polled after completion in a narrow pre-existing
race; the cancel branch can still win over an already-queued completion and `turn/start` is not cancellable
(pre-existing); and the new notification row ignores the `timeline_notifications` capability gate
(pre-existing pattern for every gated row). The review's follow-up tightened the thread-routing advisory with
direct upstream evidence: upstream attaches `threadId` to `warning` and `thread/tokenUsage/updated` and routes
every notification by thread (`codex-app-server-agent.ts:6223-6231, 3038-3043, 3087-3098`), so a child
thread's usage would become the root turn's usage; latent while child threads stay out of scope. It also
recorded a pre-existing Claude gap outside this change: upstream emits `usage_updated` on failed Claude
turns, and the Rust Claude path does not. Final state: `fmt` clean, `clippy --workspace` 0 warnings,
`cargo test --workspace --no-fail-fast` **959 passed / 0 failed / 0 ignored**.

Risk: item 5 (new subprocess, binary resolution on PATH, daemon-owned child lifecycle), item 2 (approval
policy, sandbox mapping and the MCP capability token must never leak to argv, logs or state), item 3 (the
provider snapshot, agent snapshots, timeline events and permission payloads are wire contracts the client
consumes).
