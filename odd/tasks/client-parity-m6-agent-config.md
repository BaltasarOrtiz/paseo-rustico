# Client parity M6 — agent config: mode and model

Objective: the app can change a Claude agent's permission mode and model from the composer, and
the change reaches the next `claude` process this daemon launches. Branch `rust-rewrite`. One
conventional commit per unit; no push and no pull request. Test runner: `cargo test --workspace
--locked`.

## Specs

S1. Scope of this document: `set_agent_mode_request` / `set_agent_mode_response`,
    `set_agent_model_request` / `set_agent_model_response`, the agent's `availableModes` and
    `currentModeId` on every snapshot, and the record changes they make. The user's ask, verbatim:
    "`set_agent_mode` y `set_agent_model` (chicos, completan el flujo de creación)". Out of scope
    and recorded as advisories when reached: `set_agent_thinking_request`,
    `set_agent_feature_request`, `agent.config.apply.request`, applying a change to a turn already
    running, `activity_log` failure frames, other providers.
S2. Upstream is the authority: `messages.ts` `SetAgentModeRequestMessageSchema` (:2209),
    `AgentActionResponsePayloadSchema` (:2216-2222), `SetAgentModeResponseMessageSchema` (:2224),
    `SetAgentModelRequestMessageSchema` (:2229), `SetAgentModelResponseMessageSchema` (:2236) and
    `AgentModeSchema` (:340-346). Handlers:
    `packages/server/src/server/session/agent-config/agent-config-session.ts`
    (`handleSetAgentModeRequest`, `handleSetAgentModelRequest`, `applyConfigChange`). Provider
    validation and normalisation:
    `packages/server/src/server/agent/providers/claude/agent.ts:2966-3012`, with
    `DEFAULT_MODES` and `VALID_CLAUDE_MODES` at `:412-440`. Manager:
    `agent-manager.ts:2690-2730`. Client: `packages/client/src/daemon-client.ts:4435-4491`. App:
    `composer/agent-controls/mode-control.tsx:240-300` and `composer/agent-controls/index.tsx:1080-1100`.
S3. Wire. Request: `{type, agentId, modeId | modelId, requestId}` with `requestId` at the top
    level, and `modelId` nullable. Response: `{type, payload: {requestId, agentId, accepted,
    error}}`, `error` always written and `null` on success. The optional `notice` is omitted:
    upstream emits it only when a provider offers one, and the client reads a missing value as
    `null`.
S4. `set_agent_mode_request`. The agent must exist and its provider must be `claude`. The mode is
    validated against the four ids this daemon advertises (`plan`, `default`, `acceptEdits`,
    `bypassPermissions`). On success the record's `lastModeId` and `config.modeId` are set,
    `updatedAt` is touched, the agent is written and announced as `agent_update` to every
    directory subscriber, and the answer is `accepted: true, error: null`. An unknown mode answers
    `accepted: false` with upstream's wording, `Invalid mode '<id>' for Claude provider. Valid
    modes: <ids>`.
S5. `set_agent_model_request`. A `modelId` that is empty or whitespace, or `null`, clears the
    agent's model; any other string is stored with its surrounding whitespace trimmed, because the
    Claude provider trims it and this daemon does not validate it against the catalog either. On
    success `config.model` holds the normalised value, `updatedAt` is touched, the agent is
    announced and the answer is `accepted: true, error: null`.
S6. `availableModes`. Every `claude` agent's snapshot carries the same four modes the providers
    snapshot lists, built from one source of truth, so the app's mode control exists (`mode-control.tsx`
    returns nothing while `availableModes` is empty; `session-context` then never sends the request).
    `currentModeId` is already the stored mode. Agents of any other provider keep an empty list.
S7. A change applies from the next turn. This daemon runs one `claude` process per turn with
    `--permission-mode` and `--model` fixed at launch, and the bypass flags are passed only for an
    agent created in `bypassPermissions` (M4 S7), so a live switch to `bypassPermissions` cannot be
    honoured mid-turn without reopening that safety decision. A turn already running keeps the mode
    and model it started with; the answer says nothing else.
S8. Errors follow the wording the other per-agent requests already use: an unknown agent answers
    `accepted: false` with `Agent not found: <id>`; a provider this daemon does not drive answers
    `Unsupported provider: <provider>`.
S9. The RED tests come first and use the fake `claude`, whose `!args` prompt reports the command
    line it was started with, so the next turn's `--permission-mode` and `--model` are observable
    without the real binary.
S10. Conventional commits, no `Co-Authored-By`; no push or PR.

## Tasks

| ID | Task | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T10.1 | Wire types for both requests and answers | S2, S3 | inline | done `4bf22d928` |
| T10.2 | Handle mode and model: validate, persist, announce | S4, S5, S8 | inline | done `e6c3363fa` |
| T10.3 | Advertise `availableModes` on Claude snapshots | S6 | inline | done `e6c3363fa` |
| T10.4 | Prove the next turn carries the new mode and model | S7, S9 | inline | done `e6c3363fa` |

Route declaration: the units share the record writer, the dispatcher and the provider catalog, so
none is an independent unit of behaviour for a parallel writer; they run inline, one commit each.

## Log

L1 (2026-11-28, user): "`set_agent_mode` y `set_agent_model` (chicos, completan el flujo de
creación)" — chosen as the next pending item of the mission list, over the changes panel,
terminals and the plan/question permission kinds.
L2 (2026-11-28): baseline re-checked before the first write: `cargo fmt --check`, `cargo clippy
--workspace --all-targets` and `cargo test --workspace` all green at `414984478`.
L3 (2026-11-28): exploration found that the app reads the mode catalog from the *agent*
    (`mode-control.tsx`: `availableModes` of the agent in the store, and the control is `null`
    while the list is empty), while the model catalog comes from the providers snapshot — so the
    model control works today and the mode control cannot, which is why S6 is part of this unit.
L4 (2026-11-28): live application to a running turn was considered and dropped: upstream's
    `setMode` sends `set_permission_mode` over the SDK control channel, but a switch to
    `bypassPermissions` would need `--allow-dangerously-skip-permissions`, which this daemon
    passes only for a `bypassPermissions` agent (M4 S7, the user's safety decision). S7 records the
    next-turn semantics instead.
L5 (2026-11-28): RED observed before the implementation, with all seven integration tests in
    `tests/agent_config.rs` answering `unsupported_request` and an empty `availableModes`; then
    GREEN. `tests/agents.rs::fetch_agents_request_serves_the_stored_directory` asserted the old
    empty `availableModes`, so the assertion moved to S6's list — that is the one existing
    expectation this unit changes. S5 was corrected before the code: the Claude provider trims the
    model id, so the daemon stores the trimmed value.
L6 (2026-11-28): observed after the code: `cargo fmt --check` clean, `cargo clippy --workspace
    --all-targets` clean, `cargo test --workspace` 193 passed and 0 failed (180 before, plus 7
    integration and 4 proto tests, plus 2 unit tests this unit adds: 193 counted by target). The
    real client library drove `parity-probe-config.mjs` against a daemon with the fake `claude`:
    ten steps passed, including `availableModes` with the four ids, both setters, both rejections
    and the next turn's argv (`--permission-mode=acceptEdits --permission-prompt-tool=stdio
    --model=claude-opus-5-5`). No fresh `claude.exe` was left behind (14 before, 14 after).
L7 (2026-11-28): this document and the findings in `guidelines/33` are the third unit; the Risk
    line is item 2, because the mode decides what a turn may do without asking.
