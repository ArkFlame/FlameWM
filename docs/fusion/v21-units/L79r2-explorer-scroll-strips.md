V21-OPEN
# L79r2-explorer-scroll-strips (retry 2, scope reduced)

## Ownership
Sole writer: crates/flamewm-explorer/src/app/{projection.rs,scroll*.rs,view*.rs,input.rs} and new files under crates/flamewm-explorer/src/app/. You may edit input.rs only to wire the new path. Re-read before each edit.

## Why retry
Retry 1 found no canonical slot-to-absolute-index mapping and stopped. Do not stop: create it.

## Steps (additive, with full fallback)
1. In projection.rs add `fn slot_index(first_visible: usize, slot: usize) -> usize` (absolute entry index for a fixed slot) and use it in the existing full-projection path so there is exactly one mapping.
2. Add `RowKey { path_hash, size, mtime }` per slot stored beside the existing slot state.
3. On wheel/scrollbar scroll: compute old and new first_visible; if the shift d satisfies 0 < |d| < slots, rebind only the |d| entering slots (full per-row projection for those) and re-key retained slots with the new absolute index only if their RowKey already matches; any mismatch, active marquee/rubber-band, rename, or thumbnail ownership doubt => run the existing full projection (fallback is mandatory and is the default).
4. Keep marquee hit-testing and thumbnail ownership reading slot_index; do not change their behavior.
5. Mark V21-DONE with files; state nothing compiled. If after real effort only step 1 lands, that still counts as useful: mark DONE and list step 3 as next.

## Evidence
