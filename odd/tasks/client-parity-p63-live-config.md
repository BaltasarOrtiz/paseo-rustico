# Client parity P6.3 - live daemon config and P6 closure

Objective: serve `set_daemon_config_request` with atomic persistence and live effect (`mcp.injectIntoAgents`,
`providers.<id>.paseoTools`, `removeProviders`), broadcast `daemon_config_changed` with the full effective
config, and close P6.1 S11 item 13 by serving the upstream top-level tool schemas to caller-less
`/mcp/agents` requests.
Branch: `rust-rewrite`. Delivery: one commit per work unit; no push, PR or merge without asking.
Test runner: `cargo test --workspace`, cargo at `C:\Users\Baltasar\.cargo\bin\cargo.exe`.

## Specs

S1. Scope, quoted verbatim from the handoff:

    Propuesta recomendada — **Opción A: P6.3 (live daemon config & cierre de P6)**:
    1. **`set_daemon_config_request` / `set_daemon_config_response`**
       (`packages/protocol/src/messages.ts:285-309`, `daemon-config-store.ts:404-560, 915-960`,
       `session.ts:3401-3419`):
       - Pasar `DaemonState.config` a `RwLock<DaemonConfig>` (elegir `std::sync::RwLock` o
         `tokio::sync::RwLock` según ergonomía con `server_info`/`daemon_config_response`) + lock
         `config_write` para serializar parches atómicos en `config.json`.
       - Soportar patch de `mcp.injectIntoAgents` (nunca `mcp.enabled`, igual que upstream
         `MutableDaemonConfigPatchSchema`!), `providers.<id>.paseoTools` (merge profundo en objeto,
         reemplazo entero de `disabledTools`), y `removeProviders`.
       - Confirmar que los cambios aplican en vivo en el siguiente turno (`runner.rs`) y en el
         siguiente request de `/mcp/agents` (`tools::catalog`) sin reiniciar el daemon.
    2. **Schemas agent-scoped vs top-level** en `/mcp/agents` (`create_agent` /
       `send_agent_prompt`, cerrando P6.1 S11.13) si encaja limpio en el mismo slice.
    3. Tests RED-first, e2e WS + HTTP, probe en `paseo-upstream-client`, sección P6.3 en
       `guidelines/33-client-parity-findings.md` y review independiente read-only.

    User answer to the single scope question: "Opción A — P6.3 y cerrar P6 (Recomendada)".

S2. Wire contract (`packages/protocol/src/messages.ts:1847-1851, 5774-5782`):
    - Request: `{ type: "set_daemon_config_request", requestId: string, config: MutableDaemonConfigPatchSchema }`.
      The envelope is not strict: unknown top-level keys parse and are dropped.
    - Response: `{ type: "set_daemon_config_response", payload: { requestId: string, config: MutableDaemonConfigSchema } }`
      where `config` is the **complete effective config**, never a patch echo or a changed slice.
    - There is no `ok`/`error` field. A failure is a generic RPC error
      (`messages.ts:4303-4311`, `session.ts:2546-2568`):
      `{ type: "rpc_error", payload: { requestId, requestType: "set_daemon_config_request",
      error: "Request failed: <message>", code: "handler_error" } }`.
    - Rust types: `SetDaemonConfigRequest`, `SetDaemonConfigResponse`, `SetDaemonConfigPayload` in
      `crates/paseo-proto/src/daemon.rs`, registered in `KnownMessage` and `type_name()`
      (`crates/paseo-proto/src/session.rs:109-259, 877-880`).
    - Crate boundary: `paseo-proto` depends only on `paseo-model` (no `paseo-store`), so the request carries
      `config: serde_json::Value` and `crates/paseo-daemon` deserializes it into
      `paseo_store::config::DaemonConfigPatch`. A deserialization failure is the `rpc_error` path of S2.

