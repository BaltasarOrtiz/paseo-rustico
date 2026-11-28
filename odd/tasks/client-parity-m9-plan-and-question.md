# Client parity M9 — plan and question permissions

Objective: the two permission kinds the app already knows how to render stop being refused, an
approved plan moves the agent to `acceptEdits`, and a question's answers reach the model under the
keys it expects. Branch `rust-rewrite`. One conventional commit per unit; no push and no pull
request. Test runner: `cargo test --workspace --locked`.

## Specs

S1. Scope of this document: the `plan` kind for `ExitPlanMode`, the `question` kind for
    `AskUserQuestion`, the `title`, `actions` and `metadata` fields they need, the answer translation
    for both, and the live mode change an approved plan makes. The user's ask, verbatim: "Dale
    hacemos plan/question para ver con que continuamos", and on the one open decision: "dale verifica
    con el claude para probar" — that is, take the upstream-parity route and verify the control
    message against the real binary first. Out of scope and recorded as advisories: `mode` and
    `other` kinds, the `auto` and `dontAsk` modes, a synthetic timeline entry for the plan tool call,
    and `implement_resume`.

S2. Upstream is the authority. `messages.ts` `AgentPermissionRequestPayloadSchema` (:600-613) with
    `kind: "tool" | "plan" | "question" | "mode" | "other"`, `AgentPermissionActionSchema`
    (:576-582), `AgentPermissionResponseSchema` (:584-598). Provider:
    `providers/claude/agent.ts:1161-1170` (`resolvePermissionKind`), `:1177-1201`
    (`buildClaudeQuestionPermissionSummary`), `:1207-1237` (`buildClaudePlanPermissionActions`),
    `:194-217` (`normalizeClaudeAskUserQuestionRequestInput`, the `allowOther` injection), `:237-305`
    (the answer re-keying), `:5655-5699` (request assembly), `:3253-3309` (`respondToPermission`,
    including `setMode(targetMode)` at `:3272`). App: `agent-stream/view.tsx:1490-1710` and
    `components/question-form-card.tsx:366-472` with `question-form-card-core.ts:106-136`.

S3. `kind` becomes a closed enum with the five upstream members, serialized lowercase, replacing the
    free string that is always `"tool"` today. `PermissionRequest` gains `title` and `actions`, both
    optional and omitted when absent, with `PermissionAction {id, label, behavior, variant?, intent?}`
    where `behavior` is `allow` or `deny` and `variant` is `primary`, `secondary` or `danger`.
    `metadata` already exists and now carries `planText` too.

S4. `ExitPlanMode`. Kind `plan`, no `title` (upstream sets none and the app synthesizes "Plan"), the
    `description` the CLI sends, `metadata.planText` copied from `input.plan` when it is a string, and
    exactly two actions: `reject` (`deny`, `danger`, `dismiss`) and `implement` (`allow`, `primary`,
    `implement`). `implement_resume` is never offered: it targets `bypassPermissions` or `auto`, and
    this daemon launches a `claude` process without `--dangerously-skip-permissions` unless the agent
    was created that way, so it could not honour it.

S5. `AskUserQuestion`. Kind `question`, `title` from the first question's `question` text and
    `description` from its option labels joined with `" / "`, both trimmed and omitted when empty,
    decided before anything is published. Every question in `input.questions` gains
    `allowOther: true`, because the app shows its freeform field only when that flag is present
    (`question-form-card-core.ts:67-69`) and Claude Code's schema treats "Other" as host-provided.
    No actions are sent: the app returns an empty list for `question` and renders the form instead.

S6. Answering a question. The app sends `behavior: "allow"` with `updatedInput.answers` keyed by each
    question's **header**, because that is what its form writes
    (`question-form-card-core.ts:122,126,132`). Claude's tool expects the keys to be the full question
    text. So the daemon rewrites the answers: for every question in the request it looks the answer up
    by full text first and by header second, and emits only full-text keys. `allowOther` is stripped
    from every question before the payload goes back, because it is our UI affordance and the tool
    would reject unknown input.

S7. A question answer that delivers nothing is not consumed. Upstream throws
    `ClaudeQuestionAnswerRequiredError` before deleting the pending entry, so the question stays
    answerable (`agent.ts:3255-3259`). This daemon does the same: an `allow` with no deliverable answer
    leaves the pending request in place, answers nothing to the CLI and changes nothing, so the app can
    send a real answer afterwards.

S8. An approved plan changes the mode twice over, and both were verified against the installed binary
    (Claude Code 2.1.332) with `parity-probe-set-mode.mjs`, one short turn on `claude-haiku-4-5`:
    - The record takes `acceptEdits` in `config.modeId` and `lastModeId` in one write, so the next turn
      launches with `--permission-mode=acceptEdits`, exactly like M6's mode change.
    - The live process receives a `control_request` with `subtype: "set_permission_mode"` and
      `mode: "acceptEdits"`, so the turn that just got its plan approved can actually write. The CLI
      answered `{"subtype":"success","response":{"mode":"acceptEdits"}}` and then reported
      `status permissionMode: acceptEdits`.
    The live change is fire-and-forget: a refusal is logged and the turn continues in whatever mode the
    CLI kept, which is `default` (the CLI leaves plan mode by itself on approval, observed as
    `status permissionMode: default` before the request was sent). Asking is safer than not asking.

S9. The live mode change never targets `bypassPermissions` or `auto`, and the CLI enforces the same
    rule on its own: `bypassPermissions` was refused with "Cannot set permission mode to
    bypassPermissions because the session was not launched with --dangerously-skip-permissions", and an
    unknown mode with "Cannot set permission mode: must be one of acceptEdits, auto, bypassPermissions,
    default, dontAsk, plan". Both strings are recorded here because they are the observable behaviour,
    not documentation.

