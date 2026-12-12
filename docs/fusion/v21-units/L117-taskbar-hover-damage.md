V21-DONE
# L117-taskbar-hover-damage

## Ownership
May edit crates/flamewm-render-x11/src/app/**, crates/flamewm-shell/src/taskbar/**. Re-read before each edit; land code, wire callers, never stop for permission or API discovery. If nothing needs changing, cite file:line and take the next worst item in scope.

## Mission
Taskbar hover P0: verify hover emits exactly old+new button rects as damage with no whole-bar repaint and no dwell timer; fix any path that damages the whole panel on pointer move.

## Evidence

- Route: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-x11-window-manager`; `no-adhoc-scripts` and `lean-code` loaded. Source-only contract enforced.
- Current source trace: `app/render.rs` rebuilds interaction commands, `plan_region_paint` validates the retained scene, then `plan_damage_paint` may collapse distant damage into one bounding rectangle. `damage_plan.rs::diff_commands_at` likewise reports only a bounding rectangle. The region painter already accepts multiple rectangles.
- Current input trace: `events/event_loop.rs` updates hover and requests input repaint only for a changed target; pointer-over-same-target is not repainted. The only 1000 ms timer found is `taskbar/drag_hover.rs::DragHoverTimer`, explicitly for held drag activation, not ordinary hover.
- The prior V19 review (`docs/fusion/V19-taskbar-hover-damage.md`) identified full repaint fallback when a changed command precedes a later node backdrop; current `node_backdrops_replayable` source uses affected-bounds propagation to prove disjoint replay safe. No runtime claim is made.
- Reference search: no matching `.vendor/**/MouseHandler.qml` file found; no external precedent used.

## Status

- Landed source change: interaction-only command diffs are retained as separate bounded clips and bypass the bounding-box cost-plan collapse. Unsupported/structural diffs and changed clip-stack commands keep the existing conservative path.
- Files changed:
  - `crates/flamewm-render-x11/src/app/damage_plan.rs` — derive exact deduplicated old/new changed-command bounds.
  - `crates/flamewm-render-x11/src/app/render.rs` — send interaction damage as separate region clips.
  - `docs/fusion/v21-units/L117-taskbar-hover-damage.md` — record evidence, status and acceptance observations.
- Blockers: source-only brief prohibits compiling, testing, app/session launches, and runtime proof.
- Next worst source-confirmed problem: the region renderer still replays the command list per clip; large multi-control interaction diffs can multiply command visits.
- Future acceptance observations (not tests): ordinary hover has no dwell delay; a transition damages only the old and new button bounds; no whole-panel repaint occurs for valid retained state; pointer motion over an unchanged target is skipped. Full repaint remains expected for invalid bases or unsupported/backdrop-changing cases.
- Verification: not compiled or tested; source inspection only.