S3. Patch schema and the supported subset (`messages.ts:285-309`, `daemon-config-store.ts:404-437`):
    - The patch is `z.object({...}).partial().passthrough()`; unknown keys parse successfully and are then
      dropped by an explicit allow-list (`pickSupportedPatchFields`, `daemon-config-store.ts:404-437`).
    - Only these keys are supported by this daemon in P6.3:
      - `mcp: { injectIntoAgents?: boolean }` — any other key inside `mcp` (notably `mcp.enabled`) parses and
        is **silently ignored**. `mcp.enabled` is never mutable through this RPC.
      - `providers: { <providerId>: { paseoTools?: { enabled?: boolean, disabledTools?: string[] } } }` —
        `enabled` and `additionalModels` inside a provider entry are outside this daemon's model and are
        accepted then dropped (S12 item 3).
      - `removeProviders: string[]` with every entry `.min(1)` (blank ids are rejected).
    - Every other top-level key in the patch schema (`relay`, `usage`, `browserTools`, `metadataGeneration`,
      `autoArchiveAfterMerge`, `enableTerminalAgentHooks`, `idleRuntimeCleanup`, `resumeOnStartup`,
      `resumePrompt`, `appendSystemPrompt`, `terminalProfiles`, `agentProfiles`, `pluginsEnabled`,
      `plugins`, `features`) parses and is ignored unless it is explicitly listed above.
    - Explicit `null` for a typed field is a validation error (Zod `.optional()` accepts `undefined`, not
      `null`); absent means "no change".

S4. Merge semantics (`daemon-config-store.ts:100-119, 121-155, 555-556, 843-858`):
    - Objects merge recursively; every array is replaced wholesale.
    - `providers.<id>.paseoTools` is a shallow object merge: patching only `enabled` preserves an existing
      `disabledTools`, and patching only `disabledTools` preserves `enabled`.
    - `paseoTools.disabledTools` is a **whole-array replacement**, never an append.
    - `providers` merges per id; a patch for one provider never drops another.
    - `removeProviders` is an id list, deduplicated, and only ids actually present are removed (unknown ids
      are a silent no-op). A removal is applied after the `providers` merge.
    - A patch that changes nothing persists nothing and still answers the full effective config.

S5. Atomicity, persistence order and serialization (`daemon-config-store.ts:587-601, 845-849`):
    - Order: validate and merge into a candidate clone, write `config.json` atomically, then swap the
      in-memory value. If the write fails, memory keeps the previous config and the caller receives
      `rpc_error`. Nothing is persisted on a validation failure.
    - Atomic write uses the existing `paseo-store` `DaemonConfig::save` (temp file + rename with Windows
      retry, `state.rs`-independent, no lock).
    - Concurrent patches serialize on a new `DaemonState.config_write: tokio::sync::Mutex<()>` held from
      read through swap, following the existing write-lock idiom (`checkout_write.rs:238-241`).
    - The config path is `DaemonState.home.config_path()` (`paseo-store/src/home.rs:81`).

S6. Mutable state and live reads (`state.rs:130, 244; ws.rs:1131; runner.rs:393`):
    - `DaemonState.config` becomes `tokio::sync::RwLock<DaemonConfig>` (consistent with `projects`,
      `workspaces`, `agents`).
    - `DaemonState::server_info()` becomes `async`; its two call sites (`ws.rs:141`, `server.rs:387`) are
      already async.
    - `ws::daemon_config_response` and `runner::mcp_injection_file` become `async`; the two synchronous
      `#[test]` functions that call `mcp_injection_file` (`runner.rs:876, 910`) become `#[tokio::test]`.
    - No read site may hold a `RwLock` guard across an `await` other than a lock acquisition: read, clone
      what is needed, drop the guard.
    - Live effect with no restart: the next agent turn (`runner::mcp_injection_file` and
      `provenance`/policy reads) and the next `/mcp/agents` request (`tools::catalog`) observe the new
      config, because both read the lock per action.

S7. `daemon_config_changed` broadcast (`websocket-server.ts:2358-2366`, `messages.ts:4362-4367`):
    - After a successful swap, push `{ type: "status", payload: { status: "daemon_config_changed",
      config: <full effective config> } }` to **every** socket through the existing
      `push_events` broadcast, before the correlated response resolves (upstream fires change listeners at
      the end of `applyReplacement`, `daemon-config-store.ts:802-808`).
    - `crates/paseo-proto/src/status.rs` already declares `StatusPayload::DaemonConfigChanged` but it only
      carries `sections: Vec<String>` and is emitted nowhere today. Reshape it to carry
      `config: DaemonConfigPayload` (upstream has no `sections` field) and emit it.
    - No event is emitted when nothing changed.

