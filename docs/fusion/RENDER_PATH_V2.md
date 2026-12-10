# Render path v2: per-output frame clock, deadline render, fenced flips

Status: design, read-only study. Nothing here is built or run. Line numbers come from
`docs/fusion/hunks/fps-cap-audit-drm.md` and were not re-verified in this pass; re-read each
file before editing.

## 1. Problem statement

Symptom: a game's own counter reports ~90 fps, but the panel shows ~30 fps (every 3rd frame
presented, or the output locked to every 2nd vblank), with intermittent drops.

Causes found in the current path (`crates/flamewm-wm-wayland/src`):

| # | Cause | Where |
| --- | --- | --- |
| C1 | CPU blocks on the GPU fence for up to 2 vblanks before queueing; no `IN_FENCE_FD` on the atomic commit | `drm/sync.rs:171` `frame_sync_wait`, `state/frame_pacing.rs:256-261` cap, `drm/mod.rs:1905` |
| C2 | Render starts on vblank, not at `present_at - render_estimate`; a late frame misses the flip and costs a whole extra vblank | `drm/mod.rs:2312` `on_vblank -> paint`; `drm/pacing.rs` is `#![allow(dead_code)]`, not on the live path |
| C3 | Deferred frames retry on a fixed 16 ms timer, not the output's vblank | `drm/mod.rs:715` `FRAME_RETRY`, uses at `:1643`, `:1671` |
| C4 | One render error resets every output and VRR | `drm/mod.rs:1580`, `:1595`, `:1600-1602` |
| C5 | Direct scanout drops on any overlay; no hysteresis; VRR toggled per transition | `drm/mod.rs:662-675`, `:1786-1840`; `scanout_overlay_veto.rs` |
| C6 | Software cursor forces a composite on every pointer move | `drm/mod.rs:671-672`, `:1773` |
| C7 | Frame callbacks and presentation feedback are not tied to the flip that actually scanned out | `presentation.rs`, `state/redraw.rs` (needs re-audit, see S4 and S6) |

Already-good pieces to keep: `state/frame_pacing.rs` pure planners (`plan_frame`,
`sync_wait_decision_with_budget`, `RenderTimeJournal`, `apply_vblank`, generation guards on
timers), `drm/pacing.rs::plan_frame` (KWin renderloop port), `drm/sync.rs` blocker rescue for
DRM syncobj acquire points (`RescuableBlocker`).

Target invariant: the displayed rate equals the commit rate of the game that the vblank clock
allows. A frame that is ready before its deadline is flipped on the next vblank. A frame that
is not ready is dropped on purpose and never delays the following frame.

## 2. Target architecture

```
           DRM page-flip event (sequence, tv_sec/tv_nsec, flags)
                          |
                 FrameClock (per CRTC, pure)  <-- refresh from mode, VRR range
                          |  next_vblank, est_vblank_interval
                          v
   RenderPlanner (pure) -- render_start = next_vblank - journal.estimate()
                          |  calloop Timer armed at render_start (not 16 ms)
                          v
   Paint (GLES/Vulkan, non-blocking)  -> render fence (sync_file fd)
                          |
                          v
   Atomic commit with IN_FENCE_FD = fence fd, OUT_FENCE_PTR for release
          |                                   |
   (kernel waits fence; loop never blocks)    |
                          v                   |
   page-flip event -> FrameClock.apply, journal.add(actual), presentation feedback,
                      frame callbacks for the surfaces in THIS flip only
```

Latest-wins latching sits in front of Paint: each surface keeps only the newest committed
buffer; older buffers are released immediately, never queued.

Legacy path stays selectable at all times (see rollout flag, section 4).

## 3. Core data model (new, pure, no DRM types)

- `FrameClock { seq: u64, last_flip: Duration, interval: Duration, vrr: Option<(min, max)> }`
  - `on_flip(seq, t)`: detects missed vblanks as `round((t - last_flip) / interval) - 1`; updates
    `interval` from the measured flip spacing only when it stays within 1% of the mode refresh.
  - `next_vblank(now) -> (Duration, u64)`: next flip time and sequence number.
- `RenderPlanner`: wraps `RenderTimeJournal` (already in `state/frame_pacing.rs:218`) and returns
  `render_start = next_vblank - estimate - safety`, never earlier than `now`.
- `Latch` (per surface): `Option<Buffer>` plus the acquire-point state; `push` replaces and
  returns the old buffer for release.
- `PresentRecord { seq, t_flip, refresh_mhz, flags, surfaces }`: what a flip actually presented.

All four are plain Rust with no smithay or DRM imports, so they are unit-testable on any host.

## 4. Stages

Each stage has a rollout flag. Default is `legacy` until the stage passes its matched
measurement; then it flips to `v2`, and the legacy code is deleted only after two clean matched
runs. Flag: `FLAMEWM_RENDER_PATH=legacy|v2` (env first, settings key second), read once at
output init into a `RenderPath` enum.

### S0. Truth harness and telemetry (no behavior change)

- Files: `drm/events.rs` (log flip sequence and timestamp per CRTC), `drm/mod.rs` (`on_vblank`
  and paint start/queue timings), new `drm/frame_timing.rs` (pure ring buffer and summary).
