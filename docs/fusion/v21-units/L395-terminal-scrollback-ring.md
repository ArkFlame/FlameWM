V21-DONE
# L395 terminal scrollback cap

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages or fast paths, never change renderer damage semantics, never change constants or strings asserted by existing tests (rg tests first), never discard error text, update every struct literal when adding a field. Docs-only is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal/src/**: scrollback must be capped at a configured max lines evicting oldest in O(1) (ring/VecDeque), with no per-line shifting of a Vec. Find the scrollback storage and fix.

## Evidence
- Route: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`; `lean-code`, `no-adhoc-scripts`.
- `scripts/version` is Python-backed; not run under the source-only/Python restrictions.
- Active source already uses `VecDeque<History>` and `pop_front()` for capped eviction in `Screen::push_history_into`; both live scrolling and resize route through that cap. Existing source fixture `screen/tests/mod.rs::scrollback_is_capped` and `::shrinking_grid_obeys_scrollback_cap` cover the cap.
- `.vendor/**` search found no terminal-specific reference source. No upstream precedent used.
- Additional source-confirmed issue: ED3 (`Screen::csi`, `crates/flamewm-terminal/src/screen.rs`) used `scrollback.clear()`, dropping packed buffers instead of returning them to the existing bounded `History::FreeList`; a subsequent output burst would allocate those buffers again.

## Status
- Status: landed (source-only; uncompiled and untested).
- Files changed:
  - `crates/flamewm-terminal/src/screen.rs`: ED3 now pops saved lines and reclaims their buffers through `history_free`, preserving the existing pool for later captures.
  - `docs/fusion/v21-units/L395-terminal-scrollback-ring.md`: records route/evidence, completion, and future acceptance observations.
- Blockers: no compilation or tests permitted; workspace version command not run because it invokes Python.
- Next worst source-confirmed problem: none established within the scrollback path during this bounded pass; inspect scrollback decode/resize costs next.
- Future acceptance observations (not tests): verify ED3 still clears visible history and maintains absolute-index invalidation; after ED3, subsequent captured lines should reuse reclaimed buffers while respecting the existing pool bounds; verify capped live-scroll and resize behavior remains chronological.
