V21-DONE
# L64-explorer-thumbs-io

## Ownership
flamewm-explorer thumbs/ + workers.rs + jobs.rs (L53 owns lib.rs facts; you own thumbs and workers).

## Mission
Bounded thumbnail worker: visible-first queue, cancellation on navigate/scroll, size/byte budget, no decode on the UI thread, no stale result applied after navigation. Land code.

## Handoff sections
9 (E04)

## Evidence
### Status landed (source-only; uncompiled and untested)
- `crates/flamewm-explorer/src/thumbs.rs`: bounded the thumbnail request queue to 64 keys and reject duplicate enqueues; existing visible-row-only projection and `retain` cancellation remain the producer/cancellation path.
- Current source evidence: `app/projection.rs:795-812, 944-956` queues only fully visible rows and prunes keys outside visible rows; `workers.rs:68-109` decodes on a dedicated worker and checks queue desire between decode stages; `thumbs.rs:29-40, 655-795` already limits source bytes/pixels and cached pixel bytes.
- No `.vendor` precedent used: existing production implementation supplied the applicable mechanism; no dependency or behavior was inferred from reference material.
- No tests/build/checks run (forbidden by source-only handoff).
- Blocker / next worst issue: queue overflow deliberately drops a request without clearing its pending cache mark, so the visible row can remain on its type icon until it leaves/re-enters projection. A lossless bounded priority/backpressure contract needs an explicit UI retry signal before improving this path. Review this issue before adding more queue semantics.