- Output: per frame: paint start, queue time, fence wait ms, flip seq, flip tv, delta to
  previous flip. Summarized as a composition table, not absolute ms (scoped perf rule).
- Unit tests: ring buffer wrap, summary percentages sum to 100, seq gap counting.
- Verify: run the nested harness (below), read the summary, record "flips per game frame".
- Risk: low. Log volume: keep it behind the debug flag.

### S1. Per-output frame clock keyed on real flip timestamps

- Files: new `drm/frame_clock.rs` (pure); `drm/mod.rs` (`on_vblank` at `:2312`, retry at
  `:1643`, `:1671`, `:1779` to `:1795`); `state/frame_pacing.rs` (`apply_vblank`, `OutputFrames`).
- Change: replace `FRAME_RETRY = 16 ms` with a timer at `FrameClock::next_vblank`. Missed vblanks
  come from the flip sequence, not from a timer guess.
- Invariants: retries never fire at or after the vblank they target; `seq` is strictly
  increasing per CRTC; a generation mismatch drops the timer (existing `timer_generation_matches`).
- Tests: 60 Hz, 144 Hz and 59.94 Hz intervals; a skipped sequence number; VRR range clamp; a
  retry requested 1 ms before a vblank lands on the next one.
- Verify: matched run, same game scene, legacy vs v2: count of game frames per presented frame.
- Risk: medium. Wrong interval estimate can lock to half rate. Mitigation: interval comes from
  the mode, not from measurement, in the first version.

### S2. Deadline render: start the paint at `present_at - estimate`

- Files: `drm/pacing.rs` (remove `#![allow(dead_code)]`, wire `plan_frame` into `paint`),
  `drm/mod.rs` `paint` path (`:1786` onward), `state/frame_pacing.rs` `RenderTimeJournal`.
- Change: after a flip, arm a timer for `render_start`; if the frame is still not ready at
  `next_vblank - safety`, present nothing new on that vblank and keep the previous image (no
  double-skip).
- Invariants: journal estimate is bounded `[2 ms, 2 * vblank]` (existing); render never starts
  before the previous flip has been acknowledged.
- Tests: `plan_frame` decision table already exists in `drm/pacing.rs`; add cases for
  "estimate larger than vblank", "first sample empty", "late frame keeps previous image".
- Verify: fullscreen game capture, measure the fraction of game frames that make the next
  vblank (target >= 95 % at 90 fps on a 120 Hz panel, or 100 % of frames within one vblank).
- Risk: medium. Too-early starts add latency; keep the safety margin at a quarter vblank.

### S3. Non-blocking fences: `IN_FENCE_FD` and `OUT_FENCE_PTR`

- Files: `drm/sync.rs` (`frame_sync_wait` at `:171`, `render_budget` at `:121-132`),
  `drm/mod.rs` (atomic commit builder, `frame_flags` at `:662-675`), `state/frame_pacing.rs`
  (`SYNC_WAIT_BUDGET` `:148`, cap `:256-261`).
- Change: export the render completion as a sync_file (`DMA_BUF_IOCTL_EXPORT_SYNC_FILE` on the
  target dma-buf, or the EGL/Vulkan export), set the `IN_FENCE_FD` property on the commit, and
  stop calling `client_wait` on the loop. Keep `client_wait` only as the legacy fallback.
  Remove the `2 * vblank` cap; the kernel owns the wait.
- Invariants: the loop never blocks on a GPU fence in v2; a failed export falls back to the
  legacy wait for that frame only; the fence fd is closed exactly once.
- Tests: pure `FenceOutcome` decision (export ok, export fail, already signaled); fd lifecycle
  via a mock that counts closes.
- Verify: count `frame_sync_wait` calls with non-zero ms in a 1-minute game capture; target 0
  blocking waits in v2.
- Reference: `.vendor/gamescope/src/Timeline.cpp:81-89`, `.vendor/jay/src/backends/metal/video.rs:1094`.
- Risk: medium-high. Driver support for `IN_FENCE_FD` varies; the atomic test must pass with
  the property set, otherwise fall back.

### S4. Mailbox latching and frame callbacks tied to presented frames

- Files: `drm/sync.rs` (`on_commit` `:45`, `drain_pending_sources` `:82`), `state/redraw.rs`
  (frame callback dispatch), `presentation.rs`.
- Change: per-surface `Latch` keeps the newest buffer; a game commit at 500 fps never queues
  more than one pending buffer. `wl_surface.frame` callbacks are sent only for surfaces in the
  `PresentRecord` of a flip, not on a timer.
- Invariants: at most one pending buffer per surface; every callback sent is covered by a flip;
  no surface is starved (a surface that is latest-but-not-presented gets its callback on its
  next presented flip).
- Tests: `Latch` push/replace/release; callback set equals the presented set; starvation test
  with two surfaces at different rates.
- Verify: game counter vs panel flips, same capture as S2.
- Risk: medium. Some clients wait on callbacks to pace; a missed callback freezes them, so the
  fallback flag must be easy to hit.

