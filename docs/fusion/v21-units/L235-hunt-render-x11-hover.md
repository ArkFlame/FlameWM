V21-DONE
# L235-hunt-render-x11-hover

## Ownership
May edit crates/flamewm-render-x11/src/events/**. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in render-x11 events (hover trailing flush, damage rects, focus edges). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence
- `.vendor/xserver` (X.Org xserver 26.1.99.1 snapshot, X11/MIT per `COPYING`), `dix/events.c` `ActivatePointerGrab` calls `DoEnterLeaveEvents(oldWin, grab->window, NotifyGrab)` when the grab window differs from the window under the pointer, and `dix/enterleave.c` `DoEnterLeaveEvents` delivers the crossings. Confirms a grab can emit LeaveNotify to a window the pointer never left, so a grab leave must not clear hover.
- `.vendor/libx11` `include/X11/Xlib.h`: `XCrossingEvent.mode` is NotifyNormal/NotifyGrab/NotifyUngrab/NotifyWhileGrabbed; `crates/flamewm-render-x11/src/xlib.rs:482-485` mirrors those constants.

## Status
landed

Path note: the ownership line names `crates/flamewm-render-x11/src/events/**`, which does not exist; the events module lives at `crates/flamewm-render-x11/src/app/events/` (`event_loop.rs`, `window.rs`), and only that module was edited.

## Files changed
- `crates/flamewm-render-x11/src/app/events/event_loop.rs`: four event-loop defect fixes plus one shared drained-burst hand-off (grab leave, pointer position ordering, unhandled hover repaint, wheel/slider/double-title early paths).

## Defects fixed
1. `LEAVE_NOTIFY` grab crossings (event_loop.rs:765-798, guard at :773): the leave arm ignored `crossing.mode`, unlike `ENTER_NOTIFY`. Failing input: pointer rests on a hovered taskbar row and a popup menu (or file drag) activates a pointer grab on another window; the server sends LeaveNotify(mode=NotifyGrab), which cleared `interaction.hover`, `pointer_pos` and the cursor and dispatched a hover leave. The paired EnterNotify(NotifyUngrab) is filtered by the enter arm, so the row stayed unhighlighted until the next motion. Fix: same `crossing_tracks_hover` guard as enter.
2. Leave pointer-position ordering (event_loop.rs:774-778): `pointer_pos = None` ran before `flush_pending_hover`, so a hover enter queued by a paint was delivered at `(0, 0)`. Failing input: a layout reflow under a resting pointer queues enter for node B, then the pointer leaves the window before the reactor delivers it; the owner received B at the window origin. Fix: flush while the last inside position is still known, then clear.
3. `flush_pending_hover` redundant repaint (event_loop.rs:224-236): it always marked an input repaint and returned true, even when no owner handled the queued change. Failing input: hover moves onto a decorative node with an empty action name; the caller rebuilt the command list only for the planner to skip it. Fix: return and mark only when `fire_hover_change` reported a handled node.
4. Early input paths skipped the drained hand-off (slider 654-669, wheel 974-985, double title 1027-1039): `continue` after a wheel tick or slider motion skipped the queue-empty block, and the double-title path returned from `event_loop` unconditionally. Failing input: last wheel tick or drag sample with an empty X queue in the non-reactor loop (`run_with_controller`) was not painted until the next X event; in single-event mode the batch end was not emitted (held pointer motion stayed held); a double title click in the full loop ended the whole event loop. Fix: shared `settle_input_burst` (:238-265) runs when the queue is drained and only the single-event pump returns.

## Blockers
None.

## Next worst problems found
- `ENTER_NOTIFY` never delivers a leave for a previous `interaction.hover` when it changes; currently masked because leave clears hover, but it would matter if hover survives more paths.
- `HOVER_OWNERS_TRACK_POSITION` is one global const, so every motion dispatches a hover action even for position-insensitive owners; per-owner capability flags would remove that per-motion dispatch.
- `BUTTON_RELEASE` calls `update_cursor` even when hover did not change; the cursor cache likely absorbs it, but a changed-check would match the motion path.
- `last_title_press` matches by node index only, with the 350 ms window as the sole identity guard.

## Future acceptance observations
- Popup menu or file drag opened over a hovered row: the row keeps its hover highlight and cursor, and stays correct after the menu closes without pointer motion.
- Resting pointer over a widget whose layout reflows: the queued enter is delivered at the last pointer position, not the window origin.
- Wheel burst or slider drag: the final state is painted with no one-event lag in `run_with_controller`.
- Double title click: the window keeps processing later X events in the full loop.
