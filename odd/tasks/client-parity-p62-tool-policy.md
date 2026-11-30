# Client parity P6.2 - tool policy, persistence, preapproval and caller defaults

Objective: persist provider `paseoTools` policy and per-agent `toolPolicy.preapproved`, resolve the
`/mcp/agents` tool catalog per request from provider policy (disabled tools absent, never refused at
call time), wire exact Claude `--allowedTools` preapproval and injection gating, and pass caller
identity through the tool seam so caller-relative defaults work.
Branch: `rust-rewrite`. Delivery: one commit per work unit; no push, PR or merge without asking.
Test runner: `cargo test --workspace`, cargo at `C:\Users\Baltasar\.cargo\bin\cargo.exe`.

## Specs

S1. Scope, quoted verbatim from the handoff and user confirmation:

    En alcance (propuesta recomendada):
    1. **Policy por provider, persistida.** En `config.json`,
       `providers.<providerId>.paseoTools { enabled?: bool, disabledTools?: string[] }`, con la
       semántica de `paseo-tool-policy.ts:14-25`: `disabled` gana, `disabledTools` saca nombres,
       ausente = habilitado. El catálogo se resuelve **por request** desde esa policy, y una tool
       deshabilitada sigue siendo **ausente** de `tools/list`, nunca rechazada en el call.
    2. **Policy por agente, persistida.** `toolPolicy.preapproved: McpToolRef[]`
       (`{ kind: "mcp", server, tool }`) en el registro del agente, con el shape de
       `crates/paseo-proto` y `packages/protocol/src/agent-types.ts:554-556`.
    3. **Preapproval de verdad.** Ahora que existe la lista, `--allowedTools mcp__<server>__<tool>`
       por cada grant (`providers/claude/options.ts:96-106`), exacto, sin comodines. Sin policy,
       sigue sin agregarse nada.
    4. **El caller en el seam.** Pasar `callerAgentId` a los families y recuperar los defaults
       relativos al caller (hueco 1).
    5. Tests, una sección de guideline 33, un probe y review independiente.

    User answer to the single scope question (confirming exact upstream semantics where
    `providers.<providerId>.paseoTools` filters `/mcp/agents` and `agent.config.toolPolicy` drives
    preapproval): "dale arranca con lo que mencionas".

S2. Provider `paseoTools` policy and config persistence (`paseo-store`, `ws.rs`, `tools/policy.rs`,
    `tools.rs`, `mcp.rs`):
    - Upstream semantics (`packages/server/src/server/agent/paseo-tool-policy.ts:1-29`):
      - `resolvePaseoToolPolicy(providerId, providers)` does an exact lookup on `providerId` (no
        inheritance).
      - `isPaseoToolPolicyEnabled(policy)` returns `policy?.enabled !== false` (absent or omitted
        `enabled` means enabled).
      - `isPaseoToolEnabled(policy, toolName)` returns `true` for `"speak"` unconditionally; else
        returns `false` when `!isPaseoToolPolicyEnabled(policy)`; else returns
        `!policy?.disabledTools?.includes(toolName)`.
    - Config shape in `crates/paseo-store/src/config.rs`:
      - `ProviderPaseoToolsPolicy { enabled: Option<bool>, disabled_tools: Option<Vec<String>> }`
        (`#[serde(default, rename_all = "camelCase")]`, omitting `None` fields on serialize).
      - `ProviderConfig { paseo_tools: Option<ProviderPaseoToolsPolicy> }`
        (`#[serde(default, rename_all = "camelCase")]`, omitting `None` fields on serialize).
      - `DaemonConfig` gains `providers: BTreeMap<String, ProviderConfig>`
        (`#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]`), persisted flat at the top
        level of `config.json` (consistent with `mcp`, `relay`, `listen`; S10 item 1).
      - `crates/paseo-daemon/src/ws.rs::daemon_config_response` projects `state.config.providers`
        into `DaemonConfigPayload.providers` instead of returning an empty map.
    - Per-request catalog resolution in `crates/paseo-daemon/src/mcp.rs` + `tools.rs`:
      - `tools::catalog(state, caller_agent_id)` becomes `async` and resolves the caller once per
        request against `state.agents.read().await`:
        - `None` (no `callerAgentId` query param): top-level caller, `paseoToolPolicy = None` (all
          16 core tools enabled, matching upstream `bootstrap.ts:1687`).
        - `Some(id)` matching a stored agent: resolves
          `resolve_paseo_tool_policy(&agent.provider, &state.config.providers)`.
        - `Some(id)` not matching any stored agent: preserves P6.1 refusal on `tools/call`
          (`CallError::InvalidArguments("Unknown caller agent: {id}")`, JSON-RPC `-32602`).
      - `ToolCatalog::definitions(&self)` stays synchronous and returns only tools where
        `is_paseo_tool_enabled(policy, &tool.name)` is true, in `REGISTRATION_ORDER`.
      - `CoreCatalog::call` checks `is_paseo_tool_enabled(policy, name)` before family dispatch and
        returns `Err(CallError::UnknownTool)` (`-32602`, NEVER `isError`) when disabled.
      - Because `"speak"` has no backend in this daemon, it remains absent from `definitions()`.

