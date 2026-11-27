# 02 — Repository map

An npm workspace monorepo. Every package is TypeScript, compiled with `tsgo`/`tsc`, bundled
where needed with esbuild, tested with Vitest, formatted with oxfmt, linted with oxlint.

## 1. Workspace membership

From the root `package.json` `workspaces` array:

```text
plugins/
packages/expo-two-way-audio
packages/react-native-enriched-markdown
packages/highlight
packages/plugin
packages/protocol
packages/client
packages/server
packages/app
packages/relay
packages/website
packages/desktop
packages/cli
```

## 2. Dependency direction

```text
protocol  → (nothing in the repo)
   ↑
client    → protocol
   ↑
server    → protocol, client, relay, plugin, highlight
   ↑
cli       → client, server (subpaths: daemon-control, configuration, process)
desktop   → client, server (subpaths only)
app       → protocol, client, plugin, highlight
relay     → protocol
website   → (independent)
```

Two rules make this work and must survive any port:

- **The server's root export is heavy.** Desktop and the CLI import only subpaths
  (`@getpaseo/server/daemon-control`, `/configuration`, `/process`, `/auth`, `/pairing`,
  `/agent-activity`, `/agent-response`) so a supervising process does not retain the daemon's
  runtime and wire schemas. Export tests guard the dependency trees with tree-shaking
  disabled.
- **Shared config schemas live in protocol leaf modules**, and `messages` re-exports them.

## 3. Package inventory

### packages/protocol — wire schemas (30 725 LOC, 158 files)

Source of truth for WebSocket messages, binary frame codecs, endpoint parsing, timeline
types, provider config schemas. Depends on nothing in the repo.

### packages/client — daemon client SDK (27 315 LOC, 47 files)

Low-level daemon WebSocket driver plus the `PaseoClient` facade. `PaseoApi` is the
capability-only boundary (workspaces, agents, terminals, providers, config); `PaseoClient`
adds connection lifecycle. `creation/` owns capability selection and legacy orchestration.

### packages/server — the daemon (554 101 LOC, 1 399 files)

```text
src/server/
  agent/            95 554 LOC, 272 files — manager, timeline, tools, providers, MCP
  session/           9 348 LOC,  29 files
  plugins/           8 764 LOC,  36 files
  terminal/          8 580 LOC,  38 files (worker protocol lives here)
  speech/            5 533 LOC,  31 files
  hub/               3 090 LOC,   8 files
  schedule/          1 527 LOC,   3 files
  diff/              1 795 LOC,  10 files
  file-observer/     1 744 LOC,   8 files
  orchestration-skills/ 1 372 LOC, 7 files
  connected-hosts/   1 126 LOC,   4 files
  network-tunnel/    1 131 LOC,   4 files
  file-explorer/     1 025 LOC,   2 files
  browser-tools/     1 564 LOC,   4 files
  websocket/           603 LOC,   4 files
  dictation/           754 LOC,   1 file
  ... plus bootstrap.ts, websocket-server.ts, session.ts, relay-transport.ts,
      daemon-instance.ts, config.ts, auth.ts, pairing-offer.ts
src/services/       12 028 LOC,  17 files
src/utils/          11 979 LOC,  29 files
src/terminal/        8 580 LOC,  38 files
src/executable-resolution/ 315 LOC, 3 files
src/tasks/, src/test-utils/
```

Entry: `scripts/supervisor-entrypoint.js` (supervisor) → `dev-runner.ts` (dev) or the built
worker. Bins: `supervisor-entrypoint`, terminal worker, MCP stdio bridge, OpenCode bridge
plugin.

### packages/app — mobile + web client (567 595 LOC, 3 204 files)