S8. Agent-scoped vs top-level tool schemas (closes P6.1 S11 item 13; `paseo-tools.ts:629, 1260-1345,
    2016-2024`):
    - `createToolCatalog` resolves `scope = callerAgentId ? "agent" : "top-level"`
      (`paseo-tools.ts:629`). The catalog must serve the same two variants, chosen from the already-resolved
      `CallerState`.
    - `create_agent`:
      - agent-scoped: `notifyOnFinish` optional with **default `true`**, description
        "Get notified when the created agent finishes, errors, or needs permission. Set false for explicit
        reporting or no completion callback."
      - top-level: `notifyOnFinish` optional with **default `false`**, description
        "Agent-scoped only: get notified when the created agent finishes, errors, or needs permission."
      - `workspaceId` keeps upstream's shared description ("Existing workspace id. Agent-scoped calls
        default to the caller workspace; top-level calls create a new local workspace when omitted.") in
        both variants.
    - `send_agent_prompt`:
      - agent-scoped: `activeTurnBehavior` admits `queue | steer | interrupt`
        (`AgentActiveTurnBehaviorSchema`) with upstream's "Default \"queue\"..." description
        (`paseo-tools.ts:1327-1329`), `notifyOnFinish` default `true` with the "Get notified when the
        prompted agent finishes..." description.
      - top-level: `activeTurnBehavior` admits `steer | interrupt` only (`ActiveTurnBehaviorSchema`) with
        upstream's "Default \"interrupt\"..." description (`paseo-tools.ts:1340-1342`), `notifyOnFinish`
        default `false` with the "Agent-scoped only: ..." description.
    - Tool description text also differs by scope for `send_agent_prompt` (`paseo-tools.ts:2016-2017`);
      serve the upstream text per variant.
    - Unknown `callerAgentId` keeps failing closed (`tools/list` empty, `tools/call` `-32602`).

S9. Out of scope:
    1. `mcp.enabled`, `hostnames`, `cors`, `trustedProxies`, `git`, `app`, `catalogRefreshTimeoutMs`,
       `envOverrides`, `skills`: reload-only upstream, not patchable here.
    2. `relay` patches: upstream refuses `relay.enabled` under a launch override and this daemon has relay
       stubs only; the whole `relay` key is accepted and ignored (S12 item 4).
    3. `terminalProfiles`, `agentProfiles`, `plugins`, `metadataGeneration`, `features`: no backing model in
       this daemon.
    4. `additionalModels` and provider `enabled`: outside `ProviderConfig`.
    5. Per-operation authorization (`daemon.manage`, `session.ts:2531-2542`): this daemon's ws has only the
       handshake password; a connected authorized socket may patch config (S12 item 5).
    6. Providers other than `claude`, terminal, relay/hub, new crates, new dependencies.

S10. Architecture and build rules:
    - Crate boundaries preserved (`paseo-model` never imports `paseo-proto`; `paseo-store` owns config;
      `paseo-daemon` owns state, ws, runner and tools).
    - Rust MSRV 1.89, `#![forbid(unsafe_code)]`, `clippy::all` + `clippy::pedantic` clean, max 100 lines per
      function (including `#[cfg(test)]`), no shell invocations, no new dependencies.
    - Patch application is a pure function in `paseo-store` so it is unit-testable without a daemon:
      `DaemonConfigPatch::apply(&self, current: &DaemonConfig) -> Result<DaemonConfig, ConfigPatchError>`
      plus `changed_anything` detection.

S11. Tests (RED-first):
    - `paseo-store`: patch partiality, recursive provider merge, `disabledTools` whole replacement,
      `removeProviders` (present/absent/duplicate/blank), `mcp.enabled` ignored, unknown keys ignored,
      explicit null rejected, no-op patch detection, save/load round-trip.
    - `paseo-proto`: `set_daemon_config_request`/`response` serde round-trip, `type_name`, and
      `daemon_config_changed` status shape carrying the full config.
    - `paseo-daemon` unit: lock-aware `server_info`, patch handler (valid patch answers full config and
      persists; save failure leaves memory untouched; invalid patch answers `rpc_error`; broadcast emitted
      once and not on no-op), `mcp_injection_file` reads the live lock, tool-catalog schema variants.
    - `paseo-daemon` integration: `tests/daemon_config.rs` (patch over ws persists to `config.json`, a
      second socket receives `daemon_config_changed`, restart loads the new config), `tests/mcp.rs`
      (live `/mcp/agents` re-filter after a patch, agent-scoped vs top-level schema difference),
      `tests/claude_runner.rs` (next turn observes `paseoTools.enabled = false` after a live patch).

