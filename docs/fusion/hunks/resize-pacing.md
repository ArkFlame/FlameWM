# Hunk: resize pacing on the output frame clock (owner: drm/, not edited here)

Source owner for this hunk: `crates/flamewm-wm-wayland/src/drm/` (`events.rs`, `frame_timing.rs`).
Lane status: NOT COMPILED, NOT TESTED (no cargo this task). The state side is already in the tree
and is inert until this hook is wired.

## Done in owned files (state side)

- `state/resize_pacing.rs`: `ResizePaintGate` gained `output_flip: Option<Instant>` and
  `note_output_flip(at)`. `anchor()` now prefers the last completed flip over the last paint, so
  every scene-repaint vblank grid (`wait_target` / `snap_to_vblank_grid`) sits on the panel's phase.
  `clear()` keeps the flip (it describes the panel, not the drag). `frame_driven()` reports whether a
  flip was seen.
- `state/redraw.rs`: new `State::note_output_flip(at: Instant)`. It records the flip and serves a
  trailing resize paint whose deadline already passed, on that flip, instead of waiting for the timer.
  A flip with nothing due writes the gate once and requests no redraw.
- Tests (`state/resize_pacing.rs`): `output_flip_becomes_the_vblank_grid_anchor` (target is on
  `flip + k * period`, not `last_paint + k * period`) and
  `flip_serves_a_passed_trailing_paint_exactly_once_and_idle_flips_cost_nothing` (one payload served
  once; idle flip yields `None`).

## Hook to wire in drm/ (the only remaining step)

File: `crates/flamewm-wm-wayland/src/drm/events.rs`, in the vblank branch right after the existing
`if let Some((seq, tv)) = sample { ... record_flip(...) }` block (around line 259).

The flip instant must be the kernel vblank/flip time as an `Instant`. `tv` is the kernel
timestamp from the same sample. Convert it onto the compositor's monotonic clock; if no conversion
exists yet, use `Instant::now()` at event dispatch (accurate to dispatch latency, which is enough
for grid phase, not for sub-millisecond jitter).

```rust
// drm/events.rs, after record_flip(...) inside `if let Some((seq, tv)) = sample { ... }`
state.note_output_flip(std::time::Instant::now()); // or: flip instant converted from `tv`
```

`state` must be the `&State` (or `&Rc<...>`) already in scope in that function, the same one passed to
`d.on_vblank(state, crtc, drm, vblank)` on the line above. Call it once per completed flip of the
resize output only if multiple outputs are present: a single shared grid is acceptable for the
resize drag, which is on one output.

Also wire it to `FrameClock::on_flip` output if `drm/frame_clock.rs` exposes `last_flip()` as the
authoritative flip time: `FrameClock::last_flip().map(|f| f.ts_ns)` is nanoseconds on the kernel
clock and needs the same `Instant` conversion as `tv`.

## Remove the `#[allow(dead_code)]` on `State::note_output_flip` once the hook is wired.

## Checks to run once the hook lands (not run here)

- `cargo test -p flamewm-wm-wayland resize_pacing` (the two new tests above plus the existing
  144 Hz and vblank tests).
- Drag a window on a 60 Hz and a 144 Hz output: count scene repaints per second with the existing
  counters; expect at most one per flip and no paint when the scene is clean.