S3. Per-agent `toolPolicy` persistence (`paseo-model`, `paseo-proto`, `lifecycle.rs`):
    - Exact upstream types (`packages/protocol/src/agent-types.ts:548-556`,
      `packages/protocol/src/messages.ts:546-558`, `agent-storage.ts:29-37`):
      - `McpToolKind`: `Mcp` serialized as `"mcp"`.
      - `McpToolRef { kind: McpToolKind, server: String, tool: String }` (`#[serde(rename_all =
        "camelCase", deny_unknown_fields)]`).
      - `ToolPolicy { preapproved: Vec<McpToolRef> }` (`#[serde(rename_all = "camelCase",
        deny_unknown_fields)]`).
    - Storage: `AgentConfig` in `crates/paseo-model/src/agent.rs` gains
      `#[serde(default, skip_serializing_if = "Option::is_none")] pub tool_policy: Option<ToolPolicy>`,
      matching upstream `StoredAgentRecord.config.toolPolicy`. Existing records without `toolPolicy`
      load with `None`. Persisted records survive disk reload (`refresh_agents` and daemon restart).
    - Wire request: `CreateAgentConfig` in `crates/paseo-proto/src/lifecycle.rs` gains
      `#[serde(default, skip_serializing_if = "Option::is_none")] pub tool_policy: Option<ToolPolicy>`,
      so `create_agent_request` carries it.
    - Wire snapshot: `AgentSnapshot` in `crates/paseo-proto/src/agents.rs` does NOT carry
      `toolPolicy`, matching upstream `AgentSnapshotPayloadSchema` (`messages.ts:946-991`).
    - Validation in `crates/paseo-daemon/src/lifecycle.rs`:
      - Every grant in `tool_policy.preapproved` must have non-empty trimmed `server` and non-empty
        trimmed `tool` (matching `messages.ts:549-550` `.trim().min(1)`); trimmed values are
        normalized before storing. Empty/whitespace `server` or `tool` fails agent creation with a
        clear error message.
      - Upstream's `validateToolPolicyServers` (`agent-manager.ts:6562-6572`) is not enforced
        because this daemon has no external `mcpServers` field yet and injects `"paseo"` directly
        (S10 item 2).
      - Per-agent `toolPolicy` NEVER filters `/mcp/agents` `tools/list` or `tools/call` (matches
        upstream; S10 item 3).

