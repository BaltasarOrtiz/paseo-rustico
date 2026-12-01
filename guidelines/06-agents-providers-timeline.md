# 06 — Agents, providers and timeline

The largest subsystem in the system: 95 554 LOC across 272 files under
`packages/server/src/server/agent/`.

## 1. Provider contract

`agent/agent-sdk-types.ts` is the contract.

### Capability flags

Twelve booleans: `streaming`, `sessionPersistence`, `sessionListing`, `dynamicModes`,
`mcpServers`, `reasoningStream`, `toolInvocations`, `rewindConversation`,
`rewindFiles`, `rewindBoth`, `nativePaseoTools`, `launchWrap`.

### Core types

```text
AgentPersistenceHandle { provider, sessionId, metadata }   // provider-opaque resume token

AgentTimelineItem = user_message | assistant_message | reasoning | tool_call
                  | todo | error | compaction | plugin | notification

AgentStreamEvent  = thread_started | turn_started | turn_completed | turn_failed
                  | turn_canceled | timeline | usage_updated
                  | session_metrics_updated | mode_changed | model_changed
                  | thinking_option_changed | options_changed
                  | permission_requested | permission_resolved
                  | attention_required | provider_subagent | background_work

AgentPermissionRequestKind = "tool" | "plan" | "question" | "mode" | "other"

AgentPermissionRequest { id, provider, name, kind, title, detail, actions[], metadata }

AgentSessionConfig { provider, cwd, modelId, modeId, thinkingOptionId,
                     providerOptions, mcpServers, toolPolicy, featureValues, title… }

AgentLaunchContext { agentId, env, wrap, appendSystemPrompt, mcpServers,
                     mcpServerOwners, cwd }

AgentSession  = startTurn, interrupt, respondToPermission, setMode/Model/Thinking,
                getAvailableModes, getPendingPermissions, close

AgentClient   = createSession, resumeSession, fetchCatalog, listCommands,
                listControls, listImportableSessions, importSession,
                archiveNativeSession, unarchiveNativeSession, isAvailable,
                getDiagnostic, installation, resolveCreateConfig,
                isCreateConfigUnattended, capabilities
```

### Registry

`provider-registry.ts` (1 031 lines) holds `PROVIDER_CLIENT_FACTORIES` (built-ins `claude`,
`codex`, `copilot`, `cursor`, `opencode`, `pi`, `omp`; dev `mock`, `mock-slow`) and
`PROVIDER_CONTRACTS`. `supportsExactMcpPreapproval` is true only for claude, codex and
opencode. `supportsLaunchWrap` is true for all built-ins.

`buildProviderRegistry()` resolves `agents.providers` overrides, `extends` (a built-in or
`"acp"`), profiles, and `enabled`.

### Modes

`packages/protocol/src/provider-manifest.ts` `AGENT_PROVIDER_DEFINITIONS` gives each provider
`modes[] { id, label, description, icon, colorTier }`, `defaultModeId`, and
`BUILTIN_PROVIDER_IDS`. `AgentModeIcon` is an open string. `colorTier` is
`safe | moderate | dangerous | planning | #hex`.

## 2. Per-provider adapters

### Claude — `providers/claude/agent.ts` (7 581 LOC)

- Wraps `@anthropic-ai/claude-agent-sdk` `query()`, isolated in `claude/query.ts`.
- All ten capabilities true, including all three rewind variants.
- Modes: `plan`, `default` ("Always Ask"), `acceptEdits`, `auto` (model classifier),
  `bypassPermissions`.
- SDK options assembled per turn: `permissionMode`, `canUseTool`,
  `includePartialMessages`, `settingSources`, `resume`, `mcpServers`,
  `pathToClaudeCodeExecutable`, `systemPrompt`, `hooks`, env overlay
  `CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS=1`.
- Spawning overrides `spawnClaudeCodeProcess`: resolves the command through
  `resolveProviderLaunch`, replaces the SDK default `node`/`bun` with the daemon's own
  `process.execPath`, always `shell: false` on Windows (cmd.exe mangles inline
  `--mcp-config` JSON), and always reports the child so the daemon can tree-kill it.
- Permission mapping distinguishes `plan` (`ExitPlanMode`), `bypassPermissions`/`auto`
  (bypass), and everything else (`acceptEdits`).
- Rewind is `{ kind: "fresh-session" } | { kind: "fork", messageId }`.
- Model catalog in `claude/model-manifest.ts`: effort levels, `high` default,
  `off`, `ultracode`, 1M-context models, fast mode, thinking-disabled support.
- Import recovers only a `/rename` title, never the generated title.
- **Load-bearing undocumented flag**: `CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS=1`. Without its
  `session_state_changed: idle` event, autonomous Claude turns never close.

