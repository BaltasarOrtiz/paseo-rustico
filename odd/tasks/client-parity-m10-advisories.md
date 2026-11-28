# Client parity M10 — the remaining advisories

Objective: close the six small defects the mission lists and the earlier units kept deferring, each
with a test that fails first. Branch `rust-rewrite`. One conventional commit per unit; no push and no
pull request. Test runner: `cargo test --workspace --locked`.

## Specs

S1. Scope of this document, quoting the user's list verbatim: "reinicio del daemon deja un agente como
    `running`", "el mensaje del usuario del timeline no trae `clientMessageId`", "`page.limit: 0`
    aceptado", "timestamps comparados como strings", "`statusEnteredAt` de un `done` visto por primera
    vez es `null`", "el catálogo de modos no incluye `auto`". The user's ask, verbatim: "arregla esos
    advisories que quedan". Out of scope: `clear_agent_attention`, `directorySync`, `ownedSubscriptions`,
    the changes panel, terminals, other providers.

S2. Upstream is the authority. `messages.ts` `AgentTimelineItemPayloadSchema` (`:792-796`),
    `CreateAgentRequestMessageSchema` (`:1943`), `fetch_agent_timeline_request` (`:2132-2143`,
    `limit: nonnegative` with "0 means all matching rows"), `fetch_agents_request` paging
    (`:1437`, `limit: positive().max(200)`), `AgentModeSchema`. Provider catalog order and labels:
    `providers/claude/agent.ts:412-438`.

S3. A restart settles a status it cannot be still running. On load, a `lastStatus` of `running` or
    `initializing` becomes `idle`: no turn survives a restart, and a record that says otherwise makes
    the app spin forever. The record is rewritten to disk so the next reader sees the truth.

S4. A restart also clears an attention that cannot be answered. `pendingPermissions` is in-memory only
    (`#[serde(skip)]`), so after a restart an agent can carry `attentionReason: permission` with no
    question to answer — a card the app cannot dismiss. That attention is cleared; `finished` and
    `error` attention is kept, because it still describes what happened.

S5. The timeline's `user_message` carries the client id the caller sent with the message. The id arrives
    as `create_agent_request.clientMessageId` and as `send_agent_message_request.messageId` — upstream
    names the two fields differently and folds both into the run's client message id, and this daemon's
    proto already calls the second one `message_id`, which it drops today. The daemon keeps, per agent,
    the ids it was given with the text they were given for, and the projection attaches an id to the
    user row whose text matches, in order, using each stored id at most once. The mapping is recomputed
    on every projection and never consumed, so fetching the same page twice yields the same answer, and
    a row whose text matches nothing stays as it is today. It is in-memory only: after a restart the
    association is gone, which is an advisory.

S6. The directory page never answers zero rows for an illegal limit. Upstream requires
    `limit: positive()`, so a `page.limit` of `0` is not a request for an empty page; this daemon
    truncates to zero and answers with nothing. A limit below one is treated as absent and the default
    applies. The timeline's own `limit: 0` keeps meaning "every matching row", which is what upstream
    documents and what `a_limit_of_zero_serves_everything` already pins.

S7. Timestamps are compared as instants, not as text. `time` gains the `parsing` feature and one helper
    parses RFC-3339 and compares `OffsetDateTime`s, so a value with a fraction and one without are
    ordered by the moment they name rather than by where `Z` falls. Every place that decides an order
    uses it: the directory sort, `projected_updated_at`, and `removal::updated_at_forward` (which today
    compares a 19-character prefix). A value that does not parse falls back to comparing the raw strings
    so the helper stays total and never panics.

S8. `statusEnteredAt` is never `null` for a workspace with agents. A `done` bucket reported no timestamp
    the first time it was seen, because the `done` arm returned `None` instead of asking the
    contributors. It now reports the newest status time of the contributing agents, the same way the
    other four buckets do; an empty contributor list keeps `null`, there being nothing to name.

S9. The mode catalog gains `auto`, in upstream's position and with upstream's wording: fourth, between
    `acceptEdits` and `bypassPermissions`, labelled `Auto mode`, described as "Uses a model classifier
    to review permission prompts automatically". It is safe to advertise because it was verified, not
    assumed: the installed CLI (2.1.332) ran `--permission-mode=auto` to completion on this account
    (`subtype: success`, no permission denials) with a one-word prompt on `claude-haiku-4-5`.

S10. No feature flag changes. Nothing here is gated by one.

S11. The RED tests come first and are observed failing.

S12. Conventional commits, no `Co-Authored-By`; no push or PR.

## Tasks