S12. Deliberate divergences from upstream, with evidence and reason:
     1. `providers` stays flat at the top level of `config.json` (P6.2 S10 item 1); the wire shape is
        unchanged.
     2. Patch application validates the whole candidate before writing and never partially applies, matching
        upstream's atomic test (`daemon-config-store.test.ts:562-573`); on apply failure there is no
        persisted-snapshot rollback dance because the write happens before the swap
        (`daemon-config-store.ts:587-601`).
     3. Provider keys `enabled` and `additionalModels` are accepted and dropped because `ProviderConfig` has
        only `paseoTools`; upstream persists them (`messages.ts:188-194`).
     4. `relay`, `usage`, `browserTools` and the rest of upstream's patchable surface are accepted and
        ignored; this daemon's `get_daemon_config` already reports them as static defaults
        (`ws.rs:1162-1168`).
     5. No `daemon.manage` operation authorization: the ws is gated by the handshake password only, exactly
        like every other request this daemon serves. Recorded rather than silently assumed.
     6. `metadataGeneration` provider pruning on `removeProviders` and persisted `agents.providers`
        override pruning (`daemon-config-store.ts:141-155, 915-918`) are not implemented: neither exists here.
     7. Agent-scoped schema differences are served per caller, but behavior stays as implemented: `queue`
        is still refused at call time by `send_agent_prompt` (P6.1 S11 item 4), even where the agent-scoped
        schema admits it.
     8. A whitespace-only `removeProviders` id is rejected, while upstream's `z.string().min(1)`
        (`messages.ts:294`) accepts it and then treats it as an unknown-id no-op.

## Tasks

T1. `paseo-store` patch model, apply/merge semantics, no-op detection. S3, S4, S10, S11.
    Route: delegated (writer, Wave 1). Status: done (`99594df83`).
    Files: `crates/paseo-store/src/config.rs`, `crates/paseo-store/src/lib.rs`.

T2. `DaemonState.config` behind `tokio::sync::RwLock` + `config_write`, async readers, and every read site.
    S5, S6, S10, S11. Route: delegated (writer, Wave 1, parallel with T1). Status: done (`901c7b179`).
    Files: `crates/paseo-daemon/src/state.rs`, `crates/paseo-daemon/src/ws.rs`,
    `crates/paseo-daemon/src/server.rs`, `crates/paseo-daemon/src/mcp.rs`,
    `crates/paseo-daemon/src/tools.rs`, `crates/paseo-daemon/src/runner.rs`.

T3. Wire types: `set_daemon_config_request`/`response`, reshaped `daemon_config_changed`. S2, S7, S11.
    Route: delegated (writer, Wave 1, parallel with T1 and T2). Status: done (`4972ece41`).
    Files: `crates/paseo-proto/src/daemon.rs`, `crates/paseo-proto/src/status.rs`,
    `crates/paseo-proto/src/session.rs`.

T4. ws handler: validate patch, merge under `config_write`, persist atomically, swap, broadcast, answer the
    full config, `rpc_error` on failure. S2, S5, S7, S11. Route: delegated (writer, Wave 2). Status: done (`7eb45086e`).
    Files: `crates/paseo-daemon/src/ws.rs`.

T5. Agent-scoped vs top-level tool schemas. S8, S11. Route: delegated (writer, Wave 3, after T2).
    Status: done (`9a7e3c10c`). Files: `crates/paseo-daemon/src/tools.rs`, `crates/paseo-daemon/src/tools/agents.rs`.

T6. End-to-end and runner tests: live patch over ws + HTTP, persistence, broadcast to a second socket, restart
    reload, next turn and next MCP request see the change. S6, S7, S11. Route: delegated (writer, Wave 3,
    parallel with T5). Status: done (`6571ea96f`). Files: `crates/paseo-daemon/tests/daemon_config.rs`,
    `crates/paseo-daemon/tests/mcp.rs`, `crates/paseo-daemon/tests/claude_runner.rs`.

