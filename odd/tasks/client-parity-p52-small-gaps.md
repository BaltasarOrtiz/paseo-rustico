# Client parity P5.2b - the smaller client gaps

Objective: close the seven remaining P5 gaps: untracked files in the working-tree diff, `clear_agent_attention`,
`close_items_request`, `directorySync`, `workspace_update` to sockets other than the asker, `git worktree prune`,
and custom project icons (`project.icon.get` / `project.icon.set`).
Branch: `rust-rewrite`. Delivery: one commit per work unit; no push, PR or merge without asking. Test runner:
`cargo test --workspace`.

## Specs

S1. Scope, quoted verbatim from the handoff:

    The remaining P5 items are, in the handoff's order:
    1. Forge and pull-request metadata: forgeWeb, CheckoutPrStatus*, gh.
    2. Smaller known gaps: untracked files in a working-tree comparison, clear_agent_attention,
       close_items_request, directorySync (generation/seq/sync), workspace_update reaching sockets other
       than the asker, git worktree prune, custom project icons (project.icon.get/set).

    and the user's answer: "Dale segui con lo que recomiendas". Item 1 is already delivered; this phase is
    item 2, all seven gaps. No mutation of a real remote, no network in tests, no new dependency.

S2. Untracked files in the working-tree comparison (upstream `git.ts:227`, `503-541`):
    - Only `checkout.diff.get` mode `uncommitted` gains them (upstream also adds them to `all`; this daemon
      still refuses `all`, see S12).
    - The list comes from `git status --porcelain=v1 -z --untracked-files=all`, filtering `??` entries. Ignored
      files never appear. Each path is a regular file relative to the anchored root; a path that does not stay
      under it is skipped.
    - Each untracked file becomes a `ParsedDiffFile` with `isNew: true`, `isDeleted: false`, `deletions: 0`,
      `status: "ok"`, and one hunk `@@ -0,0 +1,N @@` whose lines are the file's lines as additions, plus
      `additions: N`. No `oldPath`.
    - A file larger than 1 MiB answers `status: "too_large"` and no hunks. A file with a NUL byte in its first
      8 KiB answers `status: "binary"` and no hunks. Both carry `additions: 0`, `deletions: 0`.
    - The comparison's existing total cap still applies. When the synthesized text would exceed it, the
      remaining untracked files are omitted (deliberate divergence from upstream's whole-snapshot
      `diffTooLarge`; see S12).
    - `base` never includes untracked files.

S3. `clear_agent_attention` (upstream `messages.ts:3266`, `5487`; `session.ts:5622`):
    - Request: `{ type: "clear_agent_attention", agentId: string | string[], requestId?: string }`.
    - Response: `{ type: "clear_agent_attention_response", payload: { requestId, agentId: string | string[],
      agents: AgentSnapshot[] } }`. There is no error variant.
    - Clearing sets `requires_attention = false`, `attentionReason = null` and `attentionTimestamp = null` on the
      stored record and persists it; an archived agent is a no-op; an unknown id is skipped.
    - The response is emitted only when `requestId` is present. `agents` is answered as an empty array (the app
      discards the payload; see S12).

S4. `close_items_request` (upstream `messages.ts:1078`, `5864`; `session.ts:4009`):
    - Request: `{ type: "close_items_request", agentIds: string[] = [], terminalIds: string[] = [],
      requestId }`.
    - Response: `{ type: "close_items_response", payload: { agents: [{ agentId, archivedAt }],
      terminals: [{ terminalId, success }], requestId } }`.
    - An agent is archived (persisted `archivedAt`, attention cleared) and listed with its `archivedAt`; a
      failure or an unknown id is omitted, never a top-level error.
    - This daemon has no PTY: every requested terminal answers `{ terminalId, success: false }`.

S5. `workspace_update` audience (upstream `websocket-server.ts:1128-1139`):
    - Archive/remove of a workspace is published to every connected socket, not only the asker. Create,
      update and switch stay asker-only, as upstream does.
    - The asking socket keeps its existing after-answer notice; the broadcast may duplicate it, and a
      `workspace_update remove` is idempotent by id (deliberate, S12).
    - Delivery uses the existing `push_events` broadcast; an owned socket receives it only for a type it
      registered, a legacy socket always.

S6. `git worktree prune` (upstream `worktree.ts:1671`):
    - After a worktree removal that already succeeded (the `git worktree remove` path or the directory
      fallback), run exactly `git worktree prune` in the repository root, best effort: any failure is swallowed.
    - The command is a write: it goes through the write surface with the write timeout and prompt-free env, and
      no other `worktree` write shape is admitted.

