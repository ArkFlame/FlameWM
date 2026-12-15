V21-OPEN
# L691 explorer timer-free autoscroll tick

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, or change tested constants/counts/orders/fields; no new Cargo deps; no startup-time connections; no per-call allocation or per-item scans in hot paths; no cross-cutting counters; do not hijack navigation keys; no bare printable-key bindings; no Alt+digit; no whitespace-only edits; no rewording existing text; do not reorder selection/state logic. Write file:line evidence BEFORE editing. If no gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer: drag autoscroll (commit 2ecc14b0d, drag_autoscroll in app/input.rs) fires only on pointer-move. If the app has an existing periodic tick/timer path used during drags (rg tick, timer, wake in app/), make a held pointer near the edge continue scrolling; else record that no tick exists.

## Evidence before edit
- `crates/flamewm-explorer/src/app/input.rs:46-62`: `drag_autoscroll(x, y)` scrolls one row only when invoked; its callers are row-motion lines 170-185 and rubber-band-motion lines 223-229.
- `crates/flamewm-explorer/src/app/scroll.rs:81-112`: `ScrollTick` is scheduled by `sync_scroll` only while `RowGlide` animates. `step_scroll` only advances glide and marks rows dirty; it does not inspect a held pointer or call `drag_autoscroll`.
- `crates/flamewm-explorer/src/app/input.rs:564-568, 701-703`: `wake` dispatches `ScrollTick` to `step_scroll`; no drag callback is dispatched.
- `crates/flamewm-explorer/src/app/lifecycle.rs:66-93`: hidden grace timer is deadline-triggered cache cleanup, not active drag ticking.
- `crates/flamewm-explorer/src/main.rs:341-344`: the only scroll ticker state is `glide`, `scroll_ticking`, and `scroll_timer`, explicitly documented as the row-glide ticker.

## Status: partial
- No existing periodic tick/timer path continues drag autoscroll while the pointer is held at an edge. The existing timer is an on-demand glide ticker, scheduled only for active `RowGlide`; its wake handler does not process drag state. `drag_autoscroll` remains motion-triggered only.
- Files changed: this unit file — refreshed the evidence against current source and recorded the limit.
- Blockers: the unit's condition for reuse is not met: the existing tick is not used during drags. A correct implementation needs a drag-owned timer lifecycle and retained pointer/drag state; it must stop on release, focus loss, drag cancellation, and window exit without disrupting glide scheduling. No source change was made because the brief expressly limits the change to an existing periodic tick used during drags, and source review found none.
- Next worst problems: establish/authorize a bounded drag timer mechanism, then ensure row drop target and rubber-band selection are both recomputed from the retained pointer after every scroll step.
- Future acceptance observations: while a button remains held with the pointer near either list edge and no further motion events arrive, rows continue to scroll and marquee/drop-target state tracks the held pointer; moving away or releasing stops ticking immediately; ordinary glide and worker wake behavior remain unchanged.
