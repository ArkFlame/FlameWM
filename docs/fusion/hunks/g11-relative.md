# G11/G12/G13 relative pointer, constraints, warps, cursor geometry: hunks for files not owned

Status: NOT COMPILED. No cargo, fmt, clippy, test or build was run (unit rule). Gate status: UNVERIFIED.
Owned and applied: `crates/flamewm-wm-wayland/src/cursor.rs` (cursor origin + tests),
`crates/flamewm-wm-wayland/src/cursor_warp.rs` (new: `wp_pointer_warp_v1` dispatch, pure policy, tests).
The hunks below are required for the feature to compile and work. `cursor_warp.rs` references
`State::warp_pointer_request`, which only exists after hunk 1 lands, so the tree does not build until hunks 1-4 are applied together.

Upstream evidence:
- `.vendor/smithay-master/src/wayland/pointer_warp.rs` (protocol rules: enter serial, focus, inside surface).
- `.vendor/cosmic-epoch/cosmic-comp/src/wayland/handlers/pointer_warp.rs` (serial == last enter, keyboard focus check, warp through the surface hint path).
- `wayland-protocols-0.32.13` ships `wp::pointer_warp::v1::server` under the `staging` feature, which the tree already enables (tearing uses it).
- `third_party/smithay` (vendored, the version this tree builds) has no `pointer_warp` module, so the global is bound directly.

## Findings (G11 relative pointer)

1. Relative motion only reached a LOCKED surface. `on_relative_motion` returned false for confined and free pointers, so a confined game got no `zwp_relative_pointer_v1` deltas. The protocol makes relative events independent of lock/confine.
2. Relative motion was summed per frame (`MotionBatch` in `drm/input.rs`, applied in `Drm::paint`). The sum is exact but a locked game gets one event per frame, not one per device report (G11 "device rate, never throttled").
3. The non-locked relative path, when it existed (`on_motion_resolved`), used the clamped, accelerated cursor delta for both `dx` and `dx_unaccel`. The device unaccelerated delta was dropped.

## Findings (G12 constraints)

4. `motion_constraint()` ignored keyboard focus. During Alt+Tab, keyboard focus moves to the switcher, but the game keeps pointer focus and its lock stays active until the next motion. Relative events kept going to the game under the switcher. Fix: gate the constraint on `constraint_focus_allowed` (already defined in `input/capture.rs`), so it counts only while its managed window holds keyboard focus. The next motion's `sync_constraints_for_focus` then deactivates it (`unlocked`), and `on_keyboard_focus_changed` already releases on focus loss and re-syncs on return.
5. `wp_pointer_warp_v1` was not implemented at all (`rg pointer_warp` finds only a test name). Hunk 1 and `cursor_warp.rs` add it.

## Findings (G13 cursor geometry)

6. Applied in `cursor.rs`: both the surface cursor and the named cursor rounded the pointer to whole logical pixels before scaling. At 1.25 or 1.5 scale the image sat up to half a logical pixel off. `cursor_origin` now scales the fractional pointer once, and the hotspot in the same step. Tests in `cursor.rs`: `integer_scale_origin_is_pointer_minus_hotspot_times_scale`, `fractional_scale_keeps_the_pointer_fraction_before_scaling`, `hotspot_is_scaled_with_the_same_single_rounding`.

---

## Hunk 1: `crates/flamewm-wm-wayland/src/input/pointer.rs`

(a) Add imports at the top of the file (next to the existing smithay imports):

```rust
use smithay::utils::Serial;
use smithay::reexports::wayland_server::protocol::wl_pointer::WlPointer;
use crate::cursor_warp::{inside_surface, warp_accepted};
```

(b) `motion_constraint`: add the keyboard-focus gate after the `with_pointer_constraint` call, before `Some((surface, motion))`:

```rust
        // A managed window's lock or confine counts only while that window holds keyboard focus.
        // Alt+Tab hands the keyboard to the switcher; the game keeps pointer focus until the next
        // motion releases the constraint, and relative motion must not reach it meanwhile.
        if !self.constraint_focus_allowed(&surface) {
            return None;
        }
        Some((surface, motion))
```

(c) Replace `on_relative_motion` (the whole function, currently `pub(crate) fn on_relative_motion(...) -> bool`) with a device-rate entry point. It is called once per libinput report:

