V21-OPEN
# L346 gpu idle redraw

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder or move existing routing/render stages, never change renderer damage semantics, never rewrite existing tests, never add unbounded caches. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-render-x11/src/app/**: when nothing is dirty and no animation is armed the render loop must block on the next event/deadline instead of waking per frame. Find the first fixed-interval wake in the idle path and replace it with a computed deadline; keep input latency unchanged and do not touch damage semantics.

## Status

Status: partial (no source edit; no actionable idle wake defect found).

Files changed:
- `docs/fusion/v21-units/L346-gpu-idle-redraw.md` — recorded the source review and remaining decision.

Evidence reviewed:
- `app/events/window.rs::event_loop_with_reactor`: dispatch wait is derived from queued input, pending visible damage, pending resize, live-backdrop deadline, and XDND stall deadline. With none armed, `reactor.dispatch(None)` blocks.
- `app/events.rs::reactor_wait_timeout`: returns `None` when there is no event, damage, or backdrop deadline.
- `app/render/frame.rs::redraw_if_dirty`: returns without painting when damage, revision staleness, and input repaint are absent.
- `surface_controller/slide.rs::motion_frame_timeout` and `motion_frame_wait`: fixed `FRAME_INTERVAL` is only selected while a slide is active; landing is due immediately, and no active animation returns `None`.
- `app/window_backdrop.rs::recapture_due` and `app/live_backdrop.rs::LIVE_INTERVAL`: backdrop refresh cadence is converted to an `Instant` deadline rather than an idle frame timer.
- GPU painter inspected at `app/render/gpu.rs::paint_full_gpu`; it is called through the dirty paint path, not an independent idle loop.

Blockers: none. The mission's idle invariant is already present in the inspected source; without a source-confirmed defect, changing timing would risk input/render behavior without justification. The fixed frame cadence is confined to active slides, so it is not an idle wake.

Next worst source-confirmed problems found: none in the inspected idle-wake path.

Future acceptance observations (not tests): with no damage, stale document revision, pending resize, live-backdrop refresh, XDND timeout, or active slide, the X11 reactor should remain blocked until an external event; active slide frames and due landing should retain their existing timing; backdrop and XDND deadlines should still wake at their computed due times.

V21-OPEN remains because no useful production code change was identified.