S10. The refusal gate goes away. `needs_unserved_screen` and the deny it produced are removed, and the
     two tests that pinned it are replaced by tests that pin S4 to S7.

S11. The fake provider gains a question fixture and reports the control requests it receives. Its
     `!askq` prompt emits an `AskUserQuestion` shaped like the real one, and the fake's report line
     gains `control_request=<subtype>[:<mode>]` so a test can observe the live mode change without the
     real binary. Its existing report of `updatedInput` is what pins S6.

S12. No feature flag is claimed. The app renders both kinds off the permission request itself, and the
     kinds arrive whether or not any flag is set.

S13. The RED tests come first and are observed failing: today both tools are denied with
     `<tool> needs a screen this daemon does not serve yet` and the app never sees a request.

S14. Conventional commits, no `Co-Authored-By`; no push or PR.

## Tasks

| ID | Task | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T13.1 | Wire: `kind` enum, `title`, `actions` | S2, S3 | delegated writer | done `6a04321e3` |
| T13.2 | Build the plan and question requests instead of refusing them | S4, S5, S10 | delegated writer | done `39bd7afb7` |
| T13.3 | Answer a question: re-key the answers, strip `allowOther` | S6, S7 | delegated writer | done `4ae679c24` |
| T13.4 | An approved plan moves the live process and the record to `acceptEdits` | S8, S9 | delegated writer | done `80196aade` |
| T13.5 | Record the findings and the probe in `guidelines/33` | S8, S9 | inline | done |

Route declaration: the five units all edit `permissions.rs` and the same request/answer path, so they
are not independent units for parallel writers; they run through one delegated writer, one commit per
unit, and the parent verifies each commit.

## Log

L1 (2026-11-28, user): "Dale hacemos plan/question para ver con que continuamos", then "dale verifica
    con el claude para probar" — authorizing one short real session to settle whether the live mode
    change is servable instead of guessing.
L2 (2026-11-28): baseline for this unit is the M8 tree: fmt clean, clippy 0 warnings, 232 tests
    passing.
L3 (2026-11-28): exploration found the whole refusal is four lines
    (`crates/paseo-daemon/src/permissions.rs:36-39` and `:171-179`), that `kind` is a free string always
    written as `"tool"` (`:69`), that `title`/`actions` do not exist in `crates/paseo-proto/src/
    permissions.rs` at all, and that the only end-to-end coverage is `ExitPlanMode` through `!askplan`
    — nothing exercises `AskUserQuestion`.
L4 (2026-11-28): the CLI bundle was searched before spending anything: the control protocol's own
    schema strings name `set_permission_mode` with its error codes, and the docs say it is honoured
    only from the process that owns stdin — which is this daemon. One string raised doubt: a transport
    capability table lists `direct` with `setPermissionMode: false`. That doubt is why the next log line
    exists instead of a design based on a grep.
L5 (2026-11-28): `parity-probe-set-mode.mjs` spawned the real CLI once (`--permission-mode=plan
    --permission-prompt-tool=stdio --model=claude-haiku-4-5`) in a scratch directory, answered the plan
    approval, then asked for three mode changes. Observed, in order: the raw `ExitPlanMode` input
    (`{plan, planFilePath}`); `status permissionMode: default` immediately after the approval, so the
    CLI leaves plan by itself; `set_permission_mode acceptEdits` → success with `{mode: "acceptEdits"}`
    and a `status` line confirming it; `bypassPermissions` → refused for the missing launch flag; an
    unknown mode → refused with the five valid names, which include `auto` and `dontAsk`. The probe file
    stays next to the other probes as the evidence for S8 and S9.
L6 (2026-11-28): two consequences of that evidence. `implement_resume` is not offered (S4) because its
    only targets are the two modes the live change cannot reach; and the live change is sent
    fire-and-forget (S8) because a refusal is harmless — the CLI has already left plan mode and asks for
    permissions instead of granting them.
L7 (2026-11-28): RED observed per unit: the proto target failed to compile on five missing items
    (`PermissionKind`, `PermissionAction`, the `title` and `actions` fields); `tests/permissions.rs`
    timed out waiting for a permission frame because both tools were still denied (`8 passed; 2
    failed`); the re-keying test saw `updatedInput={"answers":{"Provider":"Claude"}}` with the header
    still the key (`10 passed; 2 failed`); and the approval test saw no `control_request` at all (`13
    passed; 1 failed`). GREEN: proto 50, `tests/permissions.rs` 14.
L8 (2026-11-28): observed after the code: `cargo fmt --check` clean, `cargo clippy --workspace
    --all-targets` 0 warnings, `cargo test --workspace` 242 passed and 0 failed (232 before, plus 5
    proto and 5 permissions integration).
L9 (2026-11-28): the ordering of the two writes was settled with a second probe run rather than with
    the test's convenience. The fake stops reading when it answers, so only a mode request sent before
    the approval shows up in its report; the probe ran the pair in both orders against the real CLI and
    both were accepted, so the daemon keeps the observable order (mode request, then the approval).
L10 (2026-11-28): `parity-probe-plan-question.mjs` closed the unit against the real client library:
    fifteen steps passed against a daemon with the fake `claude`. The daemon was stopped by the pid
    that listened on the port, and no `fake-claude` or `claude` process of this run survived.

Risk: item 2 (an approval grants a running turn permission to edit without asking, which is the
largest privilege movement in this daemon so far) and item 3 (the permission payload gained a closed
`kind` enum plus `title` and `actions`). The movement is bounded: only `acceptEdits`, never
`bypassPermissions` or `auto`, and the CLI refuses the bypass change even if the daemon asked for it.
