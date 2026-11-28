# CI and real-client parity

Objective: restore CI for the Rust workspace and capture what a real upstream Paseo client sends
to this daemon, then propose the next wire types to model. Branch: `rust-rewrite`. Delivery:
one commit per work unit; no push or PR without asking. Test runner: `cargo test --workspace`.

## Specs

S1. Recreate GitHub Actions CI in `.github/workflows/` following `guidelines/20-build-release-ci.md`,
    with a matrix of `ubuntu-latest`, `macos-latest` and `windows-latest`, running
    `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings` and
    `cargo test --workspace`, with Cargo caching.
S2. Verify the MSRV declared in `Cargo.toml` (`rust-version = "1.82"`) in a separate job. If it
    does not build on 1.82, raise the MSRV to the real minimum and document it.
S3. Pin `rust-toolchain.toml` to a concrete version instead of `stable`.
S4. Parity harness step 4: connect a real Paseo client from a separate worktree of
    `upstream/main` to the Rust daemon running on a temporary home, and record every message the
    client sends during and right after the handshake.
S5. Produce `guidelines/33-client-parity-findings.md` with what worked, which message types the
    client sent and in what order, which received `unsupported_request`, and any shape divergence
    from `guidelines/03` (where `requestId` goes, the shape of `pong`, feature flags checked).
S6. Check the open questions against upstream `packages/protocol/src/messages.ts`: whether
    requests carry `requestId` at the root and responses in `payload`, and whether original
    liveness uses transport pings or session messages.
S7. From those findings, propose (without implementing) the order of the next message types to
    model: the minimum needed for the client to render the main screen without errors.

## Tasks

T1. MSRV probe and toolchain pin. S1-S3. Route: inline. Status: done.
T2. CI workflow. S1-S3. Route: inline. Status: done.
T3. Real-client run against the Rust daemon. S4. Route: inline (bounded). Status: done.
T4. Findings document. S5-S6. Route: inline. Status: done.
T5. Proposed next message types. S7. Route: read-only. Status: done.

## Log

L1 (user request, verbatim):

Proyecto: H:\GitHub Projects\paseo-rustico, rama rust-rewrite (último commit 9e60bb617).
Es una reescritura en Rust del daemon de Paseo (upstream: getpaseo/paseo). El contrato
es el protocolo de wire documentado en guidelines/03-wire-protocol.md; el plan general
está en guidelines/30-rust-rewrite-plan.md y la estrategia de paridad en
guidelines/32-parity-harness.md. Leé esos tres antes de empezar.

Toolchain (Windows, sin admin): antes de cualquier cargo, en Git Bash:
  U=$(cygpath "$USERPROFILE"); export PATH="$U/.cargo/bin:$U/.local/mingw64/bin:$PATH"
o en PowerShell: scripts/dev-env.ps1. Target: stable-x86_64-pc-windows-gnu.
Ojo: `cargo test` no recompila el binario `paseo`; corré `cargo build` antes de probarlo.

Estado actual: el daemon hace el handshake hello → status.server_info, responde
project.list.request, chequea liveness con pings de WebSocket, aplica el límite de
100 MiB (cierra con 1009) y protege /api/status con bearer. Pasan 36 tests. No hay CI.
Nunca se probó contra un cliente real.

Tarea, en este orden:

1. Recrear el CI en .github/workflows/ (GitHub Actions), según guidelines/20-build-release-ci.md:
   - matriz ubuntu-latest, macos-latest y windows-latest
   - pasos: cargo fmt --check, cargo clippy --workspace --all-targets -- -D warnings,
     cargo test --workspace
   - cache de cargo
   - verificar el MSRV declarado (rust-version = 1.82 en Cargo.toml) con un job
     aparte; si no compila en 1.82, subir el MSRV al mínimo real y documentarlo
   - fijar rust-toolchain.toml a una versión concreta en vez de "stable"