### Codex — `providers/codex-app-server-agent.ts` (8 709 LOC)

- Spawns `codex app-server` (plus `--enable goals` when enabled).
- `CODEX_APP_SERVER_CAPABILITIES`: no dynamic modes, no rewind of files; conversation rewind
  only through `thread/rollback` + `thread/fork`.
- Modes: `auto` ("Default Permissions"), `auto-review` (routes `on-request` approvals
  through an auto-reviewer subagent), `full-access`.
- Initialize params: `clientInfo` (non-originating), `capabilities: {
  experimentalApi: true, mcpServerOpenaiFormElicitation: true }`.
- Transport: JSON-RPC over stdio (`app-server-transport.ts`), with `CodexThreadForkParams`
  mirroring the app-server's full thread config.
- Startup supervision: 60 s queue timeout, 30 s attempt timeout, 3 attempts, tree-kill,
  state keyed by resolved `CODEX_HOME`.
- Options schema includes `approval_policy` (`untrusted | on-request | never | { granular })`
  and a `NetworkPolicy` block.
- Custom endpoints are injected into TOML as `model_provider = "paseo:<id>"` with
  `wire_api = "responses"`, `/v1` normalization, `requires_openai_auth = false`.

### OMP — `providers/omp/`

- `JsonlRpcProcess` over the OMP launch, JSONL RPC with a no-timeout marker,
  `establishOmpProtocol` handshake, zod schemas for branch messages, commands, host tools,
  session state and stats.
- Launch args: `--mode rpc-ui`, `--model`, `--thinking`, `--no-session`/`--session`,
  `--mcp-config`, extension paths.
- `rpc-ui` supplies permission prompts; host tools
  (`host_tool_call`, `host_tool_cancel`, `host_tool_update`) bridge Paseo's native tool
  catalog; subagents are provider-managed.
- Message roles: `user, developer, custom, assistant, toolResult, bashExecution,
  pythonExecution, hookMessage, branchSummary, compactionSummary, fileMention`.
- Disabled by default; `enabled: true` is required. `options.sessionDir` is import-only.
  RPC timeouts default 20 s (ready) / 60 s (control plane).

### Pi — `providers/pi/`

- Command from `PI_COMMAND` / `PI_ACP_PI_COMMAND`, default `pi`.
- Launch: `--mode rpc` (or `rpc-ui`), `--model`, `--thinking`, `--no-session`/`--session`,
  `--mcp-config`, `--extension`.
- Thinking options: `off, minimal, low, medium, high, xhigh, max`.
- MCP support is conditional on having an MCP config.
- `transcript.ts` reads Pi transcripts for import and history.

### OpenCode — `providers/opencode/`

- `runtime-client.ts` selects a runtime: explicit `PASEO_OPENCODE_SERVER_URL` → local
  registered v2 service → owned helper.
- `openCodeMajorVersion()` enforces **v2 ≥ 2.0.10** and rejects unknown majors; v1 falls back
  to the legacy HTTP client, v2 to `v2/agent.ts`.
- v2 surface: `session.{create,get,list,active,remove,switchAgent,switchModel,environment,
  instructions,prompt,command,compact,interrupt,revert}`, `session.inbox.list`,
  `session.form.{list,reply,cancel}`, `plugin`, `model`, `provider`, `agent`, `command`,
  `skill`, `message`, `mcp.{add,list}`, `permission`.
- Reused servers need the bridge plugin; per-agent MCP/env isolation requires ≥ 2.0.29.

### ACP family — `providers/acp-agent.ts`

Used by `copilot` (`copilot --acp`), `cursor` (`cursor-agent acp`), `kimi`, `kiro`,
`trae`/`traecli`, the `antigravity` plugin, and any `extends: "acp"` custom provider.

- Transport: ND-JSON over child stdio via `ClientSideConnection`; stringified numeric
  response IDs are normalized.
- Client capabilities: `fs.readTextFile: false`, `fs.writeTextFile: false`, `terminal: true`.
  Agents do their own filesystem work; terminals run on the host.
- `resumeSession` requires `overrides.cwd ?? storedConfig.cwd` and throws otherwise.
- Four distinct optional capabilities gate behaviour: `loadSession` (30 s history replay),
  `sessionCapabilities.resume`, `sessionCapabilities.close` (2 s), `sessionCapabilities.list`.
  Assuming all four exist hangs or throws on real agents.
- Mode/model: `setSessionMode` then `setSessionConfigOption`, falling back to
  `unstable_setSessionModel`; invalid params after a model switch are tolerated.
- Stream translation drops `user_message_chunk`, merges tool snapshots by id, and maps
  `pending|in_progress → running`, `completed`, `failed`.
- Usage is dropped unless a matching `usageProvider` exists.
- Auto-accept approves only requests that carry an `allow*` option; otherwise it prompts.
- Command inventory uses a 600 ms quiet-period debounce.

## 3. Lifecycle

```text
initializing → idle ⇄ running
       ↓        ↓        ↓
                    error
                      ↓
                    closed
```

| Status | Meaning |
| --- | --- |
| `initializing` | provider session being created |
| `idle` | live session, awaiting the next prompt |
| `running` | provider producing a turn |
| `error` | last attempt failed, session still attached |
| `closed` | terminal, no live session |

`BUSY_STATUSES = { initializing, running }`.

### AgentManager invariants (`agent-manager.ts`, 6 384 LOC)

- Every mutation for one agent is serialized through `runLifecycleMutation` +
  `trackAgentRegistrationOperation`.
- The foreground turn is tracked in `AgentRunState` with `PendingForegroundRun`,
  `AutonomousAgentRun`, `settleTerminalRun`, and a 50-turn LRU `rememberFinalizedTurn`.
- **Turn identity is daemon-assigned**, not provider-assigned (`attachManagedTurnIdentity`).
  Stale terminal events for an already-settled turn are dropped by `hasFinalizedTurn` and a
  `turnId` mismatch. This ordering is the hardest part of the state machine to reproduce.
- `turn_started` → autonomous → `running`; `turn_completed` → `idle` when no foreground turn;
  `turn_failed` → `error`; `turn_canceled` → `idle`.
- `permission_requested` stores into `pendingPermissions` and raises attention.
- `closeAgent` requires `lifecycle === "idle"` and no running subagents.
- `archiveAgent` cascades to children.
- Interrupt has a 2 s timeout, then a longer rescue timeout; pending permissions resolve as
  "Interrupted".
- Attention reason: `idle|closed → finished`, `error → error`.

### Persistence

`agent-storage.ts` writes one JSON file per agent at
`$PASEO_HOME/agents/<cwd-with-dashes>/<agent-id>.json`:

```text
id, provider, cwd, workspaceId, createdAt, updatedAt, lastActivityAt,
lastUserMessageAt, title, labels, metadata, lastStatus, resumeOnStartup,
lastModeId, config, launchEnv, runtimeInfo, controls, features, persistence,
sessionMetrics, lastError, requiresAttention, attentionReason,
attentionTimestamp, internal, background, archivedAt, owner
```

Reserved labels: `paseo.parent-agent-id`, `paseo.open-agent-tab.<client-id>`.

## 4. Message pipeline

### Coalescer (`agent-stream-coalescer.ts`)

- Window: **60 ms**.
- Coalesces only `timeline` events whose item is `assistant_message`, `reasoning` or
  `tool_call`.
- Empty text is swallowed.
- A terminal tool call (`completed|failed|canceled`) forces an immediate flush.
- The leading edge flushes synchronously after an idle window.
- Assistant text merges only within the same `messageId`; reasoning merges unconditionally.
- Buffered per `agentId` with tool-call indexes for O(1) updates.

This is a **correctness** feature: without it timeline row identity (`seq` ranges,
`mergeToolCallDetail`) breaks.

### Projection (`timeline-projection.ts`, 738 LOC)

- Modes `canonical` and `projected`.
- Merges tool-call details, tool-call items, identity entries, reasoning chunks, continuing
  assistant messages and assistant chunks.
- `selectTimelineWindowByProjectedLimit` and `selectItemsByProjectedLimit`: **wire pagination
  is in projected rows, not raw rows**. This is why page sizes are not row counts.

## 5. Model catalog

- `provider-snapshot-manager.ts` (1 551 LOC) + `provider-refresh-schedule.ts`.
- Cache at `$PASEO_HOME/cache/provider-catalogs.json`.
- `ProviderCatalog.incomplete` signals partial discovery.
- Refresh timeout 120 s default; `agents.catalogRefreshTimeoutMs` or
  `PASEO_PROVIDER_REFRESH_TIMEOUT_MS` override.
- Static `agents.providers.<id>.models` **replace** discovery; `additionalModels` **merge** by
  `id`.
- Claude additionally appends concrete IDs from `~/.claude/settings.json` and
  `ANTHROPIC_MODEL`, `ANTHROPIC_SMALL_FAST_MODEL`,
  `ANTHROPIC_DEFAULT_{FABLE,OPUS,SONNET,HAIKU}_MODEL`.
- Options flow: provider defaults, then the agent's `providerOptions` deep-merged over them at
  each launch/resume. Plain objects recurse; arrays, scalars and null replace. Only the
  agent's own options persist. Claude, Codex and OpenCode reject unknown keys.

## 6. Permission model

Two independent layers. Never conflate them.

**A. Daemon authorization** (`docs/permissions.md`): principal → grants. Permissions:
`daemon.read`, `daemon.manage`, `tunnel.manage`, `access.manage`, `workspace.read`,
`workspace.write`, `workspace.manage`, `automation.manage`, `hub.execute`. Additive allows
only, no deny precedence. Agents and terminals deliberately share `workspace.write`.
Authorization classifies requests; **RPC names are never authority**.

**B. Agent tool approval**, per provider:

- ACP: `kind = "mode"` when the tool snapshot is `switch_mode`, else `"tool"`; actions come
  from the request's `options` with `allow*` / else deny; resolution must match an existing
  option id **and** its behaviour, preferring `allow_once → allow_always` /
  `reject_once → reject_always`.
- Claude: SDK `canUseTool`; `ExitPlanMode` becomes a `plan` request resolved by native call id
  so it cannot skip a queued follow-up.
- Codex: `approval_policy` + `sandbox` in thread config; `auto-review` reroutes eligible
  `on-request` prompts.
- The manager clears pending permissions on turn failure/cancel and buffers resolutions for
  in-flight responses.

## 7. Execution environment

- `resolveProviderLaunch` supports `command.mode: "replace"` (override argv) and `"append"`
  (default binary + user args), throwing when a non-replace config has no default binary.
- Executable resolution: `which` with `all: true` and `PATHEXT`, `/usr/bin/which -a` when
  probing on non-Windows, WinGet fallback and case-insensitive comparison on Windows,
  `--version` probe with a 5 s timeout.
- Default binaries: `claude` (honouring `pathToClaudeCodeExecutable`), `codex`, `opencode`,
  `pi`, `omp`, `copilot --acp`, `cursor-agent acp`, `agy acp`.
- Env layering: base → runtime settings `env` → `launchEnv` overlay.
- State keys: `$PASEO_HOME`, `CLAUDE_CONFIG_DIR`, `CODEX_HOME`,
  `PASEO_OPENCODE_SERVER_URL`/`_PASSWORD`, `PI_COMMAND`, `XDG_CONFIG_HOME`,
  `XDG_STATE_HOME`.

## 8. Provider-private formats that are parsed

| Provider | File |
| --- | --- |
| Claude | `~/.claude/projects/{cwd}/{session-id}.jsonl` |
| Codex | `~/.codex/sessions/{date}/rollout-{ts}-{id}.jsonl` |
| Pi | transcript files read by `transcript.ts` |
| OMP | JSONL `sessionDir` |
| Copilot, OpenCode, Cursor, generic ACP | provider-managed, no file contract |

These are written by the agent, are version-unstable, and are import-only inputs: launching
always goes through the binary.

## 9. Invariants

1. One serialization domain per agent; concurrent mutations are a bug.
2. The daemon, not the provider, delimits turns.
3. Coalescing is required for wire row identity.
4. A permission decision must match an advertised option id **and** its behaviour.
5. Provider options persisted per agent, resolved over provider defaults at every launch.
6. Rewind capability is per provider and must be advertised before the UI offers it.

## 10. Provider-owned children

A provider can run children of its own without asking the daemon to create Paseo agents. Codex reports
them as items on its child threads, and the daemon projects them onto a separate family instead of
inventing agent rows:

- `collabAgentToolCall` and `subAgentActivity` become ordinary `tool_call` rows named `Sub-agent`
  with a `sub_agent` detail, so the parent's timeline shows the card
  (`packages/server/src/server/agent/providers/codex/tool-call-mapper.ts:1064-1134`).
- The child itself is a descriptor on `agent.provider_subagents.list.request`, with its own projected
  timeline page on `agent.provider_subagents.timeline.get.request` and a live `update` stream
  (`packages/protocol/src/messages.ts:5279-5425`).
- The store is in memory and never persisted: descriptors fold partial upserts (an omitted field keeps
  its value, an explicit null clears it), a finished child never reverts to running, and `createdAt` is
  the first upsert's timestamp (`provider-subagents/store.ts:69-132`).
- The update stream is opt-in. A socket that did not advertise `provider_subagents` in its hello never
  receives it, and `server_info` claims `providerSubagents`, `providerSubagentNesting` and
  `projectedSubagentTimeline` only because the RPCs behind them are answered.
- Upstream never removes a Codex child, so nothing removes a descriptor either; it disappears with the
  session that owned it. Child text is not streamed: the row is appended whole when the item completes.
