# Hunk: idleDisplayOffMinutes is not runtime-reloadable (flamewm-wm-wayland)

Owner: flamewm-wm-wayland. Not edited by the settings/IPC/reactor task. The API helper it needs is already landed.

## Finding

`idleDisplayOffMinutes` is read once per process and never re-applied:

- `crates/flamewm-wm-wayland/src/state/mod.rs` (~line 801) sets `idle_off_after` at `State` construction from
  `crate::control::startup_settings()`.
- `startup_settings()` (`control/settings.rs`) is a `OnceLock`, so every later settings edit is invisible to it.
- `arm_idle_timer` (`drm/outputs.rs`) only runs at startup and on input, and `idle_timer_fired` reads the
  `idle_off_after` field. Changing the field alone would not arm a timer that was never created (0 minutes at
  startup), and a timer armed with the old duration keeps its old deadline.

The live pattern already exists: `control/mirror.rs::sync_chrome_settings` (about line 135) copies
`showContentWhileDragging`, `snapPreviewEnabled`, `zoomLevel` and others from `host.settings_snapshot()` into
`State` on every sync. The idle value belongs in the same place.

## Owned change already made (flamewm-api)

`flamewm_api::settings::idle_display_off_minutes(&SettingsSnapshot) -> u16`, clamped to
`IDLE_DISPLAY_OFF_MINUTES_MAX` (240), missing or ill-typed is 0. It has a unit test in `settings.rs`.

## Requested edit (flamewm-wm-wayland owner)

1. `control/mirror.rs::sync_chrome_settings`, after the `zoom_follow` line:

   ```rust
   let idle_after = flamewm_wm_wayland::output_power::idle_off_after(
       flamewm_api::settings::idle_display_off_minutes(&snapshot),
   );
   if state.idle_off_after != idle_after {
       state.idle_off_after = idle_after;
       // A running timer keeps its old deadline. Drop it so the new period is measured from the last input.
       if let Some(token) = state.idle_timer.take() {
           state.loop_handle.remove(token);
       }
       state.arm_idle_timer();
   }
   ```

   `arm_idle_timer` returns early when `idle_off_after` is `None`, so turning the feature off cancels cleanly.
   The `idle_timer_fired` path already handles `None` by dropping the timer.

2. Optional: replace the `startup_settings()` use in `state/mod.rs` with `None` and let the first sync set the
   value. The first sync runs before the first idle deadline, so this is safe, but keep the startup read if the
   first sync is later than the first timer arm.

3. Test: a `mirror` unit test (or the existing `idle_timer_arm_tests` module) that sets the snapshot to 15, then 0,
   and checks `idle_off_after` is `Some(900s)` then `None`. Confirm the token is removed on change.

## Other startup-only readers (triage, same owner)

`startup_settings()` callers: `cursor.rs:368`, `input/keyboard.rs:29`, `drm/input.rs`, `main.rs:242`
(render acceleration), `state/mod.rs:802`. Render acceleration is startup-only by design; the cursor and keyboard
readers should be checked for the same stale-after-edit problem.

## Verification status

Not compiled or run (no cargo under this task's rules). Logic was read from source only.
