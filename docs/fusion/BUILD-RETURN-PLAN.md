# Build-return plan (UNBUILT, static)

Status: static plan only. No cargo, rustc, build, test, package, live session or git write has been run for this document.
Sources: docs/fusion/V14-QUEUE.md, V14-HANDOFF.md, V14-CHECKPOINT.md, V15-QUEUE.md, V15-CHECKPOINT.md,
V16-QUEUE.md, V16-CHECKPOINT.md. Where this file and an older doc disagree, the queue docs win.
Baseline at V16 start: `6e972fff6991dfa24e3621868921f154c3aab1f9` on `wip/overnight-v15` (local; push blocked by the
pre-push fmt hook, not bypassed). Every source edit listed here is UNBUILT/UNVERIFIED until the first allowed build proves it.

## 0. Rules for the first allowed build

- The user must explicitly lift the build ban first.
- Do not bypass hooks. `git push --no-verify` is forbidden.
- Record the real exit code of every command. No "check passed" without an exit code.
- Keep the UNBUILT label on every new code path until its check/test/clippy command is green.
- Never run `rustfmt` by hand. V15-CHECKPOINT: a direct `rustfmt --edition 2024` cascaded through child modules and
  rewrote ~60 files (explorer alone ~7k lines); it was reverted with `git checkout HEAD -- .`. Only `cargo fmt` at the root.
- Do not run scripts that invoke python under the permanent no-python rule: `scripts/version`, `scripts/check`,
  `scripts/lint`, `scripts/release-gate`; the pre-push hook also runs `python3 -I tools/architecture_guard.py`.
  Resolve that with the user (bash/jq replacement or an explicit exception) before push or package.
- Protect the 0.2.44 baseline. 0.2.45 and HEAD `e7312b16d` are built but unverified on hardware; do not trust
  `.target/dist/*.deb` produced during the ban.
- Reconcile the CHANGELOG `0.2.35-unreleased` entry with the workspace 0.0.14 / 0.2.46 line before any version bump.

## 1. Command order (first allowed build)

Run from the workspace root. Stop at the first non-zero exit; fix it before continuing. The order matters: format
first because the pre-push hook checks format, then `check`, then tests, then clippy.

### 1.1 Format first

`cargo fmt --all`

Then confirm the hook's exact gate:

`cargo fmt --all -- --check`

Rationale: `.githooks/pre-push` runs `cargo fmt --all -- --check` (and then the architecture guard). Known rustfmt
widths from the queue: `session_lock.rs`, `switcher.rs` ~line 414, `FrameRing::with_defaults`, `scene.rs` `then_some`
block, and several long comments (rustfmt does not wrap comments).

### 1.2 `cargo check` per touched crate

`flamewm-wm-wayland` first, both feature variants (`multi-gpu` already implies `drm`):

```
cargo check -p flamewm-wm-wayland --features drm
cargo check -p flamewm-wm-wayland --features drm,multi-gpu
```

Then one command per touched crate:

```
cargo check -p flamewm-shell
cargo check -p flamewm-desktop
cargo check -p flamewm-render-x11
cargo check -p flamewm-wm-x11
cargo check -p flamewm-platform
cargo check -p flamewm-applications
cargo check -p flamewm-integrations-linux
cargo check -p flamewm-audio-helper
cargo check -p flamewm-finder
cargo check -p flamewm-imageviewer
cargo check -p flamewm-explorer
cargo check -p flamewm-screenshot
cargo check -p flamewm-window-core
cargo check -p flamewm-image-core
cargo check -p flamewm-pipewire
cargo check -p flamewm-frame-source
cargo check -p flamewm-ui-x11
cargo check -p flamewm-ui-document
cargo check -p flamewm-render-core
cargo check -p flamewm-lock
```

### 1.3 Tests

`flamewm-wm-wayland` in all three configurations (default first; DRM tests are cfg-gated):

