# V19 WM X11 gaming audit (source-only)

## Fullscreen unredirect (`FLAMEWM_UNREDIRECT_FULLSCREEN=1`, opt-in, default off)

Mechanism: every managed frame is `XCompositeRedirectWindow(AUTOMATIC)` (`wm/manage.rs`). With
no compositing manager the X server copies each redirected frame to the root on every update.
When the gate is on, `wm/unredirect.rs` calls `XCompositeUnredirectWindow` on the frame only while
all of these hold: the frame is mapped and fullscreen, it covers the output containing its centre,
the client is opaque (no depth-32 visual and no `_NET_WM_WINDOW_OPACITY` below full), and no
Alt+Tab switcher is open. Any other state re-redirects with `AUTOMATIC`. Re-redirect happens on
unmanage, on switcher open (its thumbnails read the redirected pixmap), and whenever the
reconcile after each event or fullscreen toggle finds the state no longer holds (covers Alt+Enter,
unmap, output or mode change, losing fullscreen). Each frame carries `unredirected: bool` and
`opaque_verdict` on its `ManagedClient`; every transition is idempotent; any X error counts as
redirected. With the gate off the module issues no X request and `reconcile_frame_redirects`
returns at once, so behaviour matches v0.2.47.

Proof of API: x11rb 0.14.0 `composite::ConnectionExt::composite_unredirect_window(window, Redirect)`
and `Redirect::AUTOMATIC` (already used by `manage.rs`). `VoidCookie::check` surfaces the X error.

Not verified: no build, no run, no frame-time measurement. Enable only after a before/after
capture of the fullscreen frame time. Known gaps: an opacity change is handled by the
`PropertyNotify` path, not by a re-probe while unredirected; RandR topology changes are picked up
on the next event, not on the topology pass itself.

Env doc: the flag belongs in the README "Configuration" list next to `FLAMEWM_SETTINGS_PATH`. That
file is outside this owner's scope and was not edited.

Scope: `crates/flamewm-wm-x11/src/**`. Baseline for regressions: `git show v0.2.47:` of the same files.
Method: read only. Nothing was built, tested or run. Line numbers refer to the working tree at audit time.

## Regression check against v0.2.47

`git diff --stat v0.2.47 -- crates/flamewm-wm-x11/src` touches 11 files. None of them adds a
per-frame or per-event cost on the fullscreen path compared to v0.2.47:

- `runtime/mod.rs`: integration snapshots are now gated by revision (`runtime/mod.rs` hook, around the
  `PublishedIntegrationRevisions` block). Network, power, Bluetooth, media and panels republish only on a
  moved revision. The backlight sysfs read is gated by a ~1 s deadline. This removes work, it does not add it.
- `wm/chrome_runtime.rs:272-371`: titlebar base fill is cached by `FillKey`. Repaints on an unmoved frame
  reuse the fill instead of re-blurring the wallpaper crop. Removes work.
- `wm/events.rs:54-57`: `ConfigureNotify` now calls `switcher_client_configured` before
  `handle_configure_notify`. It is a `HashMap` lookup plus an early return when the switcher is closed
  (`switcher.rs:772-780` only calls `source_resized` for a managed, non-minimised client). Negligible.
- `wm/switcher*.rs`: thumbnail work runs only while the switcher is open (`switcher.rs:792-793`,
  `runtime/mod.rs` `pump_switcher_thumbs` call). Not on the game path.

No regression found in the files that handle fullscreen, pointer or property events
(`wm/window_ops.rs`, `wm/manage.rs`, `wm/pointer.rs`, `wm/events.rs` apart from the 5-line hook above).

## Findings with file:line

### 1. Fullscreen frame is still redirected (likely source of the compositor CPU)

- `wm/manage.rs:448-453`: every managed frame is `composite_redirect_window(frame, Redirect::AUTOMATIC)`
  when `redirect_frames` is set (`wm/mod.rs:878-887`). No compositing manager runs, so the X server itself
  copies the redirected pixmap to the root window on each damage.
- A fullscreen game inside its frame therefore costs one full-screen copy per presented frame in the X
  server (for 1920x1080x4 that is about 8 MB per frame, about 1.2 GB/s at 144 Hz). That cost is in Xorg,
  not in the WM loop, and matches the "compositor CPU" symptom better than anything in the event loop.
- `wm/window_ops.rs:364-405` (`set_fullscreen`) raises the frame and never unredirects it. There is no
  `composite_unredirect_window` call anywhere in `crates/flamewm-wm-x11/src` (grep `unredir|redirect`).
- Not implemented: unredirecting an opaque fullscreen frame is output-identical on screen, but it breaks
  Alt+Tab thumbnails that use `name_window_pixmap` on the redirected frame (`wm/switcher_thumb_x11.rs:217`,
  `wm/switcher.rs:804-810`). It needs a fallback path and a re-redirect on exit, so it is a design change,
  not a proven trim. Recommended as the next unit.

### 2. Per-turn full panels clone (fixed in this change)

- `runtime/mod.rs` hook: `host.panels_snapshot()` was called twice on every loop turn (before and after the
  RandR/mode block) and compared with `!=`. Each call clones the full panel list and task strip
  (`flamewm-platform/src/services/panels.rs:250-284`).
- Fix: compare `host.panels_revision()` (`flamewm-platform/src/host.rs:523-526`) and build the snapshot only
  when it moved. Output-identical because the snapshot is built only from revision-covered state:
  `sync_outputs` (`panels.rs:60-115`), `set_edge` (bump at 132), `reconcile_panels` (178-190),
  `reconcile_windows` (200-210), `mutate_tasks` (299-310), pin/unpin. Every mutator bumps only on a real
  change, and `PanelService` exposes `manager()` read-only, so no field can change without a bump.
