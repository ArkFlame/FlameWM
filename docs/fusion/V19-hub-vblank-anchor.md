# V19 hub vblank anchor: handoff (owner: drm/mod.rs agent)

## Finding: the anchor is already wired, no drm/mod.rs edit is needed

- The hypothesis "`note_output_flip` has no caller in `drm/`" is false.
  `crates/flamewm-wm-wayland/src/drm/events.rs:256` calls
  `state.note_output_flip(std::time::Instant::now())` in the `DrmEvent::VBlank` arm of
  `on_drm_event`, right after `d.on_vblank(...)`. It runs on every VBlank, with or without
  flip-trace telemetry.
- The presented branch in `drm/mod.rs` (about line 3972 onward, `fn` taking `self`, `crtc`,
  `vblank`) has no `State` in scope, so it cannot call `State::note_output_flip`. Do not add a
  second call there. The only correct call site is `drm/events.rs`.

## Remaining gap (events.rs:240-243)

`on_drm_event` returns early when `drm.try_borrow_mut()` fails ("a paint is in flight").
On that vblank the anchor is not updated, so the grid can be one vblank stale until the next
VBlank. Exact change, only if the owner of `drm/events.rs` agrees:

```rust
// before: the anchor is read after the borrow check
let Ok(mut d) = drm.try_borrow_mut() else {
    state.note_output_flip(std::time::Instant::now()); // anchor even when the paint owns the output
    return;
};
```

Use the same `Instant` for both calls if you want it exact. The anchor only matters for resize
scene rebuilds now (see below).

## What changed in redraw.rs / resize_pacing.rs (for the drm owner's awareness)

- `State::request_cursor_paint` (`state/redraw.rs`, the `wait_target` call) snaps a deadline to
  the vblank grid only when a resize is in progress and a scene rebuild is owed. Every other
  paced deadline (pixel-only commits, hover, popups, cursor and ring repaints) is exact.
- Reason: `due = last_paint + interval` with `last_paint` set at the timer wake, which is always
  a few microseconds late. `snap_to_vblank_grid` uses `ceil`, so any positive lateness moves the
  deadline to the slot after next, one full vblank late. A 60 Hz client committing every frame
  was then painted every other vblank.
- No drm/mod.rs call-site change is required by the pacing side.

## Exact call sites

- `crates/flamewm-wm-wayland/src/drm/events.rs:256`: live anchor hook (no change needed).
- `crates/flamewm-wm-wayland/src/drm/events.rs:240-243`: optional early-return fix above.
- `crates/flamewm-wm-wayland/src/drm/mod.rs`: no change for the anchor.

Status of verification: source read only, nothing compiled or run (per task rules).
