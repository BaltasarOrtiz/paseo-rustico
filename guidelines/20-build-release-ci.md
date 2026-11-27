# 20 — Build, release, CI and conventions

## 1. Workspace and versioning

- Every workspace is versioned from the root `version` (currently `0.18.1`) by
  `scripts/sync-workspace-versions.mjs`. Internal dependencies are therefore **exact pins**
  (`"@getpaseo/highlight": "0.18.1"`), never ranges.
- `npm run version` = `version:sync-internal` → `fdroid:changelogs` → `release:prepare`
  (`npm install --workspaces --include-workspace-root`) → `git add -A`.
- There are no TypeScript project references. Each package has its own `tsconfig.json`
  extending `tsconfig.base.json`, and build order is manual:
  `build:server` = `build:client` → parallel `highlight | plugin | relay` → `server` → `cli`.

## 2. Build order graph

```text
build:protocol        tsc
build:client          depends on protocol
build:highlight       independent
build:plugin          independent
build:relay           independent
build:server-deps     client + highlight + plugin + relay (concurrently)
build:server          server-deps → server → cli
build:app-deps        highlight + client + plugin + expo-two-way-audio
build:desktop         build:app-deps:clean → expo export --platform web (PASEO_WEB_PLATFORM=electron) → electron-builder
build:apk[:arm64]     scripts/build-apk.mjs
build:daemon-web-ui   scripts/build-daemon-web-ui.mjs
```

Published packages: `@getpaseo/{cli,client,protocol,server,relay,plugin,highlight}`. Each has
`files: ["dist", "!dist/**/*.map"]`, `publishConfig.access: public`, and `prepack` =
`build:clean` through `scripts/clean-package-dist.mjs`.

## 3. Toolchain

| Tool | Version / config |
| --- | --- |
| Node | 22.20.0 (mise/tool-versions) |
| Rust | 1.85.1 (only for Nix/desktop tooling) |
| Java | 21, Android SDK 21.0 (mobile) |
| TypeScript | 5.9.3 + `@typescript/native-preview` (`tsgo`) |
| Formatter | `oxfmt` 0.46 — 2 spaces, width 100, double quotes, trailing commas, semicolons |
| Linter | `oxlint` 1.61 + `oxlint-tsgolint` |
| Tests | Vitest 4 |
| Build | esbuild for worker bundles, `tsc` for packages |

## 4. Lint and format rules that matter

From `.oxlintrc.json` (632 lines):

- Categories `correctness`, `suspicious`, `perf` are **error**.
- Custom rules: `paseo/no-sync-io` (per-file allowlist with TODOs),
  `paseo/no-raw-pressable`, and app-scoped `no-restricted-imports`.
- Burn-down lists exist for rules that are being reduced over time; adding to them is a
  regression.

Process rules:

- Always use npm scripts (`npm run lint -- <paths>`, `npm run format:files -- <paths>`), never
  the binaries directly.
- Run `npm run typecheck` and `npm run lint` after every change.
- Build workspace packages before diagnosing cross-package type errors; stale `dist`
  declarations are the usual cause. `npm run build:client` then `npm run build:server`.
- Do not patch inferred callback parameters or duplicate types to silence stale declarations.
- `lefthook` pre-commit runs, in parallel: `format:check:files` on staged files, `lint` on
  staged files, `typecheck`.

## 5. Packaging and distribution

| Target | Mechanism |
| --- | --- |
| npm | seven published packages, exact internal pins |
| Desktop | electron-builder per OS; mac manifests merged by `merge-mac-manifest.mjs`; rollout stamped by `stamp-rollout.mjs` |
| Android | `build-apk.mjs` with targets `universal` (`armeabi-v7a,arm64-v8a,x86,x86_64`) and `arm64`; EAS and F-Droid changelogs synced |
| Docker | `ghcr.io/getpaseo/paseo:latest`, platforms `linux/amd64` + `linux/arm64`; volumes `/home/paseo` and `/workspace`; agents deliberately not bundled |
| Nix | `nix/{package.nix,desktop-package.nix,module.nix,npm-deps.hash}`, flake with `nixosModules.paseo` |
| Website / relay | Cloudflare deploys via wrangler |

