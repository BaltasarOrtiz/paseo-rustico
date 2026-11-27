# 03 — Wire protocol

Single source of truth: `packages/protocol/src/messages.ts` (8 024 LOC) — 239 inbound and 262
outbound session message schemas plus the WebSocket envelope.

## 1. Transport

| Item | Value |
| --- | --- |
| WebSocket URL | `ws(s)://host:port/ws` — path must be exactly `/ws` |
| Default listen | `127.0.0.1:6767` |
| Relay URL | `wss://<relay>/ws?serverId=&role=client|server&v=1|2[&connectionId=]` |
| Default relay | `relay.paseo.sh:443`, current protocol `"2"` |
| Connection URI | `tcp://host:port?ssl=true&password=…` |
| Relay URI | `relay://<endpoint>/<serverId>?key=&ssl=&security=protected&password=` |
| Pairing URL | `https://app.paseo.sh/#offer=<base64url(ConnectionOfferV2)>` |

`ConnectionOfferV2` = `{ v: 2, serverId, daemonPublicKeyB64, relay: { endpoint, useTls? }, minimumSecurityMode?: "protected" }`.

Server role sockets carry `connectionId`; client role sockets never do.

### HTTP routes on the same listener

| Method | Path | Notes |
| --- | --- | --- |
| POST | `/api/terminal-activity` | token-gated, pre-auth |
| GET | `/api/health` | liveness |
| GET | `/api/status` | `{status:"server_info", serverId, hostname, version, machineKind?, listen}` |
| GET | `/api/files/download?token=` | one-shot token |
| GET/POST/DELETE | `/mcp/agents` | MCP streamable HTTP |
| — | `/public` | static assets |
| — | web UI middleware | serves the browser client |
| — | service proxy middleware | workspace scripts at public URLs |

Auth on HTTP is a bearer token over the same password/local credential as the WebSocket.

## 2. Envelope

```text
WSInbound  = { type:"ping" }
           | { type:"hello", ... }
           | { type:"tunnel_hello", ticket }
           | { type:"recording_state", isRecording }
           | { type:"session", message }

WSOutbound = { type:"pong" }
           | { type:"session", message }
           | { type:"hello.rejected", reason, accepts }
```

### hello

```text
{
  sessionPermissions?,
  routed?,
  producer?: { serverId, sourceId },
  clientId,                     // string, non-empty
  clientType: "mobile" | "browser" | "cli" | "mcp" | "hub",
  protocolVersion: int,
  auth?: { kind: "password", password } | { kind: "localCredential", token },
  appVersion?,
  capabilities?.passthrough
}
```

### hello.rejected

```text
{ reason: "password_required" | "incorrect_password" | "incompatible_protocol",
  accepts: ["password"] }
```

### Close codes

| Code | Meaning |
| --- | --- |
| `1000` | substituted for any non-sendable code; reason truncated to 123 bytes |
| `1001` | shutdown |
| `1009` | oversized message |
| `4001` | hello timeout (15 s) |
| `4002` | invalid hello |
| `4003` | incompatible protocol / transport send failure |

### Correlation

- Requests carry `requestId` at the **top level of the params object**.
- Responses carry `payload.requestId` as well.
- Failures are a separate message: `{ type:"rpc_error", payload:{ requestId, requestType?, error, code? } }`.
- Errors are **strings**, never objects.
- The client correlates any of `*_response`, `*.response`, `*/response`, `rpc_error` by
  `payload.requestId`. Request IDs are UUIDs.
- The response name for a namespaced request is derived by replacing `.request` with
  `.response`.

## 3. Limits

| Limit | Value |
| --- | --- |
| `MAX_WEBSOCKET_MESSAGE_BYTES` | 100 MiB (close 1009) |
| `MAX_RELAY_WEBSOCKET_MESSAGE_BYTES` | 32 MiB |
| Per-socket outbound high-water mark | 8 MiB |
| Client buffered-before-drain threshold | 1 MiB |
| Default RPC timeout | 60 s |
| Connect timeout | 15 s |
| Liveness ping | every 10 s, 2 misses → tear down |
| Chunked-transfer buffer | 100 MiB |

No compression is negotiated.

## 4. Binary frames

```text
opcode (1 byte) || header || payload
```

| Range | Family | Header |
| --- | --- | --- |
| `0x01–0x08` | terminal | `[slot:1]` |
| `0x10–0x12` | file transfer | `[idLen:1][requestId]` |
| `0x20–0x22` | plugin | Event/Output/Input; `0x22` adds `[headerLen u16][header JSON]` |
| `0x30` | host route | route id |
| `0x31` | chunking | see below |
| `0x40–0x42` | diff | diff id |