```
cargo test -p flamewm-wm-wayland
cargo test -p flamewm-wm-wayland --features drm
cargo test -p flamewm-wm-wayland --features drm,multi-gpu
```

Then one command per crate (same set as 1.2):

```
cargo test -p flamewm-shell
cargo test -p flamewm-desktop
cargo test -p flamewm-render-x11
cargo test -p flamewm-wm-x11
cargo test -p flamewm-platform
cargo test -p flamewm-applications
cargo test -p flamewm-integrations-linux
cargo test -p flamewm-audio-helper
cargo test -p flamewm-finder
cargo test -p flamewm-imageviewer
cargo test -p flamewm-explorer
cargo test -p flamewm-screenshot
cargo test -p flamewm-window-core
cargo test -p flamewm-image-core
cargo test -p flamewm-pipewire
cargo test -p flamewm-frame-source
cargo test -p flamewm-ui-x11
cargo test -p flamewm-ui-document
cargo test -p flamewm-render-core
cargo test -p flamewm-lock
```

### 1.4 Clippy

```
cargo clippy -p flamewm-wm-wayland --features drm -- -D warnings
cargo clippy -p flamewm-wm-wayland --features drm,multi-gpu -- -D warnings
cargo clippy -p flamewm-shell -- -D warnings
cargo clippy -p flamewm-desktop -- -D warnings
cargo clippy -p flamewm-render-x11 -- -D warnings
cargo clippy -p flamewm-wm-x11 -- -D warnings
cargo clippy -p flamewm-platform -- -D warnings
cargo clippy -p flamewm-applications -- -D warnings
cargo clippy -p flamewm-integrations-linux -- -D warnings
cargo clippy -p flamewm-audio-helper -- -D warnings
cargo clippy -p flamewm-finder -- -D warnings
cargo clippy -p flamewm-imageviewer -- -D warnings
cargo clippy -p flamewm-explorer -- -D warnings
cargo clippy -p flamewm-screenshot -- -D warnings
cargo clippy -p flamewm-window-core -- -D warnings
cargo clippy -p flamewm-image-core -- -D warnings
cargo clippy -p flamewm-pipewire -- -D warnings
cargo clippy -p flamewm-frame-source -- -D warnings
cargo clippy -p flamewm-ui-x11 -- -D warnings
cargo clippy -p flamewm-ui-document -- -D warnings
cargo clippy -p flamewm-render-core -- -D warnings
cargo clippy -p flamewm-lock -- -D warnings
```

Known clippy items from the queue: `state/redraw.rs` ~853 and ~1072 `map_or(true, ..)` should use `is_none_or` (needs
Rust >= 1.82); `drm/init.rs` ~119 `let mut decision` is `unused_mut` on non-multi-gpu builds; `frame_pacing.rs`
dead_code allow is cosmetic. CI mirrors these gates in `scripts/lint`, which is python-driven (see section 0).

## 2. UNBUILT edit sites by crate

Grouped from the V14-V16 queue docs. "Queue" tags name the source entry; no site is invented here. A crate with no
queue-named site is called out explicitly instead of being padded.

### flamewm-wm-wayland

DRM / cadence:

- `drm/sync.rs` - same-frame fence submit (`Readiness`/`HeldFrame`/`held_frame_action`), `early_callback_enabled`,
  `flip_capped_budget` (until_flip-2 ms, floor 2 ms, 250 ms max), `render_budget(until_flip)`, `legacy_wait_budget`
  and 6 tests; `Hung -> Repaint` for an unsignaled held frame. Risk: queued-after-watch sets dirty (one extra empty
  render); the hung guard arms a 1 s stall watchdog; `vblank frame_submitted()==None` has no provably safe fix.
