# Client parity M8 — archive and delete an agent

Objective: the app can archive an agent (and, if it ever exposes it, delete one), and both operations
reach the directory stream so every other client sees the agent leave. Branch `rust-rewrite`. One
conventional commit per unit; no push and no pull request. Test runner: `cargo test --workspace
--locked`.

## Specs

S1. Scope of this document: `archive_agent_request` / `agent_archived`, `delete_agent_request` /
    `agent_deleted`, and the record changes they make. The user's ask, verbatim: "`archive_agent` y
    `delete_agent`", chosen as "lo que sigue" after the M7 advisories group. Out of scope and
    recorded as advisories: `close_items_request`, the cascade from a parent agent to the children
    the MCP `create_agent` tool made, internal agents, the `agent_removed` manager event, the
    workspace directory update, restoring an archived agent, and deleting anything other than the
    agent's own record.

S2. Upstream is the authority. `messages.ts` `DeleteAgentRequestMessageSchema` (:1066-1070),
    `ArchiveAgentRequestMessageSchema` (:1072-1076), `AgentDeletedMessageSchema` (:5847-5854),
    `AgentArchivedMessageSchema` (:5856-5862), `AgentUpdateMessageSchema` (:4643-4661). Server:
    `session.ts:3881-3919` (`handleDeleteAgentRequest`), `:3921-3934`
    (`handleArchiveAgentRequest`), `:3936-3957` (`archiveAgentForClose`), and the commands at
    `server/agent/lifecycle-command.ts:58-93` (`requestAgentRunCancellation`), `:119-149`
    (`archiveAgentCommand`), `:221-232` (`archiveStoredAgent`). Record shaping:
    `server/agent/agent-archive.ts:11-39`. Client: `daemon-client.ts:3623-3643` (`deleteAgent`),
    `:3646-3670` (`archiveAgent`). App: `hooks/use-archive-agent.ts:383-481`,
    `components/agent-list.tsx:348-406`, `screens/workspace/workspace-screen.tsx:2010-2058`.

S3. Both requests carry a `requestId`, so both are answered directly rather than announced:
    `{type: "archive_agent_request", agentId, requestId}` is answered with
    `{type: "agent_archived", payload: {agentId, archivedAt, requestId}}` and
    `{type: "delete_agent_request", agentId, requestId}` with
    `{type: "agent_deleted", payload: {agentId, requestId}}`. The reply reaches the requesting
    socket only; other clients learn from the directory stream, which is S6.

S4. `archive_agent_request`. A turn in flight is cancelled first, because upstream cancels it before
    archiving and an archived agent that still runs would contradict its own snapshot. Then the
    record is written once: `archivedAt` set to now unless it already had one (re-archiving keeps the
    original instant), `updatedAt` moved forward, `lastStatus` normalized to `idle` when it was
    `running` or `initializing`, and the three attention fields cleared. The answer is the same
    `archivedAt` that was written, so the app's optimistic archive is replaced with the server's.

S5. `updatedAt` never moves backwards. Upstream takes the larger of the record's value and the
    archive instant because the app drops an update whose `updatedAt` is older than the one it holds
    (`packages/app/src/utils/agent-directory-update-policy.ts:1-27`). This daemon compares the two
    instants at second precision, which is the precision both are written with, and keeps the later
    one; a tie keeps the new value.

S6. The directory is where the archive lands. An archived agent is already invisible to
    `ws::directory_entry`, so writing the record and announcing it produces the `agent_update` with
    `kind: "remove"` the app relies on for an active-scope subscription. Nothing else is needed and
    nothing else is invented: no tombstone, no sequence number, and no workspace update, because this
    daemon does not serve a workspace directory stream yet.

S7. `delete_agent_request`. A turn in flight is cancelled first, then the record file is removed,
    the agent leaves memory, and the directory stream announces the removal through the existing
    `records::discard_agent`. The answer is `{agentId, requestId}`; the notice has no other field
    upstream and this daemon adds none.

S8. Delete removes the agent's own record and nothing else. Upstream's delete unlinks every record
    path for the id and leaves worktrees, the repository and the provider's transcript untouched; the
    provider transcript is written by Claude Code itself under `~/.claude`, which this daemon never
    deletes. That bound is the whole of S8: no worktree removal, no file removal, no transcript
    removal, whatever the caller asks for.

S9. Failures are `rpc_error`, because neither notice has a field for one. An unknown agent answers
    `rpc_error` with `code: "handler_error"`, `requestType` naming the request and the message
    `Request failed: Agent not found: <id>`, which is upstream's composition
    (`session.ts:2546-2581`) on this daemon's existing wording for a missing agent.

S10. This daemon rejects a delete for an unknown id, where upstream answers success
     (`session.ts:3884-3919` emits `agent_deleted` even when nothing was found). Every other
     per-agent request here answers `Agent not found: <id>`, and a silent success hides a mistyped
     id; the divergence is deliberate and recorded.

S11. No feature flag is claimed. The app has no working delete entry point
     (`packages/app/src/contexts/session-context.tsx:648-659` defines `_deleteAgent` and never
     exposes it), and archive is already reachable through the directory, so there is nothing a flag
     would gate.

S12. The RED tests come first and are observed failing. They use the fake `claude` for the
     turn-in-flight cases: `!slow` keeps a turn open long enough to archive or delete under it.

