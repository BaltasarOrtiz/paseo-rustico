# Native Rune UI vertical slice with OpenMono against the local daemon

Objective: Deliver the first working vertical slice of the native Rust UI (`crates/paseo-ui`) built with Anomaly's Rune (`rune`, `rune-kit`, `rune-theme-opencode`) and OpenMono fonts, connecting over non-TLS local WebSocket to the hardened local Rust daemon to browse workspaces and agents, read live projected timelines, and send/cancel prompts, verified via Rune headless mode.
Branch: rust-rewrite. Delivery: one commit per work unit, local only; no push, PR or merge without explicit user word.
Test runner: `C:\Users\Baltasar\.cargo\bin\cargo.exe test --workspace --no-fail-fast` and `C:\Users\Baltasar\.cargo\bin\cargo.exe test --manifest-path crates/paseo-ui/Cargo.toml` (also `fmt --check`, `clippy --all-targets`, and headless `paseo-ui --snap/--tree/--script`).

## Specs

S1. Scope, quoted verbatim from the user's authorization and handoff brief:

    "Si autorizo"

    Authorized scope question: run the `%TEMP%\rune-probe` scratch build first, authorize compiling and running tests/headless probes for this phase (exception to the global no-build rule), and deliver the first vertical UI slice in `crates/paseo-ui`: local non-TLS WS client, `opencode` theme + OpenMono Regular/Bold via `AppSpec::fonts`, workspaces/agents sidebar, live projected timeline, and prompt composer with send/cancel, validated in Rune headless mode against an in-process local daemon with a fake provider.

