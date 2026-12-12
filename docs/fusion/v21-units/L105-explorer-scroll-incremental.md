V21-OPEN
# L105-explorer-scroll-incremental

## Ownership
Sole writer: crates/flamewm-explorer/src/app/projection.rs and scroll code. MUST reuse existing flamewm_explorer::row_slot_index (lib.rs:67); add NO new slot helper. Re-read before each edit; land code, wire callers, never stop for permission or API discovery.

## Mission
On scroll by N rows, rewrite only the slots whose item index changed (the entering rows) and shift retained slot keys; skip unchanged slots.

## Evidence
