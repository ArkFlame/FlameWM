# V19 pacing regression hunt (static audit, no build, no run)

Scope: `state/frame_pacing.rs`, `state/redraw.rs`, `state/resize_pacing.rs`, `drm/events.rs`,
`drm/mod.rs` (VBlank handler, paint, draw pass, retry planner), `drm/frame_clock.rs`,
`drm/render_budget.rs`. Baseline: `v0.2.47`. Diffs read from `git diff v0.2.47 HEAD -- <path>`.

Evidence grade: static reading only. Nothing here was built, run or captured. Every "halves
cadence" claim below is a mechanism to test, not a measured result. Ranking is by how directly
the code path can drop a single fullscreen 60 Hz client to one present per two vblanks.

## Ranked suspects

### 1. Resize gate: exact deadlines and drifting paint phase (HIGH for phase drift, mechanism to confirm)

- `state/redraw.rs:441-456`: `cursor_paint_paced(resizing, scene_dirty, ring_visible)` is true on
  ANY scene dirty (`redraw.rs:764-770`), so every client commit of a fullscreen game goes through
  `ResizePaintGate`. Before V19 the wait was snapped to the vblank grid whenever `scene_dirty`
  (`wait_target(due, scene_dirty)`). V19 at `redraw.rs:448` sets `snap = resizing && scene_dirty`,
  so a non-resize commit now waits on the raw `due = last_paint + interval` (`resize_pacing.rs:124-137`).
- `state/resize_pacing.rs:145-152` (`take_due`): V19 books `last_paint = due` when late by less
  than one interval, else `now`. `last_paint` is therefore a timer instant, not a vblank instant.
  `docs/fusion/V19-30fps-analysis.md:53` already records this ("not on the real vblank").
- Consequence: the paint phase is no longer locked to the flip grid. A paint that lands just
  after the vblank event, or while `queued` is still set, is deferred to the next vblank paint
  (`drm/mod.rs:4432` runs `paint()` at every vblank), which adds a whole vblank of latency. A
  commit that misses the next render slot slides one vblank, and a 60 Hz client that commits
  every interval can settle into one present per two vblanks. I did not close this loop by
  reading alone; it is the top item for a capture-driven test (see experiment E1).
- Note: v0.2.47 had the late-wake drift the V19 comment describes (`resize_pacing.rs:139-143`),
  where `snap` rounds a late deadline up a full vblank. So V19 fixed a real bug and may have
  swapped it for phase drift. The two must be fixed together, not one reverted alone.

Minimal A/B diffs (NOT applied):

```diff
# D2a: restore v0.2.47 snap for every scene-dirty wait (keeps the take_due fix)
--- a/crates/flamewm-wm-wayland/src/state/redraw.rs
+++ b/crates/flamewm-wm-wayland/src/state/redraw.rs
@@ -445,7 +445,7 @@
-                let snap = resizing && self.scene_dirty.get();
+                let snap = self.scene_dirty.get();
```

```diff
# D2b: restore v0.2.47 take_due (books `now`), the full old behaviour
--- a/crates/flamewm-wm-wayland/src/state/resize_pacing.rs
+++ b/crates/flamewm-wm-wayland/src/state/resize_pacing.rs
@@ -145,11 +145,9 @@
     pub(super) fn take_due(&mut self, now: Instant) -> Option<T> {
-        let due = match self.trailing {
-            Some((due, _)) if now >= due => due,
-            _ => return None,
-        };
-        let late = now.saturating_duration_since(due);
-        self.last_paint = Some(if late < self.interval { due } else { now });
+        if !self.trailing.as_ref().is_some_and(|(due, _)| now >= *due) {
+            return None;
+        }
+        self.last_paint = Some(now);
         self.trailing.take().map(|(_, geometry)| geometry)
```

Test D2a with `resize_pacing.rs` test `a_late_timer_deadline_is_not_pushed_a_vblank_out_without_resize`
(line ~387): it asserts `wait_target(due, true) == due`, which holds only if the anchor grid
matches `due`. Keep it green or update it deliberately.

### 2. Direct scanout widened to ARGB clients with an opaque region (MEDIUM-HIGH)

- `drm/mod.rs:577-589` `opaque_candidate`: V19 accepts alpha-capable buffers when the client's
  opaque region covers the surface (`region_covers`, `drm/mod.rs:591-608`, fed from
  `surface_opaque` at `drm/mod.rs:611-640`). v0.2.47 was alpha-format-only.