- `drm/mod.rs` - early callbacks before paint on vblank (`FLAMEWM_EARLY_CALLBACK`); `on_render_fence ->
  resolve_held_frame -> submit_held_frame` else `arm_fence_repaint`; `cancel_fence_watch` extracted and added at the
  two remaining reset sites (~2424, ~3316) plus quiesce `retry_token`; `until_flip` computed when early callback or
  legacy wait cap is on; cursor-only plan site calling `compositor.move_cursor_plane`; GS-3
  `render_decision`/`cross_failure_streaks`/`note_cross_copy_failures`; per-output screencopy veto; scanout reason
  ordering (fullscreen first). Risks: `scene` shadowed/moved before `serve_screencopy_frame` (~2448); device reset
  cancels only the escalating output's watch; the game fast-path `overlay_clear` is still global.
- `drm/events.rs` - `send_frame_callbacks_with` / `_at_vblank` with the throttle streak stepped on a copy;
  `drop_capture_for_pause` on Pause; `refresh_capture` + `apply_pointer_capture` on Resume/Activate;
  `reset_fullscreen_on_gone_outputs` after `on_primary_lost`. Risks: `DrmEventTime::Monotonic(Duration)` match,
  `&mut` -> `&` coercions, `WindowId: Clone`.
- `drm/cadence_diag.rs` - `on_failed()` + shared `retire_in_flight` (saturating) + test.
- `drm/cursor_plane.rs` - `verdict_for_image`, `log_software_reason_once`, `LOGGED_REASONS` keyed by
  (output, reason); `plane_move_opt_in` + `plane_move_may_bypass` + 5 tests. HW cursor programming is still OPEN.
- `drm/outputs.rs` - `cursor_verdict` from the probe; `drop_outputs` timer cancels +
  `reset_fullscreen_on_gone_outputs(live names)`; multi-gpu streak reset; idle timer apply. Risk: `drop_outputs`
  runs on every device reset and the rebuild does not restore fullscreen, so the narrowing must be verified.
- `src/output_power.rs` - `disconnect()` drops queued Applies; `hardware_reset()` keeps the desired power and the
  `catch_up` flag (a failed catch-up must not re-light a client-off output) + catch-up failure/success test.
- `drm/resume.rs` - remove `retry_token` before clearing `retry_scheduled` in `kept_fd_resume`/rebuild;
  `reset_fullscreen_on_gone_outputs` after `scan_connectors`; `hardware_reset` per live output. Risk:
  `reapply_fullscreen_on` may re-borrow drm during rebuild (unchecked).
- `drm/init.rs` - `lock_poll_decision` (KeepPolling/Relaunch/Stop, exit latched); sleep-hold timer generation;
  `SleepLockConfig`/`sleep_lock_policy` + `parse_lock_on_sleep`; `track_lock_spawn` + 250 ms
  `poll_lock_relaunch`; `spawn_lock_client_tracked` + `take_exited` + `relaunch_allowed` (3 per 60 s);
  `lock_spawn_pending` suppression; inhibitor held until lock surface or 2 s. Risks: timer closure borrow of
  `state.lock_surface()`; `LockCommand` Clone/handle signatures were grep-only; lock-before-suspend visibility is
  not guaranteed; confirm which env flag is live (`FLAMEWM_LOCK_ON_LOGIND` vs `FLAMEWM_LOCK_ON_SLEEP`).
- `drm/gpu_select.rs` - `PlanReason::DiscreteOverIntegrated` gated by `SelectionInput.prefer_discrete`
  (`FLAMEWM_GPU_PREFER_DISCRETE=1`, default off), `cpu_upload_cost_line` log_once, flag-off/on tests; `Failure::DmaBufCopy`.
  Risk: flag-off tie-break must stay bit-identical to the 0.2.44 panel proxy.
- `drm/device.rs` - `gpu_facts(caps, prefer_discrete)`, sysfs `parse_igpu_hint`, `PlanError` logged once, both
  production `SelectionInput` literals (~391, ~431) and test literals.
