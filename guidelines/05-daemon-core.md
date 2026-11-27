# 05 — Daemon core

`packages/server» is the daemon: 554 101 LOC, 1 399 files. This document covers the process
model, the HTTP/WS server, dispatch, persistence roots, security and async architecture.

## 1. Process model

```text
paseo daemon start
  └─ supervisor (scripts/supervisor.ts)
       ├─ acquires PID lock
       ├─ forks worker
       ├─ owns rotation of daemon.log
       └─ IPC: paseo:ready | paseo:shutdown | paseo:restart
              paseo:graceful-shutdown | paseo:supervisor-heartbeat
       └─ worker (daemon-worker.ts)
```

- The supervisor forks the worker and owns log rotation. It force-kills after a 10 s grace.
- The worker exits on its own if the supervisor heartbeat is older than **3 500 ms**, if the
  IPC channel disconnects, or if its parent pid changes. This prevents orphaned daemons.
- Worker CLI overrides: `--relay», `--no-relay», `--relay-use-tls», `--no-mcp»,
  `--no-inject-mcp», `--web-ui», `--no-web-ui».
- `daemon-instance.ts» is the programming API over this (start/stop/status) used by the CLI and
  the desktop app; it also reaps terminal workers.

### PID lock

`pid-lock.ts» holds `{ pid, hostname, uid, bootId, listen, startedAt, desktopManaged,
heartbeatAt }». The heartbeat is an mtime touched every **1 s**. Identity is checked against
hostname + uid + boot id, so a stale lock from a previous boot is not reclaimed. The
`--reclaim-stale-pid-lock» flag was removed.

A stale heartbeat never permits reclaiming a live lock. Metadata is not cryptographic
listener ownership: edited endpoints, copied identities, pid reuse and address-takeover races
stay outside the guarantee.

### Listen targets

`ListenTarget = tcp | socket | pipe»:
- `tcp://host:port»
- `unix:///path» (socket)
- a Windows named pipe path, or `pipe://name»

Default is `127.0.0.1:6767», port overridable through `PASEO_PORT».

## 2. HTTP middleware order

Order matters — the auth boundary sits between the pre-auth endpoints and everything else.

| Order | Stage |
| --- | --- |
| 1 | service proxy middleware |
| 2 | Host allowlist / DNS-rebinding guard → `403 Invalid Host header» |
| 3 | CORS allowlist (`paseo://app», localhost variants) |
| 4 | `POST /api/terminal-activity» — token-gated, deliberately **before** daemon auth |
| 5 | web UI mount |
| 6 | bearer auth middleware (password / local credential) |
| 7 | `express.json()», `/public» static |
| 8 | `/api/health», `/api/status», `/api/files/download?token=» |
| 9 | `/mcp/agents» GET + POST |

`/api/health», `/api/files/download» and `/mcp/agents» bypass the bearer middleware on purpose:
the first two are token- or nothing-gated and used before a session exists; MCP uses its own
capability token.

## 3. WebSocket server

`websocket-server.ts» is 141 KB, one class (`VoiceAssistantWebSocketServer»). Constants:

| Constant | Value |
| --- | --- |
| `DIRECT_WEBSOCKET_FRAME_BYTES» | 512 KiB |
| `SLOW_REQUEST_THRESHOLD_MS» | 500 |
| `EXTERNAL_SESSION_DISCONNECT_GRACE_MS» | 90 000 |
| `HELLO_TIMEOUT_MS» | 15 000 |
| `WS_PROTOCOL_VERSION» | 1 |

- Upgrade auth reads a bearer token from the HTTP header first, falling back to a
  `sec-websocket-protocol» token for browsers that cannot set headers.
- `handleHello» validates protocol version; a lower version gets
  `hello.rejected{incompatible_protocol}» then close `4003».
- Origin checks: `isDaemonOriginAllowed» and `isWebSocketSameOrigin».
- Physical sockets are distinguished from logical sessions: one session may own several
  sockets, and capabilities resolve against the **physical** socket that is speaking.
- Relay hardening lives in `server/websocket/{secure-relay-ingress,encrypted-relay-socket,
  physical-socket,runtime-metrics}.ts»; `relayRequireProtectedSecurity» admits only
  replay-protected clients.

## 4. Dispatch

`session.ts» is 373 KB and is the RPC switchboard.

```text
handleMessage → handleRequest
  → permission gate (operation-permissions)
  → dispatchInboundMessage
      → 101 top-level case labels
          → ~30 dispatch*Message groups
  → error mapping: permission_denied | access_denied | handler_error
```

Dispatch groups, in source order:

