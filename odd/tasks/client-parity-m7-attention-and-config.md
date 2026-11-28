# Client parity M7 — attention notifications and agent config

Objective: the app learns that an agent needs the human while it is not looking, and can change a
Claude agent's thinking level and model/mode in one request. Branch `rust-rewrite`. One conventional
commit per unit; no push and no pull request. Test runner: `cargo test --workspace --locked`.

## Specs

S1. Scope of this document: `agent_attention_required`, `set_agent_thinking_request` /
    `set_agent_thinking_response`, `set_agent_feature_request` / `set_agent_feature_response`,
    `agent.config.apply.request` / `agent.config.apply.response`, and the `--effort` argument the
    thinking level adds to the next turn's command line. The user's ask, verbatim: "no se emite
    `agent_attention_required`; [...] no se sirven
    `set_agent_thinking`/`set_agent_feature`/`agent.config.apply`", chosen as "el grupo de advisories
    chicos (atención + `set_agent_thinking`/`set_agent_feature`/`agent.config.apply`, todo con RED
    primero)". Out of scope and recorded as advisories when reached: `clear_agent_attention`,
    `agent_status`, the daemon-restart `running` settling, `clientMessageId`, `page.limit`,
    timestamp comparison, `statusEnteredAt` of a first-seen `done`, the `auto` mode id, live
    mid-turn application, `activity_log` failure frames, other providers.

S2. Upstream is the authority. `messages.ts` `AgentAttentionRequiredMessageSchema` (:5441-5462),
    `SetAgentThinkingRequestMessageSchema` (:2241) and `...ResponseMessageSchema` (:2248),
    `SetAgentFeatureRequestMessageSchema` (:2253) and `...ResponseMessageSchema` (:2261),
    `AgentConfigApplySchema` (:2271-2287), `AgentConfigApplyRequestMessageSchema` (:2289) and
    `...ResponseMessageSchema` (:2296), plus the shared (unexported)
    `AgentActionResponsePayloadSchema` (:2216-2222) and `AgentProviderNoticeSchema` (:363-367).
    Server: `server/session/agent-config/agent-config-session.ts:106-231`, `applyBundle` order at
    `:175-201`, `agent-manager.ts:2733` (`setAgentThinkingOption`), `:2776` (`setAgentOptions`),
    `server/websocket-server.ts:3101-3235` (attention fan-out and `shouldNotify`),
    `packages/protocol/src/agent-attention-notification.ts` (title, preview, fallback body, `data`
    keys). Client: `daemon-client.ts:4489-4520` (`setAgentFeature`), `:4554-4580`
    (`setAgentThinkingOption`), `:4592-4628` (`applyAgentConfig`), `:2126-2149` (attention feed).
    App: `packages/app/src/contexts/session-context.tsx:377-406` and
    `session-notifications.ts:108-183` (the OS-notification gate).

S3. Wire, `agent_attention_required`. `{type, payload: {subscriptionId?, agentId, reason,
    timestamp, shouldNotify, notification?}}` with `reason` one of `finished`, `error`,
    `permission` and `notification` `{title, body, data: {serverId, workspaceId?, agentId, reason}}`.
    `subscriptionId` is omitted: this daemon has no owned subscriptions, and the field is optional.

S4. When attention is announced. One message per transition into a state that needs the human:
    a turn that completes (`reason: finished`), a turn that fails (`reason: error`), and a tool
    permission question (`reason: permission`). The three places are `runner::finish_turn` and
    `permissions::on_can_use_tool`, which already own those transitions. The message is delivered on
    the push feed, so every connected socket sees it without a subscription, exactly like
    `agent_permission_request`.

S5. `shouldNotify` and `notification`. Upstream computes a presence plan across sockets so that
    exactly one client shows the OS notification (`websocket-server.ts:3160-3163`) and skips agents
    with no `workspaceId` (:3108-3110). This daemon tracks neither presence nor focus, so it cannot
    honestly claim a single winner; instead it sends the message to every socket with
    `shouldNotify: true` and lets the app's own gate decide
    (`session-notifications.ts:122-140`: focused-and-visible, preferences, dedupe). `notification`
    is included only when the agent's `workspaceId` is known, because the client discards a server
    payload whose `data.workspaceId` is absent and rebuilds its own
    (`session-notifications.ts:85-110`); when it is absent the field is omitted rather than sent
    unusable. Body is upstream's fallback text per reason (`Finished working.`,
    `Encountered an error.`, `Permission requested.`); the 220-character assistant-message preview
    upstream prefers is recorded as an advisory, not claimed.

S6. `set_agent_thinking_request`. `{type, agentId, thinkingOptionId: string | null, requestId}`.
    The agent must exist and be `claude`, the option id must be one of the five the providers
    snapshot advertises (`low`, `medium`, `high`, `xhigh`, `max`) or `null`, which clears it. On
    success the record's `config.thinkingOptionId` and `updatedAt` change, the agent is written and
    announced, and the answer is `accepted: true, error: null`. An unknown option answers
    `accepted: false` with `Invalid thinking option '<id>' for Claude provider. Valid options:
    <ids>`, keeping the wording shape S8 of M6 uses for modes.