S4. Claude preapproval and injection gate (`crates/paseo-daemon/src/runner.rs`):
    - Injection gate (`runtime-mcp-config.ts:45`, `agent-manager.ts:6634-6647`):
      - `mcp_injection_file` injects the `"paseo"` server config ONLY when
        `state.config.mcp.enabled && state.config.mcp.inject_into_agents &&
        is_paseo_tool_policy_enabled(resolve_paseo_tool_policy(&agent.provider, &state.config.providers))`.
      - When `providers.claude.paseoTools.enabled == false`, no per-turn file is written and no
        `--mcp-config` argument is passed.
    - Preapproval (`providers/claude/options.ts:96-106`,
      `@anthropic-ai/claude-agent-sdk/sdk.mjs:169`):
      - Maps each grant in `agent.config.tool_policy.preapproved` to
        `format!("mcp__{}__{}", grant.server, grant.tool)`.
      - Exact tool names only; no wildcards; deduplicates while preserving first-seen insertion
        order.
      - Emits `--allowedTools=<comma-joined>` in `claude_args` ONLY when the resulting list is
        non-empty.
      - When `tool_policy` is `None` or `preapproved` is empty, NO `--allowedTools` flag is added.
      - The capability token never appears in argv, logs, registry, or projections; `--mcp-config`
        remains the per-turn file deleted on `Drop`.

S5. Caller identity in the tool seam and caller-relative defaults (`tools.rs` + `tools/*.rs`):
    - Family `call` signature receives `caller: Option<&StoredAgent>` alongside `state: &Arc<DaemonState>`,
      `name: &str`, and `arguments: Value`.
    - `create_workspace` (`tools/workspace.rs`, matching `paseo-tools.ts:915-935, 1492-1576`):
      - When `path` is provided and relative, and `caller` is present, resolve against `caller.cwd`.
      - When both `path` and `projectId` are omitted and `caller` is present, default source cwd to
        `caller.cwd`.
      - When both `path` and `projectId` are omitted and no `caller` is present, keep existing refusal.
    - `create_agent` (`tools/agents.rs`, matching `paseo-tools.ts:1865-1898`, `intent.ts:15-88`,
      `agent-labels.ts:3`):
      - When `workspaceId` is omitted and `caller` is present: default to `caller.workspace_id`; if
        `caller.workspace_id` is `None`, refuse with `"Caller agent <id> has no current workspace"`.
      - When `workspaceId` is omitted and no `caller` is present: keep existing refusal.
      - When `background` is omitted and `caller` is present with `caller.background == true`:
        inherit `Some(true)` (`inheritAgentBackground`).
      - When `caller` is present: attach `"paseo.parent-agent-id": caller.id` to `labels`
        (overriding any caller-supplied value for that key, matching `intent.ts:59`).
    - `list_agents` (`tools/agents.rs`, matching `paseo-tools.ts:2233-2235`):
      - When `cwd` is omitted (or blank) and `caller` is present: filter by `caller.cwd`.
      - When `cwd` is omitted and no `caller` is present: keep listing across every cwd.
    - `inspect_provider` (`tools/providers.rs`): accepts `caller: Option<&StoredAgent>` for uniform
      family seam (provider entry is static for `claude`, so no behavioral change required).

S6. Out of scope, with reasons:
    1. MCP stdio bridge (`--socket <path>`): no stdio-only provider exists in this daemon yet;
       deferred to provider parity.
    2. `set_daemon_config_request` live mutation RPC: `DaemonState.config` is loaded at startup;
       live config patching/hot-reload is separate from P6.2 policy persistence and evaluation.
    3. Providers `codex`, `opencode`, `pi`, `acp`, `omp`, remote hosts, plugin tools, schedules,
       and external outbound MCP client connections (`config.mcpServers`).
    4. Any new crate dependency.

S7. Architecture and build rules:
    - Crate boundaries preserved (`paseo-model` never imports `paseo-proto`; `paseo-proto` imports
      `paseo-model`; `paseo-store` owns config; `paseo-daemon` owns policy evaluation, runner, and
      tool seam).
    - No new dependencies.
    - Rust MSRV 1.89, `#![forbid(unsafe_code)]`, `clippy::all` + `clippy::pedantic` clean, max 100
      lines per function, no shell invocations.
    - Mutating tools continue calling shared free functions (`lifecycle::create_agent`,
      `worktrees::serve`, etc.) under existing locks (`agent_write`, `workspace_write`,
      `worktree_write`, `git_write`).

