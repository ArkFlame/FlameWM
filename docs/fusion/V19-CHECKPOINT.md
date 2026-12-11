# V19 checkpoint (SOURCE-ONLY FUSION, UNBUILT/UNTESTED)

Status: all V19 work is UNBUILT and UNTESTED. No cargo, rustc, make, tests, captures, python or sleep loops have run for V19. Commit history below is read from `git log --oneline -12` only. Compile, test and capture verification is deferred until the user authorizes it.

Baseline: 0.2.47 (9c2c37b81). V18 ledger: docs/fusion/V18-QUEUE.md, docs/fusion/V18-CHECKPOINT.md. This ledger is a snapshot; re-read git status before acting on it.

Evidence basis: `git log --oneline -12`, `git status --short`, `rg` and reads of docs/fusion/V19-*.md, and reads of the working tree. Nothing was compiled or run.

## 1. Committed V19 slices (oldest first, last 12 commits on main)

The log window shows 12 commits. Older V19 commits, if any, are outside this window and are not listed.

| commit | one-line slice summary |
|---|---|
| 7a97b7789 | Finder skips paint while obscured; terminal scrolled-back row reuse and unchanged-row skip; dock hover slot parse and bounce wake skip; drag-hover output change |
| d5f7dbcb5 | Top layers beneath an exact-output requested fullscreen no longer veto direct scanout |
| 85f4dba84 | X11 desktop `_NET_WM_STATE_HIDDEN` feeds obscured; hover `then()` short-circuit; single-rect damage; lazy decoration hover hit; screencopy cleanup; autohide deadline gate |
| 96f94f636 | XWayland desktop suspended while fully covered by fullscreen (W-OCC); settings font picker synced on Fonts page only; thumb queue lock order |
| c1b225164 | Answer owed frame callbacks before a blocking fence wait by default (`FLAMEWM_CALLBACK_BEFORE_WAIT=0` disables); V19 hub handoff docs |
| 46a421147 | Failed-scanout refusals expire; pointer-lock drops queued motion; dock strut refresh skips non-dock; clipboard/desktop/lock/terminal/render-core worker slices |
| 9ab452f7c | Explorer cached clock and alloc-free icon kinds; platform revision gate before snapshot clone; timeline deadline; dock layout key; usage equal-state no reproject; keysym name cache; unmapped decoration dedupe |
| 4bca3974d | Explorer scanned-listing skip; finder pool reuse; screenshot damage-bounded annotate; usage probe gating; x11 expose/resize single paint; xdnd reply flush batching; slide orphan prune; start open-category fill suppression; network status dedupe; pidfd waits |
| fb322cb42 | Cargo.lock `flamewm-wm` dependency list fix |
| 6d1b6736b | Cargo.lock duplicate dependency line fix; settings defers hidden-window control reads until uncover |
| 950ba8074 | Toplevel facts borrowed Cow when unchanged; pointer stats only with profiler; single constraint read per pointer report; gamma ramp cache; workspace delta short-circuit; terminal dispatch time budget |
| 17b352234 | MPRIS/bluetooth/power-profile revisions and cached snapshots with skip wiring; panels/windows/workspaces/clipboard publish gates; xwayland occlusion without per-call allocation; osd child reaping; settings hidden-window deferral; start row hover border |

All twelve carry the "UNBUILT, UNTESTED" marker. Treat every commit as unverified.

## 2. Uncommitted work (working tree, from `git status --short`)

52 entries: 43 modified, 9 untracked.

No V19 review document exists in docs/fusion (only analysis and hub handoff docs). Therefore every uncommitted slice is **awaiting review**. Owners are not recorded in any doc, so none is named here.

Modified, grouped by crate:

