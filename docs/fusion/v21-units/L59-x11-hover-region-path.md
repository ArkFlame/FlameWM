V21-OPEN
# L59-x11-hover-region-path

## Ownership
crates/flamewm-render-x11/src/app/{damage_plan.rs,render.rs,images.rs,events/window.rs,paint_region.rs (find it)} and the shell-side surface paint submit that feeds it (rg for the function that turns a hover state change into a surface repaint request in flamewm-shell and flamewm-render-x11 app/mod.rs). You are the SOLE writer of flamewm-render-x11 app/**. L50 proved the shell input route is clean (route.rs returns early on ordinary hover); the remaining P0 is HERE.

## Mission
P0 taskbar bottom-right hover costs ~1s lag and CPU on XWayland + Wayland. Trace in CURRENT source: shell hover change -> what repaint request is emitted (region or full?) -> render-x11 handling in damage_plan.rs/paint_region.rs -> which XPutImage/SHM/CopyArea/damage is sent. Determine EXACTLY why a hover change causes full-panel/full-surface work (is the region path opt-in/gated off? invalidated by backdrop/blur? any per-event full rebuild?). Fix: exact old+new padded hover rects restored from the retained base, no full upload, no backdrop recapture for self-damage, trailing latest state always painted. Keep risky region paths gated unless source proves alpha/text/backdrop/cursor correctness; if you enable a path, prove each of those four from the code. Write the causal chain with file:line into the Evidence section, then land the fix.

## Handoff sections
8 (H01, H04, H05, H07)

## Evidence

Route evidence: loaded `flamewm-source-first`, `flamewm-rust-systems`, and
`flamewm-x11-window-manager`; source-first ownership route confirmed by
`.opencode/ROUTES.md` lines 7–11. Performance-proof and reference-mining were not
loaded: no tuning claim or uncertain upstream mechanism was needed. Version
script was read, not executed, because it invokes Python and commands are
forbidden.

Current source trace:

- `app/events/event_loop.rs:575–584,657–679` updates hover only when the hit
  target changes and marks an input repaint; enter/leave also mark input
  repaint (`:682–740`). The render loop waits for queued X input to drain before
  calling `redraw_if_dirty` (`app/events/window.rs:91–94`), retaining the latest
  interaction state.
- `app/render/frame.rs:91–137` consumes the pending repaint and redraws; it
  preserves pending input while obscured. `app/render.rs:335–378` rebuilds the
  command list and plans a local region when gates hold. The dock is included
  in the default region roles (`damage_plan.rs:742–757`); `interaction_only`
  also permits attempting the region path (`render.rs:350–378`).
- `damage_plan.rs:545–630` falls back to Full for changed viewport, backdrop or
  clip, stale base, ineligible commands, and other unsafe conditions. Existing
  implementation is deliberately opt-in for some paths and preserves fallbacks.
  `render.rs:447–506` submits `Regions` via `paint_regions`, otherwise calls
  `paint_full`; `render/paint_region.rs:32–70,73–95` clips, restores backdrop,
  paints and copies each region, aborting to caller fallback on failure.
- This task's named path includes `app/render/paint_region.rs`, not
  `app/paint_region.rs`. The four requested correctness proofs (alpha, text,
  backdrop and cursor) are not established by source inspection alone.

Disposition: source-only blocker; no production change is justified by the
available evidence. Existing source already wires region painting for the dock
and retains conservative Full fallback. Changing eligibility/defaults without
runtime pixel equivalence would violate the handoff's explicit safety gate.
Nothing compiled or tested, by instruction. Next acceptance observations:
capture actual dock hover plans/counters and X upload/copy areas on XWayland and
Wayland, prove alpha/text/backdrop/cursor pixels against Full, and observe that
the final stopped-pointer state is presented after motion batching. Current
worst unresolved point is which gate or transport dominates the reported
latency; source inspection cannot identify that runtime cause.

## Current-source recheck

Loaded `flamewm-source-first`, `flamewm-rust-systems`,
`flamewm-x11-window-manager`, `flamewm-semantic-modularization`,
`flamewm-reference-mining`, `flamewm-performance-proof`, `lean-code`, and
`no-adhoc-scripts`. Route mapping is `.opencode/ROUTES.md:7–16`. The `.vendor`
search for the relevant Plasma taskbar references found no `MouseHandler.qml`
or `Task.qml`; no upstream precedent was used. `scripts/version` was read but
not run because it invokes Python; git status was not inspected because this
worker is prohibited from using git.

Re-read the live path:

- `app/events/event_loop.rs:618–728` hit-tests motion, updates the retained hover
  target and marks input repaint only when the target changes. `window.rs:42–56`
  flushes a pending hover trailing state before the reactor can block; it does
  not throttle pointer input or drop that final state.
- `render/frame.rs:91–137` marks only input-only frames as interaction-only,
  then redraws and re-tests the last pointer after layout changes. `render.rs:
  229–290, 335–378` retains layout where valid and rebuilds cached paint commands
  for changed interaction state. `scroll.rs:613–650` memoizes per-node paint
  output but still walks the visible tree.
- `app/mod.rs:897–906` enables region painting by default for Dock, and
  `damage_plan.rs:780–795` confirms that role. `render.rs:407–489, 547–611`
  computes old/new interaction regions, submits separate clips to
  `paint_regions`, and uses full paint only when planning or region painting
  rejects/fails. `render/paint_region.rs:77–242` clips, clears, restores any
  backdrop, replays intersecting commands, copies each requested rectangle, and
  falls back before presenting a partial paint on error.
- The post-paint path still refreshes the surface shape
  (`render.rs:626–639`; `render/shape.rs:165–213`) and iterates cached commands
  to replay region contents (`paint_region.rs:245–315`). These are source-visible
  work on the hover path, but source alone does not establish that either causes
  the reported one-second delay or dominates it. X `XCopyArea` requests are
  per-region in `paint_region.rs:210–223`; full-window copying is in
  `render/present.rs:238–254` and is not called by the successful region branch.
- Inspected `event_loop_with_reactor`, `redraw_if_dirty`, `X11App::redraw`,
  `plan_region_paint`, `paint_regions`, `paint_region_commands`,
  `bind_presented_backbuffer_as_window_background`, and
  `refresh_shape_mask_from_coverage_scaled`. No source-confirmed gate failure,
  full-surface upload, or repeated full redraw specific to Dock hover was found.
  The L50 shell route claim remains consistent with searched shell sources; no
  new shell repaint submission owner was located.

## Delivery

Status: partial (left `V21-OPEN`; no source-confirmed root cause justified a
production edit).

Files changed:
- `docs/fusion/v21-units/L59-x11-hover-region-path.md` — recorded the current
  hot-path trace and limits of source-only diagnosis.

Blockers: the exact runtime gate, transport behavior, or other component
responsible for the reported delay remains unobserved. No runtime measurement or
pixel-equivalence proof was permitted.

Next worst source-confirmed problem: none established. The visible-tree walk,
shape-mask refresh, and region command scan are candidates only, not proven
defects or causes.

Future acceptance observations: record real Dock hover plans, region/full
counts, shape refreshes, and X copy/upload areas on XWayland and Wayland; prove
alpha, text, backdrop, and cursor equivalence with a full paint; verify the
stopped-pointer trailing state is presented and quantify per-motion work against
a matched baseline. No tests or runtime checks were authored or run.