Terminal opcodes: `Output 0x01`, `Input 0x02`, `Resize 0x03`, `Snapshot 0x04`,
`Restore 0x05`, `ReplayBegin 0x06`, `ReplayData 0x07`, `ReplayEnd 0x08`.

### Binary chunking v1

```text
[0x31][version=1][kind 0=text|1=binary][flags: bit0 START, bit1 END][slice…]
```

No length, no count. The receiver buffers to 100 MiB and decodes UTF-8 only at END. Two
chunked transfers cannot interleave.

## 5. RPC catalog

Every `X` below is `X.request` + `X.response` unless stated.

### Agent — namespaced

`agent.create`, `agent.config.apply`, `agent.detach`, `agent.rewind`,
`agent.metadata.update`, `agent.fork_context`, `agent.timeline.append`,
`agent.timeline.list_prompts`, `agent.timeline.search`,
`agent.timeline.set_subscription`, `agent.skills.save_selection`,
`agent.skills.import_legacy_selection`, `agent.provider_subagents.list`,
`agent.provider_subagents.timeline.get`, `agent.background_work.list`,
`agent.background_work.stop`.

Events: `agent.timeline.replacement`, `agent.provider_subagents.update`,
`agent.background_work.update`.

### Agent — legacy flat (frozen)

`create_agent_request`, `fetch_agents_request`, `fetch_agent_request`,
`fetch_agent_history_request`, `fetch_agent_timeline_request`,
`fetch_recent_provider_sessions_request`, `update_agent_request`,
`delete_agent_request`, `archive_agent_request`, `resume_agent_request`,
`refresh_agent_request`, `cancel_agent_request`, `import_agent_request`,
`send_agent_message`, `send_agent_message_request`, `wait_for_finish_request`,
`abort_request`, `clear_agent_attention`, `agent_permission_response`,
`set_agent_mode_request`, `set_agent_model_request`, `set_agent_thinking_request`,
`set_agent_feature_request`.

Responses: `create` → `agent_created` / `agent_create_failed`,
`update_agent_response`, `cancel_agent_response`, `fetch_*_response`,
`send_agent_message_response`, `wait_for_finish_response`,
`clear_agent_attention_response`.

Key shapes:

```text
create_agent_request {
  idempotencyKey?, config: AgentSessionConfig, env?, workspaceId?,
  callerAgentId?, worktreeName?, initialPrompt?, clientMessageId?,
  outputSchema?, images?, attachments, git?, worktree?, autoArchive?,
  internal?, background?, labels (default {}), metadata?, requestId
}

send_agent_message_request {
  agentId, text, sourceAgentId?, sourceAgentServerId?, sessionMode?,
  messageId?, activeTurnBehavior?: "interrupt"|"steer"|"queue",
  images?, attachments, requestId
}

fetch_agents_request {
  scope?: "active", includeBackground?, filter?,
  sort: [{ key: "status_priority"|"created_at"|"updated_at"|"title", direction }],
  page: { limit ≤ 200, cursor? }, subscribe: { subscriptionId? },
  sync?, requestId
}

fetch_agent_timeline_request {
  agentId, direction?: "tail"|"before"|"after", cursor?, limit?,
  projection?: "projected"|"canonical", mergeWindow?, requestId
}
```

### Workspace

`workspace.create`, `workspace.archive.undo`, `workspace.base_branch.set`,
`workspace.clear_attention`, `workspace.mark_unread`, `workspace.metadata.update`,
`workspace.pin.set`, `workspace.title.set`, `workspace.recovery.inspect`,
`workspace.recovery.restore`, `workspace.label.list`,
`workspace.label.assignment.set`, `workspace.label.update`,
`workspace.label.delete`, `workspace.label.delete.inspect`,
`workspace.setup.run`, `workspace.setup.subscribe`,
`workspace.github.search_repositories`, `workspace.script.list`,
`workspace.script.start`, `workspace.script.stop`.

Events: `workspace.create.update`, `workspace_update`, `workspace.label.update`.

### Project

`project.add`, `project.list`, `project.remove`, `project.rename`,
`project.suggestions`, `project.create_directory`, `project.github.clone`,
`project.icon.get`, `project.icon.set`; event `project.update`.

### Checkout and forge

`checkout.refresh`, `checkout.diff.get`, `checkout.discard_changes`,
`checkout.commits.list`, `checkout.commits.file_diff`,
`checkout.worktrees.list`, `checkout.rename_branch`,
`checkout.forge.set_auto_merge`, `checkout.forge.get_check_details`,
`checkout.github.set_auto_merge`, `checkout.github.get_check_details`.