2. Paso 4 del parity harness: conectar un cliente real de Paseo a este daemon.
   - El cliente vive en upstream (packages/app, o el CLI de packages/cli). Usá un
     worktree aparte de upstream/main, nunca esta rama.
   - Apuntalo a un daemon Rust corriendo en un home temporal.
   - Registrá cada mensaje que el cliente manda en el handshake y justo después.
   - Producí guidelines/33-client-parity-findings.md con: qué funcionó, qué tipos de
     mensaje pidió el cliente y en qué orden, cuáles recibieron unsupported_request,
     y cualquier divergencia de forma contra guidelines/03 (por ejemplo, dónde va
     requestId, la forma de pong, los feature flags que chequea).
   - Contrastá contra packages/protocol/src/messages.ts de upstream las dudas abiertas:
     si las requests llevan requestId en la raíz y las respuestas en payload, y si la
     liveness original usa ping de transporte o de sesión.

3. Con esos hallazgos, proponé (sin implementar) el orden de los próximos tipos de
   mensaje a modelar: el mínimo que necesita el cliente para mostrar la pantalla
   principal sin errores.

Reglas:
- Tests primero: un test que falle (RED) antes de cada fix.
- Conventional commits, sin Co-Authored-By, un commit por unidad de trabajo.
- No pushear ni abrir PR sin preguntar.
- Un feature flag en server_info es una promesa: declarar solo lo implementado.
- Ante una contradicción entre guidelines/ y el código de upstream, la autoridad es el
  código; dejalo registrado.

Pendiente conocido, fuera de esta tarea: un cliente que manda un mensaje >100 MiB
completo puede recibir un reset de TCP antes del 1009; arreglarlo requiere leer y
descartar el resto antes de cerrar.

L2. MSRV probe on 2026-11-27: Rust 1.82 fails before compilation because `clap 4.6.10`
requires edition 2024 (Cargo 1.85+). Rust 1.85 fails because `time 0.3.55` requires 1.88 and
`uuid 1.29.3` requires 1.89. Rust 1.89.0 completes `cargo check --workspace --all-targets`.
Real minimum with the committed `Cargo.lock`: 1.89.

L3. The MSRV and CI changes are configuration, not behavior; no runnable RED test applies
(ODD test-first exception for passive changes). Verification is the workflow itself plus local
`cargo fmt --check`, `cargo clippy -D warnings` and `cargo test --workspace`.

L4. Real-client run: a temporary `upstream/main` worktree at
`H:/GitHub Projects/paseo-upstream-client` (detached at `6d8938e26`) drives the Rust daemon on a
temporary `PASEO_HOME`. Findings and the proposed backlog live in
`guidelines/33-client-parity-findings.md`.

L5. Real-client results (2026-11-27/28): the CLI at upstream `6d8938e26` connected, completed the
handshake and kept the socket alive for 30 s with envelope `ping`/`pong`. `project.list.response`
is rejected by the client when the registry is non-empty: entries must be
`projectId/projectDisplayName/projectRootPath/projectKind`, not `id/path/name`. `fetch_agents`,
`get_providers_snapshot`, `get_daemon_config`, `list_terminals` and `daemon.get_status` all
returned `unsupported_request`. `session.events.set_subscription` was not sent because
`explicitEventSubscriptions` is absent; `fetch_workspaces` was rewritten to `fetch_agents`
`scope:"active"` because `workspaceMultiplicity` is absent. The daemon also emits `status` twice
in the `server_info` payload, and claims `daemonStatusRpc`/`daemonDiagnostics` without the RPCs.
Details, raw frames and citations: `guidelines/33-client-parity-findings.md`.

L6. Authority note: upstream `packages/protocol/src/messages.ts` and `packages/client/src` are the
authority over `guidelines/03`. The envelope `ping`/`pong` pair is the real liveness mechanism;
the session-level `ping`/`pong` with timing exists for latency and has a different payload.
`requestId` is confirmed at the top level of requests and inside `payload` on responses.

L7. The findings and the ordered proposal are documentation, not behavior; no runnable RED test
applies (ODD test-first exception for passive changes). Any implementation of the proposal starts
with a RED test that replays the captured client frame and validates the response shape.

L8. The follow-on implementation plan is `guidelines/34-client-parity-implementation-plan.md`. It
turns the findings into M0 (truthful existing contract), M1 (directory responses for the main
screen), deferred M2 shell surfaces and M3 workspace detail, with exact wire shapes, RED tests,
commit boundaries and a reproducible real-client harness. The guidelines index now links docs 33
and 34.
