# V19 gaming frame audit (source-only, read-only pass)

Status: AUDIT ONLY. No edits applied, no build, no test, no capture, no git write. Every diff
below is a proposal for the owner of each file. Evidence is `file:line` in the working tree at
HEAD a0f39c1d2 (`crates/flamewm-wm-wayland/src`). Line numbers drift; anchors are symbol names.
No CPU or latency figures are measured here. Shares below are ranked estimates from code shape.

Question: a true fullscreen opaque client reports 60 fps but looks like 30, uses about 20% compositor
CPU, and TF2 stutters.

## Top 3 causes (ranked by likelihood of explaining the symptom)

### 1. Composited frames block the loop thread on the GPU fence, and the budget is at least one vblank (most likely cause of "60 reported, looks 30")

Chain, each link verified in code:

- `fence_gate` returns `FenceGate::Legacy` unless `FLAMEWM_ASYNC_FENCE=1`
  (`drm/sync.rs:400-405`; `async_fence_enabled` at `drm/sync.rs:367-370`, default off). The
  Watch path (`arm_render_fence_watch`, `drm/mod.rs:2053`) is never reached by default, so the
  earlier V19 hub notes about watched frames do not describe the default build.
- `Legacy` goes to `frame_sync_wait` (`drm/mod.rs:3882-3883`), which calls
  `fence.client_wait(Some(budget), false)` (`drm/sync.rs:314`). That is a blocking
  `eglClientWaitSync` on the compositor thread.
- The budget floor is one full refresh: `floor = vblank.min(50 ms)` (`drm/sync.rs:262`), and the
  default branch returns `sync_wait_budget(estimate).max(floor)` (`drm/sync.rs:202`). Both
  `early_callback` and `legacy_wait_cap` are off by default (`drm/sync.rs:171-187`), so `until_flip`
  is never used to cap it (`drm/mod.rs:3790-3795` computes it only when those flags are on).
- Consequence: a composited frame costs render CPU plus GPU time, and the loop does not return to
  the event loop until the fence signals. If render + GPU exceed about one refresh (16.7 ms at 60 Hz),
  the queued flip lands on the vblank after the next. Each paint is then serialised: the presented
  rate is 30 while `prepaint` callbacks, answered on every presented vblank
  (`drm/mod.rs:4409-4431`, default on, see finding 4 below), keep the client at 60. That matches
  "client reports 60, screen shows 30".
- Why the fullscreen game is composited at all: see cause 2 and the rejection list in
  "Scanout eligibility" below. The composited path is the only way this symptom can appear for a
  scanned-out client, because a direct-scanout frame has `PrimaryPlaneElement::Element` and
  `frame_sync_wait` returns `Wait` at once (`drm/sync.rs:292-297`).

Discriminating measurement (no code change, run once on the real session):
`FLAMEWM_CADENCE_DIAG=1` (`drm/cadence_diag.rs:24`) records `waited` per draw at `drm/mod.rs:3884`.
Look for draw waits near or above one refresh with `scanout_succeeded` flat. Also grep the stderr
presentation line (`presentation_line`, emitted from `drm/mod.rs:3507-3509`) for the
`scanout_eligible` / `scanout_succeeded` / `frames_composited` counters and the rejection reasons.
If `frames_composited` grows while `scanout_succeeded` is 0, cause 1 is confirmed as the mechanism
and the scanout rejection reason is the fix target.

### 2. Atomic test failure on a scanout attempt resets the whole device, and every reset clears the scanout cache

- In `draw_pass`, an `is_test_failed` error with `scanout == true` records the buffer
  (`drm/mod.rs:3983-3990`), sets `test_failed = true` (`drm/mod.rs:3981-3982`), and then
  `continue`s. Because `test_failed` is returned up to `paint`, `paint` calls
  `self.device.reset_state()` on the whole device and repeats `draw_pass`
  (`drm/mod.rs:3292-3300`, `3324-3325`).
- The reset block clears `out.failed_scanout` (`drm/mod.rs:3314`), so the memory that stops a
  refused buffer from being offered again is erased by the same event that created it. For a game
  the buffer changes every frame, so the per-buffer key rarely helps anyway. Each frame can then do:
  scanout attempt, atomic test failure, full device reset, second full pass.
- Symptoms match the brief: extra CPU per paint, and skipped vblanks (the failed frame is not queued,
  `wake_keep_flips`, `drm/mod.rs:3995`, then a bounded retry timer).

Trigger is not known from code alone. The stderr lines are `flamewm-wayland: retry detail=device-reset`
(`drm/mod.rs:3297`) and `flamewm-wayland: render rejected on <out> detail=test-failed` (`drm/mod.rs:3991-3994`).
Count them over one fullscreen run. A nonzero count with cause 1 absent makes this the dominant CPU
cost.