- flamewm-applications (1): src/launch_feedback.rs
- flamewm-desktop (4): src/main.rs, src/refresh.rs, src/state.rs, src/widgets/paint_test.rs
- flamewm-explorer (3): src/app/input.rs, src/app/projection.rs, src/main.rs
- flamewm-integrations-linux (5): src/audio_helper.rs, src/audio_protocol.rs, src/notifications.rs, src/notifications/image.rs, src/pulse.rs
- flamewm-render-x11 (4): src/app/events/event_loop.rs, src/app/events/tests/reactor_presentation_regressions.rs, src/app/events/window.rs, src/app/render/frame.rs
- flamewm-shell-core (3): src/clock.rs, src/dock.rs, src/tasks.rs
- flamewm-shell (5): src/app/settings.rs, src/app/timers.rs, src/app/usage.rs, src/notification_host.rs, src/usage_host.rs
- flamewm-tray (1): src/watcher.rs
- flamewm-usage (1): src/lib.rs
- flamewm-wm-wayland (16): src/drm/cursor_plane.rs, src/drm/events.rs, src/drm/frame_clock.rs, src/drm/mod.rs, src/drm/outputs.rs, src/fullscreen_stretch.rs, src/lock_cover.rs, src/output_layout.rs, src/output_power.rs, src/render/mod.rs, src/scene.rs, src/session_lock.rs, src/state/outputs.rs, src/state/redraw.rs, src/state/resize_pacing.rs, src/xwayland.rs

Untracked:

- crates/flamewm-wm-wayland/src/drm/presentation_scale.rs (new source, awaiting review; not referenced by the hub docs, check before wiring)
- docs/fusion/V19-30fps-analysis.md
- docs/fusion/V19-cursor-offset-analysis.md
- docs/fusion/V19-hub-vblank-anchor.md
- docs/fusion/V19-idle-notify.md
- scripts/perf/.build/ (build output; must not be committed)
- scripts/scratch-noop (stray; decide keep or delete)
- session-aaa89c87-528a-45d5-82bc-10d21a4d5ca2.md and 2026-12-07-113358-local-command-caveatthe-command-below-was-run-d.txt at repo root (session debris; must not be committed)

Commit hygiene: do not commit the scratch, build and session items above. Commit only after the user authorizes it.

## 3. Root-cause findings so far

### 3a. 30 fps (fullscreen XWayland game reports 60 fps, looks 30)

Source: docs/fusion/V19-30fps-analysis.md, with corrections from the hub docs and a re-read of the tree.

- Pacing snap, FIXED IN WORKING TREE: `state/redraw.rs:448-450` now snaps only when `resizing && scene_dirty`. Every other paced deadline is exact. Not yet runtime-proven.
- Frame callback throttle (H2), FIXED IN WORKING TREE: the old `|_, _| Some(on.clone())` closure is gone from `drm/events.rs`. Callbacks now go through `callback_primary` (defined `drm/events.rs:587`, used at lines 1066, 1072, 1092). This is source evidence only; the smithay throttle path (`.vendor/smithay-master/.../utils.rs:262-266`) must still be confirmed against the pinned smithay.
- Vblank anchor (H1 step 1), CORRECTED: `note_output_flip` IS called, at `drm/events.rs:256` on every VBlank. The 30fps doc's claim that it has no caller is wrong. The remaining gap is the early return at `drm/events.rs:240-243` when `try_borrow_mut` fails during a paint, which skips the anchor for one vblank. Proposed fix is in docs/fusion/V19-hub-vblank-anchor.md.
- Pacing hold (H3), OPEN: `pacing_hold_enabled()` is defined in `drm/sync.rs:374-377` (not drm/mod.rs). It is OFF unless `FLAMEWM_PACING=1`. Enabling it is a decision that needs measurement first.
- H1 counters, OPEN: no Wait or trailing-drop counter exists yet in `ResizePaintGate::note` (`state/resize_pacing.rs:124-137`). The mechanism is plausible but not measured.
- Tearing hints are inert: `protocols/tearing.rs:133-137` returns `FlipMode::Async`, and no `PageFlipFlags::ASYNC` caller exists in `crates/flamewm-wm-wayland/src` (rg confirmed). Real gap for TF2 if it uses the hint; not a 30 fps cause.
- Scanout veto flapping (`scanout_overlay_veto.rs:190-207`, `drm/mod.rs:3331-3356`) is a suspected share of the 20% CPU. Not measured.

