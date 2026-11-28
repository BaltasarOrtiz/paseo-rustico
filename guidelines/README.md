# Guidelines — Paseo harness, complete architecture

This folder is the specification of the Paseo system as it exists in this repository at fork
point `b15ac514d` (v0.18.1), plus the plan for the Rust replacement.

It exists because the TypeScript tree is being replaced. Once the rewrite starts, this folder
is the only surviving description of what the old system did and why. Read it before writing
any replacement code.

## Reading order

Part I — what the system is:

| Doc | Subject |
| --- | --- |
| [01 — System overview](01-system-overview.md) | Topology, processes, deployment models, concepts, invariants, scale |
| [02 — Repository map](02-repository-map.md) | Packages, LOC, dependency direction, where to look |

Part II — the wire and the daemon:

| Doc | Subject |
| --- | --- |
| [03 — Wire protocol](03-wire-protocol.md) | Handshake, envelopes, RPC catalog, events, subscriptions, binary frames, limits |
| [04 — Client SDK and transport](04-client-sdk-and-transport.md) | `PaseoApi`, `PaseoClient`, reconnection, creation ownership |
| [05 — Daemon core](05-daemon-core.md) | Process tree, bootstrap, HTTP/WS, dispatch, sessions, background work, observability |
| [06 — Agents, providers and timeline](06-agents-providers-timeline.md) | Provider contract, each adapter, lifecycle, normalization, permissions, sequencing |
| [07 — Workspaces, projects and git](07-workspaces-projects-git.md) | Registries, checkouts, worktrees, observers, diff, forge providers |
| [08 — Terminal](08-terminal.md) | Worker protocol, PTY, grid, snapshots, resize ownership, activity, shell integration |
| [09 — Storage and data model](09-storage-and-data-model.md) | `$PASEO_HOME`, atomic writes, journals, schemas, replica rows |
| [10 — Configuration](10-configuration.md) | Config schema, env vars, precedence, profiles, custom providers |
| [11 — Permissions, security and relay crypto](11-permissions-security.md) | Principals, pairing, scopes, secrets, Noise NK, threat model |
| [12 — MCP, tools and agent tools](12-mcp-tools.md) | Tool catalog, MCP adapter, native tool injection |
| [13 — Plugins](13-plugins.md) | SDK surface, contributions, manifest, lifecycle, builtins |
| [14 — Skills and orchestration](14-skills-and-orchestration.md) | Bundled catalog, discovery, host selection |
| [15 — Network surfaces](15-network-surfaces.md) | Relay transport, hub, connected hosts, tunnels, proxies, push |

Part III — the clients:

| Doc | Subject |
| --- | --- |
| [16 — CLI](16-cli.md) | Full command tree, output contracts, daemon supervision |
| [17 — App UI architecture](17-app-ui-architecture.md) | Routing, state owners, data layer, design system, motion, keyboard |
| [18 — App feature surfaces](18-app-feature-surfaces.md) | Chat, composer, timeline, terminal, files, diffs, panels, settings |
| [19 — Desktop and native modules](19-desktop-and-native-modules.md) | Electron shell, in-app browser, Expo native modules |

Part IV — the process:

| Doc | Subject |
| --- | --- |
| [20 — Build, release, CI and conventions](20-build-release-ci.md) | Scripts graph, packaging, stores, Nix, Docker, lint/format/test rules |
| [21 — Testing, QA and observability](21-testing-qa-observability.md) | Test organization, e2e harness, perf budgets, logging, metrics |

Part V — the replacement:

| Doc | Subject |
| --- | --- |
| [30 — Rust rewrite plan](30-rust-rewrite-plan.md) | Crates, phases, design decisions, risks, definition of done |
| [31 — Native UI plan (Rune)](31-rune-ui-plan.md) | Framework choice, platform matrix, token mapping, terminal, headless QA |
| [32 — Parity harness and migration sequence](32-parity-harness.md) | How equivalence is proven mechanically, and in what order the tree is replaced |
| [33 — Client parity findings](33-client-parity-findings.md) | First real-client run: frames, unsupported types, shape divergences, feature gates |
| [34 — Client parity implementation plan](34-client-parity-implementation-plan.md) | Ordered tasks, wire shapes, tests and commit plan for the main-screen milestone |

## Rules for using these documents

1. **They describe behaviour, not files.** File paths are evidence, not the contract. When the
   Rust implementation diverges, the divergence must be recorded here.
2. **Wire facts are literal.** Enum strings, JSON field names, defaults, and optionality are
   copied exactly. Never "clean them up".
3. **Anything labelled *invariant* is a bug if violated.** Each doc ends with its own
   invariants and failure modes.
4. **Update in place.** When a fact changes, rewrite the sentence that owns it. Do not append.
