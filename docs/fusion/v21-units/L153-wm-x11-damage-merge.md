V21-DONE
# L153-wm-x11-damage-merge

## Ownership
May edit crates/flamewm-wm-x11/src/**damage*.rs and compositor paint code. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
WM X11 damage: merge overlapping rects per frame, skip frame when merged damage empty; cite file:line.

## Evidence

- Current source: `crates/flamewm-render-x11/src/app/damage_plan.rs:1716-1743`
  computed old/new command damage separately, deduplicated only identical bounds, and returned
  potentially overlapping clips. It now passes these clips through `disjoint_union`, which subtracts
  prior coverage and produces a non-overlapping exact union.
- Current source: `crates/flamewm-render-x11/src/app/render.rs` interaction-only damage planning
  skips redraw when the merged union is empty; normal command diff and full-frame fallback behavior
  remain unchanged.
- Reference: local `.vendor/kwin-master/src/scene/surfaceitem.cpp:124-155`, KWin checkout revision
  unknown and file-level license not verified. `SurfaceItem::addDamage` accumulates damage into
  per-device regions before notifying render views. Adapted only the per-frame accumulation principle;
  FlameWM retains its own exact pixel-region implementation.

## Completion

- Status: landed (source-only; uncompiled and untested).
- Files changed:
  - `crates/flamewm-render-x11/src/app/damage_plan.rs` — canonicalize old/new interaction damage to
    an exact non-overlapping union.
  - `crates/flamewm-render-x11/src/app/render.rs` — skip interaction-only redraw when merged damage
    is empty.
- Blockers: builds, tests, runtime execution, and git operations were prohibited by the brief.
- Next worst problems found: `plan_damage_paint` still falls back to its bounding region when the
  general stroke-strip list is empty (`damage_plan.rs:1190-1206`); inspect whether this is required
  for correctness before changing it.
- Future acceptance observations (not tests): overlapping command bounds are submitted as a
  non-overlapping exact union; empty interaction damage submits no paint or presentation; distant
  damage remains separate; ordinary/full damage behavior is unchanged.