### 3. The fullscreen client is not scanned out, and the rejection list is wide

`scanout_eligible` (`drm/mod.rs:524-560`) and `scanout_candidate` (`drm/mod.rs:1239-1379`) reject a
frame for any of these, which are the default-state checks a real session can hit:

- `scaling`: `output.current_scale().fractional_scale() == 1.0` (`drm/mod.rs:1357` region). Any
  fractional or HiDPI output scale permanently vetoes scanout.
- `blue_light`: a night-light intensity above 0 with the veil not suppressed (`drm/mod.rs:1372`).
- `screencopy_pending`: any active capture on this output (`drm/mod.rs:1360-1366`). Recorders and
  portal screencasts keep it on.
- `colour_postprocess`: colour filter or zoom on (`drm/mod.rs:1367-1368`).
- `topmost_is_buffer` / `opaque`: `surface_opaque` needs `buffer_alpha == Some(false)` (XRGB) and
  `material == (100, 0)` (`drm/mod.rs:577-634`). A window with a non-default material or an alpha
  buffer format is composited forever.
- `software_cursor`: the cursor is software and the pointer is within the output plus 256 px
  (`drm/mod.rs:1221-1237`, `1376-1377`).
- `overlay`: a Top-layer shell surface intersecting the output unless hidden under an exact
  requested fullscreen (`drm/mod.rs:1265-1287`, `1325-1332`).

Each reason is already counted in `PresentationStats` (`drm/mod.rs:639-660`). The fix target for
cause 1 is whichever reason dominates. Do not change scanout policy before reading that counter.

Also: `ScanoutHysteresis` drops scanout on any ineligible frame and needs `SCANOUT_ENTER_FRAMES = 8`
eligible frames to re-enter (`drm/mod.rs:902`, `974-991`). Any intermittent reason therefore holds
the output in composition for at least 8 frames after each blip. That is the "flip-flop" pattern to
check against the `scanout_enters` / `scanout_exits` counters (`drm/mod.rs:651-653`).

## Per-frame work that a scanned-out or single-element frame does not need

Ranked by estimated share of compositor CPU on the true fullscreen path. Shares are ordinal, not measured.

| rank | work | location | needed when scanned out or single element? | estimated share |
|---|---|---|---|---|
| A | Composition render and blocking fence wait | `drm/mod.rs:3858-3884`, `drm/sync.rs:299-321` | No when scanned out. Yes when composited (cause 1). | largest when composited |
| B | Atomic scanout test failure, device reset, repeated pass | `drm/mod.rs:3292-3300`, `3314`, `3981-3996` | No; it is a fallback cost (cause 2) | high when it fires |
| C | Presentation feedback collected per rendered frame, traversing surface trees, even when no client asked for it | `drm/mod.rs:3765-3767`, `presentation_scale.rs:277-290` | Only if a surface has a pending feedback request | low to moderate |
| D | Cursor elements rebuilt on every paint, including the hardware-plane case | `drm/mod.rs:2989-2994` | Only the cursor plane move is needed in the hardware path | low to moderate (verify in `cursor.rs:334`) |
| E | Covered-streak walk done twice per vblank: once on a cloned map in `send_frame_callbacks_at_vblank`, once in the final pass | `drm/events.rs:1058-1072` (clone at `1064`), `767-819` | No when nothing is covered (the step always returns empty) | low |
| F | `occluded_windows` O(n²) on scene rebuild, plus scrub full builds once per second | `drm/mod.rs:3474-3476`; scrub at `state/redraw.rs:1475-1517` | Only on a true scene change | low; once per second during the game |
| G | `pending_callback_frames` walk of every toplevel, X11, unmanaged, layer map and lock on each scoped paint | `drm/mod.rs:2832-2836`, `drm/events.rs:956-1012` | Only for layer owners | low |
| H | `scanout_candidate` every frame: layer scans, `surface_opaque` locks, cursor checks | `drm/mod.rs:1239-1379` | Needed for the decision, cheap | low |
| I | `presentation_stats()` read twice per paint | `drm/mod.rs:2677`, `3506` | Only when logging is on | very low |
| J | Desktop and dock backdrop capture, blur | `render/backdrop.rs:1262-1270`, `render/dock_backdrop.rs:918-921` | Already skipped when an opaque fullscreen cover exists (not wasted for the true fullscreen case) | zero under cover; not zero if a panel or dock is visible |
| K | Shell layers beneath a fullscreen window | `scene.rs:365-367`, `389-396` | Already culled by `walk_scene_on` under the cover | zero under cover |
| L | Game-window throttle rechecks | `drm/events.rs:751-756` exempts fullscreen; `settle_throttle_rechecks` at `1302-1331` arms only for skips | The game is exempt, so no recheck reaches it (verify `window.mode == Fullscreen` is set for XWayland windows) | zero if exempt |
| M | Screencopy checks | `drm/mod.rs:2793-2802`, `render/mod.rs:2455-2469` | Early returns when pending is empty | negligible |

