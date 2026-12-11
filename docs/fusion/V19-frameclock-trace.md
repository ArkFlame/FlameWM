# V19 frame-clock trace: can the planner coalesce or skip a vblank?

Scope: read-only trace of the fixed-refresh frame clock at HEAD against `v0.2.47`. No builds, no tests, no git writes. Source files were read, not executed. Every number below is derived from the code, not measured. Measurements are listed under "Experiment" as things still to run.

Files traced (HEAD, `crates/flamewm-wm-wayland/src/drm/`):
- `frame_clock.rs`: `plan`, `plan_fixed` (lines 228-265), `grid_after`, `on_flip_u32`, `held_target`.
- `render_budget.rs`: `RenderBudget::record`, `budget`, `p95_ns`, `rescheduled_render_start`.
- `mod.rs`: `clock_retry_at` (1524), `sync_frame_clock` (1437), `feed_frame_clock` (1464), `on_vblank` (4260-4438), the paint pass `draw_pass` queue path (3650-3930), owed-retry scheduling (3350-3430), `next_refresh_deadline` (1558).
- `sync.rs`: `render_budget` (248), `frame_sync_wait` (279), `legacy_wait_budget` (195), `flip_capped_budget` (218).
- `state/frame_pacing.rs`: `plan_frame` (decision table), `apply_vblank`.
- `pacing.rs` (KWin-port vblank planner), `cadence_diag.rs`, `frame_timing.rs`.

## 1. Who chooses the flip vblank

There are two planners in the tree. Only one runs by default.

1. **The KWin-port vblank planner (`pacing.rs::plan_frame`).** It is reached only when `sync::pacing_hold_enabled()` is true, which means `FLAMEWM_PACING=1` (`sync.rs:374`). It is off by default. This gate is identical in v0.2.47 (`pacing.rs` and `sync.rs` have zero diff against `v0.2.47`).
2. **The FrameClock (`frame_clock.rs::plan_fixed`).** It is reached only from `clock_retry_at`, which is called only for outputs that owe a retry (`mod.rs:3388-3393`). An output owes a retry when `frames.needs_retry` is set, or `sync_waited_ms > 0` (a fence defer), or it is the first frame. A steady, unblocked 60 Hz composited stream never enters this path.

So in the default steady state the flip vblank is not chosen by any planner. It is determined by when the commit is issued relative to the vblank grid. A DRM flip with no explicit target lands on the first vblank after its commit.

The default steady-state sequence (`on_vblank`, `mod.rs:4260-4435`):
- The vblank handler runs at `H_n = nV + h`, where `h` is the IRQ-to-handler latency.
- `frame_submitted` retires the flip that completed on vblank `n`. `feed_frame_clock` only advances the clock's anchor here.
- `self.paint()` runs in the same handler. If the output is dirty and not queued, `plan_frame` returns `Draw`, the frame renders inline, and it is queued. Its flip lands on vblank `n+1`.

## 2. The planner math with the requested numbers

Constants: `V = 16_666_666 ns`, `V/4 = 4_166_666 ns` (the safety margin, `mod.rs:1528`). The render estimate is `RenderBudget::budget()`, which is `max(EWMA, p95) * 1.125`, clamped to `[2 ms, 2V]`.

`p95_ns` is `sorted[floor((n-1)*0.95)]`. For any window of 2 to 16 samples that index equals the second-largest sample. Therefore a single outlier is ignored, but two samples at a new level set the p95.

Budget trajectory for the requested sequence (client commits every ~16.67 ms, constant phase):

| Phase | Render cost | EWMA | p95 | Budget | need = budget + V/4 | Next-vblank target only if wake phase phi <= |
|---|---|---|---|---|---|---|
| A | 3 ms steady | 3.00 | 3.00 | 3.375 ms | 7.54 ms | V - need = 9.13 ms |
| B | 10 ms | ~4.75 after 1, ~9.3 after 8 | 10 after 2nd 10 ms sample | 11.25 ms | 15.42 ms | 1.25 ms |
| C | 14 ms | ~11 after 1 | 14 after 2nd 14 ms sample | 15.75 ms | 19.92 ms | never (need > V) |

