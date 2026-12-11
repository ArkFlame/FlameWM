# V19 frame callbacks and feedback handoff

Source-only handoff; the hub changes below are not applied or verified. The owned
helpers are `drm/frame_clock.rs` and `drm/presentation_scale.rs`. The latter is
distinct from the existing `crate::presentation_scale` module.

## Evidence and limits

In `drm/mod.rs`, `draw_pass` calls `frame_sync_wait` before its final
`send_frame_callbacks`. The pre-wait callback path is opt-in, and watched fences
leave the pass before reaching it. `submit_held_frame` collects feedback when the
fence signals, not when the frame was rendered. Client commits handled between
those events can therefore be attributed to the wrong frame.

COSMIC captures feedback from `frame_result.states` immediately after rendering,
then queues that same feedback with the frame:
`.vendor/cosmic-epoch/cosmic-comp/src/backend/kms/surface/mod.rs`, around
`take_presentation_feedback` and `queue_frame`. Smithay Anvil uses render-element
states in `.vendor/smithay-master/anvil/src/state.rs`, `take_presentation_feedback`.
The local `crate::presentation_scale::collect_feedback` instead traverses visible
surface trees based on output ownership, without render-element visibility states.
Moving its collection fixes the intervening-commit attribution race but does not
prove every collected surface was actually sampled. Correct per-surface attribution
requires a separate change to that unowned module and verification against the
workspace's Smithay revision. Do not claim that gap is fixed.

## Hub edits

Use the symbol anchors rather than line numbers: the hub is shared and may move.
No new delay should be introduced into an existing callback path.

1. Near the module declarations in `drm/mod.rs`, register the helper with an
   alias to avoid shadowing `use crate::presentation_scale`:

   ```rust
   #[path = "presentation_scale.rs"]
   mod submission_feedback;
   ```

2. In `struct OutputSurface`, add the following field and initialize it to `None`
   in every constructor:

   ```rust
   held_feedback: Option<submission_feedback::SubmissionFeedback<
       smithay::desktop::utils::OutputPresentationFeedback,
   >>,
   ```

   Confirm the import path against the existing import in
   `crates/flamewm-wm-wayland/src/presentation_scale.rs` before integration.

3. In the `draw_pass` render macro, inside `Ok(result)`, at the start of the
   nonempty `else` after `if result.is_empty`, capture before `fence_gate` or
   any blocking wait:

   ```rust
   let feedback = submission_feedback::SubmissionFeedback::new(
       presentation_scale::collect_feedback(state, &out.output),
   );
   ```

   In `FenceGate::Watch`, move `feedback` into `out.held_feedback` only when
   `arm_render_fence_watch` succeeds. On watch setup failure let it drop. In the
   `SyncWait::Wait` arm, replace the `queue_frame(Some(
   presentation_scale::collect_feedback(state, &out.output)))` argument with
   `queue_frame(Some(feedback.into_inner()))`. On `SyncWait::Defer` or `Fail`,
   let `feedback` drop. Do not capture on an empty frame.

4. In `submit_held_frame`, take the stored value before `queue_frame`:

   ```rust
   let Some(feedback) = out.held_feedback.take() else {
       return false;
   };
   ```

   Replace its current collection argument with
   `queue_frame(Some(feedback.into_inner()))`. Clear `held_feedback` whenever
   a watched frame is cancelled, times out, is replaced, or cannot be submitted,
   including the hung-fence guard and output teardown. A failed queue must not
   transfer its feedback to a later render. Preserve the existing retry and dirty
   state handling. Smithay's reference implementation discards surface feedback
   on drop (`.vendor/smithay-master/src/desktop/wayland/utils.rs`,
   `SurfacePresentationFeedback::drop`); confirm this in the pinned dependency.

5. At the existing `callback_before_wait_due` call, replace
   `callback_before_wait_enabled()` with `true` so an owed callback is sent
   before an unexportable blocking wait, retaining its existing per-sequence and
   output checks. Also send an owed callback before leaving the successful
   `FenceGate::Watch` arm; preserve `prepaint_vblank` deduplication and the
   existing occlusion/output filtering. Do not send for sleeping outputs or
   bypass the existing scoped callback eligibility. The final pass remains the
   fallback, not a second answer for an already consumed callback.

6. For a future event-loop timer, `frame_clock::callback_due_ns(now_ns,
   predicted_vblank_ns, lead_ns)` gives an absolute monotonic deadline. Feed it
   the existing `flip_clock_now_ns` / `FrameClock::next_vblank` clock domain;
   use at least one output interval of lead if replacing an immediate callback.
   Missing prediction and already-late deadlines return `now_ns`. Never gate or
   postpone the existing callback while a timer is being introduced, and do not
   infer a VRR prediction from fixed-refresh assumptions.

## Remaining verification

The field type, move/borrow behavior through the render macro, fence teardown
paths, and pinned Smithay feedback semantics require the parent to compile and
test. Exercise immediate, watched, timed-out, failed, empty and replaced frames;
interleave a client commit with a held fence and confirm feedback is attached to
the rendered frame. Check callbacks on multiple outputs, sleeping outputs, VRR,
and missed vblanks. No FPS improvement or runtime correctness is established by
this source-only handoff.
