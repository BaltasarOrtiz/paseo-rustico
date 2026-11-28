# 09 — Storage and data model

`$(PASEO_HOME)» (default `~/.paseo») is the single persistence root. Expanding `~» is allowed;
creating the directory is not the daemon's job at resolve time.

## 1. Tree

```text
PASEO_HOME/
  config.json                     persisted daemon + app config
  server-id                       stable daemon identity (PASEO_SERVER_ID overrides)
  daemon-keypair.json             E2EE keypair for the relay
  daemon.log                      pino log, rotated
  paseo.pid                       PID lock record + heartbeat mtime
  local-credential                local bearer credential (owner-only)
  push-tokens.json                mobile push tokens
  terminal-worker.log
  terminal-worker/
    <pid>.json                    worker record: pid, protocol, socket, secret, runtime
    <version>-<hash>/             copied worker bundle + shell integration + node-pty
    closing-<recordId>.json       cleanup marker when a kill could not be confirmed
  agents/<cwd-with-dashes>/<agent-id>.json
  agents/<agent-id>.json          legacy flat record, still read
  projects/projects.json
  projects/workspaces.json
  hub-relationship.json
  hub-executions/
  plugin-settings/
  models/local-speech/
  runtime/managed-processes/
  runtime/opencode/
  cache/provider-catalogs.json
  schedules/
```

`agent-timelines» is an obsolete directory that boot deletes on start.

## 2. Write mechanics

```text
writeFileAtomic:     write temp in the same directory, fsync, rename
writeJsonFileAtomic: the same, JSON-serialized
```

Windows needs it: `EPERM», `EACCES» and `EBUSY» are retried with 10→100 ms doubling inside a
1 s budget, because antivirus and indexers hold handles during rename.

`private-files» uses directories `0700» and files `0600», with a synchronous atomic variant and
symlink-resolving writes, so a symlinked home does not silently widen permissions.

## 3. Entities

| Entity | Identity | Owned by |
| --- | --- | --- |
| Server | `serverId» in `server-id» | daemon |
| Project | daemon-global id, backed by a directory | `projects.json» |
| Workspace | opaque `workspaceId», never parsed back into a path | `workspaces.json» |
| Checkout | `(workspaceId, path, branch)» | git observers, derived |
| Agent | `agentId» | one JSON file per agent |
| Timeline | append-only rows per agent | agent record + timeline store |
| Terminal | `(sessionId, slot)» | terminal worker |
| Schedule | `scheduleId» | `schedules/» |
| Plugin settings | `pluginId» | `plugin-settings/» |

### Agent record

```text
id, provider, cwd, workspaceId, createdAt, updatedAt, lastActivityAt,
lastUserMessageAt, title, labels, metadata, lastStatus, resumeOnStartup,
lastModeId, config, launchEnv, runtimeInfo, controls, features, persistence,
sessionMetrics, lastError, requiresAttention, attentionReason,
attentionTimestamp, internal, background, archivedAt, owner
```

One record is one file, never an array: `RAW_STORED_AGENT_SCHEMA» at
`packages/server/src/server/agent/agent-storage.ts:54-94». It lives at
`agents/<cwd-with-dashes>/<id>.json» and is also read from the legacy flat
`agents/<id>.json»; a file that does not parse is skipped.

Reserved labels: `paseo.parent-agent-id» and `paseo.open-agent-tab.<client-id>».

### Workspace and project

`projects.json» holds `PersistedProjectRecord» entries, a bare JSON array of `projectId»,
`rootPath», `kind», `displayName», `projectKey», `customName», `customIconRevision», `createdAt»,
`updatedAt» and `archivedAt». `workspaces.json» holds `PersistedWorkspaceRecord» entries, also a
bare JSON array of `workspaceId», `projectId», `cwd», `kind», `displayName», `title», `branch»,
`worktreeRoot», `baseBranch», `isPaseoOwnedWorktree», `mainRepoRoot», `createdAt», `updatedAt»,
`archivedAt», `pinnedAt», `labels», `metadata» and `background», plus the optional
`parentWorkspaceId», `head», `worktreeManagerPluginId», `autoArchivedChangeRequestUrl» and
`untrustedSource» fields the schema allows. Both are written through the registry mutation queue
and both are replicated to clients as rows.

## 4. Replica model (client-side mirror)

| Property | Value |
| --- | --- |
| Row key | `(serverId, kind, id)» |
| Cap | 32 MiB |
| Query policy | `gcTime»/`staleTime: Infinity», refetch only on invalidation |
| Network reads | must pass a finite `staleTimeMs» or `immutableWhen» |

`directorySync» uses `agent_update» messages carrying `generation» and `seq», so a client can
detect a gap and re-sync the directory instead of merging a hole.

## 5. Journaled state

Two places need a journal rather than a plain write, because a partial write would leave the
system inconsistent:

1. **Workspace labels** — the label catalog and the assignment set are written together.
2. **Creation** — the creation journal owns identity and execution for both legacy and modern
   creation RPCs. It keeps cumulative milestones and permanent ids under an operation kind and
   idempotency key, so a reconnect subscribes to that key and a retry joins active work or
   reuses committed stages.

A persisted resource alone never proves a provider accepted its initial prompt. An interrupted
side effect with no conclusive receipt returns **unknown outcome** instead of repeating.

## 6. Migrations

One-shot migrations (for example a workspace-id backfill) run at boot, are idempotent, and are
recorded so a second boot is a no-op.

## 7. Cursors

`pagination/cursor.ts» encodes a base64url cursor over a sort key and an id. Paging is
**projected-row** based for timelines (see `06-agents-providers-timeline.md»), so a page limit
is not a raw row count.

## 8. Invariants

1. Every write is atomic; there is no in-place partial update of a JSON file.
2. `0700» and `0600» on anything that carries a secret: worker records, credentials, keypair.
3. `workspaceId» is opaque and never parsed into a path.
4. Directory-backed state is keyed by `(serverId, cwd)»; workspace-owned state by
   `workspaceId». Mixing them diverges same-`cwd» windows or leaks drafts across workspaces.
5. A partial write is a corruption bug, not a retry.
6. Unknown outcome is a legal result; silent replay of a side effect is not.