`plan_fixed` picks the first grid point `G` with `G - now >= need`. The retry wake is at `G - need`. Consequences:
- Phase A: a retry woken more than 9.13 ms into the vblank period gives up one vblank.
- Phase B: a retry woken more than 1.25 ms after a vblank gives up one vblank. This is the common case.
- Phase C: every owed plan targets at least `(k+2)V`. For phi <= 13.42 ms it is `(k+2)V`, otherwise `(k+3)V`. The planner structurally skips one vblank for any owed frame. The cause is `budget > V - V/4 = 12.5 ms`, not the render itself.

The planner itself never coalesces two frames onto one vblank. `held_target` is per output and is cleared on queue (`mod.rs:3908`), cancel (`:2047`), empty (`:3756`) and mode change. A later retry for a frame not yet queued uses the same target, and `rescheduled_render_start` moves only the wake.

## 3. V19 deltas versus v0.2.47

Unchanged, verified by diff: `frame_clock.rs::plan`/`plan_fixed`/`grid_after`/`on_flip_u32`, `render_budget.rs` estimator math, `sync.rs`, `pacing.rs`. The diffs for `frame_clock.rs` and `render_budget.rs` only add code (`held_target`, `callback_due_ns`, `rescheduled_render_start`).

Deltas that touch the frame target or its timing:

| # | Delta | v0.2.47 | HEAD | Changes target-vblank choice? |
|---|---|---|---|---|
| D1 | Retry target held across wakes | `clock_retry_at(&OutputSurface)` replans every call (`v47 mod.rs:1230`) | `clock_retry_at(&mut)` reuses `held_target` for fixed mode, `rescheduled_render_start` moves only the wake (`mod.rs:1530-1538`) | **Yes, on owed retries.** v0.2.47 re-plans at wake time `t`. Any late wake (`t > G - need`) makes `G - t < need` and pushes the target to `G+V`, so a retry that wakes even 50 us late skips a vblank. HEAD keeps `G`. This is a skip reduction, not a new skip. |
| D2 | Held target cleared on queue/cancel/empty/mode change | absent | `set_held_target(None)` at 2047, 2159, 3756, 3908 | Only follows from D1. Checked: a stale target is never reused for a later frame. |
| D3 | Budget sample excludes dmabuf identity block | `record()` after `dmabuf::note_*` (`v47 mod.rs:3387-3389`) | `record()` before it (`mod.rs:3766-3768`) | Budget shrinks by the identity block cost (small). It affects the plan, not the queue. |
| D4 | Presentation feedback collected before the fence wait | feedback collected inside the `Wait` arm, after `frame_sync_wait` (`v47 :3474`) | collected at `mod.rs:3771`, before `frame_sync_wait` | **No change to the sum.** Queue time is `render + feedback + wait` in both. The budget excludes feedback in both (`record` precedes it). Only the order changes, so the wait is no longer lengthened by the walk. |

Not compared: the rest of the 703-line `mod.rs` diff. I compared the planner call sites, the budget and wait functions, and the paint/queue path. Anything outside those was not traced.

## 4. When a vblank is skipped

Let `X = paint + feedback + fence wait` from the handler start, and `h` the handler latency. A frame queued in the window after `H_n` flips on `(n+1)V` if and only if `h + X < V`.

**Condition A (compositor side, default path, primary).** `h + X >= V`. The frame queues after vblank `n+1`, so it flips on `(n+2)V`. The next handler at `(n+1)V+h` runs after the queue returns, finds `queued == true`, and returns `Deferred`. Vblank `n+1` has nothing in flight and a dirty output, which is counted by `cadence_diag` `lost`. The next frame is drawn at `(n+2)V+h` and again takes two vblanks. Steady state is 30 fps.