S7. Custom project icons (upstream `messages.ts:1095`, `1108`; `session.ts:4240`; `project-custom-icon.ts`):
    - Set request: `{ type: "project.icon.set.request", projectId, source, requestId }` where `source` is
      `{ type: "automatic" }` or `{ type: "upload", data: string }` (base64 bytes only).
    - Set response: `{ type: "project.icon.set.response", payload: { requestId, projectId, accepted,
      error: string | null } }`.
    - Get request: `{ type: "project.icon.get.request", projectId, requestId }`.
    - Get response: `{ type: "project.icon.get.response", payload: { projectId, icon: { data, mimeType } | null,
      error: string | null, requestId } }`.
    - Upload validation, with upstream's exact messages: empty or more than 512 KiB is
      `"Icon must be 512 KB or smaller"`; a magic byte sequence that is not PNG, JPEG, GIF, WebP or ICO is
      `"Unsupported or invalid icon file"`; not square or larger than 1024x1024 is
      `"Icon must be a square image up to 1024x1024"`.
    - A valid upload is written under `PASEO_HOME/projects/icons/` and sets the project's
      `customIconRevision` to a fresh id; `automatic` deletes the file and clears the revision. The project
      record is rewritten atomically under `workspace_write`; an unreadable registry is never overwritten.
    - `get` returns only the custom icon; a project without one answers `icon: null` and no error, and the app
      falls back to the legacy `project_icon_request` path.
    - An unknown project answers `accepted: false` / `icon: null` with `error: "Project not found"`.

S8. `directorySync` (upstream `directory-sync/index.ts`, `messages.ts:1401-1419`):
    - `DirectorySyncRequest { generation?: string, afterSeq?: u64 }` is an optional `sync` field on
      `fetch_agents_request`, `fetch_workspaces_request` and `project.list.request`.
    - `DirectorySyncMetadata { generation, headSeq, mode: "snapshot" | "changes", reason?: "no_cursor" |
      "generation_changed" | "cursor_expired" | "changes_too_large", removals: [] }` is the optional `sync` field
      on the three responses.
    - This daemon answers a snapshot on every request that carries `sync`: a missing or different generation
      is `generation_changed` (or `no_cursor` when absent), anything else is `cursor_expired`; `headSeq: 0` and
      no removals. It claims the `directorySync` feature only then.
    - Entries keep `syncSeq` absent, and live updates keep `generation`/`seq` absent; the app replaces its
      replica from the snapshot (deliberate, S12).

S9. Architecture and build rules (mandatory):
    - New messages need the four `session.rs` points: the `KnownMessage` variant with an explicit
      `#[serde(rename)]`, the `TYPES` entry, `later_type` and `later_request_id`. A modelled request missing
      from `request_id` is dropped.
    - `attention.rs` serves the clear request; a new `close_items.rs` serves close; `project_icon.rs` gains
      set/get; `checkout.rs` gains untracked files; `worktrees.rs` gains prune and the broadcast;
      `ws.rs` attaches sync metadata and routes close.
    - Rust MSRV 1.89, lints `all` + `pedantic` as warnings, max 100 lines per function, no `unsafe`, no new
      dependency. No shell.

S10. Tests. RED first. Every named success and refusal is covered. Tests use temp repositories and temp
     `PASEO_HOME` only; no network, no real GitHub, no PTY. A registry test proves an unreadable
     `projects.json` is not overwritten by an icon write.

S11. Deliberate divergences:
     1. `all` diff mode stays refused; only `uncommitted` gains untracked files.
     2. Untracked overflow truncates the untracked list instead of failing the whole snapshot.
     3. `clear_agent_attention` answers even for an unknown id (upstream swallows and the client times out), and
        its `agents` array is empty.
     4. `close_items` answers `success: false` for every terminal because there is no PTY.
     5. The archive broadcast may duplicate the asker's own notice.
     6. `directorySync` always snaps; there is no delta log, `syncSeq` or live `generation`/`seq`.
     7. The custom icon storage filename is a hex of the project id, not a SHA-256; the on-disk name is not on
        the wire.

## Tasks

T1. Wire contract and session wiring for clear-attention, close-items, project icons and directory sync.
    S3, S4, S7, S8, S9. Route: delegated (writer), parallel with T2.
    Status: done (`88e6b1b1c`).
    Files: crates/paseo-proto/src/attention.rs, crates/paseo-proto/src/project.rs,
    crates/paseo-proto/src/agents.rs, crates/paseo-proto/src/workspaces.rs,
    crates/paseo-proto/src/session.rs (and a new crates/paseo-proto/src/directory.rs if it keeps the sync types
    together).

T2. Git adapter: untracked listing and the worktree-prune write shape. S2, S6, S9. Route: delegated (writer),
    parallel with T1.
    Status: done (`5484d30e1`).
    Files: crates/paseo-daemon/src/git.rs only.

T3. Untracked files in the uncommitted diff. S2, S9. Route: delegated (writer), parallel with T4 and T5.
    Status: done (`ffd3a8316`).
    Files: crates/paseo-daemon/src/checkout.rs, crates/paseo-daemon/tests/checkout_diff.rs.

T4. Clear agent attention. S3, S9. Route: delegated (writer), parallel with T3 and T5.
    Status: done (`5c891a36e`).
    Files: crates/paseo-daemon/src/attention.rs, crates/paseo-daemon/src/ws.rs,
    crates/paseo-daemon/tests/attention.rs.

