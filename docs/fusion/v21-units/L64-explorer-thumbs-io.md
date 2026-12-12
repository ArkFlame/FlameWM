V21-OPEN
# L64-explorer-thumbs-io

## Ownership
flamewm-explorer thumbs/ + workers.rs + jobs.rs (L53 owns lib.rs facts; you own thumbs and workers).

## Mission
Bounded thumbnail worker: visible-first queue, cancellation on navigate/scroll, size/byte budget, no decode on the UI thread, no stale result applied after navigation. Land code.

## Handoff sections
9 (E04)

## Evidence
