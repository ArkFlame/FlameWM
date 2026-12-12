V21-DONE
# L64-explorer-thumbs-io

## Ownership
flamewm-explorer thumbs/ + workers.rs + jobs.rs (L53 owns lib.rs facts; you own thumbs and workers).

## Mission
Bounded thumbnail worker: visible-first queue, cancellation on navigate/scroll, size/byte budget, no decode on the UI thread, no stale result applied after navigation. Land code.

## Handoff sections
9 (E04)

## Evidence
### Status partial (source-only; uncompiled and untested)
- `crates/flamewm-explorer/src/thumbs.rs`: bounded the thumbnail request queue to 64 keys; `ThumbQueue::push` returns whether a new request was actually enqueued.
- `docs/fusion/v21-units/L64-explorer-thumbs-io.hub.md`: requested the parent-owned projection change to enqueue before setting pending.
- Current source evidence: `app/projection.rs:795-812, 944-956` queues only fully visible rows and prunes keys outside visible rows; `workers.rs:68-109` decodes on a dedicated worker and checks queue desire between decode stages; `thumbs.rs:29-40, 655-795` already limits source bytes/pixels and cached pixel bytes.
- No `.vendor` precedent used: existing production implementation supplied the applicable mechanism; no dependency or behavior was inferred from reference material.
- No tests/build/checks run (forbidden by source-only handoff).
- Blocker / next worst issue: mission is not fully wired until parent applies the hub request; current projection marks pending before enqueue, so overflow can leave a visible row on its type icon. Future acceptance: saturated queue must not strand visible rows; verify visible-first ordering, cancellation on navigation/scroll, byte/source bounds, worker-only decoding, and no result applied after navigation.