Verdict: 30 fps root cause is NOT confirmed. Two code fixes are in the working tree; their effect is unmeasured.

### 3b. Cursor offset (about 20 px, on-screen cursor vs click/aim)

Source: docs/fusion/V19-cursor-offset-analysis.md. No static path gives a constant 20 px error on a single 100% output. Ranked hypotheses, all unproven:

- H1 (medium): cursor is presented one or more vblanks behind pointer. Cursor-only pass skips outputs with a flip in flight (`drm/mod.rs:2784-2786`, `2791-2793`), and the plane move fast path is opt-in and off by default (`drm/mod.rs:2798-2821`, `cursor_plane.rs`). Error scales with pointer speed.
- H2 (high for multi-output, unproven for the reported case): cursor and scene use global coordinates and the primary output's scale on every output (`drm/mod.rs:2731-2736`, `render/mod.rs:2012-2017`, `state/outputs.rs:231-233`). A secondary output with origin != (0,0) or a different scale would be wrong.
- H3 (medium, Fit/Integer only): pointer capture clamps to the model rect, not the letterboxed client rect (`input/capture.rs:388-396`, `90-100`; `xwayland.rs` window_placement). A captured pointer can sit in a bar.
- Hub cursor doc (docs/fusion/V19-hub-cursor.md) adds: snapshot identity uses protocol ID, not committed content (`drm/mod.rs:945-979`), so a same-size cursor update can be missed; and the snapshot is advanced before the plan is applied (`drm/mod.rs:2794-2830`).
- Runtime checks needed (from the doc): log `state.pointer` vs drawn cursor centre at rest and at two speeds; log output origins. Not performed.

### 3c. Start menu ghost

Source: docs/fusion/V19-start-ghost.md. Cause: the open category rail fill (`projection/start.rs`, accent 0x66 fill / 0x99 border) stays lit while an app row (`start-app-slot-N`, 0x38 / 0x80) holds the highlight. Hover logic itself is correct.

Current state: `project_open_category_fill` is present in `crates/flamewm-shell/src/app/start_view.rs` and `crates/flamewm-shell/src/async_projection/start_view.rs`. Neither file appears in the uncommitted list, so the fix landed in an earlier commit or the doc describes a state not yet in the tree. This is not resolved; check which commit before claiming it.

