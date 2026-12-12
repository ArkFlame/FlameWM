V21-OPEN
# L69-hover-rebuild-cost

## Ownership
Sole writer: crates/flamewm-render-x11/src/app/render.rs, app/render/frame.rs, app/render/damage_plan.rs, app/render/paint_region.rs and files they call for command-list build. L60 owns the Wayland side; do not touch it. Re-read before each edit.

## Why this brief exists
L59 (read docs/fusion/v21-units/L59-x11-hover-region-path.md) traced input -> hover target change -> input repaint -> redraw_if_dirty -> render.rs:335-378 and concluded "source-only blocker, no change". That is not acceptable: the user still sees taskbar hover lag. You cannot run anything, so reason from source about COST PER HOVER CHANGE and cut it.

## Mission (land code, do not stop at notes)
1. Read render.rs:335-378 and walk what one dock/taskbar hover change does: is the full command list rebuilt, is text re-shaped, are icons re-resolved, is the backdrop re-captured, does the region planner fall back to Full for any reason that a pure hover (same viewport, same backdrop, only two button rects change) triggers? List each with file:line.
2. For every per-hover cost you find that is avoidable by retaining state keyed on the unchanged inputs (command list cache keyed by scene revision, shaped text/icon retention, skip backdrop recapture when the backdrop revision is unchanged, relax a Full fallback that a hover alone trips while keeping every safety gate for alpha/clip/viewport/stale-base), IMPLEMENT it. Keep the conservative fallback for any real change. One change at a time, each with a doc comment naming the invariant it relies on.
3. Verify the trailing state: after a burst of motion the final hovered target must be presented (no drop when the planner coalesces). Fix if a path can drop it.
4. Report exact symbols changed and the per-hover work removed. If after a full trace you find no avoidable cost, say which gate you proved and name the single file:line most likely to dominate, then stop; do not invent changes.

## Handoff sections
P0 acceptance, 5 (hover), 9

## Evidence