- `drm/mod.rs:524-541` (`scanout_eligible`) adds a new veto `software_cursor` (line ~531).
- Effect on a fullscreen game: many more games reach the `PrimaryPlaneElement::Element` path,
  i.e. the client's own dmabuf scans out. Such frames carry the client's GPU fence. A fence
  that is not yet signalled goes through `sync_wait_decision` (`frame_pacing.rs:191-214`):
  wait up to the budget, then `Defer`. A deferred output owes a retry (`frame_pacing.rs:116-121`,
  `retry_owed`), and the retry is planned by `clock_retry_at` (see suspect 3).
- This is a chain: new scanout eligibility, then fence wait, then retry planning, then a skipped
  vblank. Each link is in code I read; the chain as a whole is not yet measured.

Minimal A/B diff (NOT applied):

```diff
# D1: restore v0.2.47 scanout opacity (alpha format only)
--- a/crates/flamewm-wm-wayland/src/drm/mod.rs
+++ b/crates/flamewm-wm-wayland/src/drm/mod.rs
@@ fn opaque_candidate(
-    let opaque_pixels = buffer_alpha == Some(false) || (buffer_alpha.is_some() && region_covers);
+    let _ = region_covers; // V19 opaque-region rule off: v0.2.47 alpha-only
+    let opaque_pixels = buffer_alpha == Some(false);
```

### 3. Retry planner skips a whole vblank when the render budget reaches ~0.75 interval (MEDIUM)

- `drm/frame_clock.rs:239-265` `plan_fixed`: if the first grid vblank is closer than
  `need = render + safety` (safety = interval/4, `drm/mod.rs:1527`), the planner steps whole
  vblanks. `RENDER_CLAMP_VBLANKS = 2` (`frame_clock.rs:30`) only clamps the render term.
- The budget is `max(EWMA, p95 of 16 samples) * 9/8` clamped to `[2 ms, 2 vblanks]`
  (`drm/render_budget.rs:114-120`, `WINDOW=16`). One 12 ms paint in the last 16 pushes p95 to
  12 ms, budget to about 13.5 ms, need to about 17.7 ms at 60 Hz. The planner then skips a vblank.
- Only the retry path uses this (`clock_retry_at`, `drm/mod.rs:1524-1545`). It is reached only
  for deferred outputs, which is why suspect 2 is the trigger. Changed in V19: `clock_retry_at`
  now keeps a held presentation target for fixed mode (`drm/mod.rs:1524-1545`,
  `frame_clock.rs:24-27,117,205-209`). That is the correct direction (it prevents a whole-interval
  push on a late wake); not a regression by itself.
- The budget sample grew: `collect_feedback` now runs inside the timed window (`drm/mod.rs:3765-3767`
  before `paint_elapsed` at `3785`). v0.2.47 collected it after the timer (`queue_frame` argument).

Minimal diff (NOT applied), keeps feedback at render time but stops charging it to the budget:

```diff
# D5: move the paint_elapsed read before feedback capture
--- a/crates/flamewm-wm-wayland/src/drm/mod.rs
+++ b/crates/flamewm-wm-wayland/src/drm/mod.rs
@@ render_and_record, Ok(result) branch
-                                let feedback = submission_feedback::SubmissionFeedback::new(
-                                    presentation_scale::collect_feedback(state, &out.output),
-                                );
+                                let paint_elapsed = render_started.elapsed();
+                                out.render_budget.record(paint_elapsed);
+                                let feedback = submission_feedback::SubmissionFeedback::new(
+                                    presentation_scale::collect_feedback(state, &out.output),
+                                );
```
and delete the later duplicate `let paint_elapsed = render_started.elapsed();` and
`out.render_budget.record(paint_elapsed);` pair at the old position (`drm/mod.rs:3785-3787`).

Experimental cap, only if E2 shows the budget is the trigger (NOT applied):

```diff
# D4: never plan a retry with more than half a vblank of render reserve
--- a/crates/flamewm-wm-wayland/src/drm/mod.rs
+++ b/crates/flamewm-wm-wayland/src/drm/mod.rs
@@ fn clock_retry_at
-    let budget = out.render_budget.budget();
+    let budget = out.render_budget.budget().min(Duration::from_nanos(out.frame_clock.interval_ns() / 2));
```

### 4. Prepaint and callback-before-wait default-on (LOW for halving, HIGH for A/B value)

