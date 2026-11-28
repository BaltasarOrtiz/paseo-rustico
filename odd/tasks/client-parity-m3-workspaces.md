# Client parity M3.1 — real workspace directory

Objective: replace the empty workspace list with the persisted registry, so `fetch_workspaces_response`
carries real entries and `emptyProjects` becomes a real filter. Branch `rust-rewrite`.
One conventional commit per unit; no push and no pull request. Test runner:
`cargo test --workspace --locked`.

## Specs

S1. Scope: only `<home>/projects/workspaces.json` and `fetch_workspaces_response`. No agent
    snapshots, no timelines, no `agent_update`, no checkout/diff, no workspace create/archive,
    no events, no `directorySync` cursors. `fetch_agents_response` stays an empty snapshot.
S2. Upstream code is the authority: `packages/server/src/server/workspace-registry.ts:52-117`
    (`PersistedWorkspaceRecordSchema`), `packages/server/src/server/workspace-registry.ts:310-325`
    (the registry is a bare JSON array), `packages/server/src/server/bootstrap.ts:948` (the path),
    and `packages/protocol/src/messages.ts:4561-4700` (`WorkspaceDescriptorPayloadSchema`).
S3. Byte compatibility of `PASEO_HOME`: read the bare array of `PersistedWorkspaceRecord` exactly as
    upstream writes it. A missing file is an empty list, not an error; an unreadable file logs a
    warning and loads nothing.
S4. Wire: emit `WorkspaceDescriptorPayload` with its required keys only plus the ones the registry
    provides. `gitRuntime` and `githubRuntime` are optional upstream, so omit them. Archived
    workspaces (`archivedAt` set) are not entries. `emptyProjects` is the projects with zero active
    workspaces, using the T0.2 project descriptor.
S5. Flags: `workspaceMultiplicity` is already claimed and stays the only workspace flag. Do not claim
    `directorySync`, `workspaceLabels`, `workspacePinning`, `backgroundWorkspaces` or anything else.
    Do not invent `projectKind: "directory"`.
S6. Every unit starts with a RED test.
S7. Conventional commits, no `Co-Authored-By`, one commit per unit.
S8. No push or pull request without asking; real-client checks run from
    `H:/GitHub Projects/paseo-upstream-client`.
S9. Report the observed result of every check and the commit that holds each unit.

## Tasks

| ID | Task | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T3.1 | Read the upstream workspace registry | S2, S3 | delegated writer | done (1d666ac03) |
| T3.2 | Serve workspace entries and filter `emptyProjects` | S2, S4, S5 | delegated writer | done (6d2b5cd2c) |
| T3.3 | Real-client acceptance rerun | S8, S9 | delegated verifier | done (verified on 6d2b5cd2c) |
| T3.4 | Findings refresh | S9 | delegated writer | pending |
| T3.5 | Follow the directory's archive, background and directory filters | S2, S4 | delegated writer | done (7c5d2d348) |
| T3.6 | Keep archived projects out of `project.list` | S2 | inline | done (7b92cbbb3) |

## Log

L1 (user request, verbatim):

hace lo que es mejor y continua con lo siguiente

L2 (phase decision): M3 starts with the workspace directory because live events and agent
timelines are meaningless while both lists are empty. Agent snapshots, checkout and events stay for
later sub-phases. Phase tags `parity/m0-m1` (`37a90231f`) and `parity/m2` (`1fc78bb4a`) mark the
accepted boundaries.

L3 (authority, read): the registry file is `z.array(PersistedWorkspaceRecordSchema)`
(`workspace-registry.ts:310-325`), loaded from `<paseoHome>/projects/workspaces.json`
(`bootstrap.ts:948`). `WorkspaceDescriptorPayloadSchema` requires `id`, `projectId`,
`projectDisplayName`, `projectRootPath`, `projectKind`, `workspaceKind`, `name`, `status`,
`statusEnteredAt` and `activityAt`; `gitRuntime` and `githubRuntime` are `.optional().nullable()`
and may be omitted.

L4 (decisions): `name` is `title ?? displayName`; `title` mirrors the raw override; `status` is
`done` because no agent store can produce another bucket; `activityAt` is the record's
`updatedAt`; `emptyProjects` filters projects with zero non-archived workspaces.

L5 (T3.1, observed): RED was a compile failure (`workspaces_path` missing; the record had none of
the persisted fields). GREEN after replacing the model, adding the path and the loader.
`cargo test --workspace --locked` = 81 green, clippy and fmt clean. Commit `1d666ac03`.
Divergence: `guidelines/09-storage-and-data-model.md:78` describes the old workspaces shape
(`id, projectId, serverId, cwd, title, pinned, unread, labels, archive state`); upstream
`PersistedWorkspaceRecordSchema` is the authority and wins.

L6 (T3.2, observed): RED `fetch_workspaces_request_serves_active_workspaces_and_filters_empty_projects`
failed with `entries = []` (0 vs 1). GREEN after `WorkspaceDescriptor` and the filter.
`cargo test --workspace --locked` = 83 green, clippy and fmt clean. Commit `6d2b5cd2c`.

L7 (shape question, resolved with evidence): the T3.2 writer reported that `gitRuntime` and
`githubRuntime` are required. They are not: both field schemas end in `.optional().nullable()`.
Checked directly against the built package: `@getpaseo/protocol/messages`
`FetchWorkspacesResponseMessageSchema.safeParse` on a descriptor without either block returns
`success: true`. Omitting them stands; T3.3 confirms it end-to-end with the real client.

L8 (T3.3, observed): no blockers. Real client parsed the entry from `fetchWorkspaces()`
(`workspaceDirectory` and `archivingAt` were filled by the client's own transform), `emptyProjects`
filtered correctly on a second home, and M0-M2 were unchanged. `cargo test --workspace --locked` =
83 green; clippy (fresh target too) and fmt clean. Three advisories are real divergences from the
authority and become T3.5: archived projects must hide their workspaces and leave `emptyProjects`;
`background` records are hidden unless `includeBackground` is true; `workspaceDirectory` must carry
the record's `cwd` so a worktree does not report the project root.

L9 (T3.5, observed): RED on the two directory tests — 4 entries where 2 were expected, no
`workspaceDirectory` key and the archived project's workspace present. GREEN after the three
filters and the field; a second test covers `includeBackground: true`. `cargo test --workspace
--locked` = 84 green, clippy and fmt clean. Commit `7c5d2d348`.

L10 (T3.5 recheck, observed): the focused real-client run confirmed all four rules — archived
project's workspace absent, `prj_b` the only project parent, worktree `workspaceDirectory` =
`.worktrees/feature`, background hidden by default and present on the wire with
`includeBackground: true` (validated by `FetchWorkspacesResponseMessageSchema`). The public client
cannot request background entries because `backgroundWorkspaces` is unclaimed, which is correct.
`cargo test --workspace --locked` = 84 green.

L11 (T3.6, observed): the recheck also caught that `project.list` still listed archived projects.
RED extended the fixture with an archived record and failed with 2 entries instead of 1; GREEN
after filtering `archived_at.is_none()`. `cargo test --workspace --locked` = 84 green, clippy and
fmt clean. Commit `7b92cbbb3`.
