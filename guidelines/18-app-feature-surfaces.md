# 18 — App feature surfaces

Every surface below must exist in the Rust client for the rewrite to count as equivalent.

## 1. Agent stream (chat)

The core screen. Structure:

```text
AgentStreamView (memoized with a hand-written comparator)
  ├─ StreamStrategy seam
  │    ├─ web:    createWebStreamStrategy
  │    └─ native: createNativeStreamStrategy
  ├─ viewport handle (scroll, edge state, disclosure triggers)
  └─ rows: user_message | assistant_message | reasoning | tool_call | todo
            | error | compaction | plugin | notification
```

Behaviours that are contract, not polish:

- Row identity comes from `seq» ranges; the reducer owns merging, not the view.
- Grouped tool-call detail is capped (200 px) and expandable.
- Disclosure triggers load more near either edge; `drawDistance» is tuned so there are zero
  blank viewports in a scroll.
- Streaming text is paced so frames advance smoothly instead of arriving in bursts.
- Android disables the heaviest animations.

## 2. Composer

`composer/index.tsx» is 97 KB with pure helpers extracted into `actions», `submit», `recall»,
`model», `halves-model», `pasted-text», `forge-auto-attach» and `tracks».

Surface:

- text input with attachment and image support
- model and mode pickers, with thinking/effort where the provider has it
- provider options (fast mode, service tier, and so on)
- slash commands and prompt history recall
- send behaviour selection: `interrupt», `steer» or `queue» while a turn is running
- paste handling for large text, which is converted to an attachment
- draft persistence keyed by `workspaceId»

## 3. Timeline

`timeline/session-stream-reducers.ts» (63 KB, 155 KB of tests) is the row reducer.
`viewed-timeline-sync.ts» (50 KB) reconciles cursor and viewport. Turn helpers derive turn
start time, liveness and metrics.

Projection modes `canonical» and `projected» differ in what is merged; paging limits are
projected-row counts.

## 4. Terminal

- `terminal/terminal-emulator-runtime.ts» (51 KB) owns the grid, selection, output drain.
- Selection has its own controller, so a selection survives output.
- Input is a platform split (`terminal-input.native.tsx») because key events differ.
- Rendering crosses to native through `modules/paseo-terminal» with a packed frame: cell pairs
  `[utf16Length, columnSpan]» and style spans `[columnCount, foreground, background, flags]»
  with ARGB colours.
- Local links are recognised and openable.
- Resize ownership is user-interaction driven; passive layout changes must not claim size.

## 5. File explorer

Frame in `screens/workspace/explorer-sidebar/», tree logic in `file-explorer/{tree,
directory-listings,visibility}», pane in `components/file-explorer-pane.tsx». Supports create,
rename, duplicate, delete, write, download and upload, each with its own confirmation rules.

## 6. Git and review

- `git/diff-pane.tsx» (66 KB) renders the working-tree diff.
- `git/policy.ts» (32 KB) decides what actions are legal in the current state.
- `git/use-actions.tsx» (41 KB) wires commit, push, merge, PR create, PR merge, stash.
- `forge-url.ts» and `merge-capability.ts» adapt to the forge provider.
- Pull-request pane shows checks, timeline and auto-merge.

## 7. Panels

`panels/» holds the real workspace panes with a registry:

`agent-panel», `file-panel», `files-panel», `diff-panel», `pull-request-panel»,
`terminal-panel», `setup-panel», `provider-subagent-panel».

A panel registers itself through `panel-registry» / `register-panels» with a manifest, and
reads its state from the pane context. Plugins add panels through the same extension points.

## 8. Workspace chrome

`screens/workspace/workspace-screen.tsx» (140 KB) is the shell: tabs, panes, sheets, scripts,
headers. Companions: `workspace-desktop-tabs-row», `workspace-scripts-button», `tab-switcher»,
`workspace-header-menu», `sheet-pane», `workspace-pane-content», `workspace-panel-host»,
`adaptive-workspace-chrome».

Desktop gets a tab row; compact gets sheets and a panel switcher.

## 9. Command center

`command-center/» provides a modal palette (a list, not a custom renderer) with contributions
registered dynamically. Both global commands and agent-control commands are contributions, so a
plugin can add one.

## 10. Settings

Sectioned screens: `appearance», `chat», `general», `open-location», `sidebar», `terminal»,
`voice», plus host-level settings under `settings/hosts/[serverId]/».

## 11. Schedules, usage, plugins, onboarding

- `schedules/» — cadence derivation, form model, aggregated list.
- `usage/» — per-provider usage reports.
- `plugins/» — installed plugins, directory browsing, settings screens contributed by plugins.
- `onboarding/» — the only place with a `fontSize["2xl"]» hero.

## 12. Gestures and window layout

- `mobile-panels/» — model, selection, gestures, presentation, provider.
- `window-layout/» — platform variants (index, index.ios) plus window safe area.
- `drag-reorder/» — list reordering with pointer and keyboard support.
- `zoomable-viewport/» — pinch and pan for images and diffs.

## 13. Acceptance for the rewrite

A user must be able to: connect a host, open a project, create a workspace, create an agent,
read a streaming conversation, approve a tool call, switch model and mode mid-conversation,
open and drive a terminal, browse and edit files, view and act on the diff, open a pull request,
manage schedules, and change settings — on desktop, web, tablet, and (via the Expo client)
phone.