T5. Custom project icons. S7, S9. Route: delegated (writer), parallel with T3 and T4.
    Status: done (`e8456fa1f`).
    Files: crates/paseo-daemon/src/project_icon.rs, crates/paseo-daemon/tests/project_icon.rs.

T6. Worktree prune and the archive broadcast. S5, S6, S9. Route: delegated (writer), sequential after T2.
    Status: done (`b610281de`).
    Files: crates/paseo-daemon/src/worktrees.rs, crates/paseo-daemon/tests/worktrees.rs.

T7. Close items. S4, S9. Route: delegated (writer), sequential after T1.
    Status: done (`T7_COMMIT`).
    Files: crates/paseo-daemon/src/close_items.rs (new), crates/paseo-daemon/src/lib.rs,
    crates/paseo-daemon/src/ws.rs, crates/paseo-daemon/tests/close_items.rs (new).

T8. Directory sync metadata and the feature claim. S8, S9. Route: delegated (writer), sequential after T7
    (shares ws.rs).
    Status: done (`d7ec981c8`).
    Files: crates/paseo-daemon/src/ws.rs, crates/paseo-daemon/src/state.rs, crates/paseo-daemon/tests/directory.rs.

T9. Docs, probe and review. Route: inline (parent). guidelines/33 section P5.2b, a probe under
    H:/GitHub Projects/paseo-upstream-client, and an independent read-only review because the Risk line names
    items 1, 2 and 3.
    Status: done (this commit).

## Log

L1 (user request, verbatim): "Dale segui con lo que recomiendas", continuing the handoff's "Smaller known gaps:
untracked files in a working-tree comparison, clear_agent_attention, close_items_request, directorySync
(generation/seq/sync), workspace_update reaching sockets other than the asker, git worktree prune, custom
project icons (project.icon.get/set)."

L2 (evidence): baseline at 7ad404b0b - cargo fmt --all --check clean, clippy 0 warnings,
cargo test --workspace --no-fail-fast 601 passed / 0 failed; .gitignore still modified and uncommitted.
Upstream shapes read from messages.ts (clear 3266, close 1078, directory sync 1401, icons 1095),
directory-sync/index.ts, project-custom-icon.ts, worktree.ts and the diff engine.

L3 (scope decisions): all seven gaps. Untracked only for `uncommitted`. directorySync is snapshot-only and
claims the flag only with this metadata. Terminals answer `success: false` because there is no PTY.

L4 (deliberate divergences): S11 items 1-7.

L5 (commits and checks): `bfa9132dd` opened the document; `5484d30e1` the git adapter; `88e6b1b1c` the proto
contract; `ffd3a8316` untracked in the legacy diff; `5c891a36e` clear attention; `e8456fa1f` custom icons;
`b610281de` prune and the archive broadcast; `34e1ce092` close items; `d7ec981c8` directory sync. Two review
blockers were fixed: `2d4d00b34` (claim `projectCustomIcon` and fall back to the automatic icon) and
`22331a3e3` (untracked files in the modern diff stream). Small corrections: `0fbca4ca3` (ICO test fixture) and
`e6bea9f1e` (clear attention even without a requestId). Final: `cargo fmt --all --check` clean, clippy
0 warnings, `cargo test --workspace --no-fail-fast` 684 passed / 0 failed (601 before).

L6 (probe and review): `parity-probe-p52b-gaps.mjs` with `run-p52b-probe.ps1` passed 22 of 22 checks against
the real client with the fake `claude`, on a temp repository and a dedicated `PASEO_HOME`: both new feature
claims, an untracked file in the legacy and the modern diff (and not in `base`), the ignored file absent, a
stored icon served back, the three upload refusals with upstream's exact messages, automatic clearing, the
snapshot/generation/cursor reasons on all three directory RPCs, a real permission attention that
`clear_agent_attention` clears, and `close_items` archiving the agent and reporting both terminals unsupported.
The independent review found two blockers (the missing `projectCustomIcon` claim with no automatic fallback, and
untracked files absent from the modern stream the panel actually reads); both were fixed and a recheck limited to
them answered BLOCKER FIXED for each, with no new severe issue.

L7 (advisories after the recheck): the modern untracked text gets its own total budget on top of the tracked
patch (bounded, up to ~4 MiB); every worktree subscription now runs one `git status` and reads up to the budget
per second; the combined order is byte order rather than upstream's locale compare; a stored icon is checked for
magic bytes only (the square rule runs at set time, and tampering is the only way around it).

Risk: item 1 (the project registry and its icons are persisted and rewritten; agent archive/attention mutate
stored records), item 2 (base64 upload bytes reach the filesystem, the icon path and the registry writes are
guards, and worktree prune is a new mutating git verb) and item 3 (four new message families, optional sync
fields and a newly claimed feature flag). No dependency and no release change.