S13. Conventional commits, no `Co-Authored-By`; no push or PR.

## Tasks

| ID | Task | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T12.1 | Wire types for both requests and their two notices | S2, S3 | delegated writer | done `e0322ab95` |
| T12.2 | Archive: cancel, write the archived record, answer with its instant | S4, S5, S6, S9 | delegated writer | done `83e6d5fd2` |
| T12.3 | Delete: cancel, remove the record, answer, reject an unknown id | S7, S8, S9, S10 | delegated writer | done `87e031509` |
| T12.4 | Record the findings in `guidelines/33` | S4, S6, S8, S10 | inline | done |

Route declaration: the three code units share `session.rs`, `ws.rs`, `records.rs` and the dispatch
arm shape, so they are not independent units of behaviour for parallel writers; they run through one
delegated writer, one commit per unit, and the parent verifies each commit.

## Log

L1 (2026-11-28, user): "Dale continua con lo que sigue", after the M7 report offered
    `archive`/`delete` as the next cheapest pending item. Chosen over the plan/question permission
    kinds, the changes panel, terminals and directory sync.
L2 (2026-11-28): baseline for this unit is the M7 tree: `cargo fmt --check` clean, clippy 0 warnings,
    `cargo test --workspace` 212 passed and 0 failed.
L3 (2026-11-28): exploration found the read side already finished: `ws::directory_entry` hides an
    agent with `archived_at` set (`ws.rs:766`) and `records::discard_agent` already removes a record
    and announces the removal (`records.rs:145-160`). Nothing ever wrote `archived_at`, which is the
    whole of the archive gap.
L4 (2026-11-28): both messages carry a `requestId`, so they are correlated replies and not
    broadcasts (`server/session/owned-subscriptions/replies.ts:30-31`). That settles S3 and means the
    directory announcement is a separate concern, which S6 covers with what already exists.
L5 (2026-11-28): archive cancels the turn, and the cancel is asynchronous, so the archive write can
    land before `runner::finish_turn` settles the turn. The archived record normalizes the status to
    `idle` (S4) and `finish_turn` only writes `idle` for a cancelled turn, so the two agree; the
    order is left alone rather than serialized, because serializing it would need the turn's own
    channel and would buy nothing.
L6 (2026-11-28): two upstream behaviours were deliberately not copied. Delete answers success for an
    unknown id (S10 rejects it instead, for consistency with every other per-agent request here), and
    archive cascades to the children the MCP `create_agent` tool registered under the
    `paseo.parent-agent-id` label (`agent-manager.ts:2526-2586`) — this daemon creates no child
    agents, so the cascade has nothing to act on and is recorded as an advisory instead of being
    written blind.
L7 (2026-11-28): `close_items_request` is left unsupported on purpose. It archives agents *and*
    kills terminals, and this daemon has no terminals; the app calls it fire-and-forget behind a
    `.catch` (`screens/workspace/workspace-bulk-close.ts:150-157`), so an `unsupported_request` costs
    a warning and closes nothing, where a half-served answer would close nothing while claiming to.
L8 (2026-11-28): RED observed per unit: the proto target failed 2 of 44 on `"archive_agent_request"
    is not modelled` and `archive_agent_request is missing from TYPES`; then `tests/removal.rs`
    failed 6 of 6 with `{"code":"unsupported_request","error":"archive_agent_request is not
    implemented yet"}` or a timeout waiting for `agent_archived`; then 6 of 12 for delete with the
    same shape. GREEN: proto 45, `tests/removal.rs` 12, plus 6 unit tests in the new
    `crates/paseo-daemon/src/removal.rs`.
L9 (2026-11-28): observed after the code: `cargo fmt --check` clean, `cargo clippy --workspace
    --all-targets` 0 warnings, `cargo test --workspace` 232 passed and 0 failed (212 before, plus 20
    this unit adds: 2 proto, 6 archive integration, 6 delete integration, 6 unit).
    `tests/features.rs`, `tests/providers.rs` and `tests/attention.rs` are green, so S11 holds.
L10 (2026-11-28): two refactors were forced by the change and are worth a reviewer's eye.
    `records::discard_agent` now returns `bool` (the one existing caller ignores it), and `dispatch`
    in `ws.rs` crossed the 100-line pedantic limit, so its three fallback arms moved verbatim into
    `unanswered`. S5's comparison is a 19-character prefix rather than a parsed instant, because the
    `time` crate is compiled with only `formatting` here and the daemon's `Cargo.toml` was outside
    the writer's surfaces; that is exact for the `Z` instants both writers emit and is documented in
    `updated_at_forward`.
L11 (2026-11-28): the real client library closed the unit. `parity-probe-lifecycle.mjs` was added to
    the upstream probe set and sixteen steps passed against a daemon started with the fake `claude`
    and a `make-parity-home.ps1` home. The daemon was stopped by the pid that listened on the port;
    `fake-claude` count is 0 and `claude.exe` is at its usual 14.

Risk: item 1 (the record gains `archivedAt` and a forwarded `updatedAt`, which is persisted state
other clients read back) and item 3 (two new request/answer pairs are contract). Delete is
destructive by design, and S8 bounds it to the agent's own record: no worktree, no repository, no
provider transcript.