Legacy flat: `checkout_status_request`, `checkout_commit_request`,
`checkout_merge_request`, `checkout_merge_from_base_request`,
`checkout_pull_request`, `checkout_push_request`, `checkout_pr_create_request`,
`checkout_pr_merge_request`, `checkout_pr_status_request`,
`checkout_switch_branch_request`, `subscribe_checkout_diff_request`,
`unsubscribe_checkout_diff_request`, `stash_save_request`, `stash_pop_request`,
`stash_list_request`, `validate_branch_request`, `branch_suggestions_request`,
`pull_request_timeline_request`, `forge.search`, `github_search`.

Events: `checkout_status_update`, `checkout_diff_update`.

### Filesystem

`fs.file.subscribe`, `fs.file.unsubscribe`, `fs.file.write`, `fs.entry.create`,
`fs.entry.rename`, `fs.entry.duplicate`, `fs.entry.delete`; event
`fs.file.update`. Flat: `file_explorer_request`, `file_download_token_request`,
`file.upload`.

### Terminal

`list_terminals_request`, `subscribe_terminals_request`,
`unsubscribe_terminals_request`, `create_terminal_request`, `terminal.rename`,
`subscribe_terminal_request`, `unsubscribe_terminal_request`, `terminal_input`,
`kill_terminal_request`, `capture_terminal_request`,
`start_workspace_script_request`.

Events: `terminals_changed`, `terminal_stream_exit`, `terminal_attention_required`.

### Provider

`list_provider_models_request`, `list_provider_modes_request`,
`list_provider_features_request`, `list_available_providers_request`,
`get_providers_snapshot_request`, `refresh_providers_snapshot_request`,
`provider_diagnostic_request`, `provider.controls.list`,
`provider.installation.inspect`, `provider.installation.check_updates`,
`provider.installation.update`, `provider.installation.update.subscribe`,
`provider.usage.list`, `usage.list_reports`.

Events: `providers_snapshot_update`, `provider.installation.update.progress`,
`provider.installation.update.cleared`, `usage.list_reports.update`.

### Daemon

`daemon.get_status`, `daemon.get_pairing_offer`, `daemon.config.reload`,
`daemon.tailscale.set`, `daemon.update`, `diagnostics`,
`restart_server_request`, `shutdown_server_request`,
`get_daemon_config_request`, `set_daemon_config_request`,
`read_project_config_request`, `write_project_config_request`,
`client_heartbeat`, `list_commands_request`, `register_push_token`,
`push.unregister`; event `daemon.update.progress`.

### Plugin

`plugin.catalog.get`, `plugin.list`, `plugin.logs.get`,
`plugin.directory.install`, `plugin.directory.inspect`,
`plugin.source.install`, `plugin.source.status`, `plugin.source.update`,
`plugin.source.update.preview`, `plugin.source.update.apply`,
`plugin.registry.list`, `plugin.registry.get`, `plugin.reload.request`,
`plugin.enable.request`, `plugin.disable.request`, `plugin.remove.request`,
`plugin.rpc.invoke`, `plugin.rpc.subscribe`.

Events: `plugin.rpc.event`, `plugin.rpc.closed`, `plugin.notification`.

### Hub

`hub.execution.agent.create`, `hub.execution.agent.validate`,
`hub.execution.control`, `hub.management.daemon.connect`,
`hub.management.daemon.get_status`, `hub.management.daemon.disconnect`,
`hub.management.daemon.permissions.update`.

Events: `hub.execution.agent.update`, `hub.execution.agent.stream`.

### Hosts

`hosts.list`, `hosts.add`, `hosts.update`, `hosts.remove`,
`hosts.route.open`, `hosts.route.frame.request`, `hosts.route.close.request`,
`hosts.link.open.request`, `hosts.link.ack.request`.

Events: `hosts.changed`, `hosts.route.frame`, `hosts.route.closed`.

### Browser automation

`browser.host.register`; `browser.automation.execute` flows **daemon → client** (request
outbound, response inbound). Commands: `click, close_tab, drag, evaluate, fill, forward, back,
hover, keypress, list_tabs, logs, navigate, new_tab, reload, resize, screenshot, scroll, select,
snapshot, type, upload, wait`.

### Voice and media

`voice_audio_chunk`, `audio_played`, `set_voice_mode`,
`dictation_stream_start|chunk|finish|cancel` → `dictation_stream_ack|finish_accepted|partial|final|error`,
`transcription_result`, `voice_input_state`, `speech.local_models.list|download|delete`.

### Subscriptions

