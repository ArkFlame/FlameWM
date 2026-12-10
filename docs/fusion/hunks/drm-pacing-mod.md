# Hunk: wire `drm::pacing` (not yet applied)

File owner: `crates/flamewm-wm-wayland/src/drm/mod.rs` (shared, 2765 lines). This hunk is
recorded, not applied, so the shared file stays with its current owner.

Add one line next to the existing `pub(crate) mod sync;` at line 157:

```rust
pub(crate) mod pacing;
```

Use `pub(crate)` because the module is pure policy and its items are `pub(crate)`.

Then remove the `#![allow(dead_code)]` in `drm/pacing.rs` once the render loop calls
`plan_frame` and `PacingState::record_presentation` on every pageflip.

Call-site contract for the wiring owner:

1. On each pageflip completion, call `state.record_presentation(presented_ns)`.
2. Before arming the render timer, build `PacingInput` and call `plan_frame`.
3. On `Decision::Reschedule(t)`, store `PendingFrame { next_present_ns: t.present_at_ns,
   present_not_before_ns: t.present_not_before_ns }` and arm the timer at `t.render_start_ns`.
4. On `Decision::KeepExisting { present_not_before_ns }`, update only the stored
   `present_not_before_ns` in the pending frame.
5. `expected_render_ns` is the measured render cost plus a safety margin. The margin
   value has to come from measurement, not a guess.

Verification status: not run. The repo rule for this job forbids cargo, so the module
is self-reviewed only, not compiled or tested.
