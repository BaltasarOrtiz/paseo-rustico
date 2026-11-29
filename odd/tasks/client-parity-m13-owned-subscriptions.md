# Client parity M13 — owned subscriptions (the sync item)

Objective: serve the "owned subscriptions" mode, so the client can release what it subscribes to and so the
modern diff protocol can be switched on afterwards without leaking a polled stream. Branch `rust-rewrite`.
One conventional commit per slice; no push and no pull request. Test runner `cargo test --workspace --locked`.

## Specs

S1. The user's decisions, verbatim: "Sí, punto 2" and then, after the finding below, "Primero sync".

S2. The finding that ordered the work: in legacy mode the client's `release()` of a `diff.subscribe.request`
    sends nothing (`client/src/connection/legacy.ts` `release`, `default: return null`), so the modern diff
    stream could never be released. The explorer's map (recorded in the Log) confirmed the same trap and
    that owned mode releases through `subscription.release.request` for every family.

S3. Owned mode is chosen by the client only when **both** `server_info.features.ownedSubscriptions === true`
    and the client's hello capability `owned_subscriptions === true` (`connection/index.ts:39-41`). The real
    client has the capability on by default. So claiming the feature flips the real app into owned mode at
    once, and it must be the **last** slice: until every subscription kind is correct in owned mode, the flag
    stays unclaimed and the work is reachable only by a socket that sends the capability itself.

S4. In owned mode (`osub`/`owned.ts`): the client never sends a `subscriptionId`; the response must carry a
    non-empty string `subscriptionId`, before any push; every later push must carry the same id in
    `payload.subscriptionId` or the client ignores it; and `subscription.release.request
    {requestId, subscriptionId}` is answered with `subscription.release.response {requestId, subscriptionId}`,
    **including for an unknown id** (an error there makes the client drop its transport and reconnect).

S5. A socket is owned or legacy for its whole life, decided by its hello capabilities. A legacy socket must
    behave exactly as it does today, which the existing 338 tests and every earlier probe pin.

S6. The kinds and their owned shape: agents (`fetch_agents_request` with `subscribe`, pushes `agent_update`),
    workspaces (`fetch_workspaces_request` with `subscribe`, no pushes here), timeline
    (`agent.timeline.set_subscription.request`, response and `agent_stream` carry the id, one subscription
    per request and several may coexist), checkout diff, file, labels, and session events
    (`session.events.set_subscription.request {events, notifications?}`, response `{requestId,
    subscriptionId}`, each selected event pushed to its owner only, tagged).

S7. In owned mode the pushes this daemon broadcasts today (`agent_attention_required`,
    `agent_permission_request`, `agent_permission_resolved`) go only to a socket that subscribed to that event
    name, tagged with that subscription's id. A legacy socket keeps receiving them untagged.