S8. Tests (RED-first):
    - `paseo-store`: `providers.<id>.paseoTools` defaults, save/load round-trip, backward compat on
      config without `providers`.
    - `paseo-model` & `paseo-proto`: `ToolPolicy` / `McpToolRef` serde round-trip, rejection of
      wrong `kind` and unknown fields, backward compat on stored agents without `toolPolicy`.
    - `paseo-daemon` unit tests: `tools/policy.rs` (`disabled` wins, `disabledTools` removes names,
      absent = enabled, `"speak"` bypass, no inheritance), `tools.rs` (filtering on `tools/list`,
      `-32602` on disabled `tools/call`, caller-less vs caller-scoped), `lifecycle.rs` (persisting
      and validating `toolPolicy`), `runner.rs` (`--allowedTools=...` formatting, dedup/order,
      omission when empty/absent, injection skipped when `paseoTools.enabled = false`),
      `tools/workspace.rs` & `tools/agents.rs` (all caller-relative defaults and refusals).
    - `paseo-daemon` integration tests: `tests/daemon_config.rs`, `tests/claude_runner.rs`,
      `tests/mcp.rs` (real HTTP route, disabled tool absent and `-32602`, restricted vs unrestricted
      visibility, caller defaults e2e, preapproval argv via `fake-claude`).

S9. Probe and independent review:
    - Build `cargo build -p paseo-cli -p paseo-daemon --bins`.
    - Probe under `H:\GitHub Projects\paseo-upstream-client\parity-probe-p62-tool-policy.mjs` +
      `run-p62-probe.ps1` using temp `PASEO_HOME`, temp git repo, `PASEO_CLAUDE_BINARY` pointing to
      `target/debug/fake-claude.exe`, all `CLAUDE*` stripped except `CLAUDE_CONFIG_DIR`.
    - Verify: agent created with `toolPolicy.preapproved` receives `--allowedTools=mcp__paseo__...`
      and no token in argv; per-turn config file deleted after turn; tool disabled in
      `providers.claude.paseoTools.disabledTools` disappears from `tools/list` for that agent and
      returns `-32602` on `tools/call`, while an unrestricted (caller-less) request sees all 16
      tools; caller-relative defaults (`create_workspace`, `create_agent`, `list_agents`) work over
      `/mcp/agents`; clean daemon shutdown by port PID and zero surviving `fake-claude`.
    - Independent read-only review of the full P6.2 diff (Risk items 1, 2, 3), with scoped fix and
      recheck for any blocker.

S10. Deliberate divergences from upstream, with evidence and reason:
     1. `providers` is persisted at the top level of `config.json` rather than under
        `agents.providers` (`persisted-config.ts:372`), matching how this daemon persists `mcp`,
        `relay`, and `listen` flat (P6.1 S10 item 9b). The wire `get_daemon_config_response` emits
        top-level `providers`, identical to upstream `MutableDaemonConfig`.
     2. `lifecycle::validate` does not enforce upstream's `validateToolPolicyServers`
        (`agent-manager.ts:6562-6572`), which requires every `grant.server` to exist in
        `config.mcpServers`. This daemon does not support external `mcpServers` yet and injects
        `"paseo"` directly, so `toolPolicy.preapproved` grants targeting `"paseo"` (or any trimmed
        non-empty server/tool) are accepted and passed to Claude as `--allowedTools=mcp__<server>__<tool>`.
     3. Following upstream (`paseo-tool-policy.ts`, `bootstrap.ts:1687`, `claude/options.ts:96-106`),
        `providers.<id>.paseoTools` filters `/mcp/agents` (`tools/list` and `tools/call`) per
        caller provider, while `agent.config.toolPolicy.preapproved` controls ONLY `--allowedTools`
        preapproval and never hides tools from `tools/list`.
     4. Provider policy is resolved live per MCP request from `state.config.providers` (immutable
        for a daemon run) rather than snapshotted in a separate `AgentManager.paseoToolPolicies` map;
        because `DaemonState.config` does not mutate mid-run yet, both are equivalent per run.
     5. Agent-scoped vs top-level schema differences on `create_agent`/`send_agent_prompt` remain
        as documented in P6.1 S11 item 13 (catalog serves agent-scoped schemas).