```rust
    /// One libinput report, delivered at device rate. Relative motion goes to the pointer's focused
    /// surface now, whatever its constraint: zwp_relative_pointer_v1 is independent of lock and
    /// confine. Returns `true` when a lock holds the cursor, so the caller must not queue the report
    /// for the absolute cursor path (the cursor does not move under a lock).
    pub(crate) fn on_device_report(
        &mut self,
        delta: Point<f64, Logical>,
        unaccel: Point<f64, Logical>,
        time: u32,
    ) -> bool {
        let constrained = self.motion_constraint();
        let locked = matches!(constrained, Some((_, MotionConstraint::Locked)));
        if locked {
            self.raw_pointer = locked_raw_step(self.raw_pointer, delta);
        }
        let focus = constrained.map(|(surface, _)| surface).or_else(|| {
            self.seat.get_pointer().and_then(|pointer| pointer.current_focus())
        });
        if let Some(surface) = focus {
            self.send_relative_motion(&surface, delta, unaccel, time);
        }
        locked
    }

    /// Whether a pointer lock is active on the focused surface. The DRM path uses it to skip the
    /// absolute cursor for the frame: a locked cursor does not move.
    pub(crate) fn pointer_locked(&self) -> bool {
        matches!(self.motion_constraint(), Some((_, MotionConstraint::Locked)))
    }
```

(d) `on_motion_resolved`: the XWayland and scripted path is the only caller that still reaches the `Locked` branch, because the DRM path returns before it. Keep the branch as is. Add a comment above `if let Some((surface, MotionConstraint::Locked)) = constrained.as_ref() {`:

```rust
        // Reached by the XWayland and scripted paths only: the DRM path delivers device reports in
        // `on_device_report`, so a locked report is never sent twice.
```

(e) Add the warp request, next to `on_motion_resolved` (inside `impl State`). This is the `wp_pointer_warp_v1` handler body:

```rust
    /// `wp_pointer_warp_v1`: moves the cursor to a surface-local point of a client surface. Honoured
    /// only for the pointer's focused surface, with the pointer's last enter serial, and only for a
    /// point inside the surface. No warp while a constraint or a session lock holds the cursor.
    pub(crate) fn warp_pointer_request(
        &mut self,
        surface: WlSurface,
        pointer: WlPointer,
        pos: Point<f64, Logical>,
        serial: Serial,
    ) {
        let Some(requested) = PointerHandle::<State>::from_resource(&pointer) else {
            return;
        };
        let Some(seat_pointer) = self.seat.get_pointer() else {
            return;
        };
        if requested != seat_pointer || self.motion_constraint().is_some() {
            return;
        }
        if !crate::session_lock::windows_reachable(self.session_locked) {
            return;
        }
        let Some(id) = self.window_for_surface(&surface) else {
            return;
        };
        let Some(rect) = self.model.get(id).map(|window| window.rect) else {
            return;
        };
        let stretch = self.window_stretch(id);
        let focused = seat_pointer.current_focus().as_ref() == Some(&surface);
        let inside = inside_surface(pos, (rect.w, rect.h), stretch);
        if !warp_accepted(seat_pointer.last_enter(), serial, focused, inside) {
            return;
        }
        let (x, y) = super::capture::hint_output_point((pos.x, pos.y), rect, stretch);
        let location = Point::from((x, y));
        self.pointer = location;
        self.raw_pointer = location;
        invalidate_managed_hit();
        let target = self.pointer_target(location);
        self.pointer_hit = target.managed_hit;
        let now: std::time::Duration = smithay::utils::Clock::<smithay::utils::Monotonic>::new()
            .now()
            .into();
        let time = u32::try_from(now.as_millis()).unwrap_or(0);
        self.update_pointer_focus(location, target.focus, time);
        self.request_cursor_paint();
    }
```

Check while applying: `rect.w`/`rect.h` are `i32` (as in `capture.rs`); `Rect` is `crate::model::Rect`.

## Hunk 2: `crates/flamewm-wm-wayland/src/drm/input.rs`

(a) `apply_motion`: replace the `on_relative_motion` block with a lock check. Device deltas were already delivered in `handle_input`, so the batch must not send them again:

```rust
pub(super) fn apply_motion(state: &mut State, motion: Motion) {
    crate::pointer_stats::bump(crate::pointer_stats::Event::MotionApplied);
    state.drain_capture_resync();
    // A queued report can outlive the lock it was taken under. Under an active lock the cursor
    // is frozen and the device reports already reached the client in `handle_input`.
    if state.pointer_locked() {
        return;
    }
    let constrained = state.motion_constraint();
    state.settle_lock_hint();
    state.drain_capture_resync();
    let size = state.output_size;
    let base = state.pointer;
    let x = (base.x + motion.dx).clamp(0.0, f64::from((size.w - 1).max(0)));
    let y = (base.y + motion.dy).clamp(0.0, f64::from((size.h - 1).max(0)));
    state.on_motion_resolved((x, y).into(), motion.time, constrained);
}
```