Open parts of the fix (from the doc's "Precise proposed edit", not applied):
- Remove the Start-specific `:hover` rules in `ui/shell/flamewm.css:105,119`.
- Gate the rail `selected` condition on a category-highlight boolean in `projection/start.rs:265-299`.
- Replace transparent background writes with a real clear in `async_projection/start_view.rs:624-684`; `UiDocumentAccess` has no opacity-clear op (`flamewm-ui-document/src/template.rs:258-266`).
- Regressions for ownership transfers. Not run.

Runtime A/B on a live session is still open.

### 3d. Idle-notify input coalescing

Source: docs/fusion/V19-idle-notify.md. Status: BLOCKED for a new edit.

- The existing 50 ms window (`crates/flamewm-wm-wayland/src/input/activity.rs`, `RELATIVE_NOTE_WINDOW`) already coalesces motion. Presses, touch-down and wake from idle are never delayed.
- The requested cap `N = min(250 ms, shortest_timeout / 4)` cannot be proven: smithay does not expose per-notification timeouts. The doc's residual error is up to 50 ms early idle during a motion burst.
- Smithay source question (NEW, unresolved): the idle doc read the crates.io registry smithay 0.7.0, but the workspace builds `third_party/smithay` as a path dependency (`Cargo.toml:156`, patch notes in `third_party/smithay/FLAMEWM-PATCH.md`). In `third_party/smithay/src/wayland/idle_notify/mod.rs`, `is_idle` is at line 95 and is not `pub`. The build input must be checked before any smithay change. A local patch to `third_party/smithay` is one option; it must be logged in FLAMEWM-PATCH.md.

## 4. Open blockers

1. Compile, test and capture verification: deferred until the user authorizes builds. No PASS claim is possible for any V19 item until then.
2. Idle-notify cap is unprovable without a smithay accessor or a local patch decision (see 3d).
3. Start ghost: runtime A/B not run; the landing commit of the fix is unidentified.
4. 30 fps: the two working-tree fixes are unmeasured. The H1 counters and the pacing-hold decision need one fullscreen session.
5. Cursor offset: no runtime check; hypotheses H1-H3 are unproven.
6. Capture harness: `scripts/shots/shot.mjs` and `scripts/serve-public.mjs` do not exist in this repo (rg --files finds neither). Capture needs the harness from the integrate checkout or a port.
7. Composed-present (`docs/fusion/V19-hub-present.md`): blocked on a live-path defect and on ownership of the smithay compositor (third_party). No change allowed from the drm/mod.rs owner alone.

## 5. Carried open items (from the previous checkpoint, not re-verified in this pass)

- Tray-button hover damage uses a static position; needs a fix (location not yet confirmed by rg).
- Ribbons 30 fps is a user decision; not made.
- `render/mod.rs` per-frame clones: the previous line numbers (about 2747, 2777, 2786, 2842, 2866) are stale. In the range 2740-2870 only three `.clone()` calls remain, at lines 2799, 2808 and 2866.
- `drm/events.rs:554-556`: doc comment for `OCCLUDED_FRAME_INTERVAL` attached to the wrong item (cosmetic).

## 6. Hub handoffs (status)

- V19-hub-vblank-anchor.md: anchor already wired (`drm/events.rs:256`). One optional early-return fix at `events.rs:240-243`.
- V19-hub-frame-callbacks.md: hub edits to `drm/mod.rs` listed; remaining verification open. Smithay gap noted ("do not claim fixed").
- V19-hub-render-budget.md: hub wiring open; the doc flags a possible source of skipped presentation opportunities, not proven.
- V19-hub-scanout.md: plane eligibility and refusal/retry handoff; owned changes listed in the doc; not wired.
- V19-hub-cursor.md: required hub changes (see 3b).
- V19-hub-present.md: blocked (see 4.7).

## 7. Ready briefs for the next agents (each verified to exist by rg/test)

Each brief is independent unless noted. None requires a build; a brief that needs a build says so and waits for authorization.

1. drm/events.rs:240-243: anchor `note_output_flip` before the early return when a paint holds the output. Owned: `crates/flamewm-wm-wayland/src/drm/events.rs`.
2. Add Wait and trailing-drop counters in `ResizePaintGate::note` and log them through `drm/cadence_diag.rs`. Owned: `state/resize_pacing.rs`, `drm/cadence_diag.rs`.
3. Decide the pacing-hold default for fullscreen single-output (`drm/sync.rs:374-377`) after counters exist. Owned: `drm/sync.rs`.
4. Confirm the callback throttle path against the pinned smithay `utils.rs:262-266` and log any gap. Owned: `drm/events.rs` (read only elsewhere).
5. Wire `PageFlipFlags::ASYNC` from the tearing hint (`protocols/tearing.rs:133-137`) behind a default-off switch. Owned: `protocols/tearing.rs`, `drm/mod.rs` commit call (hub owner).
6. Measure scanout veto flapping per second in a fullscreen session (`scanout_overlay_veto.rs:190-207`). Owned: `scanout_overlay_veto.rs`.
7. Cursor snapshot identity includes render-element and commit state (`drm/mod.rs:945-979`). Owned: hub owner of `drm/mod.rs`.
8. Advance the cursor snapshot only after the plan is applied (`drm/mod.rs:2794-2830`). Owned: hub owner of `drm/mod.rs`.
9. Cursor position-only move avoids building the element vector (`drm/mod.rs:2798-2815`, `drm/cursor_plane.rs`). Owned: `drm/cursor_plane.rs`.
10. Track previous HW/SW cursor path (`drm/mod.rs:2767-2797`). Owned: hub owner of `drm/mod.rs`.
11. Per-output cursor coordinate space for multi-output (`drm/mod.rs:2731-2736`, `render/mod.rs:2012-2017`, `state/outputs.rs:213-233`). Separate unit; owned: `render/mod.rs`, `state/outputs.rs`.
12. Capture clamp to the fitted client rect for Fit/Integer (`input/capture.rs:388-396`, `90-100`). Owned: `input/capture.rs`.
13. Frame-only commit cheap path (`handlers.rs:827-835`, `drm/mod.rs:2499`). Owned: `handlers.rs`.
14. Scanout hub: plane eligibility and refusal/retry (`drm/failed_scanout.rs`, `drm/outputs.rs:865-914`, `drm/scaling.rs`). Owned: `drm/failed_scanout.rs`, `drm/outputs.rs`.
15. Render budget hub wiring (`drm/render_budget.rs`, `drm/frame_timing.rs`). Owned: `drm/render_budget.rs`.
16. Composed-present clip-failure investigation (`third_party/smithay/src/backend/drm/compositor/mod.rs:2281-2308`). Owned: a compositor owner outside the flamewm crates; a source-only brief.
17. Idle-notify: decide the smithay build input and whether to add a local `is_idle`/timeout accessor in `third_party/smithay` (log it in FLAMEWM-PATCH.md). Owned: `third_party/smithay/src/wayland/idle_notify/mod.rs`, `input/activity.rs`.
18. Start ghost: remove the Start `:hover` rules (`ui/shell/flamewm.css:105,119`). Owned: `ui/shell/flamewm.css`.
19. Start ghost: gate rail `selected` on a category-highlight boolean (`crates/flamewm-shell/src/projection/start.rs:265-299`). Owned: `projection/start.rs`.
20. Start ghost: real background clear instead of transparent write (`crates/flamewm-shell/src/async_projection/start_view.rs:624-684`). Owned: `async_projection/start_view.rs`.
21. Start ghost: add an opacity-clear op to `UiDocumentAccess` (`crates/flamewm-ui-document/src/template.rs:258-266`). Owned: `flamewm-ui-document/src/template.rs`.
22. Start ghost: identify the landing commit of `project_open_category_fill` (read-only). Owned: none; report only.
23. Tray-button hover damage uses a static position. Owned: `crates/flamewm-tray/src/watcher.rs` (locate the hover path first).
24. render/mod.rs remaining per-frame clones at lines 2799, 2808, 2866. Owned: `crates/flamewm-wm-wayland/src/render/mod.rs`.
25. Cosmetic: move the misattached doc comment at `drm/events.rs:554-556`. Owned: `drm/events.rs`.
26. Capture harness: locate or port `scripts/shots/shot.mjs` and `scripts/serve-public.mjs` (both missing here). Owned: `scripts/`.
27. Repo hygiene: decide keep or delete for `scripts/scratch-noop`, the root session files, and `scripts/perf/.build/` (ignore, not commit). Owned: user decision; no agent edit.
28. Commit the four untracked V19 analysis docs once the user authorizes commits. Owned: this ledger's owner.

Note: the brief list is derived from the gaps in the docs and the tree; no separate V19 queue doc exists, so the earlier "20+ ready briefs in the V19 queue" reference is replaced by this list.

## 8. Notes

- The earlier 10-run OpenCode worker ledger stays removed. Which runs landed in which commit was not re-verified; treat every commit in section 1 as unverified.
- V18 slices added test code before the no-tests rule. No new tests are authored from this checkpoint.
- Corrections in this pass: the "no caller of note_output_flip" claim (30fps doc) is false; `pacing_hold_enabled` lives in `drm/sync.rs`; the cursor and idle docs' smithay source may not be the build input.