`session.events.set_subscription`, `subscription.release`, `diff.subscribe`,
`diff.unsubscribe`.

### Legacy slash namespaces

`chat/create|list|inspect|delete|post|read|wait`,
`schedule/create|list|inspect|logs|pause|resume|delete|run-once|update`,
`loop/run|list|inspect|logs|stop` — each with a `/response` counterpart.

### Misc

`network.tunnel.create_ticket`, `create_paseo_worktree_request`,
`paseo_worktree_list_request`, `paseo_worktree_archive_request`,
`list_available_editors_request`, `open_in_editor_request`,
`open_project_request`, `directory_suggestions_request`,
`workspace_setup_status_request`, `ping`.

## 6. Events and subscriptions

Server-push events: `agent_update (upsert|remove)`, `agent_stream`, `agent_status`,
`agent_list`, `agent_deleted`, `agent_archived`, `agent_attention_required`,
`agent_permission_request`, `agent_permission_resolved`, `workspace_update`,
`project.update`, `providers_snapshot_update`, `terminals_changed`,
`terminal_stream_exit`, `terminal_attention_required`, `checkout_status_update`,
`checkout_diff_update`, `script_status_update`, `workspace_setup_progress`,
`fs.file.update`, `plugin.notification`, `assistant_chunk`, `activity_log`,
`artifact`, `status`, `pong`, `hosts.changed`, `plugin.rpc.event|closed`,
`hub.execution.agent.update|stream`, `agent.provider_subagents.update`,
`agent.background_work.update`, `provider.installation.update.progress|cleared`,
`usage.list_reports.update`, `daemon.update.progress`.

### `session.events.set_subscription`

```text
{ events: [...], notifications?, requestId }
```

Allowed `events` literals (19): `project.update`, `providers_snapshot_update`,
`agent_attention_required`, `agent_permission_request`, `agent_permission_resolved`,
`checkout_status_update`, `script_status_update`, `workspace_setup_progress`,
`agent.provider_subagents.update`, `agent.background_work.update`,
`terminal_attention_required`, `plugin.notification`, `status.server_info`,
`status.daemon_config_changed`, `status.plugin_catalog_changed`,
`status.plugin_settings_changed`, `activity_log`, `hub.execution.agent.update`,
`hub.execution.agent.stream`.

### Subscription semantics

- Every subscription delivers a snapshot carrying `subscriptionId`; subsequent messages carry
  the same id.
- `subscription.release.request{subscriptionId}` detaches.
- `agent.timeline.set_subscription{agentIds[], cursors?, requestId}` replaces the viewed-agent
  set.
- Directory subscriptions ride `fetch_agents_request.subscribe.subscriptionId`.
- `agent_update` carries `generation` / `seq` for directory sync.
- The client's `OwnedSubscriptions` routes by `payload.subscriptionId`, buffers ≤128 bootstrap
  updates, drops the snapshot and re-subscribes on overflow, re-issues on reconnect, and IDs
  change per connection.

## 7. Schema conventions

- Wire schemas are **pure**: no `.transform()`, `.catch()`, `.preprocess()`.
- `.passthrough()` where forward compatibility is required (`StatusMessageSchema`,
  `server_info`).
- `.default()` only on primitive leaves.
- The client's inbound hot path is **not** runtime Zod: a generated per-message validator
  dispatches from a tag-only envelope, and issue paths are prefixed with `"message"`.
- Codegen (`generate-validation-aot.mjs`) emits `ws-outbound.compile.ts`,
  `ws-outbound.aot.ts`, `ws-outbound-schema-metadata.ts` — all gitignored, regenerated on
  prebuild/pretypecheck/pretest/watch, with a per-function 1 MB cap enforced by a test.
- Generated validators keep unknown keys; the wire format is unchanged.

## 8. Capability gating

### server_info

```text
{ status: "server_info", protocolVersion?, serverId, hostname?, version?,
  machineKind?, sourceId?, permissions?, desktopManaged?,
  capabilities?: { voice: { dictation, voice: { enabled, reason } } },
  features?: { <flag>: boolean } }
```