(b) `handle_input`, `InputEvent::PointerMotion` arm: deliver relative motion at device rate before queueing the cursor part. A locked report is not queued (the cursor is frozen):

```rust
        InputEvent::PointerMotion { event } => {
            crate::pointer_stats::bump(crate::pointer_stats::Event::MotionIn);
            let delta: smithay::utils::Point<f64, smithay::utils::Logical> =
                (event.delta_x(), event.delta_y()).into();
            let unaccel: smithay::utils::Point<f64, smithay::utils::Logical> =
                (event.delta_x_unaccel(), event.delta_y_unaccel()).into();
            // Relative motion is never batched: each device report reaches the focused client at once.
            if state.on_device_report(delta, unaccel, event.time_msec()) {
                return;
            }
            if let Ok(mut d) = drm.try_borrow_mut() {
                let idle = !d.motion.is_pending();
                d.motion.push(
                    event.delta_x(),
                    event.delta_y(),
                    event.delta_x_unaccel(),
                    event.delta_y_unaccel(),
                    event.time_msec(),
                );
                drop(d);
                if idle || !state.redraw_pending() {
                    state.request_cursor_paint();
                }
            }
        }
```

Note: the `return` in the arm skips nothing else in `handle_input` (the flush ran before the `match`). `state.on_device_report` takes `&mut State`; `state` is `&mut State` there. Check the `Point` import path in `drm/mod.rs` before pasting (it may already be imported; use the existing alias).

Note for the reviewer: `MotionBatch::udx/udy` (and `Motion::udx/udy`) are no longer read after this change. Either remove them with their tests in `drm/input.rs` (and the `drm` tests that use `push` with five arguments), or keep them and accept `dead_code` warnings. Preferred: remove.

## Hunk 3: `crates/flamewm-wm-wayland/src/handlers.rs`

In `init_pointer_protocols` add the warp global (staging `wp_pointer_warp_v1`, version 1). It sits beside the constraints and relative managers:

```rust
pub(crate) fn init_pointer_protocols(display: &DisplayHandle) {
    let _constraints = PointerConstraintsState::new::<State>(display);
    let _relative = RelativePointerManagerState::new::<State>(display);
    // wp_pointer_warp_v1: dispatch lives in cursor_warp.rs. Not kept, like the managers above.
    let _warp = display.create_global::<State, smithay::reexports::wayland_protocols::wp::pointer_warp::v1::server::wp_pointer_warp_v1::WpPointerWarpV1, ()>(1, ());
}
```

Also in `handlers.rs` the `PointerConstraintsHandler::new_constraint` and `cursor_position_hint` stay as they are. No change there.

## Hunk 4: `crates/flamewm-wm-wayland/src/main.rs`

Add the new module next to `mod cursor;` (line 81):

```rust
mod cursor_warp;
```

## Hunk 5 (verify, not a code change): protocol features

`wp_pointer_warp_v1` is under the `staging` feature of `wayland-protocols`, which the tree already enables for tearing (`handlers.rs` imports `wayland_protocols::wp::tearing_control::v1::server`). No Cargo.toml change is expected. If the build reports the module missing, check that smithay's `wayland-protocols` dependency enables `server` and `staging`.

## Tests to add (not yet written; need a State fixture)

- Keyboard gate (`state/tests.rs` or `input/tests.rs`): a managed window holding a lock, keyboard focus moved to a layer, `motion_constraint()` returns `None`; back on the window it returns `Some`.
- Device rate (`input/tests.rs`): two `on_device_report` calls with a free pointer over a surface produce two `relative_motion` events with the unaccelerated deltas; a locked pointer produces events whose `delta` is the device delta, and the cursor position is unchanged.
- Warp (`input/tests.rs`): a warp with a stale serial, a point outside the window, or a locked pointer leaves `pointer` unchanged; a valid warp moves it to `hint_output_point`'s result.

## Unverified

Everything in this file. The pure functions in `cursor.rs` and `cursor_warp.rs` have unit tests that have not been run. Behaviour on a real session (a game with a lock or confine, Alt+Tab with a lock held, a 1.25 scale cursor) has not been checked with a frame or a capture.