- `state/frame_pacing.rs:470-481` (`prepaint_callback_enabled`, `prepaint_flag_from_env`): default
  flipped from `== "1"` to `!= "0"`.
- `state/frame_pacing.rs:499-514` (`callback_before_wait_enabled`, `callback_before_wait_flag_from_env`):
  same flip. Consumed at `drm/mod.rs:3819-3837` (inside draw pass) and at vblank `drm/mod.rs:4411-4431`.
- Direction: the callback now goes out before the paint and before the legacy fence wait, so a
  client starts its next frame earlier. That helps latency and should not halve cadence. It does
  change the callback/paint order at every vblank, so it is the first thing to A/B.
- The dedupe (`prepaint_vblank`, `frames.prepaint_due`, `frame_pacing.rs:460-462`) is intact:
  at most one prepaint answer per vblank sequence. I found no double answer.

Revert diff (NOT applied), A/B only:

```diff
--- a/crates/flamewm-wm-wayland/src/state/frame_pacing.rs
+++ b/crates/flamewm-wm-wayland/src/state/frame_pacing.rs
@@ fn prepaint_flag_from_env
-    value != Some("0")
+    value == Some("1")
@@ fn callback_before_wait_flag_from_env
-    value != Some("0")
+    value == Some("1")
```

Env A/B without a code change: `FLAMEWM_PREPAINT_CALLBACK=0 FLAMEWM_CALLBACK_BEFORE_WAIT=0`
restores the opt-in-off behaviour on the current build.

### 5. Scanout hysteresis refuse path (LOW)

- `drm/mod.rs:3742-3748`: a `PrimaryPlaneElement::Swapchain` result now calls
  `scanout_hold.refuse("plane_not_assigned")`, which restarts the re-entry debounce
  (`SCANOUT_ENTER_FRAMES`). Each refuse costs a full re-hold of composited frames. Only matters if
  the kernel keeps refusing direct scanout for a fullscreen client; check the `plane_not_assigned`
  counter in the presentation line before acting.

### 6. Scene-skip dirty retention (LOW)

- `drm/mod.rs:2894-2902`: an output that waits on a deferred or watched frame now keeps `dirty`
  when skipped. This only adds a paint. It cannot halve cadence. It can add one extra paint
  per waiting output, which costs render budget (feeds suspect 3).

### 7. Full redraw on cover flip (LOW)

- `state/redraw.rs:641-646`: `take_scene_dirty` calls `request_full_redraw()` when `cover_flipped()`
  (`state/mod.rs:1254-1284`). `cover_flipped` is stateful and fires only on a real cover change,
  so it is not per-frame. It rebuilds the scene and recaptures the backdrop once per cover change.

## Ruled out for the focused fullscreen client

- `drm/events.rs:752` `covered_throttle_step`: a fullscreen OR focused toplevel returns
  `(false, 0)`. The focused fullscreen game is never throttled, and is never `limited` in
  `send_frame_callbacks_with`. So `OCCLUDED_FRAME_INTERVAL` (1 s) and the throttle recheck
  (`events.rs` `arm_throttle_recheck`, `on_throttle_recheck`) do not touch it.
- `drm/events.rs:579-584` `callback_primary`: for `limited == false` it returns `Some(on)`, the same
  primary as v0.2.47. No change for a visible fullscreen surface.
- Dock and below-window hiding (`events.rs` managed/unmanaged loops) and the layer cadence change
  (`events.rs` layer loop, `cover_here`) apply only under a fullscreen cover on that output. They
  affect Top/Bottom/Background layers and docks, not the cover window itself.
- Queued-flag clearing on a flip: `apply_vblank` on `on_vblank` (`drm/mod.rs:4287`) is unchanged in
  the V19 hunks I read. `set_held_target(None)` is called on queue (`drm/mod.rs:3902-3903`), on
  empty (`3754-3755`) and on mode change (`frame_clock.rs:211`). `held_feedback` is cleared on
  cancel and on a non-submitted watch (`drm/mod.rs:1729-1738`, `2145-2165`). No stuck-queued path found.
- `frame_clock.rs` `plan_fixed` and `grid_after`: unchanged since v0.2.47.
- `drm/sync.rs` and `drm/pacing.rs`: no diff against v0.2.47 (env defaults unchanged there).

## Full list of pacing-relevant changes since v0.2.47