S7. Thinking reaches the next turn's command line. This daemon spawns `claude` directly, while
    upstream drives the Claude Agent SDK and never passes a flag for it
    (`providers/claude/agent.ts:3970-3995`: `options.thinking` and `options.effort`). The
    equivalent for a direct CLI process exists and was verified, not assumed: `claude --version`
    reports `2.1.332`, and `claude --help` documents `--effort <level>` with "Effort level for the
    current session (low, medium, high, xhigh, max)" — the same five ids. So `claude_args` passes
    `--effort=<id>` when the record has a thinking option and omits it otherwise, and an agent with
    no thinking option keeps Claude Code's own default, which is what upstream does too
    (`resolveThinkingConfig` omits both fields for a null id).

S8. A thinking change applies from the next turn, like mode and model (M6 S7). When a turn is
    already running the answer carries upstream's notice
    `{type: "warning", message: "Thinking level applies next turn"}` in the optional `notice` field,
    which is how the app tells the user (`daemon-client.ts:4554-4580` returns `payload.notice` and
    the composer shows it). `AgentActionPayload` gains `notice` as an optional, skipped-when-absent
    field so the M6 answers keep their exact current shape.

S9. `set_agent_feature_request` is answered, not ignored, and it is answered with a refusal.
    `{type, agentId, featureId, value, requestId}`, and `value` is unconstrained on the wire.
    Upstream treats a feature as a one-key provider-options patch
    (`agent-config-session.ts:118`), and the only Claude feature ids are `fast_mode` and
    `ultracode` (`providers/claude/feature-definitions.ts:7-22`), which reach the provider as SDK
    flag settings, not as command-line arguments; `claude --help` on 2.1.332 has no flag for
    either. A fresh `claude` process per turn therefore cannot enact any feature this daemon
    advertises, and answering `accepted: true` would be a lie about state the app also cannot see
    (no feature list is projected in the snapshot). The answer is `accepted: false` with
    `Feature '<id>' is not supported by this daemon`. Serving the message matters even though the
    answer is negative: the client matches the answer by `requestId`
    (`daemon-client.ts:4489-4514`) and would otherwise wait 60 s for a response that never comes.

S10. `agent.config.apply.request`. `{type, agentId, config: {modelId?, modeId?,
     thinkingOptionId?, featureValues?, options?}, requestId}`. Upstream applies model, then mode,
     then thinking, then the options patch, and takes the first notice
     (`agent-config-session.ts:175-201`). This daemon applies the first three in that order and
     returns the first notice. Unlike upstream it validates the whole bundle before writing
     anything: `options` and a non-empty `featureValues` are rejected with `Provider options are not
     supported by this daemon` and nothing is applied, where upstream is explicitly not a
     transaction and leaves earlier steps applied (`:163-168`). A bundle whose mode or thinking
     option is invalid is rejected for the same reason.

S11. Errors follow the wording M6 established: `Agent not found: <id>`, `Unsupported provider:
     <provider>`, and the per-field messages of S6 and S8 of M6.

S12. No feature flag is claimed by this unit. `agentConfigApply` stays off because the options patch
     is refused (S10), and claiming it would tell the app that agent profiles fully work when they
     do not; `agent_attention_required` has no gate of its own, because the client reads it from the
     `session.events.set_subscription` event list, which this daemon does not serve yet.

S13. The RED tests come first and are observed failing. They use the fake `claude`, whose `!args`
     prompt reports the command line it was started with, so the `--effort` argument is observable
     without the real binary.

S14. Conventional commits, no `Co-Authored-By`; no push or PR.

## Tasks

| ID | Task | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T11.1 | Wire types: attention message, three request/answer pairs, optional `notice` | S2, S3, S6, S9, S10 | delegated writer | done `d0d267f07` |
| T11.2 | Announce attention on finish, failure and permission question | S4, S5 | delegated writer | done `f681db0c5` |
| T11.3 | Thinking: validate, persist, notice, `--effort` on the next turn | S6, S7, S8, S13 | delegated writer | done `e72f545da` |
| T11.4 | `agent.config.apply`: validate the bundle, then apply in upstream order | S10, S11 | delegated writer | done `bd1ddeea7` |
| T11.5 | Answer `set_agent_feature` with a refusal | S9, S12 | delegated writer | done `124e19196` |
| T11.6 | Record the findings and the deviations in `guidelines/33` | S5, S7, S9, S12 | inline | done |

Route declaration: the five units share `session.rs`, `ws.rs`, `records.rs` and `runner.rs`, so they
are not independent units of behaviour for parallel writers; they run through one delegated writer,
one commit per unit, and the parent verifies each commit.

## Log

L1 (2026-11-28, user): "continua con esto que mencionabas y despues vemos que conviene con RUNE",
    answering "¿Arrancamos por el grupo de advisories chicos (atención + `set_agent_thinking`/
    `set_agent_feature`/`agent.config.apply`, todo con RED primero)?". Chosen over the changes
    panel, terminals, the plan/question permission kinds, archive/delete, directory sync and other
    providers.
