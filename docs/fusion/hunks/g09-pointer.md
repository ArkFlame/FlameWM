# G09 / G10 / G14 pointer picking, dispatch and implicit grab

Owner: `crates/flamewm-wm-wayland/src/input/pointer.rs`, `input/buttons.rs`, `input/hit_cache.rs` (audited, no change).
Status: UNVERIFIED. No cargo, fmt, clippy, test or build was run (lead owns Cargo). Reviewed by reading only.

## Upstream contract (smithay, `third_party/smithay/src/input/pointer/mod.rs`)

- `PointerHandle::motion(focus, event)`: `focus.1` is the surface origin in global space and the client
  receives `event.location - focus.1` (`inner.motion`, line ~795). Both values must share one space.
- `PointerHandle::button` pushes/retains smithay's pressed list on every call, regardless of focus. The
  list is readable only inside a grab (`PointerInnerHandle::current_pressed`), so the input layer mirrors it.
- No implicit grab exists in smithay: whatever `focus` the compositor passes on each motion, the client
  gets it. Holding a button across a window edge therefore needs the compositor to keep the press focus.

## Findings (before this change)

1. Two transforms per event. `pointer_target` (Client route) mapped the point for the hit test, then
   `deliver_pointer_focus` called `client_space_location` again, which did `window_for_surface` (linear over
   toplevels and X11 windows) plus `window_stretch` and `model.get`. Same math, two owners, O(windows) per motion.
2. Subsurface of a stretched window: `window_for_surface` only matches a toplevel root. A subsurface focus
   got an unmapped client point, so smithay sent `output_point - (origin + offset)` instead of the
   stretched local point. A click lands off by the stretch factor. Fixed (the mapping now comes from the hit).
3. Stale origin: `deliver_pointer_focus` returned early when `current_location() == client_location` and the
   surface matched. A window that moved or changed stretch under a stationary pointer keeps the same
   client point but gets new local coordinates; the client was never told. This is the "clicks land
   offset, stale until the pointer moves" symptom. Fixed with a last-delivered-origin check.
4. No implicit grab: `on_button` re-targeted focus on every press AND release (`update_pointer_focus` before
   `pointer.button`). A drag that leaves the window releases over the desktop; the game never sees the
   release (stuck button). Fixed: while the client holds a button, `held_target` keeps the press focus for
   motion, release, axis and the stationary refresh.
5. Stationary refresh (`refocus_under_cursor`) keys only on `(model.revision, focus_revision.surfaces)`.
   A stretch change with no model change (client resized its X11 mode while the pointer rests) is not re-keyed,
   so the mapping stays stale until the next motion. Needs the hunk in section B.
6. Not a titlebar offset: the managed client surface is drawn at `rect.x/rect.y` (`render/mod.rs`
   `managed_client_elements`) and hit-tested at the same origin. Decorations are outside the client rect and
   take no client focus. xdg `window_geometry` insets are never applied on either side (consistent, but a CSD
   client with a non-zero geometry origin is drawn and hit at the rect corner; see open items).

## What changed (applied in this tree)

- `pointer.rs`:
  - `client_mapping(origin, offset, location, stretch) -> (focus_origin, client_point)`: the one pure
    output-to-client transform (tests in `client_mapping_tests`).
  - `redundant_motion(same_surface, same_location, same_origin)`: pure skip rule (tested).
  - `PointerTarget.client_point: Option<Point>`: set by the Client route in `pointer_target`, `dragged_target`
    and `held_target`, from the same `client_mapping` that hit-tested. `None` for layer, popup, unmanaged,
    compositor and locked targets (their point is already the client point).
  - `target_for(location)` = `held_target` (implicit grab) or `pointer_target`. Used by motion, button,
    axis flush, hover refresh and stationary refresh.
  - `update_pointer_target(location, target, time)`: new dispatch entry; `update_pointer_focus` kept for
    `capture.rs` and falls back to `client_space_location` (now via `client_mapping`).
  - `deliver_pointer_focus(location, focus, client, time, may_warp)`: no second lookup; skip only when
    `redundant_motion`.
  - Thread-locals: `DELIVERED_ORIGIN` (last origin given to smithay), `PRESSED_BUTTONS` (mirror of smithay's list).
- `buttons.rs`: press and release take their target from `target_for`. A release clears the mirror only after
  that target is chosen, so the release still sees the button held. A press pushes the mirror only when it is
  forwarded to the client (`note_forwarded_button`), matching the `pointer.button` calls.
- `input/tests.rs`: one `PointerTarget` literal gained `client_point: None` (required by the new field).

## G06 swap (presentation.rs is present now)

`client_mapping` is the only place that does the stretch math. Its body should become
`presentation::Placement::to_client` (origin from `Placement::origin_for_window`, `stretch()`), keeping the
signature and the tuple contract. `to_global` is the inverse used for warps. The four unit tests in
`client_mapping_tests` are the acceptance check for the swap. Nothing else in `pointer.rs` names
`fullscreen_stretch` any more except `window_stretch` callers.

## Hunks for files outside this owner (NOT applied by me)

A. `crates/flamewm-wm-wayland/src/input/capture.rs:336`: change
   `self.update_pointer_focus(location, target.focus, now_msec());` to
   `self.update_pointer_target(location, target, now_msec());` (the `target` binding is used only there).
   Optional: `update_pointer_focus` still works, it just maps the point a second time.
B. `crates/flamewm-wm-wayland/src/xwayland.rs` (X11 geometry/size change that alters `window_stretch`): bump
   `self.focus_revision.surfaces` (wrapping_add) when a managed X11 window's geometry size changes, so the
   stationary refresh re-keys. Without it a resting pointer keeps the old stretch until it moves.
C. `crates/flamewm-wm-wayland/src/scene.rs` popup origin (`managed.rect + popup offset`): under a stretched
   parent the offset is in client units and is drawn/hit unscaled. Consistent (no click offset), but a popup
   sits at the wrong place relative to a stretched game. Owner: G08/G15. Fix: scale the offset by `stretch`.

## Open items (not done here, recorded for the next unit)

- Implicit grab covers only a managed window's root surface. A subsurface or popup that received the press
  falls back to the walk (release can go elsewhere). Needs the subsurface origin chain.
- Letterbox (G16 fit/integer): no bar region is dispatched today because stretch is full-output. When fit
  lands, `client_mapping` callers must treat a point outside the content rect as no focus (return
  `PointerTarget::default()`), not as the desktop.
- `hit_cache.rs` was audited: the managed hit is cached per point per model generation; no per-event
  O(window) work remains on the motion path except `window_for_surface_cached` (cached).
- The "click slightly above target" report: the paths audited here are consistent for unstretched windows
  (surface and hit both at `rect.x/y`). The remaining explanation for "slightly above" is item 3 (stale
  origin) or B (stale stretch) on a resting pointer; neither is a titlebar offset. Needs a live capture to
  confirm (not run).