The cover culls (J, K, L) already do their job for a true fullscreen opaque window. The work above
that the scanned-out case does not need is A (when composited), B, C, D, E, F and G.

## Callback phase and presentation phase

- Callbacks are sent in three places per vblank: prepaint (`drm/mod.rs:4409-4431`), the in-draw
  `callback_before_wait` sends (`drm/mod.rs:3822-3839`, `3864-3881`), and the final pass
  (`drm/mod.rs:3484-3499`). Prepaint is the one that answers at vblank.
- Prepaint is ON by default, contrary to its own doc comments. `prepaint_flag_from_env` returns
  `value != Some("0")` (`state/frame_pacing.rs:479-481`), while the comments at `state/frame_pacing.rs:449-451`,
  `467-469` and `drm/mod.rs:4406-4408` say "opt-in, off by default". The code is the behaviour:
  prepaint is live. Any earlier analysis that assumed it was off is wrong about the callback phase.
- Consequence: callbacks follow the presented vblank, not the paint. A composited game that is
  blocked on its fence keeps receiving callbacks at the flip rate, so the client's own counter can
  disagree with what is shown. That supports cause 1, and it is why the client reports 60.
- The 0.9-period throttle (`drm/events.rs:549-590`) is not the halving cause: a fullscreen toplevel is
  exempt from the covered throttle (`drm/events.rs:751-756`) and gets the refresh throttle only.

## Proposed minimal diffs (NOT applied)

Owners: `drm/mod.rs` is the hub (one owner, per the workspace rules). Each diff is independent.
Do not apply without a read of the scanout counters from the run in cause 1.

### Diff 1: keep the atomic-test failure from resetting the device for a scanout-only refusal (cause 2)

Owner: hub (`drm/mod.rs`). Intent: a refused scanout is recorded, the output is refused for scanout so
the next vblank composites, and the device is reset only when the composited state itself fails.

```diff
@@ drm/mod.rs, draw_pass render macro, Err arm (around 3981)
-                            if is_test_failed(&error) {
-                                test_failed = true;
-                                if scanout {
+                            if is_test_failed(&error) {
+                                if !scanout {
+                                    test_failed = true;
+                                }
+                                if scanout {
+                                    // A refused scanout is not a device fault: refuse scanout for this
+                                    // output so the next vblank composes, and keep the device state.
+                                    out.scanout_hold.refuse("atomic_test_failed");
```

Plus removing the cache clear in the reset block, so a refused buffer is not re-offered by the next
device reset (`drm/mod.rs:3314`):

```diff
@@ drm/mod.rs, paint(), reset block (around 3314)
-                        out.failed_scanout.clear();
+                        // Kept: a refused scanout is a per-buffer fact, not a modeset fact.
```

Risk: a composed frame in the same pass that then fails the test still resets. That is intended.
Verify with `retry detail=device-reset` count dropping to zero over a run.

### Diff 2: measurement only, no behaviour change (cause 1)

Owner: `drm/cadence_diag.rs`. Use the existing `FLAMEWM_CADENCE_DIAG=1` path (`drm/mod.rs:3884`)
and add one counter for "draw blocked on a legacy fence wait longer than 1 refresh" and one for
"frame queued after the vblank it was planned for". Those two numbers are the discriminator for
cause 1. Add a reason string to `REJECTION_REASONS` (`drm/mod.rs:662`, table sized from the list)
rather than a new field, so the table size stays correct.

### Diff 3: cheaper covered-streak walk when nothing is covered (finding E, low share)

Owner: `drm/events.rs`. When `covered` is empty the streak step always returns empty and removes every
streak, so the prepaint clone can skip the walk:

```diff
@@ drm/events.rs, send_frame_callbacks_at_vblank (around 1064)
-    let mut streaks = COVER_STREAKS.with(|cell| cell.borrow().clone());
-    let throttled = step_covered_streaks(state, covered, &mut streaks);
+    let throttled = if covered.is_empty() {
+        // Nothing covered: the step would return no throttled id and drop every streak. The final
+        // pass applies the same clear, so skipping the clone and the walk here is equivalent.
+        Vec::new()
+    } else {
+        let mut streaks = COVER_STREAKS.with(|cell| cell.borrow().clone());
+        step_covered_streaks(state, covered, &mut streaks)
+    };
```