S8. directorySync (`generation`, `seq`, `sync`) stays out: every field is optional for the app, and omitting
    them only costs a full snapshot on connect (explorer's map, section 4). Recorded, not built.

S9. Modern `diff.subscribe.request` is **not** part of this milestone; it follows once S3's flag is claimed
    and releases work.

S10. RED first, observed failing, against a socket that sends `owned_subscriptions: true` in its hello.

S11. Conventional commits, no `Co-Authored-By`; no push or PR.

## Slices

| ID | Slice | Specs | Route | Status |
| --- | --- | --- | --- | --- |
| T18.1 | Owned flag per socket, `subscription.release` for the streams that exist | S4, S5 | inline | done |
| T18.2 | Agents and workspaces: server-assigned id, tagged `agent_update` | S4, S6 | inline | done |
| T18.3 | Timeline: one subscription per request, tagged `agent_stream` | S4, S6 | inline | done |
| T18.4 | Session events and owned-only routing of the broadcasts | S6, S7 | inline | done |
| T18.5 | Claim `ownedSubscriptions`, re-run every earlier probe with the real client, record | S3 | inline | done |

Route declaration: the slices share `ws.rs` and `session.rs`, so they cannot run as parallel writers, and each is
under about 400 lines with its tests, so they run inline, one commit each.

## Log

L1 (2026-11-28, user): "Sí, punto 2"
L2 (2026-11-28, user): "Primero sync"
L3 (2026-11-28): the explorer's map of the owned contract, condensed. Per kind the client sends the query and
    a fresh `requestId` and never a `subscriptionId`; the response needs a non-empty `subscriptionId`
    (`owned.ts` `assertSubscriptionSnapshot`: a missing one throws "The host omitted its subscription ID" and
    schedules a reconnect); pushes route by `payload.subscriptionId` and anything without a known id is ignored
    by the observer layer. Release goes through `subscription.release.request` for every family and an unknown
    id must still be answered. The server decides owned per socket at hello from the capability, and on an
    owned socket upstream drops every message that is neither a reply nor emitted by an owner. Diff frames
    (binary) route by slot, not by id. directorySync is optional throughout.
L4 (2026-11-28): baseline fmt clean, clippy 0 warnings, 338 tests passing.
L5 (2026-11-28): slice 1 RED observed: five of six tests failed on `unsupported_request` (the legacy-socket test
    passed, as the control it is). GREEN after the change: 6 tests, 345 in the workspace. `dispatch` grew past the
    100-line lint, so the stream requests moved into `dispatch_streams`. Only the diff and file streams exist as
    registries so far; agents, timelines and events join them in the next slices.
L6 (2026-11-28): slice 2 RED observed: 4 of 6 tests failed (the host did not name the subscription, an id the
    client proposed was echoed, a second subscribe replaced the first). The release test passed by accident on
    the old replace-the-first rule and now passes for the right reason. GREEN: 351 tests. An owned socket keeps
    every directory subscription and pushes one `agent_update` per subscription, each tagged; a legacy socket
    still keeps only the latest, pinned by a control test.
L7 (2026-11-28): slice 3 RED observed: 4 of 5 owned-timeline tests failed (no id in the answer, no tag on the
    push); the legacy control passed. GREEN: 356 tests. An owned socket's request replaces nothing: each is its
    own subscription holding its own agents, an agent held by two is streamed to both (one tagged message each),
    and the turn events (`agent_stream` turn) and `agent.timeline.replacement` are tagged the same way.
L8 (2026-11-28): slice 4 RED observed: all 4 events tests failed on `unsupported_request`. GREEN: 362 tests,
    stable over three full runs. On an owned socket a broadcast now reaches only a subscription that named it,
    one tagged copy each; `agent_permission_request` and `agent_permission_resolved` gained the optional
    `subscriptionId` their schemas declare. A legacy socket is answered without an id and keeps every broadcast.
L9 (2026-11-28): the full runs exposed two flaky M12 tests, both the test's fault, not the daemon's: a rewrite
    can be polled half done (size 0 after the truncate, or briefly unreadable while a file is replaced), and the
    stream correctly reports what the file is at each poll. They now wait for the state they care about.
L10 (2026-11-28): slice 5, and the finding that matters. Before claiming the flag I ran the earlier probes as a
    baseline, and `parity-probe-files.mjs` failed with the legacy path untouched. Cause: the real client sends
    `owned_subscriptions: true` in its hello **always**, and my slices decided "owned" from that capability
    alone, while the client enters owned mode only when the server also claims the flag. So between slice 1 and
    this slice a real client was treated as owned by the daemon and legacy by itself: the daemon named a
    subscription `sub-...`, the client waited for its own `legacy:...` id, and pushes were dropped. The
    integration tests could not see it, because they send the capability to a daemon they know is owned. The
    flag is now claimed (`OWNED_SUBSCRIPTIONS` in `state.rs`), which makes both sides agree, and the commits
    between slice 1 and this one are not safe to run a real client against. Nothing is pushed.
L11 (2026-11-28): the probes, owned mode, real client, fake provider: `changes`, `advisories`, `lifecycle`, `run`,
    `plan-question`, `files` pass as before; `attention` passes after its subscription line was added and one
    assertion that claimed "this daemon owns no subscriptions" was replaced by its opposite; the new
    `parity-probe-owned.mjs` passes (directory, timeline, file and label subscriptions named and released with
    the connection intact). `permissions`, `models`, `paging`, `stream` and `timeline` need fixtures this
    environment does not build (a `ws_real` workspace, a 3.4 MB session, a transcript path) and were not run.
    The app listens through `observeEvents` (`session-context.tsx:378`), so what the attention probe did
    before, listening with no events subscription, is not what the app does.

Risk: item 3 (new request/answer pairs and, in the last slice, a flag that changes which mode the real client
uses) and item 6 for the routing change: a mistake there is silent, since an untagged push is ignored by the
client and no error appears. The last slice re-runs every earlier probe with the real client for that reason.
