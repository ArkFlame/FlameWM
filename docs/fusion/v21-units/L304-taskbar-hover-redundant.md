V21-OPEN
# L304 taskbar hover zero-redundant-work

You MAY and MUST edit the real production files in the named crate, even if shared; re-read before each edit; grep every fn you call. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before UI edits. No builds/tests/git. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
 crates/flamewm-shell/src/app/taskbar*.rs and render path: same hover target must trigger no relayout/paint/upload; on target change damage only old+new padded bounds; no dwell delay. Trace input->state->layout->paint, find the first redundant step, fix with caller wiring.

## Evidence

- Current-source route: `crates/flamewm-render-x11/src/app/events/event_loop.rs` dispatches
  hover actions; `crates/flamewm-shell/src/event_router/route.rs::route_event` ignores ordinary
  task/tray hover after routing setup. The old setup read a shell snapshot, checked output
  connectivity, selected panel output, and selected shell output on every motion before returning.
- Change: recognize visual-only task/tray hover before resolving/selecting output; preserve raw
  press observation draining and media-focus clearing. This removes per-motion snapshot/output
  routing work without changing hover cadence or drag-hover activation.
- Reference checked: `FLAMEWM_V0.0.21_UI_REFERENCE.html` taskbar sample (reference only); no
  vendor source was needed for this source-local routing fix.

## Status

- Status: partial (useful production code landed; renderer/runtime outcomes remain unverified).
- Files changed:
  - `crates/flamewm-shell/src/event_router/route.rs` — bypass snapshot and output-selection work
    for ordinary task/tray hover while preserving raw-press and media-focus handling.
  - `docs/fusion/v21-units/L304-taskbar-hover-redundant.md` — completion evidence and follow-up.
- Blockers: source-only brief prohibits compile/test/runtime validation; no direct evidence yet that
  actual X11/Wayland uploads or panel redraws changed.
- Next worst source-confirmed problem: `crates/flamewm-render-x11/src/app/events/event_loop.rs`
  sets `HOVER_OWNERS_TRACK_POSITION` globally true, so unchanged hover targets still dispatch
  pointer-motion Hover actions to owners; determine per-owner need before narrowing dispatch.
- Future acceptance observations: rapid task/tray crossings preserve immediate hover and drag
  activation while avoiding shell snapshot/output-selection work on each motion; confirm correct
  old/new damage, no ghosts, and no full-surface upload on both X11 and Wayland.

Status (parent, source trace): shell route early-returns (event_router/route.rs:81); hover_moves_layout gates relayout (render-core interaction.rs:322); paint is cached + span-diffed to old/new node rects (render-x11 app/render.rs:343-398). No redundant work found in source. Open: measure how often hover frames hit Full or CommandDiff::Changed(None); trace X upload and Wayland scene when measurement is allowed.