`dispatchSubscriptionMessage», `dispatchAgentObservationMessage»,
`dispatchHostServiceMessage», `dispatchWorkspaceLifecycleMessage»,
`dispatchMetadataMessage», `dispatchOrchestrationSkillsMessage», `dispatchPluginMessage»,
`dispatchPluginRpcMessage», `dispatchPluginRegistryMessage»,
`dispatchPluginDirectoryMessage», `dispatchVoiceAndControlMessage»,
`dispatchAgentRewindMessage», `dispatchAgentRelationshipMessage»,
`dispatchAgentTimelineMessage», `dispatchHubExecutionMessage», `dispatchCreationMessage»,
`dispatchAgentLifecycleMessage», `dispatchConfigMessage», `dispatchDaemonMessage»,
`dispatchCheckoutMessage», `dispatchWorkspaceAndProjectMessage»,
`dispatchWorkspaceSetupMessage», `dispatchWorkspaceLabelMessage»,
`dispatchWorkspaceFileMessage», `dispatchWorkspaceStateMessage»,
`dispatchProviderMessage», `dispatchTerminalMessage», `dispatchScheduleMessage»,
`dispatchMiscMessage».

**RPC names are never authority.** Authorization classifies the operation; the message type is
not the security boundary.

## 5. Domain directories

| Directory | Responsibility |
| --- | --- |
| `agent/» | manager, storage, timelines, providers, MCP tools |
| `session/» | session controllers plus `daemon/diagnostics» |
| `authorization/» | `INBOUND»/`OUTBOUND» operation → permission maps |
| `hub/» | remote-host relationship and execution control |
| `connected-hosts/» | host directory, links, flow control |
| `network-tunnel/» | outbound tunnel tickets and stream multiplexing |
| `plugins/» | plugin runtime, compiler, hooks, transport |
| `speech/» | local (sherpa-onnx) and OpenAI speech |
| `dictation/» | dictation streams |
| `schedule/» | cron schedules |
| `diff/», `checkout/», `worktree/» | git surfaces |
| `file-{download,upload,explorer,observer}/» | file IO and watching |
| `push/» | push notification service and token store |
| `message-receipts/» | idempotent message delivery |
| `pagination/» | base64url cursors and sortable pager |
| `managed-processes/» | spawned-process registry and reaping |
| `directory-sync/», `workspace-labels/», `orchestration-skills/», `auto-archive-on-merge/» | cross-cutting services |
| `migrations/» | one-shot migrations |
| `network/» | undici proxy dispatcher |

## 6. Async architecture

| Pattern | Where | Value |
| --- | --- | --- |
| Serial mutation queues | `registryMutationQueue», `projectUpdateQueue» | one writer per registry |
| Per-agent serialized prompt queue | `session.ts» | `interrupt» vs `queue» behaviour |
| Output coalescing | terminal | 5 ms flush delay |
| Metrics flush | WS runtime metrics | 30 000 ms |
| Hello timeout | WS | 15 s |
| Slow-request log threshold | WS | 500 ms |
| External session grace | WS | 90 s |
| Terminal request timeout | worker | 10 s |
| Drained worker exit | worker | 10 s |
| Supervisor force-kill | supervisor | 10 s |
| Atomic rename retry | storage | 10→100 ms doubling, 1 s budget |
| Idempotency | `message-receipts» | sha fingerprint, disk-backed, `pending»→`completed» |
| Cursor paging | `pagination» | base64url cursor + sortable pager |

Older documentation claims an 8 MiB per-socket high-water mark. The code uses a 512 KiB
direct frame size and per-socket close on sustained overflow; when the two disagree, the code
is authoritative.

## 7. Observability

- `logger.ts» builds a pino root logger: `daemon.log», console `info»/`json» by default,
  redacting `authorization» and `sec-websocket-protocol» headers, with a child binding for
  `daemonVersion». `pino-pretty» for humans, raw destination for JSON.
- Rotation via `rotating-file-stream» plus the supervisor's own rotated log.
- WS runtime metrics, slow-request logs, and connection log fields (`toConnectionLogFields»).
- `session/daemon/diagnostics» reads `daemon.log» back for the `diagnostics» RPC.
- Terminal metrics per session; activity state from the activity tracker.
- No Prometheus or OpenTelemetry exporter exists. Observability is logs plus in-process
  metrics snapshots surfaced over RPC.

## 8. Environment surface

`PASEO_HOME», `PASEO_NODE_ENV», `PASEO_DESKTOP_MANAGED», `PASEO_SUPERVISED», `PASEO_LISTEN»,
`PASEO_PORT», `PASEO_HOSTNAMES», `PASEO_ALLOWED_HOSTS», `PASEO_CORS_ORIGINS»,
`PASEO_TRUSTED_PROXIES», `PASEO_PASSWORD», `PASEO_RELAY_ENABLED», `PASEO_RELAY_ENDPOINT»,
`PASEO_RELAY_PUBLIC_ENDPOINT», `PASEO_RELAY_USE_TLS», `PASEO_RELAY_PUBLIC_USE_TLS»,
`PASEO_SERVICE_PROXY_ENABLED», `PASEO_SERVICE_PROXY_LISTEN»,
`PASEO_SERVICE_PROXY_PUBLIC_BASE_URL», `PASEO_WEB_UI_ENABLED», `PASEO_WEB_UI_DIST_DIR»,
`PASEO_LOG_LEVEL», `PASEO_LOG_FORMAT», `PASEO_LOG_CONSOLE_LEVEL», `PASEO_LOG_FILE_LEVEL»,
`PASEO_LOG_FILE_PATH», `PASEO_LOG_FILE_ROTATE_SIZE», `PASEO_LOG_FILE_ROTATE_COUNT»,
`PASEO_LOCAL_MODELS_DIR», `PASEO_GIT_MAX_PROCESSES_PER_SECOND»,
`PASEO_GIT_MAX_PROCESS_CONCURRENCY», `PASEO_GIT_CONCURRENCY», `PASEO_APP_BASE_URL»,
`PASEO_PLUGIN_REGISTRY», `MCP_DEBUG».

## 9. Invariants

1. The worker never outlives a dead supervisor.
2. Auth middleware ordering is a security boundary, not a style choice.
3. One writer per registry, always through the queue.
4. Capabilities belong to the physical socket.
5. A slow socket is closed; it never throttles other sockets of the same session.
6. Idempotency keys are disk-backed so a restart does not replay a side effect.
7. The daemon never manages provider credentials.