Note: `covered` is `self.occluded`, so an empty list means no covered windows on any output. The
equivalence argument holds only if `step_covered_streaks` with an empty covered list produces no
throttled entries (`drm/events.rs:751-756`, which returns `(false, 0)` when `!facts.covered`).
A unit test in `drm/events.rs` tests module should assert that.

### Diff 4: skip presentation feedback when nobody asked (finding C, low share)

Owner: hub. Needs a new helper that answers "any surface on this output has a pending presentation
feedback request" without taking it. That is not a one-line diff and needs its own unit. Propose
it as a follow-up unit, not as this change.

### Diff 5: doc and default mismatch for prepaint (correctness of the record, no behaviour change)

Owner: `state/frame_pacing.rs`. Either change the parser to match the docs, or change the docs to
match the parser. Recommended: change the docs (`state/frame_pacing.rs:449-451`, `467-469`;
`drm/mod.rs:4406-4408`) to say "on by default, `FLAMEWM_PREPAINT_CALLBACK=0` disables it", because the
behaviour is the one the team has been testing. This is a text-only diff.

## Not proposed here (needs a measured run first)

- Making the composed fence wait non-blocking (the watch path). `FLAMEWM_ASYNC_FENCE=1` exists, and
  `drm/sync.rs:400-402` records that it caused multi-second presentation gaps on real hardware, so it is
  not a safe default. The fix is either to reduce composition cost (cause 3) or to design a
  non-blocking queue that does not drop the held frame on re-render (`drm/sync.rs:353` documents that
  smithay's `render_frame` drops it). That is a design unit.
- Changing `FLAMEWM_LEGACY_WAIT_CAP` or `FLAMEWM_EARLY_CALLBACK` defaults. Both are off, and turning them
  on caps the wait so a late fence turns into a deferred frame rather than a queued one, which may keep
  30 fps. Try them as experiments, not as defaults.

## Measurement plan for the next session (no code change)

1. Run the fullscreen game once with `FLAMEWM_CADENCE_DIAG=1` and stderr captured. Record:
   `retry detail=device-reset` count, `detail=test-failed` count, the presentation stats line
   (`scanout_eligible`, `scanout_attempted`, `scanout_succeeded`, `frames_composited`, rejections).
2. If `frames_composited` dominates: the top rejection reason in the stats line is the fix target
   (cause 3). Check `scaling` first (fractional output scale is the most common and the easiest to
   confirm from the output configuration).
3. If `device-reset` is nonzero: apply Diff 1 on a branch and recount.
4. Frame rate: capture the presented flip rate with `FLAMEWM_FLIP_TRACE=1` (`drm/events.rs:244-250`).
   Compare against the client's own counter. Presented 30 with client 60 confirms cause 1.

No runtime is claimed here. Each measurement and each diff needs a build and a capture by its owner
before any status change.

## Applied decisions (source-only pass, no build, no test, no capture)

Each decision below was made by reading the code. Nothing was compiled or run; the next gate build
and a capture are still required before any status change.

- Diff 1, part A (keep the refusal cache across the device reset): APPLIED. `drm/mod.rs` paint()
  reset block no longer calls `out.failed_scanout.clear()`. Why: the cache key is
  `(surface, buffer, plane, geometry)` and each refusal expires after `FAILURE_WINDOW` (2 s), so
  keeping it is bounded. Clearing it let the repeat pass re-offer the same refused buffer. The
  cache's `clear()` now has no live caller, so it carries `#[allow(dead_code)]` (same pattern as
  `len()`). Doc comments in `drm/failed_scanout.rs` updated to match.
- Diff 1, part B (skip the device reset and the repeat pass for a scanout-only test failure):
  SKIPPED. Not provable by reading. The reset is the recovery path for an atomic state left by the
  previous CRTC owner; whether a failed scanout test leaves that state stale is a kernel fact I
  cannot establish from source. With part A in place the repeat pass composites, so the loop is
  broken without changing the reset. Re-evaluate after a `device-reset` count from a run.
- D5 (feedback capture out of the render-budget window): APPLIED. `drm/mod.rs` `render_and_record`,
  `Ok` branch: `paint_elapsed` is read and `out.render_budget.record` is called before
  `presentation_scale::collect_feedback`; the later duplicate pair was removed. `collect_feedback`
  takes no budget input and the `paint_elapsed` name is not used between the two points, so the
  move is type- and borrow-neutral. The sample now excludes the feedback walk and the dmabuf note.
