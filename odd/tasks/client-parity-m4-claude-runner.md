# Client parity M4 — launching Claude Code

Objective: the app can create a Claude agent, send it messages and cancel a turn, with this daemon
driving the `claude` CLI as a subprocess. Claude Code writes its own transcript, which the daemon
already reads and tails (M3.4, M3.5), so the conversation reaches the app through that path; this
milestone adds the process, the record, the status and the turn events. Branch `rust-rewrite`. One
conventional commit per unit; no push and no pull request. Test runner: `cargo test --workspace
--locked`.

## Specs

S1. Scope of this document: providers snapshot, `create_agent_request` (legacy path),
    `send_agent_message_request`, `cancel_agent_request`, the agent status and turn events they
    cause. Out of scope and listed as advisories when reached: tool permission prompts
    (`--permission-prompt-tool=stdio`, `agent_permission_*`), `set_agent_mode/model`, archive,
    delete, images and attachments, worktrees, `agent.create.request` (`creationLifecycle`),
    providers other than Claude, MCP servers, hooks, fast mode.
S2. Upstream is the authority: `messages.ts` `GetProvidersSnapshot*` (:2009, :6931), provider entry
    (:429-458), `CreateAgentRequest` (:1931-1962), the `agent_created` / `agent_create_failed`
    statuses (:4324-4330), `SendAgentMessageRequest` (:1553) and response (:5593),
    `cancel_agent_*` (:2097, :5477), `agent_stream` turn events (:845-915);
    `session.ts:5046-5170` (create order), `agent-manager.ts:3664-3790` (turn lifecycle),
    `providers/claude/agent.ts` (spawn arguments, stdin messages, `result` ends a turn).
S3. No SDK, no network client, no credentials handled here: the daemon spawns the user's own
    `claude` and Claude Code authenticates itself. The binary is `claude` on `PATH` unless a
    binary path is configured. Tests use a fake `claude` and never call the real one.
S4. Providers snapshot: `features.providersSnapshot` is claimed. The reply has one `claude` entry,
    no `snapshotHash` and no `compactSnapshot`. `status` is `ready` when the binary can be found,
    else `unavailable` with an `error`. Modes: `plan`, `default` (the default), `acceptEdits`,
    `bypassPermissions`. Models: the Claude catalog with `thinkingOptions`.
S5. `create_agent_request` answers `status` / `agent_created {agentId, requestId, agent}` or
    `status` / `agent_create_failed {requestId, error}`. The agent id is a UUID. The record is
    written to `<home>/agents/<project dir>/<id>.json` in the upstream shape (`persistence: null`
    until Claude reports a session id), the directory is `projectDirNameFromCwd`. It fails when
    the `cwd` is not a directory, the workspace is unknown, the provider is not `claude`, the mode
    is not one of S4's, or the binary is missing. A non-empty `initialPrompt` starts the first turn
    before the answer, so the snapshot says `running`. The provisional title is the first prompt
    line, collapsed and cut to 60 characters.
S6. `send_agent_message_request` starts a turn and answers `send_agent_message_response {accepted:
    true, error: null}` once it started; an unknown agent, a missing binary or an agent that is
    already running without an `activeTurnBehavior` answers `accepted: false` with an error. The
    same `messageId` is accepted once.
S7. A turn is one `claude` process: `--output-format=stream-json --verbose --input-format=
    stream-json --permission-mode=<mode>` plus `--resume=<sessionId>` when the record has a
    session, `--model=<id>` when set, run in the agent's `cwd`. The prompt is one `user` JSON line
    on stdin, then stdin is closed. `--allow-dangerously-skip-permissions` and
    `--dangerously-skip-permissions` are passed only when the agent's mode is `bypassPermissions`.
    No `--permission-prompt-tool`: in this milestone a tool that needs permission is denied by
    Claude Code and the model sees the denial.
S8. Reading stdout: `system/init` gives `session_id`, stored once in `persistence` as
    `{provider: "claude", sessionId, nativeHandle: sessionId}`; a `result` message ends the turn:
    `success` without `is_error` is `turn_completed`, anything else `turn_failed`. A process that
    exits without a `result` fails the turn.
S9. Status events: starting a turn sets `status: running` and `activeTurn {turnId, startedAt}`,
    emits `agent_stream` `turn_started` (with `turnId`) and an `agent_update` upsert; the end sets
    `status: idle` (`error` after a failed turn), `activeTurn: null`, touches `updatedAt`, emits
    `turn_completed`, `turn_failed` or `turn_canceled`, and an upsert. The record on disk and the
    in-memory state agree after each change. `activeTurn` is always written, `null` when idle.
S10. `cancel_agent_request` kills the turn's process, ends the turn as `turn_canceled
     {reason: "Interrupted"}` and answers `cancel_agent_response {agentId, agent, error: null}`;
     the late output of the killed process is dropped. Cancelling an idle agent answers with the
     snapshot and no error.
S11. Turn events reach sockets subscribed to the agent's timeline (M3.5) as `agent_stream`;
     `turn_*` events carry no `seq` or `epoch`.
S12. Every unit starts with a RED test; conventional commits, no `Co-Authored-By`; no push or PR.

## Tasks

| ID | Task | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T8.1 | Providers snapshot | S2, S4 | inline | done |
| T8.2 | `create_agent_request` and the agent record | S3, S5 | inline | done |
| T8.3 | Claude turn runner, statuses, turn events | S3, S7, S8, S9, S11 | inline | done |
| T8.4 | `send_agent_message` and `cancel_agent` | S6, S10 | inline | done |

Route declaration: the units share the runner, the state and the message module, so none is an
independent unit of behaviour for a parallel writer; they run inline, one commit each.

## Log

L1 (2026-11-28, user): "Lanzar claude" — after the question about whether to launch `claude` for
creating agents or do changes and files first.
L2 (2026-11-28): the upstream map found that the SDK always passes
`--allow-dangerously-skip-permissions` and `--permission-prompt-tool=stdio`. This daemon does not
copy the first: it passes the bypass flags only for an agent whose mode is `bypassPermissions`
(S7). The permission prompt round trip is a separate, later unit (S1).
L3 (2026-11-28): T8.2-T8.4 landed in one commit because one test file (`tests/claude_runner.rs`,
14 tests with the fake `claude`) exercises them together. Observed: `cargo test --workspace` 169
passed, 0 failed; clippy and `cargo fmt --check` clean. Deliberate choices: the record is written
before memory changes, under a lock the store poller shares, so the poller can never announce an
older state; the turn in progress lives in memory only and the poller carries it over; a daemon
restart leaves a stored `running` status as it is (advisory below). Risk: item 5 (it launches a
process the user did not start: the user's own `claude`, with the permission mode of the agent;
the bypass flags only for `bypassPermissions`).