## Tasks

T1. Provider `paseoTools` policy, config persistence, `get_daemon_config` projection, and per-request
    MCP catalog filtering. S2, S7, S8. Route: delegated (writer, Wave 1). Status: done (`953c05bc5`).
    Files: `crates/paseo-store/src/config.rs`, `crates/paseo-store/src/lib.rs`,
    `crates/paseo-daemon/src/tools/policy.rs` (new), `crates/paseo-daemon/src/tools.rs`,
    `crates/paseo-daemon/src/mcp.rs`, `crates/paseo-daemon/src/ws.rs`,
    `crates/paseo-daemon/tests/daemon_config.rs`.

T2. Per-agent `toolPolicy` model, wire request type, validation and persistence. S3, S7, S8.
    Route: delegated (writer, Wave 1, parallel with T1). Status: done (`57ae34418`).
    Files: `crates/paseo-model/src/agent.rs`, `crates/paseo-proto/src/lifecycle.rs`,
    `crates/paseo-daemon/src/lifecycle.rs`, `crates/paseo-daemon/src/tools/agents.rs`,
    `crates/paseo-daemon/tests/agents.rs`.

T3. Claude `--allowedTools` preapproval and `paseoTools.enabled` injection gate. S4, S7, S8.
    Route: delegated (writer, Wave 2, after T1 and T2). Status: done (`5d3b237fc`).
    Files: `crates/paseo-daemon/src/runner.rs`, `crates/paseo-daemon/tests/claude_runner.rs`.

T4. Caller identity in the tool seam and caller-relative defaults. S5, S7, S8.
    Route: delegated (writer, Wave 3, after T1 and T2). Status: done (`b1d2f3af7`).
    Files: `crates/paseo-daemon/src/tools.rs`, `crates/paseo-daemon/src/tools/workspace.rs`,
    `crates/paseo-daemon/src/tools/agents.rs`, `crates/paseo-daemon/src/tools/permissions.rs`,
    `crates/paseo-daemon/src/tools/providers.rs`.

T5. End-to-end tests over HTTP and daemon harness. S2, S3, S4, S5, S8.
    Route: delegated (writer, Wave 4, after T3 and T4). Status: done (`41d578fb0`).
    Files: `crates/paseo-daemon/tests/mcp.rs`.

T6. Docs (`guidelines/33-client-parity-findings.md` P6.2 section), probe under
    `H:\GitHub Projects\paseo-upstream-client`, full workspace verification, independent read-only
    review, and Engram mirror. S9, S10. Route: inline (parent) + read-only reviewer subagent,
    Wave 5. Status: done (`b96ebccaf` review fixes + this commit).

## Log

L1 (user request, verbatim): the P6.2 handoff "Handoff — Paseo daemon Rust rewrite, phase P6.2
(tool policy, persistence and preapproval)", plus the user's answer to the single scope question:
"dale arranca con lo que mencionas".

L2 (baseline evidence, verified not trusted): `rust-rewrite` at `9c7ebaeb5`, `.gitignore` modified
and uncommitted (untouched). `cargo fmt --all --check` exit 0; `cargo clippy --workspace
--all-targets` exit 0 with 0 warnings; `cargo test --workspace --no-fail-fast` exit 0 with 767
passed, 0 failed, 0 ignored.

L3 (upstream evidence, verified from `H:\GitHub Projects\paseo-upstream-client`):
- `packages/server/src/server/agent/paseo-tool-policy.ts:1-29`: `resolvePaseoToolPolicy` (exact
  provider lookup, no inheritance), `isPaseoToolPolicyEnabled` (`policy?.enabled !== false`),
  `isPaseoToolEnabled` (`"speak"` bypass, disabled wins, `disabledTools` excludes names).
