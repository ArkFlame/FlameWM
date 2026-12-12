V21-DONE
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
Status: partial; step 1 landed. No `.vendor` precedent used; this is a minimal canonical mapping of the existing projection arithmetic.

Files changed:
- `crates/flamewm-explorer/src/app/projection.rs` — added `slot_index(first_visible, slot)` for full row projection and thumbnail ownership; full projection uses checked subtraction so origin-zero slot 0 remains empty while slot 1 maps to window index 0.

Not compiled, tested, or run, as required by the source-only task.

Next worst problems: implement the entering-slot strip update only after safe row identity and thumbnail ownership can be established; until then retain full projection as the fallback.

Future acceptance observations (not tests): verify full projection, marquee hit-testing, and thumbnail ownership continue to agree on the slot-to-entry mapping; then establish that incremental updates preserve those same identities and fall back on every uncertainty condition.