- `drm/gpu_failure.rs` (new) - `Failure::DmaBufCopy` mapping; `gpu_select` keeps `allow(dead_code)` for non-multi-gpu.
- `drm/commit_errno.rs` - log the IN_FENCE disable transition (+ test). No re-enable exists: the sticky blocking
  wait remains a design item.
- `drm/scanout_overlay_veto.rs` - `switcher_card_overlaps` + tests (None vetoes, other output no veto, overlap
  vetoes, touching edge no veto, 1 px overlap vetoes).
- `third_party/smithay/src/backend/drm/compositor/mod.rs` - `move_cursor_plane`. Risks: damage clips dropped,
  `element_states` keeps old geometry, commit uses ALLOW_MODESET and may block. Vendored edit: record in
  CHANGELOG/ledger.

Render / scene:

- `render/mod.rs` - `serve_screencopy_frame`: partition by `copy.output`, fail other-output copies,
  `overlay_cursor=false` reads `elements[cursor_len..]` (BEHAVIOUR CHANGE: old readback always included the cursor),
  mixed frame = 2 readbacks; `SCENE_BUFFER` take/give pooling; `hover_managed_hit` use (~1556). Risk: `scene`
  moved before ~2448.
- `render/multi_gpu.rs` - `note_offload_failure` targets the failing output, not the whole pool.
- `render/switcher_thumbs.rs` - flush once after the capture loop.
- `state/redraw.rs` - `FastPathFacts.fullscreen_exact` is a default-on fast-path precondition; `scene_paint_plan`
  maps any `refreshes_mirror` to FullRedraw; `cfg_attr(not drm)` dead_code; `map_or(true)` at ~853/~1072.
- `state/mod.rs` - `capture_resync_pending: Option<u64>` (stale resync dropped), keyboard shortcuts-inhibit state;
  `take_timer` ~395 and `relative_motion` ~746 visibility checks.
- `state/focus.rs` - `set_focus` release path; `pin_focus_to_lock` runs `on_keyboard_focus_changed` +
  `capture_owner_transition`. Read-order at :322-327 was verified defensive.
- `scene.rs` - `fullscreen_top_on` only returns Requested windows; the `then_some` block indentation needs rustfmt
  (lines ~489 and ~496).
- `frame_pacing.rs` - `cfg_attr(not drm)` dead_code; pre-paint answer gate `FLAMEWM_PREPAINT_CALLBACK` in
  `state/frame_pacing.rs`.

Input / capture / focus:

- `input/capture.rs` - `capture_owner_transition`; `release_unfocused_capture_owner` + `RELEASED_OWNER`;
  `drop_hidden_cursor_if_not_allowed`; stale resync re-stamp when cursor Hidden; `hidden_cursor_keeps_keyboard`;
  pause discards the pending relative batch. Risk: a game that does not resend its cursor resumes capture only on
  the next cursor image.
- `input/pointer.rs` - `CAPTURE_OWNER_GENERATION`, `capture_owner_transition`, `cursor_reset_on_owner_change`,
  `grab_detach_due` (4 px), `settle_fullscreen_grab`, Managed arm withholding pointer focus from a released owner.
- `handlers.rs` - `set_fullscreen_requested` marks then delegates to `reapply_fullscreen_on`;
  `capture_owner_transition` after refocus (~1193); `drop_hidden_cursor_if_not_allowed` in the fullscreen-exit path.
- `xwayland.rs` - `forget_x11` capture transition (~2015); `fullscreen_request` stores the windowed size only on
  `Edge::Enter`; `note_fullscreen`; inferred `CoversOutput -> FullscreenIntent::Borderless` (~1701-1716);
  `xwayland.rs:1451 at_output_origin` left open.
- `xwayland_fullscreen.rs` - `Intent::Left` no longer bounces back on CoversOutput re-entry; `remembered_size`;
  `Intent::is_inferred`; :98 size-inferred fullscreen forces windowed games.