Threshold for a fence-free frame: `R >= V - h` (about 16.3 ms with `h ~ 0.3 ms`). With a fence wait `F`, the threshold is `R + F >= 16.3 ms`. At `R = 14 ms` a fence wait of `F >= 2.3 ms` is enough. At `R = 15 ms` (the user's profiler `postfx.render` average) `F >= 1.3 ms` is enough.

The fence wait can be long. With flags off, `legacy_wait_budget` returns `sync_wait_budget(estimate).max(floor)`, and `floor = min(vblank, 50 ms) = V` (`sync.rs:262`, `:202`). So the handler may block for a full vblank waiting on a composited fence and still accept the `Wait` path. A fullscreen game that saturates the GPU delays the compositor's own fence, which is exactly `F > 0`. This is the mechanism that most directly matches the 30 fps look: a queue that lands past the vblank, not the planner.

**Condition B (client side).** The client commit misses the window that would consume it. Compositor callback send, flush and client render together exceed one vblank: `(paint + flush) + client_render > V`. Then a handler finds no dirty output: the vblank is `lost`, and the rate halves. This needs `d ~ V` from callback to commit. With a 3 ms client render, it requires a 13+ ms compositor path before the callback is flushed. Whether the flush follows the paint has not been verified in this trace.

**Condition C (planner, owed retries only).** `budget > V - V/4 = 12.5 ms`, so `need > V`, and the planned target is at least two vblanks away for every wake. Also possible for phase B (`budget = 11.25 ms`) whenever the retry wakes more than 1.25 ms after a vblank. This only affects frames that were already deferred by a fence wait longer than the budget.

**Coalescing.** Two requests cannot be packed onto one vblank. The queue gate (`plan_frame` `(queued, dirty)` table, `state/frame_pacing.rs:29-40`) allows one frame in flight per output, and the queued frame's vblank replans the next. Two commits that fall in the same handler window become one frame (a coalesced request). If the phase straddles the handler boundary, one window gets two commits and the next gets none. That gives one coalesced frame and one lost vblank. Constant phase far from the boundary does not produce this.

**Fullscreen composited game at stable 60.** Yes, Condition A can happen. Scanout (`PrimaryPlaneElement::Element`) bypasses render and fence entirely, so it cannot be the case. Only composited frames can, and the user's own 15 ms `postfx.render` is inside the danger zone. Condition B needs a long callback path. Condition C needs a deferred fence first.

## 5. Proposed minimal diff (not applied)

Goal: a counter that separates Condition A (queue lands past the vblank) from Condition B (the client missed the window). The skip signal (`lost`) and double-gap signal (`record_gap(double)`) already exist in `cadence_diag.rs`. Missing is a per-frame "queued after the vblank that should have taken it".

`crates/flamewm-wm-wayland/src/drm/cadence_diag.rs`:
- Add `late_queue: u64` to `Counters`, next to `lost`, and print it in `summary_line`.
- In `on_queued`, inside the existing `with(|shared| ...)`, after `record_queue_latency`:

```rust
if let Some(vblank) = shared.last_vblank {
    if now.saturating_duration_since(vblank) >= Duration::from_micros(period_us) {
        shared.counters.late_queue += 1;
    }
}
```

`shared.last_vblank` is already set in `on_vblank` (`cadence_diag.rs:277`). No behaviour change. Off unless `FLAMEWM_CADENCE_DIAG=1`.

## 6. Experiment to confirm

With the server on a fullscreen composited game (not direct scanout), 60 s, both env flags set:

    FLAMEWM_CADENCE_DIAG=1 FLAMEWM_FLIP_TRACE=1

Read these summary fields:
- `lost` (handler-side skipped vblanks) and double-gap count (`record_gap(double)`). Expect them to match if Condition A or B holds.
- `queue latency` p50 and p95. Condition A predicts p50 at or above about 15 ms.
- `late_queue` (after the diff above). Condition A predicts `late_queue` ~= double gaps ~= 30 per second. Condition B predicts `late_queue ~= 0` while `lost > 0`, and the `record_request` phase histogram clusters near the vblank boundary.
- Kernel sequence gaps from `FLAMEWM_FLIP_TRACE`. These are ground truth for skipped flips, independent of handler timing.

Second run, A/B on the fence wait: add `FLAMEWM_LEGACY_WAIT_CAP=1` (already exists; caps the wait at `until_flip - 2 ms`). If double gaps fall while `lost` stays, the fence wait is a contributor to Condition A.

Also check the planner's share: count owed-retry deferrals (`record_plan` `Deferred` vs `Draw`). If retry-owed frames are rare (fence waits under the budget), Condition C is irrelevant at 60 Hz.

## Conclusion

- The V19 planner deltas that change target-vblank choice are D1 (held target across retry wakes, which reduces skips relative to v0.2.47) and D2 (its clearing rules). D3 and D4 change only budget contents and call order, not the queue time sum.
- In the default path the planner does not choose the flip vblank. The 30 fps look at 60 reported is most likely Condition A: a composited paint plus fence wait that pushes the queue past the next vblank, which then self-sustains as a 2V cycle. The fence wait's default floor of one full vblank is what lets that happen.
- Skips can occur with a fullscreen composited game at stable 60, through Condition A, when `R + F >= ~16 ms`.
- Status: DONE. Experiment not yet run; the diagnostic diff is proposed, not applied.
