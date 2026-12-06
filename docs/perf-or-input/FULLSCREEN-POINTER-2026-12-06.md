# Fullscreen pointer: root causes, fixes, verification (2026-12-06)

Scope: native Wayland compositor (`crates/flamewm-wm-wayland`), XWayland fullscreen clients such as
Jedi Academy/OpenJK, and the X11 WM hot-corner path (`crates/flamewm-wm-x11`). KWin is the reference
(`.vendor/kwin-master`).

## Root causes

1. **Locked motion was clamped and the cursor leaked.** Relative deltas were summed from accelerated
   positions and clamped to the output. Fixed by forwarding `delta_unaccel` and applying locked steps
   unclamped to the raw position (`drm/input.rs`, `input/pointer.rs::on_relative_motion`,
   `locked_raw_step`).
2. **A press dropped the lock.** `on_button` and `on_axis` re-hit-tested the frozen cursor on every
   event. Under a lock the cursor is not the game's position, so focus moved and the lock ended.
   Fixed: focus is not re-hit-tested while a lock holds (`input/buttons.rs`, `input/pointer.rs`).
3. **Lock position hints were ignored.** `cursor_position_hint` was a no-op, so Xwayland's warp
   emulation never placed the cursor on unlock. Fixed: the hint is stored (`handlers.rs`,
   `State::lock_hint`) and applied on unlock, or on the next motion if the lock was destroyed
   (`release_constraint`, `settle_lock_hint`, `warp_to_lock_hint`).
4. **Fullscreen did not cover the output.** Fullscreen used the work area, and a client drawn at its
   own mode size was not scaled. Fixed: fullscreen uses the output rect (KWin `FullScreenArea`), and
   X11 fullscreen windows are stretched to the output with the inverse mapping for pointer input
   (`fullscreen_stretch.rs`, `render/mod.rs`, `xwayland.rs`).
5. **X11 hot corners fired during fullscreen.** Corner sampling is now suppressed while a fullscreen
   client is active (`wm/hot_corner.rs::corner_sampling_allowed`).

## Verification

| Item | Status | Evidence |
| --- | --- | --- |
| Locked motion unclamped; accumulates across edges | verified (unit) | `locked_steps_accumulate_past_every_edge`, `locked_step_is_not_clamped_to_the_output` |
| Unlocked motion clamped to output | verified (unit) | `unlocked_motion_is_clamped_to_the_output` |
| Stretch and inverse mapping (800x600 on 1366x768) | verified (unit) | `fullscreen_stretch` tests |
| Lock hint maps through stretch | verified (unit) | `lock_hint_maps_to_the_scaled_output_point`, round-trip test |
| Fullscreen rect owned by output; refit leaves it | verified (unit) | `model/tests/part02.rs`, `part03.rs`, X11 `tests_effects` |
| Binary builds and all tests pass | verified | `cargo test -p flamewm-wm-wayland --bin flamewm-wayland`: 564 passed; `--lib`: 17 passed; `cargo check --features drm --bin flamewm-wayland` green |
| Lock is activated for a real XWayland game | **unverified** | nested run did not reach `wl_pointer.enter` (see below) |
| Relative motion keeps flowing past output edges, live | **unverified** | not run |
| Click no longer jumps, live | **unverified** | code path only |
| Hot corners suppressed in a live fullscreen game | **unverified** | no test |

## Nested run attempt (not completed)

Private Xvfb `:97` with the winit nested compositor (`FLAMEWM_WAYLAND_BACKEND=winit`, socket
`wayland-flame-canary-*`) and `examples/pointer_probe` with `FLAMEWM_PROBE_CONSTRAINT=lock`.
The probe mapped and requested the lock. XTEST moves across the nested window (`(683,384)` through
`(1360,760)` and back, `xtest_input :97 move`) produced no `enter`, `motion`, `locked` or `rel` lines.
The compositor logged `libinput status=skip ... host_input`, so the winit path was in use. Cause not
identified: pointer focus never reached the probe surface. Both processes were stopped.

Next steps: check whether winit forwards `CursorMoved` to the compositor on an unfocused Xvfb
window (`XSetInputFocus` on the nested window), and then rerun the probe.

## Unverified risks

- Whether Xwayland requests a lock for `XGrabPointer` or only uses warp emulation: not confirmed.
- Constraint regions under stretch: confined motion uses the unstretched region.
- Zoom and presentation scale interplay with stretch: not examined.
