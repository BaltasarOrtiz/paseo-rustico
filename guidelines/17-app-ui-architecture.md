# 17 — App UI architecture

`packages/app» is 567 595 LOC across 3 204 files: one Expo app that targets iOS, Android,
tablet, web, and (as a web export) the Electron desktop shell.

## 1. Shell and routing

`app.config.js» declares two variants: production (`sh.paseo») and development
(`sh.paseo.debug»), scheme `paseo», the new architecture enabled, one plugin entry per native
module, and the `typedRoutes» plus `reactCompiler» experiments.

The route tree is the only place navigation chrome mounts; screens never own a stack.

```text
/                                  startup redirect
/welcome
/settings
/new
/open-project
/sessions
/schedules
/projects                          project list
/projects/[projectId]
/providers/[providerId]
/plugin/...
/plugin-directory/[owner]/[slug]
/settings/device-hosts/[serverId]
/settings/hosts/[serverId]
/settings/hosts/[serverId]/[hostSection]
/h/[serverId]                      host home
/h/[serverId]/workspace/[workspaceId]
/h/[serverId]/agent/[agentId]
/h/[serverId]/sessions
/h/[serverId]/open-project
/h/[serverId]/settings
/h/[serverId]/plugin/...
```

Startup resolution: `/» asks `resolveStartupRoute», which sends a known server straight to
`/h/[serverId]». The host index restores the remembered workspace, else `/open-project». Splash
gives up after 5 000 ms (3 000 ms on the second attempt) rather than hanging forever.

## 2. State ownership

| Store | Holds |
| --- | --- |
| `session-store» | per-`serverId», per-`agentId»: head/tail stream split, timeline cursors, message submissions |
| `workspace-layout-store» | tabs, panes, sheets, split ratios, layout mode — the largest store (~97 KB) |
| `panel-store» | which panel is shown, widths, sidebar presentation |
| `host-runtime-store» | connection state and probe timing per host |
| replica cache | rows keyed `(serverId, kind, id)», 32 MiB cap |
| `directory-sync» | generation/seq reconciliation for the directory |
| `activity» | per-agent and per-workspace activity |

Layout modes are `"compact" | "single-pane" | "split-panes"». Sheet tabs exist only in
compact. `LeftSidebarPresentation» is `overlay | dock | hidden | suspended», where `suspended»
means the sidebar is behind Settings rather than gone.

## 3. Data layer

Two deliberately different TanStack Query policies:

- **Replica reads** use `gcTime»/`staleTime: Infinity» and refetch only on invalidation.
- **Network reads** must pass a finite `staleTimeMs» or an `immutableWhen» predicate.

Transport is `host-runtime» over a WebSocket factory with a web variant. Timeline correctness
is dual-path: live `agent_stream» deltas for latency, `fetch_agent_timeline_request» for truth,
with catch-up paged to completion (`docs/timeline-sync.md»).

## 4. Design system

Tokens live in `styles/theme.ts»:

```text
baseColors          raw palette
LightThemeConfig    semantic mapping, light
DarkThemeConfig     semantic mapping, dark
SPACING             density scale
FONT_SIZE
LINE_HEIGHT
ICON_SIZE
ICON_STROKE_WIDTH   1.5
FONT_WEIGHT
BORDER_RADIUS
```

Unistyles supplies breakpoints at 0 / 576 / 600 / 992 / 1200 with adaptive themes. Using
`useUnistyles()» directly is banned; components read through the theme layer.

### Component substitution rules (non-negotiable)

| Instead of | Use |
| --- | --- |
| bare `Pressable» | `Button» |
| icon press | `ToolbarButton» |
| a modal for confirmation | `confirmDialog» |
| a status pill | `StatusBadge» |
| a floating overlay circle | `FloatingActionButton» plus `FLOATING_ACTION_BUTTON_CLEARANCE» |

`components/ui/» holds about sixty primitives and is the only layer screens should draw from.

## 5. Platform gating

`constants/platform.ts» declares itself the only permitted platform gate and exports `isWeb»,
`isNative», `isDev», `isElectron». Measured usage in `src»: `isWeb» 317, `isNative» 189,
`isElectron» 23, `isDev» 3.

**Layout decisions must not use a platform gate.** They use `useIsCompactFormFactor» from
`constants/layout.ts» (233 call sites). Hover uses `onPointerEnter»/`onPointerLeave», never a
platform check.

## 6. Motion

- Reanimated for interactive motion; `reduce motion» respected.
- Android disables several stream animations outright because the frame budget does not exist
  there.
- Paced reveal keeps at least 87% advancing frames; the measured p95 frame interval is 17 ms.
  That number is the budget, not a wish.

## 7. Keyboard

One binding table, `keyboard/keyboard-shortcuts.ts», with about 172 entries, per-platform key
sources, and explicit mac / non-mac duplicates. `useHardwareKeyboardPresent()» decides whether
to show hints. Keydown to committed action measures around 18 ms p50.

## 8. Internationalization

Ten locales: `en», `ar», `es», `fr», `ja», `ko», `pt-BR», `ru», `zh-CN», plus `plugin-*»
tables. Persisted language is `"system" | <locale>».

Deliberately untranslated: agent names, daemon output, terminal content, filesystem paths,
provider and model names, protocol values.

## 9. Accessibility

`accessibilityLabel» appears in 74 `src/**/*.tsx» files. The markdown module ships typed
`AccessibilityLabels» so native text nodes get localized labels, and
`docs/native-text-selection.md» defines selection semantics across the native boundary.

## 10. Testing seams

- Vitest for units, a separate browser project for DOM-dependent tests, benches under
  `agent-stream/».
- 277 `*.spec.ts» Playwright specs under `e2e/» across `browser», `real-provider» and
  `relay-deployment» projects.
- 24 Maestro flows under `maestro/flows» for device-level smoke.

Product rule: every fallible user action must expose pending, success and failure in the same
context it started from.

## 11. Invariants

1. Screens never own a navigation stack.
2. `constants/platform.ts» is the only platform gate; layout uses `useIsCompactFormFactor».
3. Replica reads never refetch on focus; network reads always declare a staleness policy.
4. A workspace draft is keyed by `workspaceId», never by `cwd».
5. Live deltas never define truth; the timeline fetch does.
6. Tokens come from the theme, never from a literal colour in a component.
