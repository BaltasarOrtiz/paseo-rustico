# Codex provider subagents and images - projecting what Codex already knows

Objective: stop discarding the three Codex item kinds this daemon drops. Provider image outputs become
assistant markdown rows, `collabAgentToolCall` and `subAgentActivity` become sub-agent tool cards, and
Codex's provider-owned children travel on the real `agent.provider_subagents.*` family so the client's
subagent track finally sees them.
Branch: `rust-rewrite`. Delivery: one conventional commit per work unit on the existing branch, local
only; no push, PR or merge without explicit user word.
Test runner: `C:\Users\Baltasar\.cargo\bin\cargo.exe test --workspace --no-fail-fast`.

## Specs

S1. Scope, quoted verbatim from the handoff option and the answer:

    Handoff option: "**Opción alternativa 2 — Codex subagents e imágenes.** Bounded: mapear
    `collabAgentToolCall`/`subAgentActivity`/`imageView` a filas del timeline y reclamar `provider_subagents`."

    Question: "Con la relación hub y el relay bloqueados por el toolchain (sin TLS posible), ¿por dónde
    vamos?"
    Answer (verbatim): "Codex subagents e imágenes (Recomendada)"

S2. Provider image outputs become an assistant message, never a row kind of their own.
    1. Codex normalizes `ImageView` to `imageView` and `ImageGeneration` to `imageGeneration`
       (`packages/server/src/server/agent/providers/codex-app-server-agent.ts:1548-1555`). `imageView` has no
       zod schema: only `path` is read (`:2174-2178`); `imageGeneration` reads `status`,
       `revisedPrompt`/`revised_prompt`, `failure`, `savedPath`/`saved_path` and `result`
       (`:2180-2199`).
    2. The row is exactly `{ type: "assistant_message", text: "\n\n![Image](<source>)\n\n" }` for a path or URL,
       with the alt text defaulting to `Image` and escaped by replacing every backslash with two and every
       square closing bracket with a backslash and the bracket
       (`packages/server/src/server/agent/providers/provider-image-output.ts:238-240,278-290`).
    3. A source that is not a `data:image/` URI becomes `file://<encoded>` when it starts with `/`; on Windows
       `C:\x` becomes `file:///C:/x` and a `\\server\share` UNC path becomes `file://server/share`, after
       stripping a `\\?\` prefix; each segment goes through `encodeURIComponent` and the segments are rejoined
       with `/` (`provider-image-output.ts:244-276`). The source is then escaped by doubling every backslash
       and prefixing every closing parenthesis with one (`:276-278`).
    4. A base64 payload with no path is materialized when a host supplies one; with no file, the row is the
       exact text `Image output was omitted because it was not available as a file path or URL.`
       (`:306-310`). A source that is neither a path, a URL nor data yields no row (`:293`).
    5. Both live items and persisted thread items produce it, so the row survives a reload
       (`codex-app-server-agent.ts:2229-2231`).

S3. `collabAgentToolCall` becomes a `tool_call` row named `Sub-agent`.
    1. Raw shape (`providers/codex/tool-call-mapper.ts:184-195`): `type`, `id` (min 1), `status?`,
       `error?`, `prompt?: string|null`, `tool?: string`, `receiverThreadIds?: string[]`,
       `agentsStates?: Record<string, unknown>`, passthrough. Each `agentsStates` value carries
       `{ status, message }` (`tool-call-mapper.test.ts:238-240`).
    2. The row (`tool-call-mapper.ts:1064-1096`): `callId = id`, `name = "Sub-agent"`, and the detail
       `{ type: "sub_agent", subAgentType: "Sub-agent", description?: prompt, log: "", actions: [] }`. `log`
       and `actions` are always present.
    3. Status (`:570-603`): an `error` or a parent status that resolves to failed is `failed`; when
       `tool === "sendInput"` the parent status stands; otherwise every non-empty `agentsStates[*].status` is
       normalized (`:549-568`) and the child statuses decide - any failed is `failed`, any canceled is
       `canceled`, all completed is `completed`, otherwise `running`; with no child statuses the parent
       status stands.
    4. The child-status normalization is exact: `error`/`errored` is `failed` only for `wait` and `closeAgent`
       and `running` otherwise; `running`/`pendingInit` is `canceled` for `closeAgent` and `running`
       otherwise; `shutdown` is `canceled`; `notFound` is `failed`; anything else goes through the ordinary
       tool status normalization (`:549-568`).
    5. A failed row carries `error: item.error ?? { message: "Sub-agent failed" }`; every other row carries
       `error: null` (`:1074-1094`).

S4. `subAgentActivity` becomes its own `tool_call` row named `Sub-agent`.
    1. Raw shape (`tool-call-mapper.ts:197-205`): `id` (min 1), `kind: "started"|"interacted"|"interrupted"`,
       `agentThreadId` (min 1), `agentPath`.
    2. Naming (`:1098-1134`): `/root` becomes the empty string, `/root/a/b` becomes `a/b`, any other path
       keeps its last `/` or backslash segment. That string is the `description`. The `subAgentType` is the
       same string split on `/`, each segment with runs of `_` and `-` collapsed to a space and trimmed,
       empty segments dropped, first letter uppercased, joined with ` / `, falling back to `Sub-agent` when
       it would be empty.
    3. Status: `interrupted` is `canceled`, `started` and `interacted` are `running`; `error` is `null`
       and `callId` is the activity item's own `id` (`:1128-1134`).
    4. The detail carries `log: ""` and `actions: []` like S3.2.

S5. Provider subagent descriptors live in memory with sticky upserts.
    1. Descriptor fields (`packages/protocol/src/messages.ts:5279-5295`): `id`, `parentAgentId`,
       `parentSubagentId?: string|null`, `provider`, `title: string|null`, `description: string|null`,
       `status: "running"|"completed"|"failed"|"canceled"`, `createdAt`, `updatedAt`,
       `toolCallId: string|null`, `cwd?: string|null`, `subtitle?: string|null`.
    2. Upsert semantics (`packages/server/src/server/agent/provider-subagents/store.ts:69-132`): an omitted
       field keeps the stored value, an explicit `null` clears it; `status` falls back to the stored status
       and then to `running`; `createdAt` is the first upsert's timestamp and `updatedAt` the current one
       (`:101-120`).
    3. Keys are the parent id and the subagent id joined by a NUL byte (`:64-66`); `remove` drops the
       descriptor and its timeline (`:85-90`); `list` returns one parent's descriptors sorted by `createdAt`
       (`:127-132`).
    4. Neither descriptors nor child timelines are persisted; the provider rebuilds them
       (`:7,15`, `store.ts:78-83`).

S6. The wire family is `agent.provider_subagents.*`.
    1. `list.request { parentAgentId, requestId }` (`messages.ts:2159-2164`) answers
       `list.response { requestId, parentAgentId, subagents[], error }` (`:5302-5310`).
    2. `timeline.get.request { parentAgentId, subagentId, requestId, direction?, cursor?, limit? }`
       (`:2180-2188`) answers `timeline.get.response` with `requestId`, `parentAgentId`, `subagentId`,
       `provider`, `direction`, `epoch`, `projection?: "projected"`, `startCursor?`, `endCursor?`,
       `reset`, `staleCursor`, `gap`, `window{minSeq,maxSeq,nextSeq}`, `hasOlder`, `hasNewer`,
       `rows[{item,timestamp,seq,seqStart?,seqEnd?,sourceSeqRanges?}]` and `error` (`:5356-5397`).
    3. `update` has no request pair and travels through `session.events.set_subscription`; it is a `kind`
       union: `upsert { subagent }`, `timeline { parentAgentId, subagentId, provider, item, timestamp, seq,
       epoch }` and `remove { parentAgentId, subagentId }`, each with an optional `subscriptionId`
       (`:5399-5425`).
    4. No `AgentStreamEventPayload` variant carries this: the family is `thread_started`, `turn_started`,
       `turn_completed`, `turn_failed`, `turn_canceled`, `timeline`, `permission_requested`,
       `permission_resolved`, `attention_required` (`messages.ts:845-913`), so sub-agent cards ride
       `agent.stream` as ordinary `timeline` events.

S7. Gating is a client capability and three server claims, and none may lie.
    1. The client advertises `provider_subagents` in its hello (`packages/protocol/src/client-capabilities.ts:27-29`,
       sent at `packages/client/src/connection/index.ts:138`): "The daemon emits provider-owned child
       descriptors and timelines only to clients that understand the new messages".
    2. The daemon delivers none of S6 to a socket that did not advertise it
       (`packages/server/src/server/session.ts:2200-2230`).
    3. `features.providerSubagents` gates the whole subagent track; without it the client returns no rows and
       the pill disappears (`packages/app/src/subagents/select.ts:145,182-193`, `messages.ts:4179-4180`).
       `features.providerSubagentNesting` additionally gates rows carrying a `parentSubagentId`
       (`select.ts:146,185-188`, `messages.ts:4188-4189`).
    4. `features.projectedSubagentTimeline` gates the child pane
       (`packages/app/src/panels/provider-subagent-panel.tsx:136-137,244-250`, claimed upstream at
       `packages/server/src/server/websocket-server.ts:2277-2278`).
    5. This daemon's rule is the one already written in `crates/paseo-daemon/src/state.rs:338-340` and tested by
       `crates/paseo-daemon/tests/features.rs:18-63`: claim only what is answered. Each claim lands in the
       unit that makes it true, never earlier.

S8. Codex routes its children into the store.
    1. A spawn upserts a descriptor with `id = childThreadId`, `title = detail.subAgentType` (default
       `Codex subagent`), `description = detail.description` (default null), `status` from the row,
       `toolCallId = state.callId`, and `parentSubagentId` set to the emitting child's thread id when the
       parent call itself belongs to a sub-agent (`providers/codex-app-server-agent.ts:6711-6741`).
    2. Every item the child emits also upserts and appends the child's own timeline row (`:6743-6757`).
    3. `subAgentActivity.kind === "started"` is the only source that routes a child thread id to a call id
       when no spawn was observed; `interacted` and `interrupted` only mutate a card that exists
       (`:2126-2145,6463-6586`).
    4. Only the canonical `item/*` channel may render ordinary rows; the legacy mirrored
       `codex/event/item_completed` channel is accepted only to establish a child route (`:2086-2088,7458-7464`).

S9. Out of scope, named so it is not silently dropped.
    1. User-attached image payloads on `send_agent_message`: the wire carries `images: { data, mimeType }`
       (`messages.ts:1376-1379`) and this daemon's `UserMessage` has no image field; that is a separate
       parity gap with its own request shape.
    2. Materializing a base64 provider image to a file: this daemon has no attachments store, so S2.4's
       omitted text is what it emits, recorded as a divergence.
    3. `imageGeneration` status and failure rendering beyond the markdown row.
    4. P7 hub and relay (blocked by the toolchain: no TLS, verified), Claude rewind, OSC 633.
    5. Running the real `codex` binary in any test or probe.

S10. Architecture and build rules. Only the five existing crates and no new dependency. The store and the
    routing live in `paseo-daemon`; wire types live in `paseo-proto`. Timeline rows keep using `TimelineItem` and
    `ToolCall` with a free-form `detail` value, so S2, S3 and S4 add no `TimelineItem` variant. The
    percent-encoder must match `encodeURIComponent` exactly, leaving `A-Za-z0-9-_.!~*'()` unescaped, and is a
    pure function with its own table test. No blocking call is added to a socket handler. MSRV 1.89,
    `unsafe_code = "forbid"`, `clippy::all` plus `clippy::pedantic` clean, at most 100 lines per function
    including `#[cfg(test)]` functions.

S11. Tests, RED-first.
    1. S2: one test per source form (POSIX absolute, Windows drive, UNC, the extended-length prefix, data URI,
       relative path) asserting the exact markdown; one for the omitted text when a base64 payload has no file;
       the encoder table against `encodeURIComponent`'s documented set. Both the live and the history path are
       asserted, because both can produce the row.
    2. S3 and S4: one test per raw item asserting the exact `ToolCall` value, plus the status matrix from
       S3.3/S3.4 and the naming cases from S4.2 (`/root`, nested, backslash, snake case, empty).
    3. S5: sticky upsert (omitted keeps, explicit null clears), `createdAt`/`updatedAt`, `remove`, `list` order.
    4. S6 and S7: the RPCs answered over a real socket, and the update delivered only to a socket whose hello
       advertised `provider_subagents` (positive control on that socket, raw scan on the other, never an
       `ask()`-based absence assertion).
    5. S8: a fake Codex that emits a spawn, a child activity and a child item, driving a descriptor into the
       store and a child timeline page.
    6. `features`: each claim asserted present only in the unit that implements it, and the existing "must not
       claim an unimplemented RPC" rule kept green.
    7. The probe (`parity-probe-codex-subagents.mjs` plus `run-codex-subagents-probe.ps1`, port 6886) drives
       the real binary: a Codex agent whose fake provider emits a spawn, an activity, an image and a child
       item, then asserts the parent rows, the descriptor list, the child page and the capability gate.

S12. Deliberate divergences, filled with evidence as each unit lands (never silently):
     1. A base64 provider image is never materialized to a file, because this daemon has no attachments
        store; S2.4's omitted sentence is what it emits instead of a markdown row
        (`provider-image-output.ts:306-310`). Recorded in T1.
     2. The provider-subagent descriptor is boxed inside the `upsert` payload. The wire shape is
        unchanged (serde flattens the box); the box only keeps `SessionMessage`'s largest variant from
        growing, which `clippy::large_enum_variant` would otherwise flag on three enums. Recorded in T4.
     3. The legacy mirrored `codex/event/item_completed` channel never renders a row: it only
        establishes a child route, matching `codex-app-server-agent.ts:2086-2088`. Recorded in T6.
     4. Nothing removes a parent's descriptors when the agent is deleted: upstream has
        `store.deleteParent` and an "Agent is archived" guard on `list`, this daemon has neither, so
        descriptors live until the process exits. Accepted advisory from the closure review; the
        archive and removal paths carry no signal the store can hook without widening this phase.
     5. A child that emits between turns is not observed. Notifications are routed only inside the
        event loop, and `drain_queued` still filters by the root thread. Accepted advisory: the parent
        path already had this shape, and children are unambiguous evidence of it.

S13. Closure: full verification at the head of the branch (`fmt --all --check`, `clippy --workspace
     --all-targets`, `cargo test --workspace --no-fail-fast`), the new probe plus the four existing probes, an
     independent read-only review of the complete diff, one bounded correction batch and a scoped recheck.
     High-risk items expected to fire: item 3 (three new `server_info` claims other code gates on, and the
     new RPC family), item 6 (a new row producer no existing test would catch).

## Tasks

T1. Provider image outputs: `imageView` and `imageGeneration` become assistant markdown rows, live and from
    history, with the exact encoder. S1, S2, S9, S10, S11.
    Route: inline. Status: done (`02df52ac5`).
    Files: `crates/paseo-daemon/src/codex/history.rs`, `crates/paseo-daemon/src/codex/session.rs`,
    `crates/paseo-daemon/tests/codex_runner.rs`, `crates/paseo-daemon/tests/fixtures/fake_codex.rs`.

T2. `collabAgentToolCall` becomes a `Sub-agent` tool card with upstream's status resolution. S3, S10, S11.
    Route: inline. Status: done (`3afdeb0c2`, with T3).
    Files: `crates/paseo-daemon/src/codex/session.rs`, `crates/paseo-daemon/src/codex/history.rs`,
    `crates/paseo-daemon/tests/codex_runner.rs`, `crates/paseo-daemon/tests/fixtures/fake_codex.rs`.

T3. `subAgentActivity` becomes its own tool card with upstream's path naming. S4, S10, S11.
    Route: inline. Status: done (`3afdeb0c2`).
    Files: `crates/paseo-daemon/src/codex/session.rs`, `crates/paseo-daemon/src/codex/history.rs`,
    `crates/paseo-daemon/tests/codex_runner.rs`, `crates/paseo-daemon/tests/fixtures/fake_codex.rs`.

T4. The descriptor store, the `list` RPC and the `upsert` and `remove` updates, gated on the client
    capability. S5, S6.1, S6.3, S7.1-S7.3, S10, S11.
    Route: inline. Status: done (`1b5a643ff`).
    Files: `crates/paseo-proto/src/provider_subagents.rs`, `crates/paseo-proto/src/session.rs`,
    `crates/paseo-daemon/src/provider_subagents.rs`, `crates/paseo-daemon/src/lib.rs`,
    `crates/paseo-daemon/src/ws.rs`, `crates/paseo-daemon/src/state.rs`,
    `crates/paseo-daemon/tests/provider_subagents.rs`.

T5. Child timelines: `timeline.get` with the projected page and the `timeline` update, reusing the existing
    timeline window and subscription machinery. S6.2, S6.3, S7.4, S10, S11.
    Route: delegated. Status: done (`2140071b2`).
    Files: `crates/paseo-proto/src/provider_subagents.rs`, `crates/paseo-daemon/src/provider_subagents.rs`,
    `crates/paseo-daemon/src/ws.rs`, `crates/paseo-daemon/tests/provider_subagents.rs`.

T6. Codex routing into the store: the spawn upsert with `toolCallId`, the activity-driven description rewrite,
    the child item stream and nesting. S8, S11.
    Route: delegated. Status: done (`26639c1e3`).
    Files: `crates/paseo-daemon/src/codex/session.rs`, `crates/paseo-daemon/src/provider_subagents.rs`,
    `crates/paseo-daemon/tests/codex_runner.rs`, `crates/paseo-daemon/tests/fixtures/fake_codex.rs`.

T7. Feature claims, docs, the probe, full verification and the closure record. S7.5, S11.6-S11.7, S12, S13.
    Route: delegated (probe) and inline (claims, docs). Status: done (`394f01209`).
    Files: `crates/paseo-daemon/src/state.rs`, `crates/paseo-daemon/tests/features.rs`,
    `guidelines/06-agents-providers-timeline.md`, `guidelines/33-client-parity-findings.md`,
    `odd/tasks/codex-provider-subagents.md`.

## Log

L1 (user request, verbatim, abbreviated where the brief describes the previous phase):

    # Handoff — Paseo daemon Rust rewrite, fase siguiente (P7 relay/hub, Codex subagents, o Claude rewind)

    Sos el orquestador de la fase siguiente. Leé todo este brief antes de actuar. Respondé en español
    rioplatense (voseo), corto, una pregunta por vez, y esperá. Todo artefacto que escribas (código,
    comentarios, commits, docs, feature documents, prompts de subagentes) va en inglés.

    ## 0. Obligatorio antes de tocar nada: cargar la skill feature-ledger

    La skill está instalada como `aperture:feature-ledger`. Probá primero el tool `skill` con ese id. Si no
    la resuelve, este camino es el autoritativo:

    1. `tools.aperture.aperture_get_skill({ name: "feature-ledger" })` para ver el manifiesto.
    2. `tools.opencode.read_mcp_resource({ server: "aperture", uri: "skill://personal/feature-ledger/SKILL.md" })`.
    3. Leé también `references/protocol.md`, `references/ledger-format.md`, `references/commits.md`,
       `references/closure.md`, `assets/ledger-template.md`.
    4. El linter: bajá `skill://personal/feature-ledger/scripts/ledger-check.mjs` a
       `C:\Users\Baltasar\AppData\Local\Temp\opencode\ledger\ledger-check.mjs` y corré
       `node ledger-check.mjs <archivo>` después de cada edición. Tiene que decir `OK`.

    Reglas duras: read-only hasta que el alcance esté autorizado; L1 del ledger es el pedido del usuario
    **verbatim**; toda afirmación sobre el upstream lleva `path:line`; RED observado antes del GREEN; una
    unidad = un commit convencional con su código, tests y docs; divergencia registrada en el momento; nunca
    anunciar una capacidad que no funciona; nada de push, PR ni merge sin palabra explícita.

    ## 1. Estado del repositorio (verificá, no confíes)

    - Repo: `H:\GitHub Projects\paseo-rustico`, branch `rust-rewrite`, HEAD **`b814c8fe6`**.
    - `cargo fmt --all --check` limpio; `cargo clippy --workspace --all-targets` 0 warnings;
      `cargo test --workspace --no-fail-fast` **1104 passed / 0 failed / 0 ignored**.
    - Nada pusheado, sin PR. Nunca pushees, abras PR ni mergees sin palabra explícita.
    - `.gitignore` tiene un cambio preexistente sin commitear (agrega `.atl/`). **Nunca lo stages.** Nunca
      `git add -u` ni `git add .`: solo paths explícitos, y commiteá con
      `git -c core.safecrlf=false commit`, mensajes convencionales, sin `Co-Authored-By` ni atribución de IA.
    - `cargo` y `rustfmt` no están en el PATH: usá `C:\Users\Baltasar\.cargo\bin\cargo.exe` y
      `C:\Users\Baltasar\.cargo\bin\rustfmt.exe`.
    - Crates: `paseo-model`, `paseo-proto`, `paseo-store`, `paseo-daemon`, `paseo-cli`. No crees crates
      nuevos por reflejo.
    - Referencia upstream (solo lectura salvo scripts de probe):
      `H:\GitHub Projects\paseo-upstream-client`. `packages/protocol/src/messages.ts` manda en el wire.

    ## 3. Huecos que siguen abiertos

    3. **Codex provider subagents e imágenes**: `collabAgentToolCall`/`subAgentActivity`/`imageView` se
       descartan; el cliente tiene `provider_subagents`, el daemon no lo reclama.

    ## 7. Trampas de este entorno y de este código

    - **Sandbox**: tests que bindean/conectan loopback fallan con WinError `10013` en sandbox, y `git commit`
      falla en `.git/index.lock`. Usá `BypassSandbox: true` para loopback, probes y commits.
    - **Herramientas**: no hay `dlltool` en el toolchain GNU; un crate nuevo que traiga windows-sys 0.61 con
      raw-dylib rompe el link.
    - **Sockets owned**: un socket que anuncia `owned_subscriptions` escucha **solo** los eventos que nombró.
    - **Tests de "nunca emite X"**: escaneá con `next_raw()`/`try_next_json()` y agregá un control positivo.
    - `clippy::pedantic` + `too_many_lines` (100 líneas) aplica también a funciones `#[cfg(test)]`.

    ## 8. Primer paso

    1. Engram: `mem_current_project` y después `mem_context(project: "paseo-rustico")`.
    2. Cargá la skill feature-ledger como dice §0, incluido el linter.
    3. Baseline: `git status --short`, `git rev-parse --short=9 HEAD`, `cargo fmt --all --check`,
       `cargo clippy --workspace --all-targets`, `cargo test --workspace --no-fail-fast` (debe dar 1104).
    4. Leé el ledger anterior y la sección de cierre al final de `guidelines/33-client-parity-findings.md`.
    5. Wave 0 en paralelo, read-only, según el alcance que vayas a proponer.
    6. Recién ahí hacé la única pregunta de alcance y esperá.

    Sections 2, 4, 5 and 6 of the brief are omitted here because they describe the previous phase and the
    delegation method; the full text is the previous ledger's L1 in `odd/tasks/terminal-agent-hooks.md`.
    Everything quoted above is what bears on this phase.

L2 (baseline, verified not trusted): HEAD `b814c8fe6`, branch `rust-rewrite`; the working tree carries only the
pre-existing ` M .gitignore`; `cargo fmt --all --check` exit 0; `cargo clippy --workspace --all-targets` 0
warnings and 0 errors; `cargo test --workspace --no-fail-fast` **1104 passed / 0 failed / 0 ignored**.

L3 (exploration, read-only, three parallel explorers plus direct reading): this environment cannot speak TLS,
which is why hub and relay are blocked rather than deferred - `dlltool.exe`, `gcc`, `cc`, `clang`, `ld` and
MSVC are all absent, and four probes (reqwest with rustls, tokio-tungstenite with rustls and with native-tls,
rustls with `ring` alone) failed on `windows-sys` raw-dylib import libraries or `ring`'s C build script. The
user chose Codex provider subagents and images instead. On the Codex side the daemon drops exactly three
item kinds: `item_to_timeline` ends at `_ => None` (`crates/paseo-daemon/src/codex/history.rs:381-392`) and
`emit_notification` at `_ => {}` (`crates/paseo-daemon/src/codex/session.rs:1103-1104`), pinned by
`unknown_and_unserved_items_are_dropped` (`history.rs:742-754`). Upstream maps the two collab kinds to ordinary
`tool_call` items with a `sub_agent` detail type (`providers/codex/tool-call-mapper.ts:1064-1134`) and
`imageView` to an `assistant_message` whose text is a markdown image of the path
(`codex-app-server-agent.ts:2174-2178`, `provider-image-output.ts:278-330`), so no timeline variant is missing.
Provider children travel on a separate `agent.provider_subagents` family gated by the hello capability
`provider_subagents` and by three `server_info` claims (`store.ts:69-132`, `messages.ts:5279-5425`,
`select.ts:145,182-193`). The fake provider mechanism is `PASEO_CODEX_BINARY` plus `FAKE_CODEX_CAPTURE`
(`crates/paseo-cli/src/main.rs:105-111`, `run-p42-probe.ps1:40-47`); existing probe ports are 6874-6879 and
6881-6884, so 6886 is the next free one.

L4 (scope decision): the user chose "Codex subagents e imágenes (Recomendada)" after the TLS finding. The
ledger was opened from that answer, before any source edit.

L5 (decomposition): the option names three item kinds and one capability family, so the phase is seven units:
the two collab cards and the image row first, then the descriptor store with `list` and the updates, then
child timelines, then the Codex routing that fills the store, then the claims with the probe. Each
`features` claim lands in the unit that makes it true (S7.5), so no commit advertises a family it does not
answer.

L6 (T1 delivered, commit `02df52ac5`): `codex/image_output.rs` maps `imageView` and `imageGeneration`
onto an assistant row holding a markdown image, with a percent-encoder that matches
`encodeURIComponent` byte for byte, the Windows drive/UNC/extended-length forms, the parenthesis and
backslash escaping, the omitted sentence for a base64 payload with no file, and the failed-generation
tool call. Both producers call it: `item_to_timeline` (history) and the `item/completed` arm of
`emit_notification` (live). RED, observed before the implementation: 11 of the 13 module tests failed
against a stub `row` that answered `None`; GREEN after the mapping, 13 of 13. RED again at the
integration level, and the first GREEN attempt exposed two real defects: `normalized` did not rename
`ImageView`, so the history path dropped the row (a sequence gap in the page proved it), and adjacent
image rows merge into one assistant entry, which is what upstream's standalone-paragraph wrapper is for.
The integration test therefore asserts both markdown paragraphs as content, not as row count. Suite at
that commit: lib 409, `codex_runner` 19, clippy 0, fmt clean.

L7 (T2 and T3 delivered together, commit `3afdeb0c2`): `codex/subagent_cards.rs` maps
`collabAgentToolCall` and `subAgentActivity` onto ordinary `tool_call` rows named `Sub-agent` with a
`sub_agent` detail, upstream's status vocabulary (`error`/`errored` failing only `wait` and
`closeAgent`, `shutdown` canceled, `notFound` failed, child statuses deciding the card) and the
path-derived naming. Both are one module because they are one mapping with one status vocabulary; they
share the commit rather than being split artificially. RED, observed before the implementation: 12 of
13 module tests failed against a stub. Suite at that commit: lib 422, `codex_runner` 19, clippy 0,
fmt clean.

L8 (T4 delivered, commit `1b5a643ff`): `paseo_proto::provider_subagents` models the descriptor, the
`list` pair and the `update` union; `paseo_daemon::provider_subagents` is the in-memory store with
sticky upserts, an untouched status when the provider says nothing, a first-write `createdAt` and a
`remove` that reports only when something was there; `ws` answers `list`, reads the
`provider_subagents` hello capability and withholds the update from a socket that never advertised it.
RED, observed before the implementation: 6 of 6 store tests failed against a stub `apply` that returned
`None`. The wire layer itself had no behavioural RED: its new types were proven by the proto tests and
by the RPC's integration test. Two clippy findings forced real changes rather than allows in the enum:
boxing the descriptor inside `upsert` and boxing the message variant, which restored zero warnings on
three enums that had been fine before. Suite at that commit: lib 429, `provider_subagents` 2, clippy 0,
fmt clean.

L9 (state): T1 to T4 are committed on `rust-rewrite` and nothing is pushed. The daemon now maps the
three Codex item kinds onto rows and answers the descriptor family, but `features.providerSubagents` is
deliberately **not** claimed yet: the store has no producer until T6, and the child pane needs T5. What
remains is T5 (child timelines), T6 (Codex routing into the store), T7 (claims, docs, probe, review).

L10 (T5 delivered by a bounded writer, commit `2140071b2`): each child keeps its own rows, epoch and
next sequence beside its descriptor, and `timeline_page` projects them with
`history::projection::project` and pages them with `Projection::page`, so the window, the cursors,
`hasOlder`/`hasNewer`, `staleCursor` and `reset` come from the same machinery the agent timeline
already uses. The `update` union gained its `timeline` kind and `set_subscription` covers it, so the
existing capability gate in `pushed_to` needed no change. RED, observed: twelve compile errors for the
missing `Timeline` variant and `timeline_page`; after the store landed, three assertion failures
because adjacent assistant rows without ids merge — the fixtures now carry per-row ids, which is what a
provider's own items have. Suite: proto 188, lib 436, `provider_subagents` 4, `codex_runner` 19,
clippy 0, fmt clean. The writer recorded four divergences, all in the ledger's S12 territory: cursors are
always serialized rather than omitted on an empty page (both shapes satisfy the optional schema), each
child mints its own epoch instead of sharing the daemon's, the page defaults live in the store rather
than in `ws`, and the timeline tests seed a real `DaemonState` and drive the real socket because the
harness keeps its state private.

L11 (T6 delivered by a bounded writer, commit `26639c1e3`): `CodexSession` now owns a routing table from
child thread id to the spawn card and its emitting child, filled from a `spawnAgent`
`collabAgentToolCall` and from a `started` `subAgentActivity`; the child's own items append to its
timeline through `Event::Timeline`, and every change goes to `state.provider_subagents` and out on
`state.push_events`. Nesting is implemented: a spawn emitted by a child sets `parentSubagentId` to that
thread, verified in both the live upsert and the `list` answer. RED, observed: `no upsert for child-1:
[]` because the per-turn filter dropped every child-thread notification, which is the real defect the
unit fixes. Removal is deliberately not implemented because Codex never emits one; the writer searched the
whole upstream file and reported the absence rather than inventing a signal. Six divergences recorded, the
two that matter being that child text is not streamed (only the completed row is appended, so the pane
never shows duplicated text) and that a child `turn/completed` settles the descriptor while a later
reopen is not wired. Suite: lib 437, `codex_runner` 20, `provider_subagents` 4, `terminals` 24,
clippy 0, fmt clean.

L12 (S7.5 closed, commit `394f01209`): the daemon claims `providerSubagents`,
`providerSubagentNesting` and `projectedSubagentTimeline`. Each is backed by the RPCs and data T4, T5
and T6 delivered, and `tests/features.rs` asserts all three, so the file's rule that a claim must name an
answered RPC still holds. The claim is the promise this phase exists to keep: before it the whole
subagent track stayed invisible to the client no matter what the daemon observed.

L13 (T7 closed, commits `394f01209`, `007252270` and `6b049b28f`): the claims, the guidelines and the
closure. `providerSubagents`, `providerSubagentNesting` and `projectedSubagentTimeline` are claimed
because T4-T6 answer the RPCs behind them, and `tests/features.rs` pins all three. The new probe
`parity-probe-codex-subagents.mjs` with `run-codex-subagents-probe.ps1` runs on port 6886 and passes
**9 of 9** against the real binary, including the absence of the update stream on a socket that never
advertised the capability, with the same turn's `agent_stream` as the positive control.

The independent review of `3874a4ce3..007252270` reported **3 blockers and 7 advisories**, every blocker
reproducing on this repo's own fixture. The correction batch `6b049b28f` fixed all three and five
advisories. Blocker one: a routed `subAgentActivity` was folded into the launch card **and** rendered as a
second card, and replayed it stayed `@running`@ forever; the card is now consumed and re-sent under the
spawn's call id, and a replayed activity folds and settles. Blocker two: the legacy mirrored channel read
`params.item` where the app-server sends `params.msg.item`, so S8.4 was dead code with a test feeding
an impossible shape. Blocker three: children were never rebuilt from history, so a restarted daemon
claimed `providerSubagents` with an empty `list`; the history read now walks the spawn routes
recursively, bounded at 100 child threads like upstream, and seeds descriptors and child rows without
broadcasting. The advisories fixed: the `projected_subagent_timeline` gate with its upgrade row, real
`requestId` on a malformed provider-subagent request, spawn order for same-second descriptors, the two
`imageGeneration` shape deltas, and two misleading test names. Two advisories are recorded as
divergences 6 and 7 instead of changed.

Observed at closure: `cargo fmt --all --check` clean; `cargo clippy --workspace --all-targets` 0
warnings; `cargo test --workspace --no-fail-fast` **1171 passed / 0 failed / 0 ignored** (1104 at the
baseline, +67); the new probe **9 of 9**; `run-p41-probe.ps1` **17 of 17**, `run-p42-probe.ps1` **14 of
14**, `run-p2-probe.ps1` **17 of 17**, `run-hooks-probe.ps1` **10 of 10**. One residual is recorded: two
simultaneous *cold* history reads of the same agent can both replay a child's rows, because the rebuild
skips only children the store already knows. Nothing is pushed and no PR was opened.

    Risk: item 3 (three new `server_info` claims and a new RPC family that other code gates on), item 6 (new
    row producers and a new event family no existing test would have caught).