```text
src/
  screens/      110 files, 28 897 LOC
  components/   400 files, 63 032 LOC
  composer/      78 files, 15 611 LOC
  git/          114 files, 19 727 LOC
  plugins/      110 files, 11 033 LOC
  hooks/         91 files, 10 908 LOC
  stores/        31 files, 10 814 LOC
  desktop/       56 files,  9 880 LOC
  agent-stream/  54 files,  9 547 LOC
  runtime/       30 files,  7 809 LOC
  utils/        111 files,  7 441 LOC
  agent-profiles/22 files,  5 584 LOC
  panels/        35 files,  4 882 LOC
  keyboard/      51 files,  4 809 LOC
  terminal/      33 files,  4 853 LOC
  command-center/20 files,  4 538 LOC
  file-panels/   45 files,  4 158 LOC
  timeline/      10 files,  3 658 LOC
  usage/         30 files,  3 451 LOC
  i18n/          16 files, 33 043 LOC
  ... ~90 more directories
```

### packages/cli (32 349 LOC, 260 files)

Commander.js. Docker-style commands, top-level aliases, JSON output, daemon supervision.

### packages/desktop (39 941 LOC, 207 files)

Electron main/preload/renderer, window management, in-app browser, capture harness.

### packages/relay (5 195 LOC, 25 files)

Noise NK + legacy NaCl box, record framing, secure channel API. The production relay is a
separate Elixir service; the Cloudflare implementation in this repo is legacy and undeployed.

### packages/plugin (17 314 LOC, 56 files)

The plugin SDK: contribution types, manifest, RPC, agent tools, providers, themes.

### packages/highlight (4 287 LOC, 36 files)

Syntax highlighting engine shared by daemon and app.

### packages/website (22 992 LOC, 233 files)

TanStack Router on Cloudflare Workers, locale routing, translated Markdown.

### packages/react-native-enriched-markdown (19 913 LOC, 149 files, 269 Kotlin + 149 Swift)

Native Markdown renderer as an Expo module.

### packages/expo-two-way-audio (1 228 LOC, 16 files)

Native audio capture/playback as an Expo module.

## 4. Non-package directories

| Path | Contents |
| --- | --- |
| `docs/` | 71 files. The source of truth for system and process knowledge. |
| `public-docs/` | Public user guides (hub, cli, web-ui, security). |
| `skills/` | Skills shipped with the daemon and installed into workspaces. |
| `plugins/` | Builtin plugins (`@getpaseo/builtin-plugins`). |
| `plugin-examples/` | Example third-party plugins. |
| `scripts/` | Dev, build, release, packaging, and check scripts. |
| `patches/` | `patch-package` patches applied on postinstall. |
| `docker/` | Dockerfiles and entrypoints for the container deployment. |
| `nix/`, `flake.nix`, `flake.lock` | Nix packaging and dev shell. |
| `assets/`, `fastlane/` | Store assets and mobile delivery metadata. |
| `.github/` | Workflows, actions, templates. |
| `skills/`, `.agents/`, `.claude/` | Agent-facing instructions and skills. |

## 5. Test layout

Tests live beside the source (`*.test.ts`, `*.spec.ts`) plus `*.e2e.test.ts` suites that boot
an in-process daemon against a temporary home. 2 124 test files total. The repo explicitly
forbids running a whole workspace suite locally; CI is the only full-suite venue.

## 6. Where to look first when working on X

| Task | Start at |
| --- | --- |
| Wire change | `packages/protocol/src/messages.ts` |
| New RPC | `packages/protocol` + `packages/server/src/server/websocket` dispatch |
| Agent behaviour | `packages/server/src/server/agent/agent-manager.ts` |
| New provider | `packages/server/src/server/agent/providers/` + `docs/providers.md` |
| Daemon boot | `packages/server/src/server/bootstrap.ts` |
| Terminal | `packages/server/src/terminal/` + `docs/terminal-worker.md` |
| UI screen | `packages/app/src/screens/` + `packages/app/src/app/` routes |
| Design tokens | `packages/app/src/styles/` + `docs/design.md` |
| Plugin | `packages/plugin/src/` + `docs/plugins.md` |
| Persistence | `packages/server/src/server/agent/agent-storage.ts` + `docs/data-model.md` |