- `model.rs` - `Managed.detached_borderless` + `detach_fullscreen_borderless`, cleared on snap/maximize/toggle;
  `fullscreen_requested` sticky + `asked_fullscreen`; `fullscreen_restore_*` saved on detach; `fullscreen_windows`
  excludes minimized/other workspace.
- `input/keyboard.rs` - `alt_return_route` / `AltReturnRoute` (Toggle/Forward/Registry), borderless fact,
  `forget_swallowed_keys` re-insert, `clear_stale_swallow`, repeat guard.
- `input/shortcuts.rs` - `toggle_true_fullscreen`.
- `input/buttons.rs` - detach on the first motion past threshold (press no longer detaches).
- `input/activity.rs` (new) - `counts_as_activity` / `note_input_activity`; zero-delta relative motion filtered.
  BEHAVIOUR CHANGE: DeviceAdded/Removed, TouchFrame and switch events no longer count as wake activity.

Control / session / platform integration:

- `control/switcher.rs` - EAGER_CAPTURES=4, origin excluded, highlighted entry only, one emit per pass,
  `reveal_desktop` skip; `card_bound_for_focus` via `output_layout::output_for_rect`; `switcher_card_bound` (cfg drm).
- `session_lock.rs` - `LockPolicy`/`LockTrigger`/`lock_launch_plan`/`spawn_lock_client`; tracked spawn +
  `relaunch_allowed` 3 per 60 s; `COMPOSITOR_LOCK_LAUNCHER=false`; dead_code allows.
- `logind.rs`, `logind/system.rs` - `SessionLockEvent`, `SessionLockQueue`, `subscribe_session_lock`,
  `take_session_lock_events`.
- `output_layout.rs` - `panel_layout_key` / `PanelLayoutGate` + 4 tests.
- `vrr.rs` - EDID window above active refresh -> Fixed clock; `edid_sane` / `edid_window_above` + tests; stale doc.
- `idle_notify.rs` - arm decision, cancel on inhibition start, release reschedule + 4 tests.
- `marquee.rs` - `FLAMEWM_MARQUEE_OVERLAY` default ON for Wayland, `=0|false` disables.

### flamewm-shell

- `app/dock.rs` - `dock_idle` extracted from `sync_dock`, `DockStage.pointer_last`, pure `pointer_state_changed`
  (+5 tests), catalog revision compare, catalog via `Arc`. Risk: verify with `cargo test -p flamewm-shell` and the
  clippy `Option<AutoHide>` compare.
- `dock.rs` - `dock_icon_node_id` table, `MAX_SLOTS=24` (24..31 fall back to `format!`), slide backdrop
  `place_dock`/`backdrop_key_rect`/`backdrop_settles` + tests; source-text guard strings preserved. Slides are
  opt-in (`SLIDE_ENABLED=false`); mid-slide backdrop may misalign until settle.
- `app/usage.rs` - usage probe cache keyed on provider + credential mtimes, 600 s backstop, env var in `ProbeKey`;
  no watcher wired, so refresh only via `refresh_if_dirs_changed`.
- `startup.rs` - launch badge call site (~787).
- `switcher.rs` - card clamped into the fullscreen output; panel fallback when the output is missing from the
  snapshot. Risk: shell focus can lag WM focus, so the card may land on an unvetoed output.

### flamewm-desktop

- `rubber.rs` - `ensure_capable` caches only definitive replies (false rechecked 60 s; backoff 1,2,4,8,16,30 s),
  `marquee-probe` worker thread + mpsc (one send/probe, `probe_inflight`), gesture-bus latch at press,
  symmetric-difference `sync_selection_visuals`, `touched()` scratch Vec. Compile risks: `let _ = spawned;`,
  `cfg(not(test))` placement, BTreeSet via `super::*`. Caveat: the first bus send can still connect lazily on the UI thread.