S2. Non-negotiable design principles (Engram #4832, #4833, #4834):
    - Official-tools-only: `paseo-ui` is a pure local client of `paseo-daemon` over WebSocket (`guidelines/31-rune-ui-plan.md:59-60`). It never reads, copies, or stores provider credentials/OAuth, never calls provider HTTP APIs, never touches `.jsonl` transcripts, and never runs real `claude` or `codex` binaries in tests or probes.
    - UI stack: Rune (`https://github.com/anomalyco/rune`, branch `dev`, pinned rev `4f64f825dc180aca823d49dfe3dad2ae831dd52f`) with `rune-kit` (`markdown` + `syntax`), `rune-theme-opencode`, and OpenMono (`https://github.com/anomalyco/openmono`, tag `v1.001`, SIL OFL 1.1).

S3. OpenMono font bundle and `AppSpec::fonts` wiring:
    - Bundle `OpenMono-Regular.ttf` and `OpenMono-Bold.ttf` (`v1.001`) plus verbatim `OFL.txt` (`Copyright (c) 2015-2026, Renzhi Li...`, `Copyright (c) 2025, Ahmed Hatem...`, `Copyright (c) 2026, Anomaly.`) under `crates/paseo-ui/assets/fonts/`.
    - Pair with `InterVariable.ttf` (from `rune_theme_opencode::FONTS[0]`) and set `AppSpec::fonts` and `AppSpec::families = ("Inter", "OpenMono")`.
    - Configure `rune` with `default-features = false, features = ["accessibility", "png", "svg"]` so Rune's `embedded-fonts` (~1.25 MiB dead weight) and Linux/macOS-only default features (`hunspell`, `ogg-audio`, `dbus`, `wayland-csd-title`) are disabled.

S4. Crate architecture, workspace boundary, and build rules:
    - Justified new crate: `crates/paseo-ui`, already explicitly excluded from the root workspace at `Cargo.toml:11-12` (`exclude = ["crates/paseo-ui", "crates/paseo-ui-kit"]`) and specified in `guidelines/31-rune-ui-plan.md:49-60`. Standalone package with `edition = "2024"`, `resolver = "3"`, pinned Rune rev `4f64f825dc180aca823d49dfe3dad2ae831dd52f` plus its 9 required `[patch.crates-io]` entries, and `crates/paseo-ui/.cargo/config.toml` setting `target-dir = "../../target/paseo-ui"` so build artifacts stay under gitignored `/target/` without editing `.gitignore`.
    - Production `[dependencies]` of `crates/paseo-ui` depend on `paseo-proto` and `paseo-store` (for `PaseoHome`/`PidRecord` discovery), never `paseo-daemon` (`guidelines/31-rune-ui-plan.md:59`). `paseo-daemon` is allowed only in `[dev-dependencies]` for loopback integration tests.
    - Zero TLS crates (`rustls`, `native-tls`, `reqwest`, `openssl`, `ring`, `aws-lc`), no `serial2` upgrade, `#![forbid(unsafe_code)]`, `clippy::pedantic` clean (`too_many_lines` 100 applies to tests), conventional commits via `git -c core.safecrlf=false commit` with explicit paths only (never stage `.gitignore`), no AI attribution, no push/PR/merge.

S5. Local daemon discovery and non-TLS WebSocket client:
    - Discovery precedence (`crates/paseo-store/src/config.rs:165-177`, `crates/paseo-store/src/pid.rs:17-38`, `crates/paseo-daemon/src/server.rs:97-107`): explicit `--daemon` / `PASEO_DAEMON_URL` override -> `<PASEO_HOME>/paseo.pid` live `listen` -> `PASEO_LISTEN` / `<PASEO_HOME>/config.json` -> `127.0.0.1:6767`. Reject non-`ws://` schemes (e.g. `wss://`, `https://`) with an explicit error (no TLS).
    - Connect to `ws://<listen>/ws` via `tokio-tungstenite` (no TLS features) configured with `MAX_WEBSOCKET_MESSAGE_BYTES` (100 MiB, `crates/paseo-proto/src/limits.rs:6`).
    - Handshake (`crates/paseo-daemon/src/ws.rs:118-226`, `crates/paseo-proto/src/hello.rs:11-75`): send bare `{"type":"hello", ...}` with `protocolVersion: 1`, `clientType: "browser"`, optional `Auth::Password` from `PASEO_PASSWORD`/config, and capabilities `owned_subscriptions`, `timeline_notifications`, `provider_subagents`, `projected_subagent_timeline`. Wait for `status.server_info` (`ws.rs:168-171`) or surface `hello.rejected` (`password_required`, `incorrect_password`, `incompatible_protocol`) without spin-reconnecting on auth failure (`packages/client/src/daemon-client.ts:7986`).
    - Post-`server_info` subscriptions (`ws.rs:955-964,1592-1618,2024-2043`, `packages/app/src/contexts/session-context.tsx:378-389`): send `session.events.set_subscription.request` with `["agent_attention_required", "agent_permission_request", "agent_permission_resolved", "agent.provider_subagents.update", "status.daemon_config_changed", "workspace_update"]`, plus `fetch_workspaces_request` (`subscribe: {}`) and `fetch_agents_request` (`subscribe: {}`).
    - Per-agent timeline & prompt RPCs: `agent.timeline.set_subscription.request` (`ws.rs:1606-1618`), `fetch_agent_timeline_request` (`tail`/`before`/`after`, `timeline.rs:81-164`), `send_agent_message_request` with `messageId` (`lifecycle.rs:62-99`), `cancel_agent_request` (`lifecycle.rs:101-131`), and `subscription.release.request` (`subscriptions.rs:11-34`).

S6. Pure UI state and stream reducer parity with upstream (`packages/app/src/types/stream.ts`, `packages/app/src/timeline/session-stream-reducers.ts`, `packages/protocol/src/agent-state-bucket.ts:37-51`):
    - Connection lifecycle state (`Connecting`, `Online`, `Offline`, `AuthRejected`).
    - Project-grouped workspaces sorted by activity (`WorkspaceDescriptor`) and agents per workspace (`AgentSnapshot` + `ProjectPlacement`).
    - Five-bucket status derivation (`needs_input`, `failed`, `running`, `attention`, `done`) matching `deriveAgentStateBucket` (`agent-state-bucket.ts:37-51`).
    - Projected timeline model (`tail` committed entries + `head` active streaming `assistant_message` or `reasoning` delta): concatenate contiguous streaming deltas, flush `head` to `tail` on kind/message change or turn completion (`stream.ts:1749-1761,2056-2077`), upsert `tool_call` in-place by `callId` across `running -> completed|failed|canceled` (`stream.ts:1203-1308`), deduplicate `seq <= end_seq`, trigger `after` catch-up on `seq > end_seq + 1` (`session-stream-reducers.ts:284-309`), and re-fetch `tail` on `agent.timeline.replacement`.
    - Optimistic prompt submission: append local `user_message` with `clientMessageId`, reconcile in-place when daemon echoes matching `clientMessageId`/`messageId`, and roll back + restore draft on RPC error (`packages/app/src/composer/submit.ts:45-80`).

S7. Desktop shell, Opencode theme, and workspaces/agents sidebar (`packages/app/src/app/_layout.tsx:468-527`, `packages/app/src/components/sidebar/sidebar-workspace-row-content.tsx:103-299`, `packages/app/src/utils/status-dot-color.ts:18-33`):
    - Use `rune_theme_opencode::kit(dark)` with Paseo semantic status dot colors (`needs_input` amber, `failed` red, `running` blue, `attention` green, `done` muted) and OpenMono `TextStyle` helpers.
    - Split desktop shell (`rune_kit::shell::{SplitView, Sidebar, SidebarSection, SidebarHeader, SidebarRow, Toolbar, PaneState}`): left sidebar showing daemon connection pill, project-grouped workspaces with status dot and branch/directory metadata, and selectable agents with provider label and status/attention dot; right header toolbar with sidebar toggle, active workspace/agent title + facts line (`provider · model · mode`), and dark/light theme toggle.

S8. Live projected timeline view and prompt composer (`packages/app/src/panels/agent-panel.tsx:1256-1384`, `packages/app/src/agent-stream/view.tsx:911-952`, `packages/app/src/composer/index.tsx:64-69`):
    - Centered `max_w(820.0)` scrollable timeline rendering `user_message`, `assistant_message` (`rune_kit::Markdown` with syntax highlighting in OpenMono), `reasoning` (collapsible/dimmed), `tool_call` (status badge + tool name + concise OpenMono detail/error), `notification` (error/warning/info), `todo` items, `compaction` divider, pending permission read-only banner when `pending_permissions` is non-empty, "Load older" pagination button when `has_older` is true, and live streaming indicator.
    - Docked `max_w(820.0)` bottom composer using `rune_kit::TextArea` + Send button (`send_agent_message_request`) + Stop/Cancel button (`cancel_agent_request`) while the active agent is `running`, plus error banner.
    - Wired into `rune::AppSpec` with `setup` (spawning background tokio WS runtime + Rune `Waker`) and `poll` (draining incoming `DaemonEvent`s into `AppState` and forwarding `ClientCommand`s), plus deterministic `--scene` fixtures (`demo`, `streaming`, `offline`, `empty`) for headless snapshots and `--daemon <ws://...>` CLI override.

S9. Out of scope:
    - P7 hub/relay and any TLS/HTTPS/WSS client support.
    - Claude rewind (or any direct `.jsonl` editing).
    - Embedded PTY terminal widget, file explorer / diff panes, command palette, permission approve/deny modal actions, agent creation modal, schedules/usage/settings screens, mobile/web builds, and any edits to `.gitignore`.

S10. Tests (RED-first) and headless verification:
     - Every unit writes failing tests before implementation (RED observed, then GREEN), runs `cargo fmt --check`, `cargo clippy --all-targets`, and crate tests.
     - Rune headless unit tests use `App::new(spec).headless_runtime(...)` (with OpenMono + Inter fonts, never `embedded-fonts`) to assert element keys, interaction clicks/typing, accessibility labels, and state transitions.
     - End-to-end integration test (`tests/e2e_headless.rs`) runs an in-process `paseo-daemon` with a fake Claude provider script (never real `claude`/`codex`), drives the real `paseo-ui` WS client + `AppState` + Rune `Runtime` + `Gpu::headless()` offscreen renderer, sends a prompt, verifies streamed assistant output in the element tree and a valid rendered PNG in `%TEMP%` (cleaned up on completion).
     - Binary consumer probe invokes compiled `paseo-ui.exe` with `--snap`, `--tree`, and `--script` (output to `%TEMP%`, verified and cleaned up).

S11. Deliberate divergences, filled with evidence as each unit lands (never silently):
     1. `src/main.rs` boots `ui::app_spec()` (T5), which wires fonts, the live bridge and the `--scene` fixtures.
     2. Toolbar controls live in the trailing group: a control placed with `Toolbar::leading` sits in the Windows titlebar drag region and never receives the press (observed: `find` resolved the button, state never toggled).
     3. Headless shell tests live in `crates/paseo-ui/src/ui/tests.rs` behind `#[cfg(test)]` instead of inline test modules, so the four production files stay the review surface.
     4. `crate::state::fixtures` became `pub(crate)` so the UI tests reuse the deterministic `demo`/`streaming`/`offline`/`empty` scenes instead of duplicating fixtures.
     5. The main pane is a facts header over the projected timeline and the docked composer.
     6. `AppSpec::setup` returns immediately under `rune::is_headless()`, so headless tests and snapshot probes never dial a real daemon; the live bridge only starts in a real window.
     7. The WebSocket client runs on a dedicated single-thread Tokio runtime thread created in `setup`; `poll` drains `ClientHandle::try_recv` and returns `changed`.
     8. The composer draft is a `TextEdit` owned by `ShellState`; `send_prompt` copies it into `AppState::composer.draft` and then calls `AppState::submit_draft`, so the live path shares the uuid ids, `pending_drafts` rollback and `Interrupt` semantics of the tested domain path. `poll` copies a restored draft back into the `TextEdit`.
     9. `ShellState::dispatch` queues commands in an observable `outbox` when no live client is attached, which is how headless tests assert RPC intent without a daemon.
     10. Deferred after review: `AppState::last_error` (discovery/TLS and unmatched RPC failures) has no banner in the shell yet.
     11. Deferred after review: the workspace row shows the directory but not the branch, and the agent row's subtitle shows provider and lifecycle only.
     12. Deferred after review: on first connect the selection sync can emit a duplicate `SetTimelineSubscription` + `FetchTimeline` pair, because `apply_agents_loaded` already selects an agent before `poll` runs.
     13. Deferred after review: the WS runtime thread never sends `Disconnect`; it lives until process exit, which is acceptable for a single-window desktop binary but not for a future multi-window host.
     14. Deferred after review: sending while a turn streams flushes the head, so one assistant reply can split into two rows; it is honest about the message boundary but not yet coalesced.
     15. Deferred after review: the live echo fallback matches by text FIFO (the same heuristic the daemon projection uses); a missed echo plus a repeated identical prompt can pair the wrong rows. The id path remains authoritative.
     16. The e2e test declares `tests/e2e_headless.rs` as both the integration test and a `[[bin]] fake-claude`, so Cargo prints a "file present in multiple build targets" manifest warning; the manifest documents it, and sharing the file keeps the fake provider and the assertions in lockstep.

S12. Closure: full verification across both the root workspace (`fmt`, `clippy`, `test --workspace`) and `crates/paseo-ui` (`fmt`, `clippy`, `test`, `build`), real headless binary probe (`--snap`, `--tree`, `--script`), independent read-only review of the complete diff, one bounded correction batch, scoped recheck, docs update (`guidelines/31-rune-ui-plan.md`), and Engram closure summary. High-risk items expected to fire: (3) contracts others consume (daemon WS wire protocol), (4) concurrency (background tokio WS loop + Rune `Waker`/channel bridge), (5) delivery/environment (new standalone crate with pinned Rune git rev, OpenMono binary font assets + OFL license).

## Tasks

T1. OpenMono font assets, SIL OFL 1.1 license, and `paseo-ui` crate scaffold. S1, S2, S3, S4, S9, S10. Route: inline. Status: done (`376a6a530`).
    Files: `crates/paseo-ui/Cargo.toml`, `crates/paseo-ui/Cargo.lock`, `crates/paseo-ui/.cargo/config.toml`, `crates/paseo-ui/assets/fonts/OpenMono-Regular.ttf`, `crates/paseo-ui/assets/fonts/OpenMono-Bold.ttf`, `crates/paseo-ui/assets/fonts/OpenMono-OFL.txt`, `crates/paseo-ui/src/lib.rs`, `crates/paseo-ui/src/fonts.rs`, `crates/paseo-ui/src/main.rs`.

T2. Local daemon endpoint discovery and non-TLS WebSocket client. S2, S4, S5, S9, S10. Route: delegated. Status: done (`94ccdb160`).
    Files: `crates/paseo-ui/src/data/mod.rs`, `crates/paseo-ui/src/data/discovery.rs`, `crates/paseo-ui/src/data/client.rs`, `crates/paseo-ui/tests/daemon_client.rs`, `crates/paseo-ui/src/lib.rs`.

T3. Pure UI domain state and projected timeline stream reducer. S4, S6, S9, S10. Route: delegated. Status: done (`52f899dd1`).
    Files: `crates/paseo-ui/src/state.rs`, `crates/paseo-ui/src/state/timeline.rs`, `crates/paseo-ui/src/state/fixtures.rs`, `crates/paseo-ui/src/state/tests.rs`, `crates/paseo-ui/src/lib.rs`.

T4. Opencode + OpenMono theme adapter and desktop split shell with workspaces/agents sidebar. S2, S3, S4, S7, S9, S10. Route: inline (single unit, no parallel writer reason). Status: done (`8a53c9d51`).
    Files: `crates/paseo-ui/src/ui/mod.rs`, `crates/paseo-ui/src/ui/theme.rs`, `crates/paseo-ui/src/ui/sidebar.rs`, `crates/paseo-ui/src/ui/shell.rs`, `crates/paseo-ui/src/ui/tests.rs`, `crates/paseo-ui/src/lib.rs`, `crates/paseo-ui/src/state.rs`.

T5. Live projected timeline view, prompt composer, and Rune `AppSpec` live bridge. S2, S3, S4, S8, S9, S10. Route: inline (single unit). Status: done (`f91e2f84f`).
    Files: `crates/paseo-ui/src/ui/timeline.rs`, `crates/paseo-ui/src/ui/composer.rs`, `crates/paseo-ui/src/ui/app.rs`, `crates/paseo-ui/src/ui/mod.rs`, `crates/paseo-ui/src/ui/shell.rs`, `crates/paseo-ui/src/ui/tests.rs`, `crates/paseo-ui/src/main.rs`.

T6. End-to-end headless UI integration test and compiled binary probe against live in-process fake-provider daemon. S2, S5, S6, S7, S8, S10. Route: delegated (writer). Status: done (`801bd0adc`).
    Files: `crates/paseo-ui/tests/e2e_headless.rs`, `crates/paseo-ui/Cargo.toml`.

T7. Closure: full verification, binary headless probe, independent read-only review, bounded fix batch, scoped recheck, docs update, and ledger record. S1, S10, S11, S12. Route: inline. Status: done (`8b9776389`, `c129e9872`, `058691e21`, closure commit).
    Files: `odd/tasks/rune-ui-vertical-slice.md`, `guidelines/31-rune-ui-plan.md`.

## Log


L1 (user request, verbatim):
# Handoff — Paseo Rust rewrite, fase siguiente (Interfaz nativa en Rune + OpenMono contra el daemon local)

Sos el orquestador de la fase siguiente. Leé todo este brief antes de actuar. Respondé en español
rioplatense (voseo), corto, una pregunta por vez, y esperá. Todo artefacto que escribas (código,
comentarios, commits, docs, feature documents, prompts de subagentes) va en inglés.

## 0. Obligatorio antes de tocar nada: cargar la skill feature-ledger

Probá el tool `skill` con id `aperture:feature-ledger`. Si no lo resuelve: `aperture_get_skill({ name:
"feature-ledger" })`, después `read_mcp_resource` sobre `skill://personal/feature-ledger/SKILL.md`,
`references/{protocol,ledger-format,commits,closure}.md` y `assets/ledger-template.md`. Bajá
`scripts/ledger-check.mjs` a `%TEMP%\ledger\ledger-check.mjs` y corré `node ledger-check.mjs <archivo> --strict`
después de cada edición; tiene que decir `OK`.

Reglas duras: read-only hasta que el alcance esté autorizado; L1 del ledger es el pedido del usuario
**verbatim**; toda afirmación sobre el upstream lleva `path:line`; RED observado antes del GREEN; una
unidad = un commit convencional con código, tests y docs; divergencia registrada en el momento; nunca
anunciar una capacidad que no funciona; nada de push, PR ni merge sin palabra explícita.

## 1. Principios de diseño no negociables

1. **Sólo herramientas oficiales**: el daemon envuelve los CLIs oficiales instalados del usuario (`claude`,
   `codex`) con sus propias credenciales. Nunca leas, copies ni almacenes tokens/OAuth de providers, nunca
   llames APIs HTTP de providers directamente, y nunca edites `.jsonl` de conversación a mano. La auditoría
   de Claude cerró `OK` (`guidelines/33-client-parity-findings.md`).
2. **Stack de interfaz elegido por el usuario** (Engram **#4834**):
   - **Framework UI**: **Rune** (`https://github.com/anomalyco/rune`, rama `dev`) — framework UI nativo en
     Rust renderizado por GPU (`wgpu`, `winit`, Taffy, `rune-kit`, `themes/opencode`) con **modo headless**
     para renderizar PNGs, inspeccionar el árbol de elementos y conducir tests con input scripteado.
   - **Tipografía**: **OpenMono** (`https://github.com/anomalyco/openmono`, rama `dev`, SIL OFL 1.1) —
     registrada vía `AppSpec::fonts` de Rune (con `embedded-fonts` desactivado cuando aplique) para código,
     diffs y terminales.

## 2. Estado del repositorio (verificá, no confíes)

- Repo `H:\GitHub Projects\paseo-rustico`, branch `rust-rewrite`, HEAD **`ba5871680`**.
- Baseline esperado: `cargo fmt --all --check` limpio; `cargo clippy --workspace --all-targets` 0
  warnings; `cargo test --workspace --no-fail-fast` **1196 passed / 0 failed / 0 ignored**; cinco probes
  de paridad pasando (`codex-subagents` 9/9, `hooks` 10/10, `p2` 17/17, `p41` 17/17, `p42` 14/14).
- Nada pusheado, sin PR. `.gitignore` tiene un cambio preexistente sin commitear (`.atl/`): **nunca lo
  stages**. Nunca `git add -u` ni `git add .`: sólo paths explícitos, y commiteá con
  `git -c core.safecrlf=false commit`, mensajes convencionales, sin `Co-Authored-By` ni atribución de IA.
- `cargo` y `rustfmt` no están en el PATH: usá `C:\Users\Baltasar\.cargo\bin\cargo.exe` y
  `C:\Users\Baltasar\.cargo\bin\rustfmt.exe`.
- Crates actuales: `paseo-model`, `paseo-proto`, `paseo-store`, `paseo-daemon`, `paseo-cli`. Crear un
  crate de UI nuevo (ej. `paseo-ui` o `paseo-desktop`) requiere justificación explícita en el ledger.
- Engram: `mem_current_project` y `mem_context(project: "paseo-rustico")`. Leé **#4832** (cierre daemon
  hardening), **#4833** (session summary) y **#4834** (decisión Rune + OpenMono). Espejá decisiones y cierre.
- Referencia upstream (sólo lectura): `H:\GitHub Projects\paseo-upstream-client`. `packages/protocol/src/messages.ts`
  manda en el wire; el cliente upstream vive en `packages/app` y `packages/desktop`.

## 3. Qué quedó listo en el daemon local (no lo re-descubras)

Último ledger cerrado: `odd/tasks/daemon-hardening-and-residuals.md` (`55c75b51b..ba5871680`, 11 commits)
y sección final de `guidelines/33-client-parity-findings.md`.
- Daemon local completo y endurecido para conectar la UI: agentes Claude y Codex (turns, streaming,
  aprobaciones, historial, rewind Codex, subagents e imágenes Codex), terminales PTY con actividad y
  hooks (`paseo hooks`), worktrees/workspaces (archive fuera del loop con `DeferredReply`/`BroadcastOnDrop`),
  diff/file explorer, config en vivo y MCP policy. Todas las residuales y advisories previas están cerradas.

## 4. Bloqueo potencial de entorno — VERIFICAR PRIMERO EN SCRATCH FUERA DEL REPO

El entorno Windows tiene `1.100.1-x86_64-pc-windows-gnu` sin `dlltool.exe`, sin compilador C y sin MSVC
(por eso P7 hub/relay/TLS está bloqueado: `windows-sys` raw-dylib y `ring` fallan).
- **Paso 0 obligatorio (antes de tocar el repo ni el `Cargo.toml` del workspace)**: en un directorio scratch
  temporal fuera del repo (`%TEMP%\rune-probe`), probá compilar un binario mínimo con `rune` (rama `dev`,
  probando `--no-default-features` si `hunspell`/audio traen deps C) y verificá si compila y corre en modo
  headless en este toolchain.
- También verificá el cliente WS local **sin TLS** (`ws://127.0.0.1:<port>`): `tokio-tungstenite` sin
  features TLS o `tungstenite` plano (ya está en el workspace) para conectar la UI al daemon local sin
  romper el build.
- Si `rune` choca con el mismo muro de `dlltool`/C/MSVC, **frená y reportalo como bloqueado de entorno**
  con el error exacto observado (no improvises otro framework sin autorización del usuario).

## 5. Fuera de alcance (no lo toques salvo pedido explícito)

- **P7 hub/relay** (bloqueado por TLS y revisión pendiente de TOS oficiales de Anthropic/OpenAI).
- **Claude rewind** (hoy sólo Codex; por §1, nunca fork manual de `.jsonl`).

## 6. Wave 0 (read-only, en paralelo)

1. **Explorador 1 — Superficie local del daemon**: mapear `crates/paseo-daemon/src/{server,ws,state}.rs` y
   `crates/paseo-proto` (`path:line`): handshake `hello`, auth por bearer/password, capabilities
   (`owned_subscriptions`, `provider_subagents`, `projected_subagent_timeline`, `timeline_notifications`,
   `diffSubscription`), framing `{type:"session", message:{...}}` vs `hello`/`ping` pelados, y frames binarios.
2. **Explorador 2 — Rune + OpenMono**: inspeccionar `anomalyco/rune` (`examples/hello`, `crates/rune/README.md`,
   `crates/rune-kit`, `themes/opencode`, carga de fuentes `AppSpec::fonts`, modo headless) y `anomalyco/openmono`
   (releases/archivos `.ttf`/`.otf` y licencia SIL OFL 1.1 — qué pesos/estilos empaquetar sin inflar el repo).
3. **Explorador 3 — Flujo mínimo del cliente upstream**: inspeccionar `H:\GitHub Projects\paseo-upstream-client/packages/app`
   para mapear la primera vertical slice (conexión al daemon local, lista de workspaces y agentes, timeline
   proyectado en vivo + envío de prompt, y qué componentes de `rune-kit` + `themes/opencode` calzan).

## 7. Método de trabajo y trampas

- **Regla de build del usuario**: el usuario tiene regla global de "no buildear después de cambios". Pedí
  autorización explícita en tu pregunta de alcance para compilar, correr tests y ejecutar el probe headless
  de Rune en esta fase.
- **Delegación**: Wave 0 read-only en paralelo; writers en serie si comparten crate, con
  `## Allowed edit surfaces`, RED observado antes de GREEN (incluyendo verificación headless de Rune: árbol
  de elementos / PNGs en scratch), y reporte cerrando en `## Key Learnings`; reviewer independiente read-only
  al cierre + 1 batch acotado de corrección + recheck.
- **Trampas**:
  - Loopback tests y `git commit` necesitan `BypassSandbox: true`.
  - No agregues TLS (`reqwest`/`rustls`/`native-tls`) ni subas `serial2`.
  - PowerShell 5.1: `;` en vez de `&&`, nunca `>` para escribir archivos (UTF-16).
  - Sockets con `owned_subscriptions` escuchan **sólo** eventos suscriptos con `session.events.set_subscription.request`.
  - `clippy::pedantic` + `too_many_lines` (100) aplica también a tests.
  - Nunca corras `claude` ni `codex` reales en tests/probes; usá el fake provider o el daemon in-process.

## 8. Primer paso

1. Engram: `mem_current_project`, `mem_context(project: "paseo-rustico")`, leé #4832, #4833 y #4834.
2. Cargá la skill `feature-ledger` y bajá el linter (`§0`).
3. Baseline rápido: `git status --short`, `git rev-parse --short=9 HEAD` (esperado `ba5871680`).
4. Corré Wave 0 read-only (`§6`) **+ el scratch probe de compilación de Rune fuera del repo (`§4`)** (si no
   está autorizado compilar aún, dejá el scratch probe como parte de la primera pregunta).
5. Recién ahí hacé **una sola pregunta** de alcance al usuario y esperá:
   - Confirmar autorización para compilar (scratch probe de Rune + tests de la fase) y proponer el primer
     corte vertical de la UI en Rune + OpenMono (crate `paseo-ui`, conexión WS local al daemon, tema
     `opencode` + OpenMono vía `AppSpec::fonts`, lista de workspaces/agentes, timeline en vivo y envío de
     prompt, validado con el modo headless de Rune).

User authorization answer (verbatim): "Si autorizo"

L2 (baseline, verified not trusted): HEAD `ba5871680` (`M .gitignore` pre-existing, unstaged); `cargo fmt --all --check` clean; `cargo clippy --workspace --all-targets` 0 warnings; `cargo test --workspace --no-fail-fast` 1196 passed / 0 failed / 0 ignored (60 suites).

L3 (exploration + scratch probe):
- Wave 0 Explorer 1 mapped local daemon WS surface (`crates/paseo-daemon/src/{server,ws,state}.rs`, `crates/paseo-proto/src/{envelope,hello,events,workspaces,agents,timeline,lifecycle}.rs`) and found `Cargo.toml:11-12` already excludes `crates/paseo-ui` alongside `guidelines/31-rune-ui-plan.md`.
- Wave 0 Explorer 2 mapped `anomalyco/rune` (`dev` @ `4f64f825dc180aca823d49dfe3dad2ae831dd52f`, 9 required `[patch.crates-io]`, `AppSpec::fonts`/`families`, `embedded-fonts`, `rune-kit`, `rune-theme-opencode`, headless `--snap`/`--tree`/`--script`) and `anomalyco/openmono` (`v1.001`, SIL OFL 1.1, `OpenMono-Regular.ttf` 1.13 MiB + `OpenMono-Bold.ttf` 1.12 MiB).
- Wave 0 Explorer 3 mapped upstream client bootstrap, subscriptions, workspace/agent status buckets, projected timeline reducer (`tail`/`head` + seq catch-up), optimistic prompt submission, and desktop split shell (`H:\GitHub Projects\paseo-upstream-client\packages\app`).
- Toolchain verification + scratch probe (`%TEMP%\rune-probe`, cleaned up after verification; Engram #4835): host has MinGW-w64 on `PATH` (`gcc 16.2.0`, `dlltool 2.47`, `as 2.47`) + `rustc 1.100.1-x86_64-pc-windows-gnu`. Scratch probe compiled `rune` (`default-features = false, features = ["accessibility", "png", "svg"]`) + `rune-kit` + `rune-theme-opencode` + `tokio-tungstenite 0.29` (no TLS) cleanly and rendered headless on DX12 (`NVIDIA GeForce GTX 1070`): `probe.png` (10,996 B) and `probe.json` (4,238 B).

L4 (T1 done `376a6a530`): Bundled OpenMono `v1.001` (`OpenMono-Regular.ttf` 1,188,492 B, `OpenMono-Bold.ttf` 1,172,308 B, `OpenMono-OFL.txt` 4,464 B) and scaffolded standalone `crates/paseo-ui` (`.cargo/config.toml` -> `../../target/paseo-ui`, `edition = "2024"`, `rune` rev `4f64f825d` without `embedded-fonts`, `rune-kit` with `markdown`, `rune-theme-opencode`, `tokio-tungstenite 0.29` with zero TLS matches in `Cargo.lock`). RED observed: 0 passed / 4 failed on stub `fonts.rs`. GREEN observed: `cargo fmt --check` clean, `cargo clippy --all-targets -- -D warnings` 0 warnings, `cargo test` 4 passed / 0 failed / 0 ignored.

L5 (T2 done `94ccdb160`): Implemented `data::discovery` (explicit URL -> `PASEO_DAEMON_URL` -> live `paseo.pid` -> `PASEO_LISTEN` -> `config.json` -> `127.0.0.1:6767`, rejecting `wss://`/`https://`) and `data::client` (`ClientHandle`, `ClientCommand`, `DaemonEvent`, `owned_subscriptions` + `session.events.set_subscription.request`, `fetch_workspaces_request`/`fetch_agents_request` with `subscribe: {}`, timeline subscription release on switch, pending send correlation, auth-rejection stop, reconnect backoff). RED observed: 8 unit + 4 integration failures on stubs. GREEN observed: `fmt` clean, `clippy --all-targets -- -D warnings` 0 warnings, `cargo test` 19 passed / 0 failed / 0 ignored (15 unit + 4 loopback daemon integration).

L6 (T3 done `52f899dd1`, session checkpoint): Implemented pure domain `AppState` (`src/state.rs`, `src/state/timeline.rs`, `src/state/fixtures.rs`, `src/state/tests.rs`): `ConnectionStatus`, five-bucket `StatusBucket` (`NeedsInput > Failed > Running > Attention > Done`), project-grouped workspaces + unassigned agent fallback, `tail`/`head` projected timeline reducer with delta concatenation, in-place `tool_call` upsert, seq dedup/gap `After` catch-up, epoch/replacement recovery, optimistic `user_message` echo reconciliation & rejection rollback, and deterministic headless scene fixtures (`demo`, `streaming`, `offline`, `empty`). RED observed: `0 passed; 22 failed` on stubs. GREEN observed: `fmt` clean, `clippy --all-targets -- -D warnings` 0 warnings, `cargo test --no-fail-fast` 45 passed / 0 failed / 0 ignored (41 unit + 4 integration). Paused here at user's request before T4 due to session limit; resume at T4.

L7 (T4 done `8a53c9d51`): Implemented `ui::{theme,sidebar,shell}` plus `ui::tests`. Theme adapter maps `rune_theme_opencode::kit(dark)` to Paseo semantics (`status_dot_color`: needs-input `warning.fg`, failed `danger.fg`, running `info.fg`, attention `success.fg`, done `border_muted`; `connection_dot_color`; mono `TextStyle`; dot primitive). Shell: `ShellState { app, sidebar: PaneState, dark: Option<bool> }` with system-following theme, explicit `set_dark`, workspace/agent selection syncing both ids, active title and `provider · model · mode` facts line; `ShellState::view` composes `SplitView` (sidebar + toolbar + main pane) with `Toolbar` trailing controls (sidebar toggle, dark/light toggle) and `app_spec()` wiring `fonts::FONTS`/`FAMILIES`. Sidebar: connection pill with state dot and host/version detail, one `SidebarSection` per `ProjectGroup`, workspace rows with directory subtitle + bucket dot + selection, indented agent rows with provider · lifecycle subtitle + derived bucket dot, empty-project placeholder.
RED observed (mutation check on the semantic core): with `status_dot_color` collapsed to one palette colour and `select_agent` made a no-op, `cargo test --lib` reported `44 passed; 4 failed` (`status_dots_follow_paseo_bucket_colors`, `theme_toggle_flips_between_dark_and_light`, `selecting_an_agent_updates_selection_and_toolbar_title`, `sidebar_toggle_collapses_the_sidebar`). Two tests then needed real-behaviour corrections rather than implementation changes: the theme assertion settles the palette cross-fade (~120 frames), and the collapse assertion measures the row's clipped visible width because Rune keeps collapsed pane children mounted.
GREEN observed: `cargo fmt --check` clean, `cargo clippy --all-targets -- -D warnings` 0 warnings, `cargo test --no-fail-fast` 52 passed / 0 failed / 0 ignored (48 unit + 4 integration), `cargo build` clean.

L8 (T5 done `f91e2f84f`): Implemented `ui::timeline` (scrollable `ScrollSpec::stick_bottom` body; user bubbles, `rune_kit::Markdown` assistant blocks with syntax highlighting, collapsible reasoning, tool cards with detail/error, todo snapshots, notification banners by severity, compaction divider, streaming head with live indicator, "Load older" pagination, error banner, pending-permission read-only banner), `ui::composer` (`TextArea` full-width auto-grow 1-6 with submit-on-enter, Send, Stop only while the agent is running, composer error banner) and `ui::app` (deterministic `SCENES` for `--scene demo|streaming|offline|empty`, `--daemon` argument parsing, `ClientHandle` on a dedicated Tokio runtime thread, `poll` event drain, selection-driven `SetTimelineSubscription` + `FetchTimeline` sync). `ShellState` gained `draft: TextEdit`, `outbox`, `client`, `subscribed_agent`, `next_local_id`, `reasoning_open` plus `send_prompt`, `cancel_agent`, `load_older`, `toggle_reasoning`, `dispatch`, `sync_selection`; `main.rs` now runs `ui::app_spec()`.
RED observed (mutation check): with `send_prompt` and `load_older` stubbed to early-return, `cargo test --lib` reported `53 passed; 2 failed` (`composer_send_queues_prompt_and_optimistic_row`, `load_older_requests_the_previous_page_with_the_timeline_cursor`).
GREEN observed: `cargo fmt --check` clean, `cargo clippy --all-targets -- -D warnings` 0 warnings, `cargo test --no-fail-fast` 59 passed / 0 failed / 0 ignored (55 unit + 4 integration), `cargo build` clean. Real headless binary probe: `paseo-ui.exe --scene demo --snap shell.png --size 1120x720` rendered on DX12 (NVIDIA GeForce GTX 1070), 150 layout nodes, 545 glyphs, PNG 155,193 B in `%TEMP%\paseo-ui-t5` (scratch removed after verification).

L9 (T6 done `801bd0adc`, delegated writer): `tests/e2e_headless.rs` (532 lines) starts an in-process `paseo-daemon` on a scratch `PASEO_HOME` and loopback port, connects the real `ClientHandle`, folds `DaemonEvent`s through `AppState::apply_event`, drives the real Rune view, sends a prompt through the composer's Send button, asserts the streamed answer in the domain state and the element tree, and renders a valid offscreen PNG (`Gpu::headless` + `Renderer` + `write_png`, ≥10 KB, signature checked) into `%TEMP%` before deleting it. A fake provider (stream-json, never `claude`/`codex`) is declared as `[[bin]] fake-claude` sharing the test file (`#[cfg(test)]`/`#[cfg(not(test))]` split); this produces Cargo's duplicate-target manifest warning, recorded in S11 #16. RED observed by the writer: turn never completes with a real provider absent (`timed out waiting for the accepted prompt and its answer`); GREEN: 60 tests (55 unit + 4 loopback + 1 e2e).
The writer reported one defect it could not fix inside its surfaces: the optimistic user row survived next to the daemon echo, so the prompt rendered twice.

L10 (T7 done, review + bounded correction): the independent read-only review of `ba5871680..HEAD` returned **FAIL** with three blockers, all reproduced before fixing:
1. `ui::shell::send_prompt` minted `ui-<counter>` ids, but the daemon keys message receipts on `agent:messageId` in memory and acknowledges a repeat without running a turn, so a restarted app's first prompt was silently dropped; it also bypassed `AppState::submit_draft` (uuid ids, `pending_drafts` rollback, `Interrupt` while running). Fixed in `c129e9872` by delegating to `submit_draft` and restoring a rejected draft into the `TextEdit` from `poll`; `next_local_id` removed. Test `prompt_ids_are_unique_across_shell_instances` fails on the old ids.
2. `derive_agent_bucket` treated `status == "error"` as `Failed`, while upstream `deriveAgentStateBucket` only fails on an unread error (`requires_attention && reason == "error"`), so an acknowledged error stayed red. Fixed in `c129e9872`; the unit test now pins `Done`.
3. S8's centered `max_w(820.0)` timeline and composer were never implemented. Fixed in `c129e9872` with keyed 820pt columns (`TIMELINE_COLUMN_KEY`, `COMPOSER_COLUMN_KEY`); `timeline_and_composer_columns_are_centered_at_820` fails on the previous `w_full` layout.
The batch also appended the pending-permission banner instead of replacing the timeline, added the tool status badge next to the detail, and wired `ShellState::reasoning_open` so reasoning rows actually expand (`058691e21`, `reasoning_rows_render_their_body_only_when_expanded`).
RED observed for the batch: `54 passed; 4 failed` (`derive_agent_bucket_covers_all_five_buckets_and_precedence`, `composer_send_queues_prompt_and_optimistic_row`, `prompt_ids_are_unique_across_shell_instances`, `timeline_and_composer_columns_are_centered_at_820`). GREEN after the batch: `fmt --check` clean, `clippy --all-targets -- -D warnings` 0 warnings, `cargo test --no-fail-fast` 64 passed / 0 failed / 0 ignored (59 unit + 4 loopback + 1 e2e), `cargo build` clean.
Closure verification: root workspace `fmt --all --check` clean, `clippy --workspace --all-targets -D warnings` 0 warnings, `test --workspace --no-fail-fast` 60 suites with no failures; `crates/paseo-ui` as above; real binary probe `paseo-ui.exe --scene demo --script [] --snap shell.png --tree tree.json --size 1120x720` exit 0 on DX12 (NVIDIA GeForce GTX 1070), 153 layout nodes, 554 glyphs, PNG 156,874 B, accessibility tree 165,493 B, scratch removed; `Cargo.lock` has no TLS crate; `.gitignore` untouched and unstaged throughout. Deferred review advisories are recorded in S11 #10-#15 instead of being silently dropped.