- `packages/protocol/src/provider-config.ts:31-34`: `ProviderPaseoToolsPolicySchema`
  (`{ enabled?: boolean, disabledTools?: string[] }`).
- `packages/protocol/src/agent-types.ts:548-556`, `packages/protocol/src/messages.ts:546-558,
  946-991`: `McpToolRef` (`{ kind: "mcp", server, tool }` trimmed min 1, strict), `ToolPolicy`
  (`{ preapproved: McpToolRef[] }`, strict); absent from `AgentSnapshotPayloadSchema`.
- `packages/server/src/server/agent/agent-storage.ts:29-37`, `agent-projections.ts:456-460`:
  persisted under `StoredAgentRecord.config.toolPolicy`.
- `packages/server/src/server/agent/providers/claude/options.ts:96-106` and
  `node_modules/@anthropic-ai/claude-agent-sdk/sdk.mjs:169`: `applyClaudeToolPolicy` formats
  `mcp__${grant.server}__${grant.tool}`, deduplicates preserving order; SDK passes
  `--allowedTools=${allowedTools.join(",")}` only when non-empty.
- `packages/server/src/server/bootstrap.ts:1687`, `agent-manager.ts:6634-6647`,
  `runtime-mcp-config.ts:45`: `paseoTools` filters `/mcp/agents` per caller provider and gates
  `"paseo"` injection; `agent.config.toolPolicy` never filters `/mcp/agents`.
- `packages/server/src/server/agent/tools/paseo-tools.ts:915-935, 1492-1576, 1865-1898,
  2233-2235`, `create-agent/intent.ts:15-88`, `packages/protocol/src/agent-labels.ts:3`: caller
  defaults for `create_workspace`, `create_agent` (including `background` inheritance and
  `paseo.parent-agent-id` label), and `list_agents`.
- Engram MCP became available in this session (last prior memory `#4809`, M12-M16); P6.2 decisions
  and completion will be mirrored to Engram under project `paseo-rustico`.

L4 (T1 delivered, commit `953c05bc5`): added `ProviderPaseoToolsPolicy` and `ProviderConfig` under
`DaemonConfig.providers` in `paseo-store`, projected `providers` in `ws.rs::daemon_config_response`,
ported `paseo-tool-policy.ts` verbatim into `tools/policy.rs`, and switched `tools::catalog` to
async caller+policy resolution so `tools/list` omits disabled tools and `tools/call` returns
`CallError::UnknownTool` (`-32602`, never `isError`). Verified RED->GREEN across `paseo-store`
(16/16), `tools` (53/53), `mcp` (20/20), `daemon_config` (3/3), clippy 0 warnings.

L5 (T2 delivered, commit `57ae34418`): added `McpToolKind`, `McpToolRef`, `ToolPolicy`, and
`AgentConfig.tool_policy` in `paseo-model`, exposed `CreateAgentConfig.tool_policy` in `paseo-proto`
(leaving `AgentSnapshot` untouched per upstream `messages.ts:946-991`), validated and trimmed grants
in `lifecycle.rs` with disk round-trip persistence. Verified RED->GREEN across `paseo-model`
(13/13), `paseo-proto` (149/149), `lifecycle` (3/3), `tools::agents` (17/17), `agents` (4/4),
clippy 0 warnings.

L6 (T3 delivered, commit `5d3b237fc`): gated `"paseo"` MCP config injection on
`is_paseo_tool_policy_enabled(resolve_paseo_tool_policy(&agent.provider, &state.config.providers))`
in `runner.rs::mcp_injection_file` and added exact, order-preserving, deduplicated
`--allowedTools=mcp__<server>__<tool>,...` preapproval in `runner.rs::claude_args` (omitted when
absent or empty, zero wildcards, no token in argv). Verified RED->GREEN across `runner` (4/4) and
`claude_runner` (19/19), clippy 0 warnings.