- `widgets/render.rs` - samples-only branch, `key_is_current` split, `sync_wall_time_slots`. Proof obligation:
  samples-only output == full path for sample slots.
- `widgets/samples.rs` - `commit()` hashes drawn values and bumps the generation, `count_cpus` once, `/proc` buffer reuse.
- `widgets/mod.rs` - `SampleKey(u64)`.
- `widgets/tests.rs`, `widgets/paint_test.rs` - `commit()` before `sample_key`; private `drawn` struct-update fix;
  hidden-flag fields initialised.
- `rename.rs`, `drag.rs`, `state.rs`, `refresh.rs`, `main.rs` - hidden-write flags `rename_hidden_written` /
  `drag_ghost_hidden_written`, predicate `hidden_write_due`, initialised false, cleared on open/show. Risk:
  document rebuild paths must clear the flags (section 3).
- `main.rs` + `output_layout.rs` - panel snapshot gate on layout key, shared startup `ControlClient`. Risk: a late
  reply after timeout on the shared connection (verify serial discard).

### flamewm-render-x11

- `app/damage_plan.rs` - `plan_tile_damage`, `changed_tile_strips`, `tile_damage_enabled`
  (`FLAMEWM_RENDER_TILE_DAMAGE=1`, default OFF); scale != 1.0 stays Full.
- `app/render.rs` - tile strip wiring (~373-382); live Full gate is `exact_area*2 > output_area` (~915). Confirm
  with `FLAMEWM_DEBUG_PLAN=1` after build; the flag cannot help when `plan_region_paint` returns Full.
- `app/events/event_loop.rs` - drag Motion no longer force-marks input repaint, `motion_needs_repaint`,
  `fire_node` no longer drives repaint, ConfigureNotify key, `hover_dispatch_needed`. Risk: a handler that mutates
  non-document state without a revision bump would skip a repaint (verify with menu hover + slider drag).
- `app/window_backdrop.rs` - `ConfigureKey(x,y,w,h,above)` + `configure_requires_refresh`.
- `app/live_backdrop.rs` - `damage_relevant` via XDamageNotifyFields, 8-byte hash, `frames_behind` reuse. Not done:
  XGetImage readback skip (unsafe); drawable == frame assumption is safe if wrong.
- `backdrop/canvas.rs` - `CropScratch` + `crop_into_with`.
- `backdrop/desktop.rs` - `DesktopLayer` scratch + `crop_into`.
- `app/surface_backdrop.rs` - `node_mask` thread-local cache (one entry).
- `render.rs` - Desktop-role gate on the tile plan + regression test.

### flamewm-wm-x11

- `switcher.rs` - fullscreen keyboard-grab clients stacked BELOW via a sibling frame (matches `stack_layer.rs:113`).
- `switcher_thumb_x11.rs` - `capture_redirected_scaled` (XRender composite into a thumb-sized pixmap, GetImage dst
  only), `scale_matrix` + ignored Xvfb test; `Cargo.toml` x11rb gains the `render` feature. Follow-up: cache the
  per-capture version/format/geometry queries.
- `wm/pointer.rs` + `event_loop.rs` - `tick_edge_drag(cached, drained_events)` reuses the turn's QueryPointer sample
  only on the same pending edge with zero drained events; call sites :119/:137; `drain_pumped_events` returns a count.
  Risk: with corners/shake off and no grab the reused sample may be stale by the hook duration (runtime check).
- `zoom_transform.rs` - identity early-out (`needs_apply`), `LAST` cleared on that path, 5 tests.

### flamewm-platform

