# Hunk: State method to re-arm the idle display-off timer (state/mod.rs, drm/outputs.rs)

Owner of the hunk target: flamewm-wm-wayland state and drm owners. Written by the control owner.

## Why

`control/mirror.rs::sync_chrome_settings` now applies `idleDisplayOffMinutes` on every sync. It already
inlines the re-arm using existing API (`idle_timer.take()`, `loop_handle.remove`, `arm_idle_timer()`), so it
compiles without this hunk. This hunk moves that logic into one owned State method so the rule lives next to
`arm_idle_timer` and the sync site becomes one call.

## Edit A: drm/outputs.rs, inside `impl State` next to `arm_idle_timer`

```rust
    /// Sets the idle-off period and restarts the clock. A running timer keeps its old deadline, so it is
    /// removed; the new period is measured from the last input. `None` turns the feature off.
    pub(crate) fn set_idle_off_after(&mut self, after: Option<std::time::Duration>) {
        if self.idle_off_after == after {
            return;
        }
        self.idle_off_after = after;
        if let Some(token) = self.idle_timer.take() {
            self.loop_handle.remove(token);
        }
        self.arm_idle_timer();
    }
```

`arm_idle_timer` already returns early for `None`, and `idle_timer_fired` drops a stale timer with `None`.

## Edit B: control/mirror.rs (replace the inline block in sync_chrome_settings)

```rust
        let idle_after = flamewm_wm_wayland::output_power::idle_off_after(
            flamewm_api::settings::idle_display_off_minutes(&snapshot),
        );
        state.set_idle_off_after(idle_after);
```

Caveat: `set_idle_off_after` must be drm-gated like `arm_idle_timer` (the impl sits in `drm/outputs.rs`, a
`#[cfg(feature = "drm")]` module). The non-drm build then needs a stub or a `#[cfg(feature = "drm")]` on the
call. The inline form in mirror.rs already handles this with `#[cfg(feature = "drm")]` on the arm call.

## Edit C (optional, state/mod.rs ~line 801)

Replace the startup read of `idle_off_after` with `None` and let the first sync set it. Keep the startup
read if the first sync can run later than the first timer arm. Do not change it without checking that order.

## Tests to add (owner of drm/outputs.rs)

- Extend `idle_timer_arm_tests` with a pure helper test if the helper is extracted.
- Behaviour check: snapshot 15 then 0 gives `Some(900s)` then `None`, and the registration token is removed on change.

## Status

Not compiled or run (no cargo under this task's rules). Logic read from source only.