| File:line (HEAD) | Change | Verdict for single fullscreen 60 Hz client |
| --- | --- | --- |
| `state/redraw.rs:441-456` | cursor_paint_paced gate: snap only when resizing | Suspect 1. Can phase-drift the paint off the vblank grid. |
| `state/resize_pacing.rs:145-152` | take_due books `due` when late < interval | Suspect 1. Fixes late-wake push, loses grid phase. |
| `state/resize_pacing.rs:196-205` | wait_target snaps only when asked | Suspect 1. Caller change above. |
| `state/redraw.rs:641-646` | cover flip forces full redraw | Suspect 7. Low. |
| `state/frame_pacing.rs:470-481` | prepaint default on | Suspect 4. Earlier callback. Not halving. |
| `state/frame_pacing.rs:499-514` | callback-before-wait default on | Suspect 4. Earlier callback. Not halving. |
| `drm/events.rs:579-584` | callback_primary: occluded surfaces get no primary | Not this client (not limited). |
| `drm/events.rs:752` | covered_throttle_step (fullscreen/focused exempt) | Exempts the target client. |
| `drm/events.rs` callbacks (managed/unmanaged/layers) | Dock/below/Top/Bottom/Background throttled under cover | Not the cover window. |
| `drm/events.rs` arm/settle throttle recheck | per-CRTC one-shot recheck | Only for skipped covered callbacks. Not this client. |
| `drm/mod.rs:299-337` | scene_skip_may_clear_dirty | Suspect 6. Low. |
| `drm/mod.rs:524-541` | scanout veto software_cursor | Suspect 2. Adds a veto (fewer scanouts). |
| `drm/mod.rs:577-640` | opaque region scanout | Suspect 2. Medium-high. |
| `drm/mod.rs:1524-1545` | clock_retry_at held target, fixed mode | Retry path only. Correct direction. |
| `drm/mod.rs` `ScanoutHysteresis::update/refuse` (hunk at diff line ~301) | scanout hysteresis takes Option reason, refuse() | Suspect 5. Low. |
| `drm/mod.rs:3742-3748` | plane_not_assigned refuse | Suspect 5. Low. |
| `drm/mod.rs:3765-3787` | feedback captured before paint_elapsed | Suspect 3. Inflates budget sample. |
| `drm/mod.rs:3819-3837` | draw_pass callback-before-wait answer | Suspect 4. |
| `drm/mod.rs:2894-2902` | scene-skip dirty retention | Suspect 6. |
| `drm/mod.rs:4411-4431` | vblank prepaint answer then paint | Suspect 4. Earlier callback. |
| `drm/frame_clock.rs:24-27, 117, 205-209` | held_target field and reset on mode change | Retry path. Correct direction. |
| `drm/render_budget.rs:52-65` | rescheduled_render_start (pure) | Retry path. Correct direction. |
| `drm/presentation_scale.rs` (new) | SubmissionFeedback wrapper | No pacing effect. |
| `drm/scanout_hidden_layer.rs` (new) | hidden_by_fullscreen | Not used for cadence. |

## Next experiments (do not run without the capture lock)

- E1: A/B the resize gate. Build the current tree with D2a, then D2b, each separately. Capture a
  60 Hz fullscreen client with `cadence_diag` (`drm/cadence_diag.rs`) and count presents per
  vblank over 10 s. Accept only if presents per vblank rise from ~0.5 to ~1.0.
- E2: Isolate direct scanout. Run the fullscreen client with D1 applied. Read the scanout
  counters in the presentation line (`scanout_attempted`, `scanout_succeeded`, `last_scanout_exit`).
  If cadence recovers with D1 and not with D2a, suspect 2 is the trigger.
- E3: Isolate the callback defaults with the env A/B above. Expect no cadence change.
- E4: Read the `paint_elapsed` distribution under the same client (cadence_diag or a
  scoped log). If p95 exceeds ~0.67 vblank, suspect 3 holds; apply D5 first, D4 only if still needed.

Each capture is one frame read: the PNG and presents-per-vblank number, per the repo's
capture rules. No claim of fix is made in this document.

## Appendix: ordinary-commit cadence trace (static, gate-level)

Method: read `state/resize_pacing.rs` and `state/redraw.rs` at HEAD, compared against `v0.2.47`
(`git show v0.2.47:<path>`). Traced a 60 Hz fullscreen client through `ResizePaintGate::note`,
`take_due`, `wait_target` and the flip hook. Model: vblank grid `G_n = 16.667 n` ms (anchor 0),
timer wake lateness `d = 0.08 ms`, interval `T = 16.667 ms`. Frame-clock planner and DRM paint were
NOT traced here; they are the next step if the gate result is disputed.

