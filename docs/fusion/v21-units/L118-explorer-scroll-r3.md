V21-OPEN
# L118-explorer-scroll-r3

## Ownership
May edit crates/flamewm-explorer/src/app/projection.rs only. MUST reuse flamewm_explorer::row_slot_index; add no new slot helper; do NOT rotate caches without moving nodes (a prior attempt was rejected for that). Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert or rewrite code already committed by others (git log -p the file first). If nothing needs changing, cite file:line and take the next worst item in scope.

## Mission
Make scroll cheaper: when only origin changes, skip rows whose row_slot_index(origin,slot) item is identical to the previously written item for that DOM slot (track per-slot last written item index in a thread_local array, not rotated). Write only differing slots.

## Evidence