T7. Docs (`guidelines/33-client-parity-findings.md` P6.3 section), probe under
    `H:\GitHub Projects\paseo-upstream-client`, full workspace verification, independent read-only review,
    Engram mirror. S1, S11, S12. Route: inline (parent) + read-only reviewer subagent, Wave 4.
    Status: pending.

## Log

L1 (user request, verbatim): the handoff "Handoff — Paseo daemon Rust rewrite, siguiente fase (P6.3: live
daemon config & cierre de P6, o P4.1: Codex)", plus the user's answer to the single scope question:
"Opción A — P6.3 y cerrar P6 (Recomendada)".

L2 (baseline evidence, verified not trusted): `rust-rewrite` at `1e39d8497`, `.gitignore` modified and
uncommitted (untouched). `cargo fmt --all --check` exit 0; `cargo clippy --workspace --all-targets` exit 0
with 0 warnings; `cargo test --workspace --no-fail-fast` exit 0 with 815 passed, 0 failed, 0 ignored.

L3 (upstream evidence, verified from `H:\GitHub Projects\paseo-upstream-client`):
- Wire: `messages.ts:1847-1851` request, `:5774-5782` response (no error field), `:4303-4311` `rpc_error`,
  `:234-283` `MutableDaemonConfigSchema`, `:285-309` `MutableDaemonConfigPatchSchema`,
  `:188-194` provider patch, `:4362-4367` `daemon_config_changed`.
- Semantics: `daemon-config-store.ts:100-119` `deepMerge`, `:121-155` `omitProvidersFromConfig`,
  `:404-437` `pickSupportedPatchFields`, `:517-525` enqueue+validate, `:545-601` patch/atomic write,
  `:745-809` `applyReplacement`, `:845-849` mutation promise chain, `:862-872` re-read + atomic persist.
- Broadcast: `websocket-server.ts:880-882, 1101-1116, 2358-2366`; `session.ts:3410-3419` response.
- Tool schemas: `paseo-tools.ts:629` scope resolution, `:1260-1300` `create_agent` variants,
  `:1326-1345` `send_agent_prompt` variants, `:2016-2024` description texts.
- Current Rust map: `state.rs:126-191` (`config` bare at `:130`, `server_info` at `:244`), read sites
  `ws.rs:141,889,1132,1158`, `server.rs:88,387`, `mcp.rs:145`, `tools.rs:75`, `runner.rs:398-400`;
  `paseo-store` `load` `:130`, `save` `:148`, atomic writer `atomic.rs:30-56`; existing locks
  `state.rs:155-162`; `home.rs:81` `config_path`.
- `crates/paseo-proto/src/status.rs` already declares an unemitted `DaemonConfigChanged { sections }`;
  no daemon code references it.

L4 (four risk items to watch, from the same evidence): persisted `config.json` compatibility (item 1), the
capability token must never reach argv/logs/projections and `--allowedTools` must stay exact (item 2), the
`set_daemon_config_response` / `daemon_config_changed` / `get_daemon_config_response` shapes and the
`/mcp/agents` schemas are wire contracts consumed by the client (item 3), and no test would catch a
regression in the status broadcast ordering (item 6 -> covered by T6, plus the review gate).

L5 (T1 delivered, commit `99594df83`): `paseo-store` gained `DaemonConfigPatch` (`mcp.injectIntoAgents`,
`providers.<id>.paseoTools`, `removeProviders`; unknown keys accepted then ignored) with
`apply(&self, current) -> PatchOutcome { config, changed }`, recursive provider merge, whole-array
`disabledTools` replacement, deduplicated post-merge removals with blank ids rejected, explicit-null
rejection via a `some_or_null` deserializer, and no-op detection. RED evidence: unresolved type before
implementation, then 29 passed / 2 failed on explicit null and a tab-in-fixture bug; GREEN: 31 passed,
clippy 0 warnings. Edge recorded: `mcp: null`, `providers: null` and `removeProviders: null` read as
"no change" (single options), while the two double-option fields reject null.

L6 (T3 delivered, commit `4972ece41`): `paseo-proto` gained `SetDaemonConfigRequest { request_id, config:
serde_json::Value }`, `SetDaemonConfigResponse` / `SetDaemonConfigPayload { request_id, config:
DaemonConfigPayload }`, and `DaemonConfigChanged` now carries the full `config` instead of `sections`
(Default dropped, PartialEq added). Both messages are registered in `KnownMessage`, `message_type()`,
`request_id()` and `TYPES`. RED evidence: 7 compile errors before the types existed; GREEN: 154 passed
(149 + 5 new), clippy 0 warnings.