Docker defaults: `PASEO_HOME=$HOME/.paseo`, `PASEO_LISTEN=0.0.0.0:6767`,
`PASEO_WEB_UI_ENABLED=true`, `PASEO_LOG_FORMAT=json`.

Fifteen `patch-package` patches are applied on postinstall (react-native 0.86.3, unistyles,
reanimated, gesture-handler, `@legendapp/list`, mermaid, …).

## 6. CI

`.github/workflows/ci.yml` (670 lines) cancels superseded runs and routes by changed paths
(`.github/ci-paths.yml`). Roughly 200 runner-minutes per full run.

| Job | Where |
| --- | --- |
| `changes` (path router) | ubuntu |
| `quality` | ubuntu |
| `sdk-tests` | windows |
| `typecheck` | ubuntu 24.04 |
| `server-tests` | ubuntu, windows, macOS (file observation) |
| `server-integration` | windows |
| `desktop-tests` | ubuntu, windows |
| `app-tests` | ubuntu |
| `playwright` shards 1/8 … 8/8 | ubuntu |
| `cli-tests` shards 1/3 … 3/3 | ubuntu |

Other workflows: `desktop-release`, `desktop-packages` (AppImage/.deb/RPM + Xvfb smoke),
`desktop-rollout`, `release-notes-sync`, `deploy-app`, `deploy-relay`, `deploy-website`,
`docker`, `nix`, `nix-update-hash`, `android-apk-release`.

Path routing keys: `routing, workspace, ci, format, quality, hub, server, desktop, app, sdk`.
`server` includes `plugins/**`; `sdk` includes `packages/plugin/**`, `plugin-examples/**`,
`public-docs/plugins/**`, `skills/paseo-plugin/**`.

## 7. Script inventory (50 tracked entries)

| Group | Scripts |
| --- | --- |
| Release | `set-release-version`, `release-version-utils`, `sync-workspace-versions`, `sync-fdroid-changelogs`, `sync-release-notes-from-changelog`, `publish-release-packages`, `push-current-release-tag`, `reconcile-release`, `emit-release-env`, `github-release`, `upload-release-assets`, `merge-mac-manifest`, `stamp-rollout`, `validate-desktop-manifests`, `changelog-utils` |
| Build | `build-apk`, `build-daemon-web-ui`, `clean-package-dist`, `postinstall-patches`, `fix-lockfile`, `npm-retry`, `is-main-module` |
| Dev | `dev-daemon.sh`, `dev-app.sh`, `dev-home.sh`, `dev.sh`, `dev.ps1`, `seed-dev-home`, `seed-worktree-dev-state`, `seed-ios-native-cache`, `paseo-ios-simulator-service`, `macos-xcrun-retry` |
| Proof | `trace-daemon`, `benchmark-terminal-latency`, `measure-relay-latency`, `prove-relay-prod`, `test-mobile-agent-device`, `check-acp-catalog-version-drift` |
| Lint/CI | `oxlint/paseo-plugin`, `ci-workflow.test`, `trace-daemon-dist.test`, `builtin-plugins-dist.test`, `daemon-launch-contract.test` |

## 8. Repository conventions

- `AGENTS.md` is a pointer; `CLAUDE.md` is the operational contract (repo map, docs index,
  critical rules, platform gates).
- `docs/` is the source of truth. "Check the docs" always means this directory, never the web.
- Writing docs: integrate, don't append; don't document logic; one fact, one doc; respect the
  layers; one subject per doc; delete obsolete sections; new doc → add a row to the index and
  link it from the docs that should send readers there.
- Doc voice: plain, short, second person; state the rule, then the reason when it is not
  obvious.

## 9. Critical operational rules (verbatim intent)

1. Never restart the main daemon on port 6767 without permission; it manages all running agents
   and restarting it kills the agent doing the restarting.
2. Never assume a timeout means the service needs restarting.
3. Never add auth checks to tests; providers handle their own auth.
4. Never run a full test suite locally; run the changed file, then let CI be the full venue.
5. Run `typecheck` and `lint` after every change; format before committing.
6. The protocol stays backward-compatible; features do not have to.
7. Every shim is tagged `// COMPAT(name): added in vX, remove after <date>`.
