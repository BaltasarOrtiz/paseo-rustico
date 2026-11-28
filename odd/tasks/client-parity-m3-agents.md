# Client parity M3.2 — real agent directory

Objective: replace the empty `fetch_agents_response` snapshot with the persisted agents store, so the
sidebar lists real agents and a workspace status can leave `done`. Branch `rust-rewrite`.
One conventional commit per unit; no push and no pull request.
Test runner: `cargo test --workspace --locked`.

## Specs

S1. Scope: read `<home>/agents` and serve `fetch_agents_response.entries`; then derive the workspace
    bucket from agents. No `agent_update` push, no timelines, no `agent_stream`, no create/message
    RPCs, no provider registration, no `agent_permissions`.
S2. Upstream code is the authority: `packages/server/src/server/agent/agent-storage.ts:54-94`
    (`RAW_STORED_AGENT_SCHEMA`), `:480-544` (per-agent files under `<cwd-derived-dir>/<id>.json`, plus
    legacy flat files), `packages/server/src/server/agent/agent-projections.ts:273-337`
    (`buildStoredAgentPayload`), `packages/protocol/src/messages.ts:946-989`
    (`AgentSnapshotPayloadSchema`), `:4707-4717` (`AgentDirectoryResponseEntrySchema`), `:4405-4461`
    (`ProjectPlacementPayload`), and `packages/protocol/src/agent-state-bucket.ts:15-51`.
S3. Persisted compatibility: agents are one JSON file per record, not an array. Read
    `<home>/agents/<dir>/<id>.json` and the legacy `<home>/agents/<id>.json`; skip invalid files with
    a warning. Never write.
S4. Wire: every entry is `{ agent, project }`. `capabilities` is the hardcoded block, `availableModes`
    and `pendingPermissions` are `[]`, and `status` is the persisted `lastStatus` (last known, not
    live). `labels` defaults to `{}`; nullable fields are written as `null`.
S5. Filtering: `internal` is never listed, archived records are excluded, `background` is hidden
    unless the request sends `includeBackground: true`, and an agent without a resolvable workspace
    and project is skipped. Sort by `updatedAt` descending, honour `page.limit` (default 200, max
    200) and report `hasMore`; cursors stay null because there is no cursor store yet.
S6. No new flag. `backgroundAgents` and `backgroundWorkspaces` stay unclaimed, so a normal client
    never sends `includeBackground`.
S7. Every unit starts with a RED test.
S8. Conventional commits, no `Co-Authored-By`, one commit per unit. No push or PR without asking.
S9. Report the observed result of every check and the commit that holds each unit.

## Tasks

| ID | Task | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T4.1 | Read the persisted agents store | S2, S3 | delegated writer | done (24f2c6afd) |
| T4.2 | Serve agent directory entries | S2, S4, S5 | delegated writer | done (a73526bcc) |
| T4.3 | Derive the workspace bucket from agents | S2, S5 | delegated writer | done (10511585d) |
| T4.4 | Real-client acceptance rerun | S9 | delegated verifier | done (verified on 10511585d) |
| T4.5 | Findings refresh | S9 | delegated writer | pending |
| T4.6 | Fix effective background and bucket contributors | S2, S5 | delegated writer | done (4180952bf) |

## Log

L1 (user request, verbatim):

Continua entonces

L2 (research, upstream at `6d8938e26`): agents persist one file per record under
`<home>/agents/<cwd-derived-dir>/<id>.json`, with legacy flat files at the root; invalid files are
skipped. `fetch_agents_request` merges live agents over stored records, drops `internal`, archived
and background-unless-asked, and omits entries without a project placement. `agent_update` is only
emitted to a subscription opened with `subscribe: {}`; nothing is pushed on connect.

L3 (decisions): `status` is `record.lastStatus` and is documented as last-known. `updatedAt` is
`max(updatedAt, lastActivityAt)`. `capabilities` copies the constants at `agent-projections.ts:279-289`
(streaming false, session persistence true, tool invocations true, the rest false). `currentModeId`
is `lastModeId`, `model` is `config.model`. Placement uses `projectKey = projectId`,
`projectName = customName ?? displayName`, `workspaceName = title ?? displayName`, and a checkout
from the project kind plus the workspace's `branch`/`isPaseoOwnedWorktree`/`mainRepoRoot`;
`remoteUrl` is not persisted and stays null. No provider registry exists yet, so persisted records are
listed without `providerUnavailable` — recorded as a divergence from upstream's availability filter.

L4 (T4.1, observed): RED was a compile failure (`StoredAgent`, `agents_path` and
`AttentionReason::Permission` missing). GREEN after the model, the path and the two-level scan.
`cargo test --workspace --locked` = 87 green, clippy and fmt clean. Commit `24f2c6afd`.
Note: serde maps of `string -> string` use `BTreeMap` because `serde_json::Map` is only for values.

L5 (T4.2, observed): RED on the three directory tests (`entries = []`). GREEN after the snapshot,
placement and filtering. `cargo test --workspace --locked` = 90 green, clippy and fmt clean.
Commit `a73526bcc`.

L6 (T4.3, observed): RED `workspace_status_is_derived_from_agent_buckets` returned `done` where
`running` was expected. GREEN after the priority aggregation and `statusEnteredAt`. The writer
stopped at the T3.5 companion assertion on `activityAt`; the parent updated it in the same unit
because the behaviour and its test travel together. `cargo test --workspace --locked` = 91 green,
clippy and fmt clean. Commit `10511585d`.

L7 (T4.4, observed): no shape blockers — the real client parsed the agent entry and the placement
union, `updatedAt` was the later of `updatedAt`/`lastActivityAt`, and the workspace went `running`
with the visible agent. `cargo test --workspace --locked` = 91 green. Two real blockers: an agent
in a `background` workspace is listed by default (upstream's background is effective), and an
`internal` agent still moves the workspace bucket. Both become T4.6, plus `statusEnteredAt` must
use the projected `updatedAt`.

L8 (T4.6, observed): RED on the three new assertions — the workspace-background agent was listed,
the page limit picked it first, and an internal running agent made the workspace `running`.
GREEN after resolving the workspace before the visibility decision, excluding internal agents from
the bucket, and using the projected `updatedAt` for `statusEnteredAt`. `cargo test --workspace
--locked` = 91 green, clippy and fmt clean. Commit `4180952bf`.

L9 (T4.6 recheck, observed): the verifier reproduced all three rules on a fresh home — the
workspace-background agent is absent by default and present with the flag (schema-valid), the
workspace with only an internal running agent is `done`, and the unread error reports
`statusEnteredAt` 12:00 from the projected `updatedAt`. `cargo test --workspace --locked` = 91
green, clippy (fresh target) and fmt clean. The remaining advisories are recorded in
`guidelines/33` section 8.10.