L2 (2026-11-28): baseline re-checked before the first write: `cargo fmt --check` clean,
    `cargo clippy --workspace --all-targets` 0 warnings, `cargo test --workspace` 193 passed and 0
    failed at `190b1d44c`. The only working-tree change is ` M .gitignore`, which is not ours.
L3 (2026-11-28): exploration found the attention state fully maintained and unannounced — set at
    `permissions.rs:196-206` and `runner.rs:435-466`, cleared at `runner.rs:126-128` and
    `permissions.rs:262-272`, projected at `ws.rs:1030-1066` and consumed by the workspace buckets
    at `ws.rs:1119-1165` — while nothing broadcasts `agent_attention_required` and no request clears
    it. `push_events` (`state.rs:114`) is the only feed that reaches every socket without a
    subscription, so S4 uses it.
L4 (2026-11-28): `thinkingOptionId` is persisted (`paseo-model/src/agent.rs:71-73`), advertised per
    model (`providers.rs:74-81`) and projected (`ws.rs:1042`), and it never reaches the process:
    `claude_args` (`runner.rs:202-233`) emits no thinking argument. That is the whole of the
    advisory, and S7 closes it with a flag that was read from the installed binary rather than
    guessed.
L5 (2026-11-28): `set_agent_feature` was going to be implemented as a persistence-only accept. It
    was dropped on evidence: the only Claude feature ids reach the provider as SDK flag settings,
    the local CLI (2.1.332) has no such flag, and this daemon projects no feature list for the app
    to toggle — so S9 answers a refusal with a reason instead of storing a value that changes
    nothing. The refusal is still an improvement over today's `unsupported_request`, which the
    client turns into a 60-second wait.
L6 (2026-11-28): `agent.config.apply` is implemented although no flag is claimed (S12): the client
    gates it behind `agentConfigApply`, so it stays dormant until the options patch exists, and
    serving it now costs one dispatch arm. The bundle is validated before any write, which is
    stricter than upstream on purpose — a rejected bundle must not leave half a config applied.
L7 (2026-11-28): `clear_agent_attention` and `agent_status` were considered and left out of S1:
    upstream has no server producer for `agent_status` (`agent_state` is the live push), and
    clearing attention needs a decision about whether a new turn is the only thing that clears it.
    Both are advisories, not part of this unit.
L8 (2026-11-28): RED was observed before each unit, not claimed: the proto target failed 5 of 37 on
    `"<type>" is not modelled` and `<type> is missing from TYPES`; `tests/attention.rs` failed 3 of 4
    on `no agent_attention_required arrived for finished|error|permission`; and the three daemon
    units each failed with `{"code":"unsupported_request","error":"<type> is not implemented
    yet"}`. GREEN: attention 4/4, `tests/agent_config.rs` 16/16, proto 43/43.
L9 (2026-11-28): observed after the code: `cargo fmt --check` clean, `cargo clippy --workspace
    --all-targets` 0 warnings, `cargo test --workspace` 212 passed and 0 failed (193 before, plus 19
    this unit adds: 9 in `tests/agent_config.rs`, 4 in the new `tests/attention.rs`, and 6 proto wire
    tests). `tests/features.rs` and `tests/providers.rs` are green and untouched, so S12 holds: no
    flag was claimed.
L10 (2026-11-28): two side effects worth a reviewer's eye. The attention push is unconditional, so
    two existing test helpers that assumed "the next frame is the answer" now skip
    `agent_attention_required`; and `AgentConfigApply` reads `modelId`/`thinkingOptionId` as a nested
    option so `null` stays distinct from an omitted field, with `clippy::option_option` allowed on
    the struct and its reader and the reason written in place. `guidelines/33` gained an M7 section
    that also corrects the stale flag paragraphs of 8.9 and 8.10, the `providersSnapshot` row of
    8.3, the 8.10 introduction, and M4/M5 advisories this and earlier units closed.

Risk: item 3 (three new request/answer pairs and a new push are contract other clients consume) and
item 5 (a stored value now reaches the child process command line). No persisted format changes and
no privilege boundary moves: the attention push reaches the same authenticated sockets that already
receive permission questions.

L11 (2026-11-28): the real client library was the last check. `parity-probe-attention.mjs` was added
to the upstream probe set and drove a daemon started with the fake `claude` and a
`make-parity-home.ps1` home: seventeen steps passed, and `parity-probe-config.mjs` still passes its
ten steps against the new unconditional push. Two probe bugs were found and fixed while running it,
neither a daemon defect: a reading taken while the denied question was still settling the turn saw
the next-turn notice, which was correct; and the timeline keeps earlier turns, so "the last args
line" was the previous turn's until the probe waited for a new entry. The daemon was stopped by the
pid that listened on the port; `fake-claude` count is 0 and `claude.exe` is at its usual 14, so
nothing of this run survives.
