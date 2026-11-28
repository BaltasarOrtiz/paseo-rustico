# Client parity M2

Objective: implement the M2 shell surfaces of `guidelines/34-client-parity-implementation-plan.md`
that do not depend on provider or terminal support. Branch `rust-rewrite`. One conventional commit
per unit; no push and no pull request. Test runner: `cargo test --workspace --locked`.

## Specs

S1. Scope: exactly three RPCs — `list_terminals_request`/`list_terminals_response`,
    `daemon.get_status.request`/`daemon.get_status.response`, and
    `get_daemon_config_request`/`get_daemon_config_response`. No `get_providers_snapshot`
    (it needs real providers), no terminal subscriptions, no events, no M3.
S2. Upstream code is the authority: `messages.ts:3342-3348`, `:7311-7318`, `:1584-1589`,
    `:5654-5690`, `:1842-1846`, `:5618-5625`, `:234-311` in the upstream worktree.
S3. A flag is a promise. Claim `daemonStatusRpc` only together with the working RPC. Do **not**
    claim `terminalCollection`: it gates `observeTerminals`/`subscribe_terminals_request`
    (`client/src/daemon-client.ts:7127-7133`), which stays unimplemented. `listTerminals(cwd)`
    works without it.
S4. Every unit starts with a RED test that replays the captured client frame.
S5. Conventional commits, no `Co-Authored-By`, one commit per work unit.
S6. No push or pull request without asking.
S7. Real-client checks run from `H:/GitHub Projects/paseo-upstream-client`, never this branch.
S8. Report the observed result of every check and the commit that holds each unit.

## Tasks

| ID | Task | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T2.1 | `list_terminals_request` answers an empty list | S1, S2, S3 | delegated writer | done (94d3c1e4b) |
| T2.2 | `daemon.get_status` and claim `daemonStatusRpc` | S1, S2, S3 | delegated writer | done (1ce3d5f93) |
| T2.3 | `get_daemon_config` returns the effective config | S1, S2 | delegated writer | done (9ffc43b64) |
| T2.4 | Real-client acceptance rerun | S7, S8 | delegated verifier | done (verified on 9ffc43b64) |

## Log

L1 (user request, verbatim):

M2 primero (Recomendado)

L2 (authority, read): `ListTerminalsResponseSchema` = `{requestId, cwd?, terminals}`.
`DaemonGetStatusResponseSchema` requires `requestId, serverId, pid, nodePath, listen` and
`providers` (array); `version`, `startedAt`, `tailscale`, `relay` are optional.
`GetDaemonConfigResponseSchema` carries `MutableDaemonConfigSchema`, whose required leaves are
`mcp.injectIntoAgents`, with defaults for `browserTools`, `providers`, `metadataGeneration`,
`autoArchiveAfterMerge`, `enableTerminalAgentHooks` and `appendSystemPrompt`.
`MutableRelayConfigSchema` requires only `enabled` and passes unknown keys through, so the daemon's
own relay block can be sent verbatim.

L3 (decision, S3): `terminalCollection` stays unclaimed. Claiming it would let the app call
`subscribe_terminals_request` across workspaces, which this daemon does not answer.

L4 (decision): `daemon.get_status.nodePath` carries `std::env::current_exe()`. Upstream uses it to
relaunch or inspect the daemon process (`cli/src/commands/daemon/runtime-toolchain.ts`); the
executable that runs this daemon is the honest equivalent of a Node path.

L5 (T2.1, observed): RED on the two response tests (`rpc_error` where `list_terminals_response` was
expected); the flag-absence test passed from the start. GREEN after `proto/terminal.rs` and the
dispatch arm. `cargo test --workspace --locked` = 67 green, clippy and fmt clean. Commit
`94d3c1e4b`.

L6 (T2.2, observed): RED on the flag assertion (left `Null`, right `true`) and on the response
(`rpc_error`). GREEN after `proto/daemon.rs` and the dispatch helper. The writer stopped at
`tests/features.rs`, which still pinned the pre-T2.2 absence; the parent flipped that companion
assertion in the same unit, because a flag claim and its test travel together. `cargo test
--workspace --locked` = 73 green, clippy and fmt clean. Commit `1ce3d5f93`.

L7 (T2.3, observed): RED on `daemon_config_reports_the_effective_defaults` (`rpc_error` where
`get_daemon_config_response` was expected). GREEN after `DaemonConfigPayload` and the mapping
helper. `cargo test --workspace --locked` = 78 green, clippy and fmt clean. Commit `9ffc43b64`.

L8 (T2.4, independent verifier, observed): no blockers. `cargo fmt --all -- --check` exit 0;
`cargo clippy --workspace --all-targets --locked -- -D warnings` exit 0 also with a fresh
`CARGO_TARGET_DIR`; `cargo test --workspace --locked` 78 passed / 0 failed. Real client:
`paseo daemon status --json` exit 0 (`workerPid` = the daemon pid, `daemonNode` = target\debug\paseo.exe,
`providers: []`); `project ls` unchanged; probe exit 0 with OK for project.list, fetch_agents,
fetch_workspaces, get_daemon_config and list_terminals, and only `get_providers_snapshot` failing
with `unsupported_request`; `daemon.get_status.request` appears and is answered; no
`subscribe_terminals_request`, no config write, no client validation error. `features` =
`{daemonStatusRpc, workspaceMultiplicity, projectList}`; `terminalCollection` absent and
`observeTerminals()` still rejects. Advisories recorded in `guidelines/33` section 8.8.