L7 (T4 delivered, commit `b1d2f3af7`): threaded resolved `caller: Option<&StoredAgent>` from
`CoreCatalog::call` into all four tool families and implemented upstream caller-relative defaults
for `create_workspace` (default `caller.cwd`, relative `path` resolved against `caller.cwd`),
`create_agent` (default `caller.workspace_id`, `"Caller agent <id> has no current workspace"` when
missing, `background` inheritance, `"paseo.parent-agent-id"` label override), and `list_agents`
(default `caller.cwd` filter for agent-scoped calls, unrestricted for top-level). Verified
RED->GREEN across `tools` (64/64), clippy 0 warnings.

L8 (T5 delivered, commit `41d578fb0`): added six end-to-end HTTP tests in
`crates/paseo-daemon/tests/mcp.rs` covering `providers.<id>.paseoTools.disabledTools` (absent from
`tools/list`, `-32602` on call), `paseoTools.enabled = false`, per-agent `toolPolicy.preapproved`
non-filtering, and caller-relative defaults (`list_agents`, `create_workspace`, `create_agent` with
`fake-claude`). Negative control proved assertions fail on inverted expectations. Verified
`tests/mcp.rs`: 20/20 passed, clippy 0 warnings.

L9 (independent review and scoped recheck): read-only review over `9c7ebaeb5..41d578fb0` reported
2 blockers and 3 advisories:
- BLOCKER 1 (Risk 2): unvalidated `toolPolicy.preapproved` `server`/`tool` names allowed comma
  injection (smuggling arbitrary built-in tool approvals into `--allowedTools=...`), wildcard `*`
  injection, and tampered on-disk records bypassing `lifecycle.rs`. Fixed in `b96ebccaf` via shared
  ASCII `[A-Za-z0-9_.-]` allowlist `tools::policy::is_valid_mcp_grant_name` enforced in both
  `lifecycle::normalize_tool_policy` and `runner::preapproved_mcp_tools` (skipping invalid grants
  with a token-free warning).
- BLOCKER 2 (Risk 2): unknown `callerAgentId` returned `-32602` on `tools/call` but failed open on
  `tools/list` (returning all 16 tools). Fixed in `b96ebccaf` so `CoreCatalog::definitions` returns
  `Vec::new()` for `CallerState::Unknown(_)`.
- ADVISORIES 1–3: added `~/` expansion before `Path::is_relative()` in `workspace::source_cwd`,
  replaced hardcoded repo `cwd` in `tests/agents.rs` with portable RAII `TempDir`, and added RAII
  `ScratchDir` cleanup to new `paseo-store/src/config.rs` tests.
Scoped recheck on `b96ebccaf` answered FIXED for both blockers and all 3 advisories, 0 new blockers
or advisories.

L10 (final probe and full workspace verification): built `cargo build -p paseo-cli -p paseo-daemon
--bins` on final hardened code; `run-p62-probe.ps1` + `parity-probe-p62-tool-policy.mjs` passed
18/18 checks (16 real-client/MCP checks + 0 leftover per-turn configs + 0 surviving `fake-claude`,
daemon killed by port 6878 PID, real `claude` never invoked). Final workspace verification:
`cargo fmt --all --check` exit 0; `cargo clippy --workspace --all-targets` exit 0 (0 warnings);
`cargo test --workspace --no-fail-fast` exit 0 (**815 passed; 0 failed; 0 ignored**, +48 over 767
baseline). Mirrored phase summary and session summary to Engram (`project: "paseo-rustico"`).

Risk: item 1 (persisted `config.json` provider policies and `StoredAgent.config.toolPolicy` records
must stay backward-compatible and survive atomic save/reload), item 2 (capability token must never
reach argv, logs, registry or projections; `--allowedTools` must emit exact `mcp__<server>__<tool>`
names with zero wildcards; disabled tools must be absent from `tools/list` and `-32602` on call),
item 3 (`get_daemon_config_response`, `create_agent_request`, and `/mcp/agents` tool catalog/defaults
are wire contracts consumed by the Paseo client and agent turns).
