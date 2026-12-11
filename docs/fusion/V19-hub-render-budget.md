# V19 render budget scheduling handoff

This is a source comparison, not evidence of a measured frame-rate regression. The helper is not
wired into the compositor.

## Reference behavior

- `.vendor/kwin-master/src/core/renderjournal.cpp:26` maintains a time-weighted render estimate
  and an asymmetric variance reserve. `src/core/renderloop.cpp:51` adds a presentation safety
  margin, caps the sum at two refresh intervals, chooses a presentation target and starts rendering
  at the target minus that sum. On rescheduling the same frame, lines 105–115 preserve the target
  rather than moving it to another refresh. Lines 182–186 measure from scheduled wakeup to render
  completion, with a 2 ms minimum. `src/backends/drm/drm_pipeline.cpp:528` obtains the safety
  margin from the commit thread and updates it on page flips.
- `.vendor/cosmic-epoch/cosmic-comp/src/backend/kms/surface/timings.rs:282` predicts the next
  presentation from the last presentation and refresh interval. Its `next_render_time` at line 366
  subtracts average render-start-to-submit time over five frames plus 3 ms; before enough samples,
  it uses the greater of 3 ms and half a refresh interval plus 3 ms. A late render starts
  immediately; NVIDIA also starts immediately because its commit completion can arrive early.
  `surface/mod.rs:916` schedules the timer and coalesces already queued redraws. Under VRR,
  `timings.rs:319` allows immediate presentation after a refresh interval.

## FlameWM comparison and port

`drm/render_budget.rs` records a 16-sample percentile and quarter-weight EWMA, adds 12.5%,
and clamps to a 2 ms floor and two-interval ceiling. `drm/mod.rs:3459` samples only the
`render_frame` call, excluding earlier scene preparation, timer lateness, later fence waiting, and
submission. `clock_retry_at` adds another quarter-interval safety margin. This differs from both
reference measurements; changing the reserve without those missing timings would be speculative.

`drm/frame_clock.rs:216` chooses a later grid point whenever the full budget no longer fits the
nearest one. Replanning an already scheduled frame after a slightly late timer wake can therefore
move its target forward by a whole interval, unlike KWin's same-frame reschedule or COSMIC's
immediate late wake. This is a possible source of skipped presentation opportunities, not a proven
cause of a 30 fps appearance. `render_budget::rescheduled_render_start` ports the target-preserving
calculation as a pure helper: it keeps a still-future target, subtracts budget and safety, and
returns now if the intended wake has passed. An expired target returns `None` for fresh planning.

## Hub wiring

1. In the per-output scheduling state, store the presentation target separately from
   `frame_target` and `pacing_until`: those currently also represent other deadlines. Store it
   alongside the timer or frame identity and output generation, not as a global target.
2. When first scheduling a fixed-refresh frame with an accepted flip anchor, retain
   `FrameClock::plan(...).present_at_ns` and its render start. On a budget or timer reschedule for
   that same frame, call `rescheduled_render_start(now_ns, target_ns, budget, safety)` in the
   flip clock's timebase. Arm the timer for the returned wake; if `None`, plan a new target.
   Do not call `FrameClock::plan` again for an unexpired target merely because the wake was late.
3. Clear the stored target when the frame is submitted, cancelled, superseded by an earlier
   presentation request, or the output is removed, paused, modeset, or switches fixed/VRR mode.
   Respect the existing pending-frame, fence, retry and timer-generation gates. A failed render
   needs an explicit retry policy; retaining a target must not cause an immediate retry loop.
4. Keep VRR on its existing dirty-driven path; do not apply a fixed-grid target to it. Before
   comparing actual timing against the references, use a true monotonic current timestamp:
   `flip_clock_now_ns` currently pairs the hardware flip timestamp with event observation time,
   so event delivery latency is omitted. Also only update that mapping for an accepted flip.
5. Instrument scheduled wake, actual wake, render/scene start, fence readiness, submission, target,
   and accepted flip timestamp per output. Use those measurements to decide whether the reserve or
   sample boundaries need changes. Run the helper unit tests and compositor integration tests in the
   hub; verify real fixed-refresh and VRR behavior before claiming a frame-rate improvement.