### S5. Direct scanout as a first-class state with hysteresis

- Files: `scanout_overlay_veto.rs` (pure `veto_reason`, keep and extend), `drm/mod.rs`
  (`frame_flags` `:662-675`, precheck `:1786-1830`, VRR toggle `:1833-1840`).
- Change: a fullscreen surface enters scanout after one clean frame; it leaves only after about
  30 frames of veto. Hardware cursor plane stays on while the cursor is the only changed element
  (fixes C6). VRR is set once on fullscreen enter, not toggled per transition.
- Invariants: no atomic commit on the loop for scanout state flips more than once per 30 frames;
  a veto never reaches the game as a black frame (the composite fallback is always complete).
- Tests: hysteresis state machine (enter, hold, leave, flicker inside the window); cursor-plane
  eligibility table.
- Verify: notification over a fullscreen game; count frames that fall back to composite
  (target: at most 1 per notification, not one per frame).
- Risk: low-medium.

### S6. Correct `wp_presentation` feedback

- Files: `presentation.rs` (feedback creation and `presented` events), `drm/events.rs` (flip
  data source), `state/redraw.rs`.
- Change: `presented` is sent for the flip that scanned the surface out, with the flip's
  `seq`, `tv_sec`/`tv_nsec` from the kernel event (not the time of the paint), `refresh` as the
  exact period in ns from the mode or VRR average, and flags `VSYNC | HW_CLOCK | HW_COMPLETION`
  for a real hardware flip. Surfaces that were replaced before scanout get `discarded`.
- Invariants: `seq` increases by exactly one per flip on a non-missed vblank; `presented` is
  never sent before its flip event; `discarded` and `presented` are exclusive.
- Tests: feedback record builder with discarded/presented inputs; flags per path (VRR, legacy,
  scanout).
- Verify: a client that reads `presented` timestamps (a small test client or the `wp_presentation`
  test in the nested harness) reports the same rate as the panel.
- Risk: low; affects only clients that use the protocol. Games using presentation timing get
  real numbers after this stage.

### S7. VRR and tearing policy

- Files: `drm/mod.rs` (VRR state per output, `reset_state` `:1580-1602`), `drm/outputs.rs`,
  `tearing-control.md` in `docs/fusion/hunks` as the protocol reference.
- Change: per-output reset (fixes C4): a render error resets only the failing output and keeps
  its VRR state if the atomic test passes. Tearing only when the client sets the tearing hint
  on a fullscreen surface; VRR on when the output has a range and the surface is fullscreen.
- Invariants: one output's error never touches another output's CRTC; VRR state changes only on
  fullscreen enter or leave.
- Tests: policy table (hint x fullscreen x VRR range); reset scope list.
- Verify: unplug a second monitor in the nested harness with a fake error (test hook) and check
  the other output keeps flipping.
- Risk: medium; touches error paths. Keep the existing rollback module (`drm/rollback.rs`) as is.

### S8. Cutover and removal of the legacy path

- Files: `drm/mod.rs`, `drm/pacing.rs`, `state/frame_pacing.rs` (remove dead legacy branches,
  keep pure planners that are used).
- Gate: two matched runs in which v2 shows fewer repeated frames than legacy and no regression
  in S0 telemetry; the flag default flips to `v2`.
- Risk: low once S1 to S7 are green. Keep `FLAMEWM_RENDER_PATH=legacy` for one release.

## 5. Measurement recipe (all stages)

- Harness: a private nested compositor under a private `XDG_RUNTIME_DIR`, with a test game or
  `vkcube`-style client at a known rate. Never switch the live VT or session; do not run the
  DRM backend on the live seat.
- Matched runs: same client, same duration (60 s), legacy then v2, same output mode.
- Metrics (composition, not absolute): share of time in paint, fence wait, idle, and flip
  wait; flips per client frame; count of missed vblanks; count of blocking fence waits.
- Visual check: capture the panel or nested output and read the frame itself; record one
  sentence per capture.
- Build checks: run the crate's gates through the repo's normal path (the repo's own gate
  wrapper); this document does not add any.

## 6. Unit-test list (pure modules)

- `frame_clock`: interval from mode; missed-seq detection; retry-before-vblank; VRR clamp.
- `render_planner`: estimate bounds; first-sample fallback; start never before now.
- `fence_outcome`: export ok / fail / already-signaled; single close.
- `latch`: replace releases old; one pending per surface; starvation case.
- `scanout_hysteresis`: enter after one clean frame; leave after 30 vetoes; flicker inside window.
- `presentation_record`: seq step, flags per path, discarded vs presented exclusive.
- `vrr_policy`: hint x fullscreen x range table.

## 7. Risks and open questions

- Driver support for `IN_FENCE_FD` on the target GPUs must be confirmed with an atomic test
  before S3 is default.
- The VRR interval is taken from the mode in S1; measured drift is S7 work, not S1.
- Some games pace off `wl_surface.frame` only; S4 must keep callbacks flowing even when a
  surface is never scanned out (fall back to a timer for hidden surfaces only).
- The audit reports `FRAME_RETRY` and the cap values; if the code has moved, the stage file
  list is the authority to re-check.