- Changed: `crates/flamewm-wm-x11/src/runtime/mod.rs` (the `panels_before` line and the `panels_after`
  block). `collect_wm_signals` (`runtime/mod.rs` around 924-965) still uses the snapshot compare; it runs only
  on `changes.windows` or `changes.workspaces`, not on every turn, so it was left as is.

### 3. Per-turn display snapshot clone (left, documented)

- `runtime/mod.rs` hook: `host.cached_display_snapshot()` is called twice per turn (`display_before`,
  `display_after`), each a clone of `DisplaySnapshot` (`flamewm-platform/src/host/displays.rs:149-151`).
  There is no displays revision accessor to gate on yet. Candidate for a small follow-up: expose a displays
  revision next to `panels_revision`.

### 4. Raw motion wakes the loop per record, but only when a feature opts in

- `wm/raw_keys.rs:448-456`: every XI2 raw motion record sets `hot_corner.sample_pending` and, if shake is
  enabled, calls `shake_feed` (`wm/shake_locate.rs:53-61`, cheap arithmetic).
- `wm/hot_corner.rs:115-118`: raw motion is selected only while `corners || shake`.
- Defaults: `live_settings.rs:29-30` (`HOT_CORNERS` all `None`) and `live_settings.rs:62` (`SHAKE_TO_LOCATE`
  false). With defaults, no raw motion is selected and a fullscreen game's mouse produces no WM wakeups.
- With a user opting into corners or shake, each mouse record is one loop turn. The sample is throttled
  (`tick_hot_corner`, `hot_corner.rs:164-203`), and while `fullscreen_active` the QueryPointer is skipped
  (`hot_corner.rs:143-151`). Still a full turn per record. Dropping raw-motion selection while fullscreen would
  change shake-to-locate behaviour, so it was not changed.

### 5. Timers while a fullscreen window covers everything

- `event_loop.rs:110-163`: the only periodic wakes are deadline-based. `transition_wait`
  (`wm/transition.rs:342-351`) caps the wait at one frame only while an animator flight or a linger hold is
  active. Linger holds end on first damage (`transition.rs:287-311`) or at the bounded deadline, so they do not
  run on a steady fullscreen game.
- `tick_edge_drag` (`wm/pointer.rs:537-541`) returns immediately without a pending edge drag.
- `refresh_titlebar_backdrop` (`wm/paint.rs:323-336`) is one atomic check per turn.
- `poll_outline_tune` (`wm/paint.rs:296-299`) is gated once per session by env.
- `pump_switcher_thumbs` returns at `switcher.rs:793` when the switcher is closed.
- `hot_corner_wait`, `shake_locate.deadline()` and `drag_edge_wait` only cap the wait when a deadline is set.
- Not measured: whether `flush_deferred_chrome` (`wm/paint.rs:82`) repaints the fullscreen frame's titlebar per
  game frame. The code path reads as event-driven, but it has not been traced to the end under a live game.

### 6. Per-event costs in the event loop (game spam)

- `events.rs:98-99`: root motion is ignored; the root does not select pointer motion (`hot_corner.rs:127-134`).
- `events.rs:622-720` (`handle_property`): client windows select `PROPERTY_CHANGE`
  (`wm/manage.rs:169-172`, `503-507`). A game that rewrites `_NET_WM_STATE` or `_NET_WM_NAME` on every frame
  would reach `mark_windows` (`events.rs:714-719`) or a title repaint (`events.rs:723-742`). Title repaint is
  skipped when unchanged. Typical games do not rewrite these per frame. Not changed.
- `events.rs:652`: the root-property check calls `self.conn.setup()` per property event. It is a borrow, not a
  round trip, so it is cheap.

## Changed files

- `crates/flamewm-wm-x11/src/runtime/mod.rs`: panels revision gate on the per-turn hook (finding 2).
- `docs/fusion/V19-wmx11-gaming.md`: this file.

## Risks

- Finding 2 relies on the invariant that every `PanelService` mutator bumps `revision` on a real change. I read
  the mutators in `flamewm-platform/src/services/panels.rs`, but `flamewm-platform` is not in this owner's scope
  and was not changed. A future mutator that skips the bump would now go unpublished. Worth a unit test in
  `flamewm-platform` that compares `snapshot()` before and after each mutator.
- Not built and not tested (per instructions). The edit is a type-level substitution: `panels_revision()`
  returns `u64` (`host.rs:523`), the old local was `PanelsSnapshot`, and the only other use was the removed
  compare. Needs `cargo check` and the existing runtime tests in a gate run.
- Finding 1 (unredirect) is the probable real fix for the ~20% compositor CPU. It is not implemented, and the
  shell-side compositor (`flamewm-render-x11`, `flamewm-wm-wayland`) is outside this owner's scope.

## Next units

1. Unredirect opaque fullscreen frames (`manage.rs`, `window_ops.rs::set_fullscreen`) with a fallback for the
   switcher thumbnail path, then measure X server CPU with a fullscreen CS/TF2 capture.
2. Expose a displays revision and gate the two `cached_display_snapshot` clones per turn (finding 3).
3. Trace `flush_deferred_chrome` under a fullscreen game to confirm it paints nothing per frame (finding 5).

Status: DONE (audit complete; one output-identical trim applied; the unredirect fix is recommended, not applied).