Correction to the body above: `take_due` at HEAD books `last_paint = due` when `late < interval`,
not the timer instant. It books `now` only on a stall of one interval or more. The "timer instant"
claim in suspect 1 applies to `v0.2.47` (`take_due` books `now`), not to HEAD.

### Trace A: v0.2.47 (the pathology V19 removed)

Commits at 1.0, 17.5, 34.0, 50.5, 67.0 ms (16.5 ms client period, slightly early each time).
- c1 = 1.0: `last` none, `Now`, `last = 1.0`.
- c2 = 17.5: `now - last = 16.5 < T`, `Wait(due = 17.667)`. `snap` (scene_dirty) rounds 17.667 up to
  the next grid point, 33.333. Timer fires at 33.41, `take_due` books `last = now = 33.41`.
- c3 = 34.0: `last` still 1.0 (a pending trailing does not move `last`), `now - last = 33 >= T`,
  `Now`, `last = 34.0`, trailing cleared.
- c4 = 50.5: `Wait(due = 51.167)`, snapped to 66.667. Timer at 66.75, `last = 66.75`.
- c5 = 67.0: `now - last = 0.25 < T`, `Wait(83.42)`, snapped to 100.0.
Presents land 33 ms apart (34, 66.75, 100.08 ms): one per two vblanks. Mechanism: the timer wake
lateness `d` is booked into `last`, so the next deadline sits `d` past a grid point and the snap
rounds it up a whole vblank. This is a real 30 Hz pattern, and V19's `take_due` (book `due`) is
the fix for it.

### Trace B: HEAD (V19), same commits

- c1 = 1.0: `Now`, `last = 1.0`.
- c2 = 17.5: `Wait(due = 17.667)`. `snap` is false (not resizing), so target = 17.667. Timer at
  17.75, `take_due` books `last = due = 17.667`.
- c3 = 34.0: `now - last = 16.33 < T`, `Wait(34.333)`, timer, `last = 34.333`.
- c4 = 50.5: `Wait(51.0)`, `last = 51.0`.
- c5 = 67.0: `Wait(67.667)`.
Requests at 17.667, 34.333, 51.0, 67.667 ms: exact `T` spacing, each 1.0 ms after a vblank.
Each request is served at the next vblank, so one present per vblank. No double push: `last`
follows the unsnapped chain, not the grid.

### Trace C: HEAD, constant-phase stream (the claimed 2-vblank case)

The gate admits requests only at `>= T` spacing (`Now` needs `now - last >= T`; `Wait` sets
`last + T`; `take_due` books `last` or `now >= last + T`). With a constant phase `phi` after the
grid, request `k` is at `k T + phi`, so each vblank window holds at most one request. The frame
clock maps each request to one target vblank, and the targets strictly increase by at least one
vblank. A 2-vblank cadence needs two requests to share one target (coalescing) or a gap in the
request stream. Neither follows from the gate. The doc's claim (suspect 1, "settle into one
present per two vblanks") is therefore NOT shown by the gate.

### Resize case with the snap kept

`wait_target(due, true)` snaps the target to the grid, but `take_due` still books `due` (the
unsnapped chain), so each resize deadline is `grid >= due` and the chain advances by exactly `T`.
D2a alone (snap for all scene-dirty waits) keeps the V19 `take_due`, so it does not re-create the
Trace A push. It only moves non-resize requests onto grid instants (phase `0 +`), which is a phase
choice, not a cadence fix.

### Verdict

Not proven: no edit made. Gate spacing is at least `T` and one request maps to one vblank, so the
gate cannot halve cadence for an ordinary 60 Hz commit stream. The v0.2.47 snap-after-timer-booking
push (Trace A) is a real 30 Hz pattern; HEAD removes it for the non-resize case by booking `due`.

Risks, not verified by reading: (a) the frame-clock planner (`drm/frame_clock.rs` `plan_fixed`,
`drm/mod.rs` `clock_retry_at`) could coalesce two requests if one is deferred two vblanks while the
next arrives, which the gate cannot see; (b) the redraw request at exactly a grid instant (v0.2.47)
versus `grid + 1 ms` (HEAD) decides which paint the vblank handler consumes, which only a capture
can settle; (c) E1 in this document should be run with a capture before any D2a/D2b edit.
Files changed by this audit: `docs/fusion/V19-pacing-regression-hunt.md` (appended only). No code edit.