- Diff 5 / finding 4 (prepaint and callback-before-wait doc text says opt-in, code is default-on):
  APPLIED as comment-only edits. `state/frame_pacing.rs` (`prepaint_due` doc, the
  `prepaint_callback_enabled` doc) and `drm/mod.rs` (prepaint block comment) now say on by default,
  `FLAMEWM_PREPAINT_CALLBACK=0` disables. No parser or default change.
- D1 (ARGB scanout widening revert), D2a/D2b (resize snap and `take_due`), D4 (retry reserve cap):
  SKIPPED, no behaviour change. Each is an A/B experiment that needs E1/E2/E4 captures to decide.
  Reverting them by reading would change cadence without proof.
- Gaming diff 3 (covered-streak walk skip): APPLIED in the second pass (see 'Remaining trims' below).
- Gaming diff 2 (cadence counters) and diff 4 (presentation-feedback helper): not applied. Diff 2
  is measurement-only and diff 4 is a follow-up unit per the audit text.

Files changed: `crates/flamewm-wm-wayland/src/drm/mod.rs`, `crates/flamewm-wm-wayland/src/drm/failed_scanout.rs`,
`crates/flamewm-wm-wayland/src/state/frame_pacing.rs`, this file.

## Remaining trims (second source-only pass, output-identical only; no build, no test, no capture)

Owner of this pass: `drm/**` (events.rs, mod.rs). Nothing was compiled or run. Each point below was
decided by reading the code; the next gate build and a capture are still required before any status
change.

- Trim 1, covered-streak walk (APPLIED, `drm/events.rs` `step_covered_streaks`): an early return when
  `covered` is empty clears the streak map and returns an empty list. Proof: with `covered` empty,
  `covered_throttle_step` returns `(false, 0)` for every toplevel (`!facts.covered` short-circuits), so
  the full walk removes every entry and returns nothing. `popups_open` and `layer_overlaps_frame` are
  read-only and only reached when covered, so skipping them has no effect. The copy used by the
  vblank path (`send_frame_callbacks_at_vblank`) is cleared the same way, so its result is unchanged.
  This covers the common pass (fullscreen game with nothing above it).
- Trim 1b, one walk per vblank (SKIPPED): the vblank prepaint path computes the streak step on a copy
  and the paint pass computes it again on the real map. Reusing the copy's result would be identical
  only if no state input (focus, model, popups, layer stack) changed between the prepaint and the paint,
  and `settle_throttle_rechecks` and earlier paint code run in between. Not provable by reading alone;
  the paint pass must still advance the streak (a vblank is not a second pass), so a cache needs a
  revision key. Record for a follow-up unit with a state revision counter.
- Trim 2, cursor element memoisation (SKIPPED, not possible as a pure reuse): `Cursors::elements` returns
  `MemoryRenderBufferRenderElement` values, which are `#[derive(Debug)]` only in smithay
  (`smithay/src/backend/renderer/element/memory.rs:461-463`), so the Vec cannot be cloned and kept. The
  paint also moves the Vec into `append_snap_preview` and into render. A memo would need a new cache of
  the element constructor inputs (quantised origin, kind, buffer) and a rebuild on every hit anyway. The
  cost is one `from_buffer` call and one small Vec per paint. Follow-up only if a profile shows it.
  The surface branch (`CursorImageStatus::Surface`) must never be memoised: the client surface content
  changes without any key change.
- Trim 3, presentation feedback when nobody asked (SKIPPED): `collect_feedback` already allocates
  nothing when no surface has feedback (`OutputPresentationFeedback::new` is an empty Vec), and a
  `has pending` pre-check would walk the same surface trees that `take_presentation_feedback_surface_tree`
  walks, adding work on the common empty frame. A pure win needs a per-surface pending counter kept by
  the commit path, which is a follow-up unit (`presentation_scale.rs` and the commit handler are not in
  this owner's scope). An empty feedback still reaches `presented()`, which bumps `SEQUENCE`, so skipping
  the call is not output-neutral without changing that counter too.
- Trim 4, other per-frame allocations (SKIPPED, negligible and not proven safe to hoist): the per-paint
  `decisions` Vec (`drm/mod.rs` ~2918), `callbacks`, `answering` (~2931) and the `ids`/`throttled` Vecs in
  the covered walk are one or two small allocations per pass. Hoisting them needs a thread-local or
  struct field plus a reentrancy check on the callback path (`wake_awake_outputs` takes `&mut callbacks`).
  Record for a scoped perf test before touching.

Files changed in this pass: `crates/flamewm-wm-wayland/src/drm/events.rs` (step_covered_streaks early
return), this file.