L7 (T2 delivered, commit `901c7b179`): `DaemonState.config` is `tokio::sync::RwLock<DaemonConfig>`, with a
new `config_write: tokio::sync::Mutex<()>` and `config_snapshot()`. `server_info`, `daemon_config_response`
and `mcp_injection_file` are async; every other read site copies what it needs inside a read guard and drops
it before awaiting. The two sync `mcp_injection_file` tests became `#[tokio::test]`. RED evidence: 6 compile
errors before the lock existed; GREEN: lib 234 passed (233 + 1 new), crate-wide 638 passed / 0 failed, clippy
0 warnings, all nine integration-test constructors compiled unchanged because `DaemonState::new` kept its
signature.

L8 (T4 delivered, commit `7eb45086e`): `ws.rs` dispatches `set_daemon_config_request` through
`commit_config_patch` (lock `config_write`, read+clone, `apply`, save-if-changed, swap-if-changed) then
`announce_config_changed` (one `status/daemon_config_changed` with the full config, none on a no-op) and
answers the full effective config. `config_payload(&DaemonConfig)` is now the single projection shared by
`get_daemon_config_response` (byte-identical), the set handler and the broadcast. Failure paths answer
`rpc_error` with `code: "handler_error"`, `requestType: "set_daemon_config_request"` and text
`Request failed: invalid daemon config patch: <reason>` (or `Request failed: cannot access <path>: ...` when
the atomic write fails), leaving memory and disk untouched. RED evidence: 6 new tests failed against the
unmodified dispatch (2 passed / 6 failed); GREEN: ws tests 8/8, lib 240, crate 644 passed / 0 failed, clippy
0 warnings.

L9 (T6 delivered, commit `6571ea96f`): integration coverage for the live config. Four new tests in
`tests/daemon_config.rs` (full-config answer + `config.json` round-trip, exactly one
`daemon_config_changed` on a second socket and none on a no-op, invalid patch -> `rpc_error`/`handler_error`
with disk untouched, patch -> stop -> start -> `get` reports the patched values), one in `tests/mcp.rs`
(live `/mcp/agents` re-filter with `-32602` and a top-level 16-tool control) and one in
`tests/claude_runner.rs` (turn one records `--mcp-config`, a live `paseoTools.enabled = false` patch, turn
two records none). `tests/common/mod.rs` gained additive `Harness::restart()`, `remove_home_on_drop` and
`Ws::try_next_json`. Negative controls were observed failing before being reverted. GREEN: daemon_config 7,
mcp 22, claude_runner 20, crate 650 passed / 0 failed, clippy 0, `cargo fmt --all --check` clean.
L10 (T5 delivered, commit `9a7e3c10c`): `CallerState::scope()` resolves `ToolScope::{Agent,TopLevel}` once per
request; `create_agent` and `send_agent_prompt` are served per scope with upstream's literal defaults,
enums and descriptions (`paseo-tools.ts:629, 1260-1345, 2016-2024`); all 14 other tools are equal across
scopes as parsed values, and an unknown caller still yields `[]`. The agent-scoped schema now advertises
`queue` while the call path still refuses it (S12 item 7), pinned by a new test. RED evidence: 1 failed
test on the top-level `notifyOnFinish` default, then 2 failed once the cross-scope difference was pinned;
GREEN: tools 65 passed, crate 655 passed / 0 failed, clippy 0, rustfmt clean.

L11 (full workspace verification, after all six work-unit commits): `cargo fmt --all --check` exit 0;
`cargo clippy --workspace --all-targets` 0 warnings; `cargo test --workspace --no-fail-fast` exit 0 with
**853 passed / 0 failed / 0 ignored** (815 baseline, +38: store 15, proto 5, daemon unit 11, integration 7).
`cargo build -p paseo-cli -p paseo-daemon --bins` succeeded.