**125 feature flags**, all optional:
`agentRequestReceipts, workspaceRequestReceipts, creationLifecycle, hubAgentRpc,
internalAgents, internalWorkspaces, backgroundWorkspaces, backgroundAgents,
providersSnapshot, connectedHosts, hostMultiplexing, usageSetting, usageSources,
providerInstallation, providersSnapshotCwd, directorySync, workspaceLabels,
terminalCollection, workspaceBaseBranch, checkoutWorktreeList, worktreeRefActions,
workspaceSetupRun, workspaceTerminals, checkoutForgeSetAutoMerge,
checkoutGithubSetAutoMerge, githubCheckDetails, forgeCheckDetails, forgeSearch,
daemonStatusRpc, tailscale, daemonConfigReload, speechSettings, relayConfig,
pushTokenRevocation, pushNotificationPreferences, plugins, pluginManagement, pluginLogs,
pluginGitManagement, pluginSourceInstallation, pluginSourceUpdates, pluginRegistry,
pluginThemes, pluginSettings, pluginTimelineItems, pluginSubscriptions, pluginNotifications,
skillManagement, idleRuntimeCleanupSetting, resumeOnStartupSetting,
metadataGenerationInstructions, terminal-restore-modes, terminal-input-mode-replay,
terminal-size-ownership, terminal-grapheme-widths, rewind, agentTimelinePromptIndex,
agentHistorySearch, checkoutRefresh, workspaceMultiplicity, projectRemove, projectAdd,
worktreeRestore, workspaceRecovery, workspaceArchiveUndo, workspaceFileEditing,
fileByteWrites, providerUsageList, agentDetach, agentThinkingUpdate, daemonDiagnostics,
daemonSelfUpdate, terminalsSurviveRestart, agentForkContext, agentForkContextCursor,
providerSubagents, agentBackgroundWork, agentBackgroundWorkStop, projectedSubagentTimeline,
wholeTurnTimeline, providerSubagentNesting, workspacePinning, workspaceMarkUnread,
hubRelationship, relayProtectedSecurity, projectGithubClone,
workspaceGithubRepositorySearch, projectCreateDirectory, projectList, projectSuggestions,
commitsList, commitBaseClassification, providerRemoval, hopliteProvider, fxProvider,
gooseProvider, hermesProvider, importSessionWorkspaceTarget, importSessionSearch,
forgeProviders, selectiveAgentTimeline, timelineFreshnessCheck, explicitEventSubscriptions,
ownedSubscriptions, providerOptionControls, entityMetadata, diffSubscription,
binaryChunkingV1, workspaceSetupObservation, workspaceSortTimes, canonicalSubmittedPrompts,
agentMessageProvenance, agentMessageBatching, agentActiveTurnBehaviors, agentTurnIdentity,
stableProjectIdentity, workspaceScriptManagement, projectCustomIcon, fsEntryOps,
fsEntryDuplicate, checkoutDiscardChanges, checkoutDiffAll, agentProfiles, agentConfigApply,
networkTunnel`.

### Client capabilities

Advertised in `hello.capabilities`, kebab/snake keys: `terminal_chunked_replay`,
`binary_chunking_v1`, `owned_subscriptions`, `explicit_event_subscriptions`,
`hello_rejection`, `browser_host`, `voice`, `pushNotifications`, …

### Gating rule

Detect once at the connection boundary; no fallback fan-out. Whole-feature gates only.
Established RPCs are never gated.

## 9. Versioning

- `WS_PROTOCOL_VERSION = 1`. A daemon rejects `hello.protocolVersion < 1` with
  `hello.rejected{reason:"incompatible_protocol"}` then closes `4003`. It negotiates
  `min(clientMax, daemonMax)` and reports `server_info.protocolVersion` when present.
- Independent versions: relay `"1"|"2"`, network tunnel `1`, plugin provider `1`, terminal
  worker (see `08-terminal.md`), OMP provider RPC (`negotiate_protocol v2`).
- Rules: new fields optional with defaults; never flip optional→required, remove, or narrow;
  stop writing, keep reading; tag every shim `COMPAT(name): added in vX, remove after DATE`.
- Naming: `domain.namespace.verb.request|response` — verb, not noun; dots, not slashes. Flat
  legacy names are frozen.

## 10. JSON semantics a Rust port must preserve

1. Envelope keys exactly `type` and `message`; `hello` keys in the documented order-independent
   set.
2. Request params at the top level, result under `payload`, `requestId` in **both**.
3. `null` is not absent. Many fields are nullable (`error: string|null`,
   `nextCursor: string|null`). Never emit `undefined` where the schema says `null`.
4. Discriminators: `type` for messages, `kind` for `agent_update` and attachments,
   `status` for status payloads, `code` for hub create errors.
5. Enum literals that differ between namespaces: `activeTurnBehavior` is
   `interrupt|steer|queue` on `send_agent_message_request` but `interrupt|steer` on the legacy
   `send_agent_message`.
6. Defaults that change output: `capture_terminal_request.stripAnsi` defaults `true`;
   `create_agent_request.labels` defaults `{}`.
7. Binary framing exactly as section 4, including plugin `0x22`'s u16 header length.
