# 01 — System overview

Paseo is a local-first client-server system for monitoring and controlling AI coding agents
running on your own machine. The daemon runs on the developer machine, owns the agent
processes, and streams their output over a WebSocket. Clients are the mobile app, the desktop
app, the CLI, and plugins.

Nothing about the user's code leaves the machine. Remote access is an opaque encrypted relay
in front of the daemon, never a hosted copy of the workspace.

## 1. Topology

```text
            ┌──────────────┐   ┌──────────┐   ┌───────────────┐
            │ Mobile app   │   │   CLI    │   │ Desktop app   │
            │ Expo (RN)    │   │ Commander│   │ Electron      │
            └──────┬───────┘   └────┬─────┘   └───────┬───────┘
                   │                │                 │
                   │  WebSocket     │  WebSocket      │ managed subprocess
                   │  direct/relay  │  direct         │ + WebSocket
                   └────────┬───────┴─────────────────┘
                            │
                     ┌──────▼───────┐
                     │    Daemon    │  Node.js, 127.0.0.1:6767
                     │  (server)    │
                     └──────┬───────┘
        ┌───────────┬───────┼────────────┬──────────────┬─────────────┐
   ┌────▼────┐ ┌────▼───┐ ┌─▼────────┐ ┌─▼─────────┐ ┌──▼──────┐ ┌────▼────┐
   │ Claude  │ │ Codex  │ │ Copilot  │ │ OpenCode  │ │   Pi    │ │   OMP   │
   │ CLI/ACP │ │app-srv │ │  (ACP)   │ │  server   │ │  RPC    │ │  CLI    │
   └─────────┘ └────────┘ └──────────┘ └───────────┘ └─────────┘ └─────────┘

                     ┌──────────────────┐
                     │ Terminal worker  │  detached, survives daemon restarts
                     │  PTYs + grids    │
                     └──────────────────┘
```

## 2. Processes

| Process | Lifetime | Owns |
| --- | --- | --- |
| Supervisor | Until stopped | Lock, `paseo.pid`, respawns the worker, publishes the bound endpoint |
| Daemon worker | Supervisor lifetime | HTTP/WS server, agent manager, storage, relay, hub, scheduler |
| Terminal worker | Beyond daemon restarts | PTYs and terminal grids, so a restart does not kill running shells |
| Agent subprocesses | Agent lifetime | One per agent session, spawned by a provider adapter |
| MCP bridge | Per agent | stdio ↔ daemon socket bridge for tools |
| Plugin hosts | Per plugin | Isolated plugin processes |

The supervisor exists so that a crash or a package upgrade restarts the worker without
orphaning terminals, and so the CLI can discover a live endpoint through a single record
rather than by probing a port.

## 3. Deployment models

1. **Local daemon** (default): `paseo daemon start` on `127.0.0.1:6767`, home `~/.paseo`.
2. **Managed desktop**: Electron launches and supervises its own daemon, marked
   `desktopManaged: true` in `paseo.pid`, replaced on app update or version mismatch.
3. **Remote + relay**: daemon behind a firewall, outbound connection to a relay that routes
   end-to-end-encrypted bytes and cannot read them.
4. **Docker**: daemon plus bundled web UI in a container with volumes for the home and the
   projects.
5. **Hub**: an optional daemon-outbound relationship, separate from the relay, for
   hosted orchestration.

## 4. Core concepts

The glossary is authoritative; these are the load-bearing ones.

| Concept | Meaning |
| --- | --- |
| Project | A directory registered with the daemon. Identity is daemon-global. |
| Workspace | A working context inside a project. Two workspaces may share one `cwd`. `workspaceId` is opaque and must never be parsed back into a path. |
| Checkout | A git working tree associated with a workspace (local checkout, worktree, or branch). |
| Agent | One provider session. Has a lifecycle state, a timeline, a mode, and a model. |
| Tab | A visible agent in the workspace UI. Archived agents are not tabs. |
| Subagent | An agent spawned by another agent; tracked as lineage, not as a top-level tab. |
| Timeline | The append-only, sequenced event log for one agent. |
| Turn | One prompt-to-stop cycle inside an agent, with a daemon-owned `turnId`. |
| Session | A client connection (logical), possibly several physical sockets. |
| Terminal slot | A PTY identifier scoped to a session/workspace. |

## 5. Invariants that must never be broken

1. **Local-first.** No workspace content is uploaded; the relay is zero-knowledge.
2. **The protocol is append-only.** Old client ↔ new daemon and new client ↔ old daemon must
   both parse. New fields optional, never narrow, never remove, never require.
3. **Features gate, protocols do not.** A capability is negotiated once via
   `server_info.features.*`; code paths do not defensively degrade per message.
4. **The daemon owns identity.** Creation, ids, sequence numbers, and timestamps are
   daemon-owned; clients never invent them.
5. **Timeline correctness is not the stream's job.** Live events are for latency;
   `fetch_agent_timeline_request` is authoritative and catch-up is paged to completion.
6. **Terminals outlive the daemon.** PTYs live in the worker, never in the daemon process.
7. **Capabilities belong to the physical socket.** `session.supports(...)` resolves against
   the requesting or observing socket, never a sibling.
8. **Every physical send path has an 8 MiB high-water mark.** A socket that would cross it is
   terminated alone, without disturbing other sockets of the same logical session.
9. **Directory-backed state is keyed by `(serverId, cwd)`; workspace-owned state by
   `workspaceId`.** Mixing them either diverges same-`cwd` windows or leaks drafts between
   workspaces.
10. **Agents handle their own authentication.** Paseo never manages provider API keys.

## 6. What the product promises

- Watch an agent work from a phone, in real time, with the same fidelity as the terminal.
- Take over from anywhere: send a prompt, approve a tool call, stop a run, switch modes.
- Keep every client in sync across reconnects, offline periods, and multiple hosts.
- Never lose a run because the daemon restarted.
- Keep the user in control: permissions are explicit, and destructive actions are confirmed.

## 7. Scale of the system

Measured on the fork at `b15ac514d` (2026-11-27):

| Package | TS/TSX/JS files | LOC |
| --- | ---: | ---: |
| `packages/app` | 3 204 | 567 595 |
| `packages/server` | 1 399 | 554 101 |
| `packages/desktop` | 207 | 39 941 |
| `packages/cli` | 260 | 32 349 |
| `packages/protocol` | 158 | 30 725 |
| `packages/client` | 47 | 27 315 |
| `packages/website` | 233 | 22 992 |
| `packages/react-native-enriched-markdown` | 149 | 19 913 |
| `packages/plugin` | 56 | 17 314 |
| `packages/relay` | 25 | 5 195 |
| `packages/highlight` | 36 | 4 287 |
| `packages/expo-two-way-audio` | 16 | 1 228 |
| **Total** | **~6 033** | **~1 355 000** |

Plus 2 124 test files, 304 Kotlin files, 149 Swift files, 89 Objective-C/M/M++ files, and
71 documentation files under `docs/`.

Upstream moves fast: 711 commits in the 30 days before the fork point.
