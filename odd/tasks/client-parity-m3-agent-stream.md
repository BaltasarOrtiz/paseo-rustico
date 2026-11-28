# Client parity M3.5 — agent_stream from transcript growth

Objective: a socket that subscribed to an agent's timeline receives the rows Claude Code appends to
that agent's transcript while the app is open, so a conversation driven from outside this daemon
(a terminal, another Paseo daemon) moves live. Branch `rust-rewrite`. One conventional commit; no
push and no pull request. Test runner: `cargo test --workspace --locked`.

## Specs

S1. Scope: `agent_stream` timeline events and `agent.timeline.replacement`, produced by watching
    the transcript. This daemon still never runs `claude`: no `turn_started`, `turn_completed`,
    `permission_*` or `attention_required` events, no `agent_status`, no status changes.
S2. Upstream is the authority: `messages.ts` `AgentStreamMessageSchema` (:4664-4676),
    `AgentStreamEventPayloadSchema` timeline variant (:845-915), `AgentTimelineReplacementMessageSchema`
    (:5241-5249); `session.ts:1597-1650` (events reach a client only through its timeline
    subscription) and `session-stream-reducers.ts:284-309` (a live row is accepted when
    `seq == endSeq + 1`, dropped when `<=`, a gap otherwise).
S3. `agent.timeline.set_subscription.request` now sets the socket's watched agents (the list
    replaces the previous one; an agent kept in the list keeps its position). An unknown id is
    kept out of the list and still echoed in the response.
S4. At subscription time the socket's position is the end of the agent's current rows: history is
    never replayed over the stream, the client fetches it.
S5. About once a second, for each watched agent, rows past the socket's position are sent as
    `agent_stream {agentId, event: {type: "timeline", provider, item}, timestamp, seq, epoch}`,
    one per source row in order, `seq` being the row's source sequence (the same numbering
    `fetch_agent_timeline` uses) and `timestamp` the row's. No `subscriptionId`, no `turnId`.
S6. Each agent has its own timeline epoch: the process epoch on first read, a new one when the
    transcript stops being an extension of what was read (it shrank, or the row at the old end
    changed). A socket watching such an agent gets `agent.timeline.replacement {agentId, epoch}`
    once and restarts from the new end of the rows; `fetch_agent_timeline` answers with the same
    epoch.
S7. A socket that did not subscribe, or whose subscription no longer lists the agent, receives
    nothing. Agents of other providers, without a session or without a transcript have no rows
    and so produce no events.
S8. The RED test comes first; conventional commit, no `Co-Authored-By`; no push or PR.

## Tasks

| ID | Task | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T7.1 | Wire types, per-agent epoch and row snapshot | S2, S6 | inline | done |
| T7.2 | Per-socket timeline subscription and stream tick | S3, S4, S5, S7 | inline | done |

Route declaration: both tasks touch the same two files and share types, so they run inline and land
in one commit.

## Log

L1 (2026-11-28, user): "Seguir con agent_stream" after the real-client acceptance of the Claude
history.
L2 (2026-11-28): there is no running agent in this daemon, so the only live source is the
transcript Claude Code appends to; the stream is derived from it (S1, S5).
L3 (2026-11-28): a real-client probe received nothing at first. The cause was not the stream: the
client library sends `agent.timeline.set_subscription.request` only to a daemon that claims
`selectiveAgentTimeline` (`connection/legacy.ts:119-121`), and otherwise waits for the daemon to
push every agent's stream. The flag is now claimed (a promise kept: the subscription is
implemented); `wholeTurnTimeline` and `timelineFreshnessCheck` stay unclaimed and
`tests/features.rs` pins all three. Observed with the real client: four appended rows (user,
tool start, tool result, assistant) arrived as `agent_stream` with seq 31-34 in the fetch's epoch,
and a catch-up fetch after the pre-append cursor returned the same rows. `cargo test --workspace`
150 passed, 0 failed; clippy and `cargo fmt --check` clean. Risk: item 3 (adds a feature flag a
client gates on); it only turns on behaviour that is implemented and tested.
