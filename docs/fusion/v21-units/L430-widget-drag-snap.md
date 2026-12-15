V21-DONE
# L430 widgets drag snap

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, throttles, coalescing, or change existing feature semantics; never change constants or strings asserted by existing tests (rg tests first); never discard error text; when adding an enum variant or struct field rg EVERY exhaustive match/struct literal/import and update it. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before any ui/*.html edit; reuse existing tokens/classes. Do not refactor without behavior change. If the feature already exists say where (file:line) and pick the nearest missing sub-feature. Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-desktop/src/widgets: dragging a widget snaps to an 8px grid on release and clamps inside the work area; find the drag release handler and add the missing snap/clamp.

## Evidence

- Status: landed useful production code; verification was explicitly prohibited.
- Skills loaded: `flamewm-source-first`, `flamewm-rust-systems`, `lean-code`,
  `no-adhoc-scripts`.
- Route: all FlameWM source-first; Rust ownership/event changes use rust-systems.
- Changed paths:
  - `crates/flamewm-desktop/src/widgets/gesture.rs`: failed move drops now restore
    the widget's existing valid grid placement rather than persisting a free pixel
    rectangle.
- Source findings: release handling is `gesture.rs:171-191`; it first updates the
  temporary rectangle, then calls `WidgetStore::drop_on_grid`. That method can
  return false when no free target exists (`crates/flamewm-widgets-core/src/widgets/store.rs:130-150`).
  Before this change the failed drop left the temporary pixel rectangle paired
  with the prior grid cell. `place_on_grid` (`store.rs:68-84`) restores the
  original valid placement and computes its work-area-bounded rectangle.
- The existing grid's gutter is 8 logical pixels (`widget_grid.rs:17-21`), scaled
  for display; this implementation preserves the existing grid behavior and
  does not introduce a separate 8-device-pixel snap system.
- Next worst issue found: resize release ignores a failed `place_nearest`
  (`gesture.rs:179-187`), potentially leaving a temporary rect paired with the
  prior grid placement. Consider restoring its current cell when placement fails.
- Future acceptance observations: drag onto an unplaceable grid region and confirm
  the widget remains in its previous snapped, in-bounds cell; drag to a free cell
  and confirm normal placement; repeat at fractional display scales and non-zero
  work-area origins.
- Blockers/risks: nothing compiled, tested, formatted, or run. `.vendor` precedent
  was not needed because the change uses the existing widget-grid owner and rules.
