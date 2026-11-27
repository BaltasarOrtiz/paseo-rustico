# 30 — Rust rewrite plan

Target: a Rust daemon plus a Rust native UI that together behave like Paseo, keeping the
existing wire protocol so any current Paseo client keeps working.

This document is the execution plan. It assumes the rest of `guidelines/` as the
specification of what must be reproduced.

## 1. Design decisions

**D1 — The protocol is the contract.** The Rust daemon must speak the same WebSocket
protocol as `packages/protocol`. That single choice buys three things:

- the existing Expo app (iOS/Android) keeps working against the new daemon;
- the existing CLI and any third-party client keep working;
- parity becomes measurable mechanically instead of by eyeballing the UI.

**D2 — Providers are driven as subprocesses, not as SDK ports.** Every Paseo provider is a
typed wrapper over a CLI or local server that already ships on the user's machine. The
TypeScript SDKs are not available in Rust, and re-implementing them is what would make this
project fail. The Rust adapters speak the CLI protocols directly:

| Provider | External process | Protocol |
| --- | --- | --- |
| Claude Code | `claude` | `--print --output-format stream-json --input-format stream-json` |
| Codex | `codex app-server` | JSON-RPC over stdio |
| OpenCode | `opencode serve` | HTTP + SSE |
| Pi | `pi` local RPC | JSON-RPC over stdio |
| Copilot / Cursor / generic | ACP agent binary | ACP JSON-RPC over stdio |
| OMP | provider CLI | provider protocol |

**D3 — One process tree, no Node.** Daemon, terminal worker, MCP bridge, and CLI are Rust
binaries. The terminal worker stays a separate process for the same reason as today: PTYs
must survive daemon restarts.

**D4 — The UI is Rune.** `rune` (github.com/anomalyco/rune) replaces React Native + Expo for
desktop, web, iPad and (subject to Android support landing) phones. See
`31-rune-ui-plan.md`.

**D5 — Storage stays file-based JSON.** `$PASEO_HOME` layout, atomic writes, and journals are
reproduced exactly so a user can switch daemons in either direction without a migration tool.

## 2. Workspace layout

```text
Cargo.toml                     workspace, shared lints, [workspace.dependencies]
rust-toolchain.toml            pinned toolchain
crates/
  paseo-proto/                 wire types, RPC catalog, binary frames, TS codegen
  paseo-model/                 domain: agent lifecycle, timeline, workspace, project
  paseo-store/                 PASEO_HOME, atomic JSON, journals, locks, migrations
  paseo-daemon/                axum + ws, sessions, dispatch, ownership, backpressure
  paseo-agents/                AgentManager, timeline engine, permission broker
  paseo-providers/             provider trait + one module per provider
  paseo-pty/                   terminal worker: PTY, vt grid, snapshot, activity
  paseo-git/                   observers, worktrees, diff, forge clients
  paseo-fs/                    file explorer, watcher, upload/download
  paseo-mcp/                   MCP server adapter over the tool catalog
  paseo-relay/                 Noise NK E2EE relay transport
  paseo-hub/                   hub client
  paseo-speech/                VAD + ASR, dictation streaming
  paseo-plugins/               plugin host, manifest, RPC
  paseo-schedule/              cron scheduler
  paseo-cli/                   clap CLI, daemon supervision
  paseo-ui/                    Rune app (native + web + headless)
  paseo-ui-kit/                app components and design tokens on rune-kit
  paseo-compat-tests/          differential harness against the Node daemon
xtask/                         build, dev, release, codegen
```

Dependency direction is a DAG and is enforced by a workspace-level architecture test:
`proto -> model -> store -> {agents, git, fs} -> daemon -> cli`, with `ui` depending only on
`proto` (never on `daemon`). `ui` talks to the daemon over the socket, exactly like the
mobile app today.

## 3. Crate responsibilities

### paseo-proto

- `serde` structs mirroring every wire message; field names and optionality are copied from
  the Zod schemas verbatim, including enum string literals.
- A declarative RPC catalog (`rpc!` macro) that generates request/response pairs, the
  dispatch table, and the TypeScript type emitter in one place, so the "protocol stays
  append-only" rule is enforceable by a test rather than by discipline.
- Binary frames: `TerminalStreamFrame` opcodes 0x01–0x04, file-transfer begin/chunk/end,
  implemented as zero-copy byte slices.
- A snapshot test that stores the current catalog beside the Node catalog and fails if a name
  or field disappears.

### paseo-store

- `PaseoHome` rooted at `$PASEO_HOME` (default `~/.paseo`).
- Atomic write = write temp in the same directory, fsync, rename; the same guarantee the Node
  daemon gives.
- Journaled commits where the Node version journals (workspace label catalog + assignment).
- File lock for the single-instance supervisor identity, and a `paseo.pid` record carrying
  `{pid, startedAt, endpoint, desktopManaged}`.

### paseo-daemon

- `axum` HTTP + `tokio-tungstenite` upgrade on the same listener.
- Handshake: `hello` in, one `status.server_info` out, capability negotiation per socket.
- Per-socket session object owning capabilities, subscriptions, and operation provenance —
  a logical session may have several sockets, exactly like today.
- 8 MiB outbound high-water mark enforced per physical socket; 60 s default RPC timeout;
  10 s liveness ping with two misses tearing the socket down; foreground recovery cycle.
- Dispatch: catalog-driven, typed handlers, `rpc_error` mapping.

### paseo-agents

- `ManagedAgent` as a Rust enum over lifecycle tags with compile-time-exhaustive transitions.
- Timeline: append-only sequence with epochs, 200-item default page, in-place enrichment only
  for the accepted-prompt provider message id.
