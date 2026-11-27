# 19 — Desktop and native modules

## 1. Electron shell

`packages/desktop» is 39 941 LOC. It is not a second product: it loads the same Expo web export
and adds a native shell.

### Bootstrap order

1. Console-stream protection.
2. `electron-log» initialisation with `spyRendererConsole: true».
3. Login-shell environment capture, so a GUI-launched app inherits the user's PATH.

Capturing the login-shell environment before anything spawns a process is what makes `claude»,
`codex» and friends resolvable from a desktop launch. Getting this wrong is the classic "works
in the terminal, not in the app" bug.

### Window and IPC

- `DEV_SERVER_URL» (`EXPO_DEV_URL») for dev, `APP_SCHEME = "paseo"», `PASEO_DEBUG»,
  single-instance bypass, `APP_NAME», `UPDATE_QUIT_DEADLINE_MS = 5 000».
- `createWindow» restores geometry for the first window only; extra windows cascade.
- IPC channel `paseo:invoke» routes renderer requests. Named channels include
  `get-pending-open-project», `agent-navigation:ready», `browser:*»
  (register, unregister, focus, devtools, clear-profile, capture-element, copy-element),
  `opener:openUrl», `window:openNew», and events `paseo:event:*».
- Browser automation commands arrive on `paseo:browser:execute-automation-command».

### Preload invariant

The preload script must not `require()» any local or third-party module. Doing so aborts
`exposeInMainWorld» and leaves `window.paseoDesktop» undefined — a real regression that shipped
once (0.1.108, tracked as issue 2103) and is now guarded by a test.

### Subsystems

| Area | Contents |
| --- | --- |
| `daemon/» | manager, node-entrypoint launcher, SSH proxy, quit lifecycle |
| `window/» | chrome, window manager, renderer recovery, show-when-ready |
| `settings/» | desktop settings, window state |
| `system/» | arm64 translation detection |
| `diagnostics/» | capture and reporting |
| `features/» | auto-updater, app-update pacing/rollout/version, menu, dialogs, notifications, opener, browser capture, browser profile, attachments, stamped icon |

### Update and restart semantics

- A desktop update stops the daemon with "keep terminals" on macOS and Linux through
  `daemon stop --keep-terminals». SIGTERM always means "stop and close".
- On Windows every desktop stop closes terminals, because the worker runs as `Paseo.exe» with
  `ELECTRON_RUN_AS_NODE» and a surviving one would lock the install folder the NSIS update
  replaces.
- Package self-updates and plain restarts still keep terminals on all platforms.

### Verification

The `capture-harness» drives real Electron: a parked `<webview>», a 1280×800 default viewport,
`capturePage» plus CDP full-page capture, and a host-composer sentinel. `playwright.config.ts»
and `e2e/» run against the real binary, not a mock.

## 2. Native Expo modules

### react-native-enriched-markdown

A Fabric component (`codegenNativeComponent») with `CodegenTypes.Float» style props. 149
TypeScript files plus 269 Kotlin and 149 Swift files.

- One row per assistant message so selection crosses block boundaries.
- Prop surface includes `LinkRecognition», `LinkPillContent», `admonitionDefaults»,
  `headingDefaults», and typed `AccessibilityLabels».
- Android package `com.swmansion.enriched.markdown».

### expo-two-way-audio

- JS surface: `requireNativeModule("ExpoTwoWayAudio")» with `initialize», `playPCMData»,
  `bypassVoiceProcessing», `toggleRecording», `startDictation».
- Five iOS events: `onMicrophoneData», `onInputVolumeLevelData», `onOutputVolumeLevelData»,
  `onRecordingChange», `onAudioInterruption».
- `OnCreate» registers the microphone permission requester; `initialize» lazily builds the
  audio engine.

### App-local native modules

| Module | Surface |
| --- | --- |
| `paseo-terminal» | `requireNativeView("PaseoTerminal")», packed cell/style frame |
| `paseo-scroll» | scroll metrics into JS |
| `paseo-hardware-keyboard» | hardware key presence and events |
| `paseo-display-metrics» | refresh rate and scale |
| `paseo-press-feedback» | haptics and press timbre |
| `paseo-window-layout» | window safe area and layout |
| `paseo-native-trace» | native performance tracing |
| `paseo-diff-prototype» | experimental diff rendering |

## 3. What this means for the rewrite

| Capability | Electron/Expo today | Rust plan |
| --- | --- | --- |
| Window, tray, menus, shortcuts | Electron | native, in the Rust UI host |
| In-app browser | Electron `<webview>» | host web view or system browser handoff |
| Enriched markdown | Kotlin + Swift module | `rune-kit» markdown plus `rune-edit» |
| Two-way audio | Expo module | `rune-media» recording; VAD/ASR stays daemon-side |
| Terminal native view | custom Fabric view | a Rune terminal widget |
| Push notifications | Expo push | desktop native notifications; mobile keeps Expo |
| App updates | electron-updater plus rollout pacing | platform installer plus the same pacing rules |

The phone client stays on Expo until the Rust UI can build for Android. Both clients speak the
same protocol, so this is a deployment split rather than a fork.

## 4. Invariants

1. The preload script never `require»s anything.
2. The login-shell environment is captured before any process spawn.
3. Geometry restores for the first window only.
4. `UPDATE_QUIT_DEADLINE_MS» bounds a stuck update quit.
5. Desktop stop semantics differ per platform by necessity, not by accident.
6. Native modules keep their wire format stable; a frame change is a protocol change.