L12 (probe, fail-first): the first run failed twice for probe-side reasons, not daemon reasons, and both are
recorded because they pin the wire shape: outbound frames are wrapped as `{type:"session",message:{...}}`
and inbound protocol messages must be wrapped the same way (`crates/paseo-proto/src/envelope.rs:11-30`),
while `hello` and `ping` stay bare. After that, `parity-probe-p63-live-config.mjs` + `run-p63-probe.ps1`
passed **29 of 29** checks (27 client + 2 cleanup) on port 6879, daemon killed by port PID, real `claude`
never invoked, no surviving `fake-claude`, no per-turn config file.
L13 (independent read-only review, then one bounded correction batch): the review of `1e39d8497..9a7e3c10c`
reported **1 blocker** and 5 advisories, and verified persistence order, patch semantics, lock discipline,
secrets, wire compatibility, schema parity and the runner decision.
- BLOCKER (Risk 3, change-caused): `daemon_config_changed` was undeliverable to the real client. The daemon
  claims `ownedSubscriptions` unconditionally (`state.rs:284`), and an owned socket hears a push only when
  its `session.events.set_subscription` named `message_type()`, which for every status message is
  `"status"`. Upstream's subscribable name is `status.daemon_config_changed` (`messages.ts:3568`), and
  `tagged()` only stamped three variants, so the client could not attribute the event either. Every test
  socket was legacy because `handshake()` sends no capabilities, so the e2e test asserted less than its
  name claimed. Fixed: `event_name()` resolves a status push to `status.<payload status>`, `pushed_to`
  filters on that name, `tagged()` stamps `subscriptionId` into the `DaemonConfigChanged` payload, and the
  payload grew an optional `subscriptionId` (upstream's schema is `.passthrough()`, `messages.ts:4362-4367`).
  RED: the new owned-socket unit test failed with `the subscribed event is delivered` (0 delivered) and the
  new `tests/daemon_config.rs` owned-socket test received nothing.
- ADVISORY 2 (change-caused, fixed in the same batch): the answer and the announcement were snapshotted
  after `config_write` was dropped, so a concurrent patch could answer with the other patch's values.
  `commit_config_patch` now returns the payload built inside the lock from the value it committed.
- ADVISORY 3 (change-caused, recorded): the synchronous atomic writer retries with `thread::sleep` for up to
  1 s inside the handler while holding `config_write`; and the whole modelled struct is rewritten, so a key
  `DaemonConfig` does not model would be dropped from a hand-edited file on the first patch.
- ADVISORY 4 (recorded in S12 item 8): a whitespace-only `removeProviders` id is rejected while upstream's
  `min(1)` would accept it as an unknown-id no-op.
- ADVISORY 5 (already S12 item 6): `mcp: null`, `providers: null` and `removeProviders: null` read as
  "no change" instead of failing.
After the batch: unit test green, `tests/daemon_config` 8/8, probe 29/29 again, clippy 0.

L14 (scoped recheck, verdict FIXED): the correction was verified read-only against `f19383718`.
- BLOCKER: FIXED. `event_name` maps the push to `status.daemon_config_changed` (`ws.rs:400-408`),
  `pushed_to` filters on it, `tagged` stamps the id, the field is optional and omitted on a legacy socket so
  the legacy frame is unchanged, a differently-named subscription hears nothing, and the integration test
  asserts the pushed id equals the host-returned id. Observed: `ws::tests` 9 passed, `daemon_config` 8 passed.
- ADVISORY: FIXED. `commit_config_patch` returns the payload built inside the lock on both paths; the swap
  still follows a successful save and a failed save still leaves memory untouched.
- No new defect in the touched code. Residual, pre-existing and out of scope: any future broadcast status
  would face the same name mismatch unless it also maps its payload name.
Final verification on the corrected tree: `cargo fmt --all --check` exit 0, `cargo clippy --workspace
--all-targets` 0 warnings, `cargo test --workspace --no-fail-fast` exit 0 with **855 passed / 0 failed /
0 ignored** (815 baseline), probe 29/29.

Risk: item 1 (the patch rewrites the persisted `config.json` and must stay atomic and backward
compatible), item 2 (the MCP capability token must never reach the broadcast, the response, the log or argv,
and a live `paseoTools` change must keep filtering the catalog and the injection gate exactly), item 3
(`set_daemon_config_response`, `daemon_config_changed`, `get_daemon_config_response` and the served
`/mcp/agents` schemas are wire contracts the client consumes). Item 6 is not claimed as a risk because the
broadcast name mismatch it would have covered is exactly what the review caught and the new tests now pin.