- Permission broker: provider request → `agent_permission_request` → decision → provider.

### paseo-providers

`trait AgentProvider` with `create`, `resume`, `send`, `stop`, `stream`, `capabilities`,
`modes`, `models`, `normalize`. One module per provider. Each module documents the argv it
builds, the stream schema it parses, and its resume handle.

### paseo-pty

- Worker process over a Unix socket / named pipe, with the record framing and shared secret
  the current worker uses.
- PTY via `portable-pty`; grid via `alacritty_terminal` for snapshots and search, with the
  same snapshot semantics (serialized screen state, not raw scrollback).
- Last-interacting-client-wins resize ownership.
- Shell integration scripts are ported from `packages/server/src/terminal/shell-integration`
  and installed the same way.

### paseo-ui

See `31-rune-ui-plan.md`.

## 4. Phases

Each phase ends with a demonstrable outcome against a real client, not with a compile.

### P0 — Foundations (1–2 weeks)

`Cargo.toml`, CI, `paseo-proto` generated from the Node catalog, `paseo-store` with
`PASEO_HOME`, config loader, logging via `tracing` + rotating file appender.

Exit: `paseo config show` prints the same effective config as the Node CLI for the same home.

### P1 — Daemon handshake and directory surface (2–3 weeks)

HTTP + WS listener, `hello`/`server_info`, auth and pairing, project/workspace registries,
`project.list`, `fetch_workspaces`, `fetch_agents`, directory sequences and tombstones.

Exit: the real Expo app connects, lists projects and workspaces, and stays connected across a
10-minute idle window.

### P2 — Terminal (2–3 weeks)

Worker process, PTY, binary frames, snapshot, resize ownership, activity tracking, shell
integration.

Exit: the real app opens a terminal, runs `vim`, resizes, and reattaches after a daemon
restart with the session alive.

### P3 — One agent end to end (3–4 weeks)

Claude provider, AgentManager, timeline, streaming, permission prompts, resume.

Exit: create an agent from the app, watch it stream, approve a tool call, reopen the app and
resume the conversation.

### P4 — Provider parity (4–6 weeks)

Codex, OpenCode, Pi, ACP, OMP; model catalogs; modes; token/cost accounting.

Exit: parity matrix green for the four providers that ship today.

### P5 — Git and files (3–4 weeks)

Checkout status/diff, worktrees, forge clients, file explorer, watchers, upload/download.

Exit: diff pane matches the Node output for the same repository state.

### P6 — Tools, MCP, permissions (2–3 weeks)

Tool catalog, MCP stdio bridge, native tool injection, permission rules and persistence.

Exit: an agent calls a Paseo tool through MCP and through native tool injection.

### P7 — Network surfaces (3–4 weeks)

Relay (Noise NK), hub, connected hosts, proxy handling, push tokens.

Exit: pair through the relay from the app and drive an agent remotely.

### P8 — UI (8–16 weeks, parallel from P1)

Rune shell, routing equivalent, timeline, composer, terminal, panes, settings.

Exit: see `31-rune-ui-plan.md`.

### P9 — Speech, plugins, schedules (4–6 weeks)

Local VAD/ASR, dictation streaming, plugin host, cron scheduler.

## 5. Parity strategy

The original skill's "A/B differential parity over N seeds within epsilon" does not apply to
an event-driven daemon, so it is replaced by three mechanical checks, all run in CI:

1. **Catalog diff.** The Rust RPC catalog and the TypeScript catalog are emitted to the same
   normal form (name, direction, field name, type, optionality) and compared. Any removal or
   narrowing fails the build.
2. **Golden transcripts.** Real sessions are recorded from the Node daemon as
   `(client frame, server frames)` sequences. The Rust daemon replays the client frames and
   its output is compared after normalizing volatile fields (ids, timestamps, paths, pids).
3. **Projection fixtures.** For provider output, raw provider events are stored as fixtures and
   both implementations must produce byte-identical normalized timeline items. This is the
   closest honest analogue to a numeric golden master.

Coverage targets are behavioural: every RPC has at least one conformance test, every provider
has a fixture set covering stream, tool call, permission, error, and resume.

## 6. Risks and mitigations

| Risk | Impact | Mitigation |
| --- | --- | --- |
| Provider CLIs are documented only by their TypeScript SDKs | High | Read the SDK source as the spec, pin versions, keep a compatibility fixture per version |
| Wire protocol drifts upstream | Medium | Catalog diff in CI; the protocol is append-only by contract |
| Terminal parity (xterm vs alacritty grid) | High | Golden snapshot fixtures rendered from the Node worker |
| Rune is pre-release | High | Pin a `dev` rev, vendor the patches, keep `paseo-ui` out of `default-members` |
| Rune Android is stage 0 | High | Phone support stays on the existing Expo app until Rune Android lands |
| Two implementations to keep in sync during migration | Medium | The Node daemon remains runnable from git history; parity harness compares them |

## 7. Definition of done for the rewrite

- A user can point the existing Paseo mobile app at the Rust daemon and complete every
  workflow in `guidelines/18-app-feature-surfaces.md`.
- `catalog diff`, `golden transcripts`, and `projection fixtures` are green.
- `cargo clippy --workspace --all-targets` is warning-free; every crate has `#![forbid(unsafe_code)]`
  except the two FFI-free exceptions that must justify themselves in-file.
- The Rune app passes a headless smoke suite: it renders each primary screen to PNG, dumps the
  element tree, and diffs against a committed baseline.
- `$PASEO_HOME` is byte-compatible in both directions.
