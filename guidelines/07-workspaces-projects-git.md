# 07 — Workspaces, projects and git

## 1. Projects

A project is a directory registered with the daemon. Identity is daemon-global and stable, so
renaming the directory or the display name does not orphan its workspaces.

RPCs: `project.add», `project.list», `project.remove», `project.rename», `project.suggestions»,
`project.create_directory», `project.github.clone», `project.icon.get», `project.icon.set».
Event: `project.update».

`project.suggestions» and `directory_suggestions_request» are what make the "open project"
screen instant: suggestions are computed daemon-side against real directories, not by a
client-side path autocomplete.

## 2. Workspaces

A workspace is a working context inside a project. Two workspaces may share one `cwd» — this is
deliberate and is why `cwd» alone can never be a workspace identity.

| Concern | Keyed by |
| --- | --- |
| Directory-backed app state (layout, file tree, git state) | `(serverId, cwd)» |
| Workspace-owned state (drafts, labels, pin, unread, base branch) | `workspaceId» |

RPCs: `workspace.create», `workspace.archive.undo», `workspace.base_branch.set»,
`workspace.clear_attention», `workspace.mark_unread», `workspace.metadata.update»,
`workspace.pin.set», `workspace.title.set», `workspace.recovery.inspect»,
`workspace.recovery.restore», `workspace.label.list», `workspace.label.assignment.set»,
`workspace.label.update», `workspace.label.delete», `workspace.label.delete.inspect»,
`workspace.setup.run», `workspace.setup.subscribe»,
`workspace.github.search_repositories», `workspace.script.list», `workspace.script.start»,
`workspace.script.stop».

Events: `workspace.create.update», `workspace_update», `workspace.label.update»,
`workspace_setup_progress», `script_status_update».

### Creation

Workspace creation is daemon-owned and idempotent. A workspace request may carry its initial
agent and prompt. Readiness is published **before** provider startup: the client navigates on
disk-ready and observes the rest. Rejecting the first prompt is a turn error on the created
agent, not a creation failure — reporting creation failure would leave an orphaned agent and
invite a second Create.

### Labels

Labels are a catalog plus an assignment set, written as one journaled unit. Delete has a
two-phase form: `workspace.label.delete.inspect» reports impact, then `workspace.label.delete»
commits.

### Recovery

Archive is reversible: `workspace.archive.undo» restores a workspace, and
`workspace.recovery.inspect» plus `workspace.recovery.restore» rebuild one whose directory
disappeared.

## 3. Git surfaces

### Checkout status and diff

- `checkout.refresh» forces a status recompute; otherwise observers push
  `checkout_status_update».
- `checkout.diff.get» returns the working-tree diff; `checkout_diff_update» streams changes to
  subscribers (`diff.subscribe» / `diff.unsubscribe», binary opcodes `0x40–0x42»).
- `checkout.discard_changes» discards a path or the whole tree after confirmation.
- `checkout.commits.list» and `checkout.commits.file_diff» page history and per-file diffs.

### Worktrees

`checkout.worktrees.list» enumerates worktrees; creation goes through workspace creation with a
worktree name. The legacy `create_paseo_worktree_request»,
`paseo_worktree_list_request» and `paseo_worktree_archive_request» remain and are what the
`COMPAT(worktreeCli)» shim maps onto.

### Branches

- `validate_branch_request» and `branch_suggestions_request» power the branch picker.
- `checkout_switch_branch_request» switches.
- `checkout.rename_branch» renames.
- `workspace.base_branch.set» records the comparison base for a workspace.

### Commit, merge, push, PR

Legacy but still live: `checkout_commit_request», `checkout_merge_request»,
`checkout_merge_from_base_request», `checkout_pull_request», `checkout_push_request»,
`checkout_pr_create_request», `checkout_pr_merge_request», `checkout_pr_status_request»,
`stash_save_request», `stash_pop_request», `stash_list_request»,
`pull_request_timeline_request».

### Forge providers

Two parallel families exist: the legacy `checkout.github.*» names and the provider-neutral
`checkout.forge.*» names. A forge provider is described by a forge manifest and exposes
auto-merge and check-details. `forge.search» and `github_search» resolve repositories.

## 4. Observers

- `file-observer/» watches the working tree and emits `fs.file.update» for subscribed paths.
- `file-explorer/» serves the tree listing plus `fs.entry.create», `fs.entry.rename»,
  `fs.entry.duplicate», `fs.entry.delete», `fs.file.write», and downloads/uploads via
  `file_download_token_request» and `file.upload» (binary opcodes `0x10–0x12»).
- Git status and diff observers coalesce: a burst of filesystem events produces one recompute,
  not one per event. Process concurrency is bounded by `PASEO_GIT_*» environment variables.

## 5. Auto-archive

`auto-archive-on-merge/» archives a workspace when its pull request merges, if the workspace
opted in. It is a cross-cutting service, not a client behaviour.

## 6. Invariants

1. `workspaceId» is opaque; nothing derives it from, or parses it into, a path.
2. Directory-backed state and workspace-owned state never share a key.
3. Creation is idempotent by operation kind plus idempotency key.
4. Archive and delete are distinct; delete of a label is two-phase.
5. Git observations are coalesced and concurrency-bounded; a large repository must not spawn one
   process per file.
6. Disk-ready precedes provider-ready, and the client is told so explicitly.
