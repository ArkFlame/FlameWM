V21-OPEN
# L686 widgets snap to grid on drag end

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit; no whitespace-only edits; no rewording existing text; do not reorder selection/state logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-widgets: verify drag end snaps to the allowed-span grid like resize does; implement via the existing snap helper if absent.

## Evidence

- `crates/flamewm-desktop/src/widgets/gesture.rs:146-198`: `drag_to` commits move gestures through `drop_on_grid`; resize gestures use `edge_resize` then `place_nearest`.
- `crates/flamewm-widgets-core/src/widgets/store.rs:127-164`: `drop_on_grid` calls `GridMetrics::snap` and resolves collisions; preview and commit use the same placement logic.
- `crates/flamewm-widgets-core/src/widget_grid.rs:75-103, 142-205`: allowed sizes are kind-specific; `edge_resize` fits to allowed spans and clamps the resulting placement.
- `crates/flamewm-desktop/src/widgets/actions.rs:111-129`: release invokes `drag_to` with the final pointer coordinates.
- Root cause assessment: current move-release and resize-release paths already snap and commit through the allowed grid placement policies. No source defect in this mission was found; no production edit is warranted.

## Status

- Status: partial (source audit complete; no code change because the requested behavior is already implemented).
- Files changed: `docs/fusion/v21-units/L686-widgets-drag-snap.md` — recorded source evidence and acceptance observations.
- Blockers: none; no missing production path identified.
- Next worst problems found: none established within this drag-snap scope.
- Future acceptance observations (not tests): after authorized runtime validation, move and resize a widget and confirm the released rectangle corresponds to the displayed valid ghost cell, including collision resolution and edge-of-grid clamping.

## Source-only recheck

- Status: partial; `V21-OPEN` remains because no useful production change was justified.
- Files changed: `docs/fusion/v21-units/L686-widgets-drag-snap.md` — recorded this recheck.
- Blockers: none.
- Next worst problems found: none confirmed in this assigned drag-snap path.
- Future acceptance observations (not tests): compare `gesture_ghost` with `drag_to` release for moves and resizes; inspect collision pushes/swaps and grid-edge clamping on both gesture paths.
- Current source read: `gesture_ghost` and `drag_to` in `crates/flamewm-desktop/src/widgets/gesture.rs`; release dispatch in `handle_widget` (`crates/flamewm-desktop/src/widgets/actions.rs`); `drop_on_grid`, `preview_drop`, `preview_placement`, `place_nearest`, and `place_on_grid` in `crates/flamewm-widgets-core/src/widgets/store.rs`; `allowed_spans`, `edge_resize`, `snap`, and `nearest_free` in `crates/flamewm-widgets-core/src/widget_grid.rs`.
- Finding: move preview and commit both use `snap` plus the same collision/swap policy; resize preview and commit both use `edge_resize` plus nearest-free placement. No snap/allowed-span mismatch or orphaned snap helper was found, so production source was not changed.
