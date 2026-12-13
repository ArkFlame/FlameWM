V21-DONE
# L256-hunt-wm-x11

## Ownership
May edit crates/flamewm-wm-x11/src/ files not named resource_*. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in X11 WM focus/stacking/hover paths. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

Status: landed (source-only; nothing compiled or tested).

Files changed:
- `crates/flamewm-wm-x11/src/wm/pointer.rs`: idle motion resolves the frame region from the deepest registered input child; focus-follows-mouse ignores grab-mode crossings.
- `crates/flamewm-wm-x11/src/wm/hot_corner.rs`: disabling hot corners keeps the server raw-motion selection known so it can be deselected.
- `crates/flamewm-wm-x11/src/wm/stack_layer.rs`: `enforce_stack_layers` republishes `_NET_CLIENT_LIST_STACKING` after a corrective restack.

Defects fixed (file:line, failing input):
1. `wm/pointer.rs:346` `handle_motion`: `target` came only from `event.child`. A `MotionNotify` delivered to an input child (the only idle source: the frame selects no pointer events, children select `POINTER_MOTION`) has `child = None`, so `target` was `None` and `idle_hover` fell back to `frame_control_fallback` with coordinates relative to the small child. Failing input: pointer inside the Close input child at local `(5, 10)` -> fallback compares `x = 5` against frame-wide control rects near the right edge -> `None`, so the control never highlights (and a bottom resize strip at local `y = 0` was treated as the titlebar band). Now the deepest registered child (`event.event` when `event.child` is unregistered) owns the region, matching the press path.
2. `wm/pointer.rs:41` `handle_enter`: focus-follows-mouse ran for every `EnterNotify`, including `mode == NotifyGrab` during a pointer grab. Failing input: a shell menu or a client popup holds the pointer grab, the pointer crosses another frame -> `focus_hover` moved X input focus to that frame, and the resulting normal `FocusOut` closes an open switcher (`switcher_focus_moved`). IceWM filters the same way (`.vendor/icewm-git/src/wmframe.cc` `handleCrossing`, revision `1d93c1ecd779f34d6dccfd6c4b0808d4cc1599b8`, LGPL-2). Only `NotifyMode::NORMAL` may focus now.
3. `wm/hot_corner.rs:174` `tick_hot_corner`: the disable reset replaced the whole state, including `root_motion`, losing that `XI_RawMotion` is still selected on the root. Failing input: enable hot corners (raw motion selected), move the pointer, disable hot corners with shake-to-locate off -> `motion == root_motion == false` -> no `XISelectEvents` deselect, so raw motion records keep arriving for the rest of the session and `root_motion` lies about the server state. The reset now preserves `root_motion`.
4. `wm/stack_layer.rs:73` `enforce_stack_layers`: the caller read a root tree, restacked misplaced layer frames, and discarded the staleness result without republishing. Failing input: Alt-Tab closes while a Below and an Above window exist -> frames are restacked to Below < Normal < Above but `_NET_CLIENT_LIST_STACKING` keeps the pre-restack order until an unrelated publish. It now publishes from the tree, re-reading only when a frame was restacked (same pattern as `set_stack_layer`).

Blockers: none.

Next worst problems found (source-confirmed, not fixed here):
- `wm/window_ops.rs:305-310` `commit_restore`: after `focus()` already raised and layer-enforced the frame, it raises the frame unconditionally again. Restoring a minimized `_NET_WM_STATE_BELOW` window puts it above normal windows. Fix by raising only when the client is not in the Below layer (or re-enforcing after the raise).
- `wm/stack_layer.rs:214-221` `raise_switcher_cards`: `is_switcher_card_window` performs two `GetProperty` round trips for every root child each time the switcher is open and any restack happens. Cache the type/state atoms per card window across the session.
- `wm/pointer.rs` `handle_enter`: with focus-follows-mouse every child crossing of the already-active client still calls `focus_hover`, repeating `SetInputFocus` and `raise_reveal_strips`; an `active == client` early return would remove that per-crossing work.

Future acceptance observations (not tests):
- Hover each titlebar control and each resize strip: only the registered region highlights; a bottom-edge strip never lights a titlebar control.
- Disable hot corners (shake off) and confirm `XI_RawMotion` is deselected and raw motion records stop.
- With a Below and an Above window, close Alt-Tab and compare `_NET_CLIENT_LIST_STACKING` with the root order; layers stay Below < Normal < Above.
- With focus-follows-mouse on, move the pointer while a popup/menu grab is active: focus stays with the grab owner and an open switcher is not closed.