- `shortcuts.rs` - `ACTION_WINDOW_TRUE_FULLSCREEN` is deliberately not a registry default (X11 passively grabs
  every registry chord and would eat games' Alt+Enter).

### flamewm-applications

- `launch_feedback.rs` - static pinned dot (no animation timer), GameMode gating, generic icon fallback,
  tombstones `BTreeMap` 60 s / 1024 cap, tests. Risks: an icon raster of None keeps dots until expiry;
  `Sequences::accept` ring can re-admit an evicted id.
- `app_catalog.rs` - `AtomicU64` revision + `revision_refetch_needed` (weak monotonic test).

### flamewm-integrations-linux

- `audio_helper.rs` - `backoff_delay` 1,2,4,8,16,30 s; only an Available snapshot resets failures (+ test).
  UNVERIFIED: the helper may send no Available snapshot on connect failure (confirm in audio-helper main.rs).

### flamewm-audio-helper

- `session.rs` - `set_volume`/`set_mute` Ok arms publish `backend.snapshot()` via reconcile, tests updated. No
  dedupe (duplicates are identical publishes).

### flamewm-finder

- `lib.rs`, `state.rs` - `accept_settings`, defaults for first paint + settings worker. No live subscription, so no
  late-snapshot guard yet; add one when live settings are wired.

### flamewm-imageviewer

- `live_settings_seen` + `startup_settings_apply` (+ test). Check the `Cell` capture in the Fn/FnMut wake closure.

### flamewm-explorer

- `main.rs` - `_ => false` arm (E0004) and the `Rc<Cell<bool>>` live-settings guard (+ tests).

### flamewm-screenshot

- `capture.rs` - X11 frame recycle 3-buffer pool; `record.rs` returns frames. Byte equality unverified.
- `wayland.rs` - contiguous-row batching at :505 (+ pure tests ~839). Byte equivalence unverified.
- `screencast.rs`, `stream.rs`, `session.rs`, `portal.rs` - explicit member dispatch, `select_opts` output +
  restore-token presence, per-stream `queue_budget = min(2*w*h*4, 64 MiB)`, `FrameRing` buffer pool + `RingStats`,
  `SelectOpts.output`. No consent UI, no PipeWire stream owner, no restore-token issuance; fail-closed by design.

### flamewm-window-core

- `lib.rs` - top snap across the panel band (work-area maximize).

### flamewm-image-core

- `decode_cache.rs` - hardening; in-flight coalescing was skipped.

### flamewm-pipewire

- `frame.rs` - remove the per-frame copy. The crate is codec-only; there is no stream owner.

### flamewm-frame-source

- `book.rs` - double release. BLOCKED: needs the caller change in `screencopy.rs:197-247` (lease tokens).

### Crates with no V14-V16 queue-named edit site

- `flamewm-ui-x11`, `flamewm-ui-document`, `flamewm-render-core`, `flamewm-lock` - no edit site is named in the
  V14-V16 queue docs. They stay in the check/test set because they are part of the return set; inspect the
  working-tree diff for each before building and report any unlisted change.

## 3. Known risks to check first

Check these four before trusting any green build:

1. **Document rebuild must clear the hidden-write flags** (V15-002). Flags: `rename_hidden_written` and
   `drag_ghost_hidden_written` (`flamewm-desktop/src/state.rs:184,186`), initialised in `main.rs:293-294` and
   `widgets/paint_test.rs:88-89`, set in `rename.rs:74-80` and `drag.rs:33,91-94`, predicate
   `refresh.rs:663`. Verify every document rebuild/refresh path clears them; the writer only checked construction.
   If a rebuild keeps a stale `true`, the hidden rename/ghost write is skipped forever.
2. **rustfmt indentation in `scene.rs` `then_some`** (V16-006). `flamewm-wm-wayland/src/scene.rs:489` and `:496`.
   Let `cargo fmt --all` fix it; do not hand-edit and do not run rustfmt on the file directly.
3. **`cursor_snapshot` gate** (V15-017). `flamewm-wm-wayland/src/drm/mod.rs:2358` (`clear_ok` continue) and
   `:2361` (`cursor_snapshot.replace(here)`). The snapshot must advance only when the plan can be applied; verify
   no path drops a pending move (the old bug was a lost move).
4. **`catch_up` flag** (V15-017/V15-018). `flamewm-wm-wayland/src/output_power.rs:130-146,218,278`; a failed
   catch-up must not re-light a client-off output. Test exists at `:904-915`. Also verify `scan_connectors` resets
   fullscreen before the LegacyRetryRequired early return (`drm/outputs.rs:349`).

## 4. Runtime A/B cadence capture matrix

Every run sets `FLAMEWM_CADENCE_DIAG=1`. Use the same clip, same app, same output and a fixed capture duration;
read the frames as well as the counters. Record the exit code and the counter dump for each row.

| Run | EARLY_CALLBACK | LEGACY_WAIT_CAP | ASYNC_FENCE | PACING | PREPAINT_CALLBACK |
| --- | --- | --- | --- | --- | --- |
| A0 baseline | - | - | - | - | - |
| A1 | `1` | - | - | - | - |
| A2 | - | `1` | - | - | - |
| A3 | `1` | `1` | - | - | - |
| A4 | - | - | `1` | - | - |
| A5 | - | - | - | `1` | - |
| A6 | - | - | `1` | `1` | - |
| A7 | - | - | - | - | `1` |

Env names verified in source: `FLAMEWM_CADENCE_DIAG`, `FLAMEWM_EARLY_CALLBACK`, `FLAMEWM_LEGACY_WAIT_CAP`,
`FLAMEWM_ASYNC_FENCE`, `FLAMEWM_PACING`, `FLAMEWM_PREPAINT_CALLBACK`. Add combinations only if the flag owners
confirm they are independent; do not invent hybrid rows.

Compare counters:

- C1: vblank-seq delta queue -> present, bins 1/2/3+.
- C2: (render + wait)/P per Draw.
- C3: callback send phase since vblank + suppressed-by-throttle count.
- C4: commit-redraw phase + queued flag.
- C5: per-vblank Draw/Deferred/CallbackOnly/Idle counts.

Discriminator: C2 > P on 2-vblank frames confirms the callback-after-blocking-paint + sync-wait cause; C2 < P with
2-vblank gaps means check C3; sub-ms callbacks with 2-vblank gaps means check C5 Deferred.

Before flipping any default, run the flag-off default path against the 0.2.44 baseline and log the decision
(keep off, or make default) in PRECEDENTS and VERIFY-REAL-REGRESSIONS.

## 5. Push then package

1. All commands in section 1 are green with real exit codes, and the section 3 risks are checked.
2. The orchestrator commits (workers never commit in the shared checkout).
3. `git push` on the verified branch. The pre-push hook runs `cargo fmt --all -- --check` and the architecture
   guard; never use `--no-verify`. Under the permanent no-python rule the hook's python step needs a user decision first.
4. Version bump: edit the workspace version in `Cargo.toml`; reconcile the CHANGELOG `0.2.35-unreleased` entry
   first. Do not run `scripts/version` by hand (it calls python3).
5. Package (after the python dependency in `scripts/version` is resolved or explicitly excepted):
   - release: `./scripts/build-deb` (pinned baseline container from `packaging/target-baseline.toml`; needs
     docker or podman when the host glibc is newer than the baseline; `--native` is not releaseable).
   - development: `FLAMEWM_PACKAGE_PROFILE=fast ./scripts/package` (writes `.target/dev-dist`, `~dev` version).
6. `./scripts/dist-checksums` to write `SHA256SUMS` into `.target/dist`.
7. Verify: `(cd .target/dist && sha256sum -c SHA256SUMS)`.
8. Copy the `.deb` and `SHA256SUMS` to `/run/media/linsaftw/KINGSTON/` and record the sha256 in the handoff.
9. Optional `./scripts/release-gate` (runs `scripts/check`, package assembly and the checksum proof) - blocked
   as written by the python calls in `scripts/check` and `scripts/version`.