| ID | Task | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T14.1 | Settle a running status and an unanswerable attention on load | S3, S4 | delegated writer | done `cc2d80cf4` |
| T14.2 | Echo `clientMessageId` on the timeline's user row | S5 | delegated writer | done `40aee2e7f` |
| T14.3 | A directory limit below one is treated as absent | S6 | delegated writer | done `b790d8ad6` |
| T14.4 | Compare timestamps as instants in one helper | S7 | delegated writer | done `60b108761` |
| T14.5 | A `done` workspace reports its status time | S8 | delegated writer | done `255696576` |
| T14.6 | `auto` joins the mode catalog | S9 | delegated writer | done `e79094a28` |
| T14.7 | Forget an agent's in-memory bookkeeping when its record goes | S5, S6 | inline | done `2fb2d7065` |
| T14.8 | Record the closures in `guidelines/33` | all | inline | done |

Route declaration: the six units touch different modules except for `ws.rs`, which three of them edit,
so they are not independent enough for parallel writers; they run through one delegated writer, one
commit per unit, and the parent verifies each commit.

## Log

L1 (2026-11-28, user): "arregla esos advisories que quedan" — the six items of the mission's advisory
    list that M7 did not already close (`agent_attention_required`,
    `set_agent_thinking`/`set_agent_feature`/`agent.config.apply` were delivered there).
L2 (2026-11-28): baseline for this unit is the M9 tree: fmt clean, clippy 0 warnings, 242 tests passing.
L3 (2026-11-28): the `page.limit` advisory was half stale. The timeline already implements upstream's
    "0 means every matching row" with a passing test, and upstream's own schema for it is
    `nonnegative`. The real defect is the *directory* page, whose upstream schema is `positive()` but
    which this daemon truncates to zero rows.
L4 (2026-11-28): the timestamp advisory was living in a doc comment that claimed RFC-3339 `Z` strings
    compare lexically, which is only true when both writers agree on the fraction. They do not: a value
    the daemon writes carries microseconds, and a value a hand-written record carries may have none, and
    then `Z` sorts above `.`. One parsed helper replaces the three ad-hoc comparisons.
L5 (2026-11-28): `auto` was verified against the installed CLI before being advertised:
    `claude --output-format=json --permission-mode=auto --model=claude-haiku-4-5 -p "Reply with exactly
    one word: pong"` answered `subtype: "success"`, `result: "pong"`, and no permission denials on this
    account. Upstream's catalog places it fourth with the label `Auto mode`
    (`providers/claude/agent.ts:427-431`), so S9 copies the position and the wording.
L6 (2026-11-28): `clientMessageId` needed a correlation that a transcript cannot carry: Claude Code
    writes the user row itself, without our ids. The stored ids are therefore matched to rows by text
    and position, computed fresh on every projection rather than consumed, so the answer does not depend
    on how many times the app fetched the page.
L7 (2026-11-28): S5 was corrected against the protocol before the code: `send_agent_message_request`
    carries `messageId`, not `clientMessageId` (`messages.ts:1562`), and `create_agent_request` carries
    `clientMessageId` (`:1943`). This daemon's proto already names the second one `message_id`, so the
    unit uses the field that exists instead of inventing one.
L8 (2026-11-28): RED observed per unit: the settle test saw `left: "running" right: "idle"`; the client
    id test saw `left: ("hello", Null)` for every row; the directory limit test got `entries: []` with
    `hasMore: true`; the ordering test got the fraction and the offset in the wrong order; the workspace
    test got `statusEnteredAt: null` for a `done` bucket; and the three mode-catalog pins all failed
    against the five-id list.
L9 (2026-11-28): observed after the code: `cargo fmt --check` clean, `cargo clippy --workspace
    --all-targets` 0 warnings, `cargo test --workspace` 257 passed and 0 failed (242 before, plus 15
    this unit adds). `time` gained the `parsing` feature; its MSRV is 1.88, under this workspace's 1.89.
L10 (2026-11-28): a seventh fix came out of the review rather than the list: the ids the daemon keeps per
    agent, and the receipts that make a send idempotent, both grew for the life of the process and were
    never dropped when an agent was deleted. Both are now forgotten with the record
    (`2fb2d7065`), which also covers a record another process deleted.
L11 (2026-11-28): the real client library closed the unit. `parity-probe-advisories.mjs` passed ten
    steps: the five-mode catalog with `auto` fourth and upstream's wording, the agent's `availableModes`
    matching it, `auto` reaching the next turn's argv, the user row carrying `probe-message-1` twice in a
    row across two fetches, a legal page limit serving one row while the default serves ten, and a
    workspace reporting a parseable `statusEnteredAt`. The probe also proved a fact worth keeping: the
    client's own Zod refuses `page.limit: 0` (`Too small: expected number to be >0`), so no legitimate
    client can send one — the daemon's fallback is defence, not a contract anyone depends on.

Risk: item 1 (an agent record is rewritten at boot and the timeline payload gained a field) and item 3
(the permission and mode catalogs are contract). None of the six touches a privilege boundary: the only
new mode is `auto`, verified against the installed CLI, and the plan approval that would resume it is
still not offered.
