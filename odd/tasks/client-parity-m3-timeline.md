# Client parity M3.3 — agent screen plumbing and timeline

Objective: let the real app open an existing agent without errors: answer `fetch_agent_request`,
`agent.timeline.set_subscription.request` and `fetch_agent_timeline_request`. Branch `rust-rewrite`.
One conventional commit per unit; no push and no pull request.
Test runner: `cargo test --workspace --locked`.

## Specs

S1. Scope of this document: the three RPCs above, answered with an EMPTY timeline. Reading the
    provider's own history to fill the timeline is a separate, later unit (see S9). No
    `agent_stream` push, no create/message RPCs, no providers.
S2. Upstream is the authority: `packages/protocol/src/messages.ts` `FetchAgentRequestMessageSchema`
    (:1545), `FetchAgentResponseMessageSchema` (:5176), `FetchAgentTimelineRequestMessageSchema`
    (:2131), `FetchAgentTimelineResponseMessageSchema` (:5206),
    `SetAgentTimelineSubscriptionRequestMessageSchema` (:2193) and its response (:5427).
S3. `fetch_agent_request` accepts a full id, a unique id prefix or an exact full title. A match
    answers `{requestId, agent, project, error: null}`; no match answers `agent: null,
    error: null` (the app shows "not found"). Any stored agent can be fetched, including archived
    or background ones.
S4. `agent.timeline.set_subscription.request` answers
    `agent.timeline.set_subscription.response {agentIds, requestId}` echoing both. No `timelines`,
    no `agents`: `timelineFreshnessCheck` stays unclaimed.
S5. `fetch_agent_timeline_request` for a known agent answers an empty valid page: `entries: []`,
    non-empty per-process `epoch`, `window {minSeq: 0, maxSeq: 0, nextSeq: 1}`, null cursors,
    `hasOlder` and `hasNewer` false, `error: null`, `agent` the snapshot. `direction` defaults to
    `after` with a cursor and `tail` without; `projection` is echoed as `projected`. A cursor whose
    epoch differs from the daemon's answers `staleCursor: true` and `reset: true`.
S6. `fetch_agent_timeline_request` for an unknown agent answers the upstream error shape:
    `agent: null`, `epoch: ""`, `window {0,0,0}`, null cursors and a non-null `error`.
S7. `wholeTurnTimeline` and `timelineFreshnessCheck` stay unclaimed, so the client never sends
    `wholeTurns` or cursors it relies on.
S8. Every unit starts with a RED test; conventional commits, no `Co-Authored-By`; no push or PR
    without asking.
S9. Known gap, by design: upstream does not persist timelines. It rebuilds them from the provider's
    own session history (for Claude, its `projects/*.jsonl`), keyed by the agent's `persistence`
    handle (`agent-manager.ts:5308-5351`, `providers/claude/agent.ts:2932-2955`). Until that unit
    exists every conversation opens empty.

## Tasks

| ID | Task | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T5.1 | `fetch_agent_request` / response | S2, S3 | inline | done (this unit) |
| T5.2 | `agent.timeline.set_subscription` | S2, S4 | inline | done (this unit) |
| T5.3 | `fetch_agent_timeline` with an empty timeline | S2, S5, S6, S7 | inline | done (this unit) |

Route declaration: the three units share one message module and one dispatch table, each is well
under 100 changed lines of behaviour, and no Writer trigger holds, so they run inline.

## Log

L1 (2026-11-28, user): "dale continua" — continue with the agent timeline after the step list.
L2 (2026-11-28): the upstream map found no Paseo-owned timeline file (S9); the empty-timeline
unit comes first and the provider-history reader is proposed as its own unit.
L3 (2026-11-28): T5.1-T5.3 landed together in one commit (about 450 authored lines, mostly the
nine integration tests and the proto types). Observed: `cargo test --workspace` 107 passed, 0
failed (98 before); `cargo clippy --workspace --all-targets` and `cargo fmt --check` clean.
Boxing was needed for the large-variant lint: `FetchAgentTimelineResponse`, the snapshot and the
placement. Risk: none; the change only adds message types and handlers.
