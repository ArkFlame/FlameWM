V21-DONE
# L84r2-finder-per-row-keys

## Ownership

Sole writer: `crates/flamewm-finder/src/{lib.rs,paint.rs,state.rs,input.rs}` (not `search.rs`).

## Mission

Give each visible Finder slot a key based on the result identity and its paint inputs, then project only slots whose key changed. Selection-only movement should touch only old and new selected rows when both are visible.

## Evidence

- Current source: `paint.rs` used one `RowsKey` containing `selected`, `first`, and global revisions, so any selection change ran every visible row projector. `Item` identities in `lib.rs` are stable indices/values; highlighted segments depend on query terms and entry/application names.
- Ownership/lifecycle: `Finder` owns retained document state in `lib.rs`, initializes in `state.rs`, and projects from `paint_items`. Per-slot keys commit only after that slot's projection succeeds and are cleared for command/folder views.
- Explorer comparison: `crates/flamewm-explorer/src/app/projection.rs:785-849` maps visible-window entries to fixed slots and projects each slot from its current row contents. This is an adaptation to Finder's retained document and query highlighting, not a matching equality cache.
- Reference: `.vendor/plasma-desktop/applets/kickoff/AbstractKickoffItemDelegate.qml` (SPDX GPL-2.0-or-later; vendored snapshot revision unknown). It uses model/index-backed delegates and keeps selection separate from drag/action-menu state. This supports separating row identity and selection; no code was copied.

## Status

Landed per-visible-slot projection keys. A changed whole-window key enters the paint path, but unchanged slots are skipped. A selection move changes only the former and new selected slot keys when both are visible.

## Files

- `crates/flamewm-finder/src/lib.rs` — stores per-slot cache with retained list key.
- `crates/flamewm-finder/src/state.rs` — initializes per-slot keys empty.
- `crates/flamewm-finder/src/paint.rs` — compares per-slot item/query/revision/time/selection/view/theme and projects changed slots; invalidates outside file mode.
- `docs/fusion/v21-units/L84r2-finder-per-row-keys.md` — records evidence, outcome, limits, and future acceptance.

## Blockers

None within assigned source-only scope. No tests authored or run; no source compiled.

## Next worst problems found

Per-row query identity is currently the whole query rather than the resulting highlight ranges. Distinct queries producing identical row output can therefore cause unnecessary row projection. Narrow this only if a clean representation avoids adding disproportionate state or allocations.

## Future acceptance observations (not tests)

Statically verify key equality covers result identity/content revision, query-derived highlighting, selection, tile/list mode, theme and relative metadata time. Verify errors do not leave failed projections marked committed, non-file transitions invalidate keys, and selection-only movement affects only old/new visible slots. Later authorized validation should observe result replacement, scrolling, query highlighting, selection movement and document-projection failure. Nothing was compiled or tested.
