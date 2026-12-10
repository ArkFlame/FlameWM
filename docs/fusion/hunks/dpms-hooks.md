# DPMS hooks owed by drm/ (not applied; drm/ is out of this unit's scope)

Owner of the change: whoever owns `crates/flamewm-wm-wayland/src/drm/**`.
Context: the pure registry and the idle-timer callback now live in
`output_power.rs` and `protocols/idle_notify.rs`. The hunks below wire them into the DRM
backend. Until they land, the DRM copies keep working, but two defects remain:

1. Input wake from DPMS-off never reaches `commit_power`. `commit_power` runs only at the top of
   `Drm::paint`, and `paint` is reached only from the vblank path (`drm/mod.rs` ~L2787). An output
   that is off has no vblank, so `on_input_for_power` queues the wake and calls `request_redraw`,
   but nothing commits it. The wake stays queued until some other output happens to paint.
2. The idle timer polls every `after` while an inhibitor is alive (`IdleStep::Recheck`). An
   inhibitor release therefore takes up to a full idle period to turn outputs off.

## Hunk 1: input wake commits immediately (drm/input.rs and drm/outputs.rs)

Where libinput events are dispatched (`drm/input.rs`, the calloop input source callback that calls
`state.process_input` around L174-193), after the dispatch loop add:

```rust
if state.output_power.has_pending() {
    outputs::commit_power(&mut drm, state); // same borrow pattern paint() uses
}
```

`has_pending` is added in `output_power.rs` by this unit. `commit_power` already returns early when
the seat is paused or inactive, and keeps the queue, so the call is safe in every session state.

Also, in the session-resume path (where `power_writes_allowed` becomes true again), call
`state.request_redraw()` once so a queued wake is drained by the next pass.

## Hunk 2: DRM idle timer delegates to the shared callback (drm/outputs.rs)

- Delete the body of `fn idle_timer_fired` and replace the closure in `arm_idle_timer` with:

```rust
|_, _, state: &mut State| crate::idle_notify::fire_idle_timer(state)
```

- Remove now-unused imports `IdleStep` and `idle_step` from the `use` at the top of the file.
  `TimeoutAction` stays only if still referenced.
- Behaviour change, intended: `Recheck` no longer polls. The timer drops and the inhibitor release
  edge reschedules it through `crate::idle_notify::on_inhibit_changed`, called from
  `protocols/compat.rs::publish_idle_inhibition`.

## Hunk 3: release edge is wired in non-DRM code (already applied in this unit)

- `protocols/compat.rs::publish_idle_inhibition` captures `was = output_power.idle_inhibited()`
  before the publish, and calls `crate::idle_notify::on_inhibit_changed(self, was, any)` after it.
- `protocols/idle_notify.rs` gains `fire_idle_timer` and `reschedule_idle_timer`. The reschedule
  removes the old token with `loop_handle.remove` and inserts `Timer::from_duration(release_delay(..))`.

## Risks to check on the DRM build

- UNVERIFIED: this unit did not confirm that smithay calls `uninhibit` when an inhibiting surface
  is destroyed. If it does not, the release edge never fires for a destroyed surface and the timer
  only sees the release on the next publish. Check smithay's idle_inhibit source before relying on it. Verify on
  hardware: start a video, close the player, and confirm outputs turn off after the idle period.
- Commit ordering: `commit_power` must run before the frame gate on the next paint, which it
  already does (`drm/mod.rs` L1558).
