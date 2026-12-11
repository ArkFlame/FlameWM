# FlameWM V0.0.14 (V14) HANDOFF: resumable state

Snapshot 2026-12-10. Source of truth: docs/fusion/V14-QUEUE.md (append-only, 128 `##` sections). This file supersedes the earlier HANDOFF where they conflict. Everything below is UNBUILT unless stated.

## 1. Ban status and rules

- USER BAN (in force): no cargo build/check/test/clippy/rustc, no packaging, no version bump, no release, no build-starting push, no live or nested compositor session until the user explicitly lifts it.
- No git writes while the ban holds. Working tree only; ~20+ files modified, uncommitted (git status at session start).
- Label all new code UNBUILT. Do not bypass hooks.
- Agents: native Claude only in V14 (no OpenCode/MCP) per the V14 prompt.
- Baseline to protect: 0.2.44 (user-confirmed fix for ~4 s desktop stalls: async fence + pacing hold opt-in). 0.2.45 (orphan-retry + wait double-count) and HEAD e7312b16d (0.2.46) are built but unverified on hardware. Do not trust `.target/dist/flamewm_0.2.46_amd64.deb` (packaging was stopped by the ban).
- Known inconsistency to resolve on first build: CHANGELOG entry says `0.2.35-unreleased` while the workspace is on the 0.0.14 / 0.2.46 line. Reconcile before any version bump.

## 2. UNBUILT source inventory by area

Each entry: files, then opt-in flag (default state in brackets).

**Cadence (G1/G2, wait cap, diag)**
- `flamewm-wm-wayland/src/drm/sync.rs`, `drm/mod.rs` (on_vblank, render budget), `events.rs` (send_frame_callbacks_with / _at_vblank), `cadence_diag.rs` (on_failed, retire_in_flight).
- Flags: `FLAMEWM_EARLY_CALLBACK=1` [off]; `FLAMEWM_LEGACY_WAIT_CAP=1` [off]; `FLAMEWM_CADENCE_DIAG=1` [off]. Flag-off path is intended to be byte-identical to 0.2.44.
- Fence-same-frame submit (`drm/sync.rs` held_frame_action, `drm/mod.rs` on_render_fence/submit_held_frame): opt-in ASYNC_FENCE/PACING, default legacy.

**Capture + Jedi/CS focus-leak chain (input)**
- `state/mod.rs`, `capture.rs` (capture_owner_transition, release_unfocused_capture_owner, drop_hidden_cursor_if_not_allowed, resync stamp), `pointer.rs` (CAPTURE_OWNER_GENERATION, cursor_reset_on_owner_change), `focus.rs` (set_focus release path), `handlers.rs`, `xwayland.rs` (forget_x11).
- `drm/events.rs` drop_capture_for_pause on Pause, refresh_capture + apply_pointer_capture on Resume/Activate.
- `session_lock.rs` lock() calls capture_owner_transition.
- Kill switch: `FLAMEWM_POINTER_CAPTURE_CLAMP=0` (does not cover owner transition, by design).

**Alt+Enter toggle, Left intent, swallowed keys**
- `flamewm-wm-wayland/src/input/keyboard.rs` (alt_return_route / AltReturnRoute incl. Registry arm, borderless fact, forget_swallowed_keys re-insert), `input/shortcuts.rs` (toggle_true_fullscreen), `flamewm-platform/src/shortcuts.rs` (ACTION_WINDOW_TRUE_FULLSCREEN, not a registry default).
- `xwayland_fullscreen.rs` (Intent::Left, remembered_size), `xwayland.rs` (fullscreen_request, note_fullscreen).
- Fullscreen-request record: `model.rs` Managed.fullscreen_requested, `handlers.rs` set_fullscreen_requested.
- Open: shortcuts_inhibited is live but the Wayland shortcuts-inhibit path is only as good as its tests; X11 has no inhibitor (games are not blocked).

**Fullscreen contract (reset on output removal, detach)**
- `model.rs` detached_borderless / detach_fullscreen_borderless (cleared on snap/maximize/toggle); `input/buttons.rs` and `pointer.rs` grab_detach_due (4 px motion threshold); `state/redraw.rs` FastPathFacts.fullscreen_exact (default-on fast-path precondition).
- `outputs.rs` drop_outputs (timer cancels) + reset_fullscreen_on_gone_outputs(state, live_names); callers `resume.rs` rebuild() and `drm/events.rs` on_primary_lost(&[]). PauseKind::Gone intentionally does not reset.

**Lock launcher / relaunch / sleep inhibitor hold**
- `flamewm-wm-wayland/src/session_lock.rs` (LockPolicy, lock_launch_plan, spawn_lock_client_tracked, relaunch_allowed 3 per 60 s, COMPOSITOR_LOCK_LAUNCHER=false).
- `drm/init.rs` (track_lock_spawn, poll_lock_relaunch 250 ms timer, sleep inhibitor held until lock surface or 2 s, lock_spawn_pending suppression 5 s, SleepLockConfig/sleep_lock_policy).
- `logind/system.rs` SessionLockEvent / subscribe_session_lock; `logind.rs` queue + take_session_lock_events.
- Flags: `FLAMEWM_LOCK_ON_LOGIND` (parsed by parse_lock_on_sleep) and `FLAMEWM_LOCK_ON_SLEEP` both appear in the queue; default off. Confirm which one is live. Never locks without a lock client.

**Marquee probe thread + tile damage (default OFF)**
- `flamewm-desktop/src/rubber.rs` (ensure_capable, marquee-probe worker, mpsc, backoff 1,2,4,8,16,30 s, symmetric-diff sync_selection_visuals, non-latching undecided probe). Test seam hold_probes/release_held.
- `flamewm-render-x11/src/app/damage_plan.rs` (plan_tile_damage, changed_tile_strips, tile_damage_enabled), `app/render.rs` (tile_damage_strips at ~373-382). Flag: `FLAMEWM_RENDER_TILE_DAMAGE=1` [off].
- `FLAMEWM_MARQUEE_OVERLAY` (marquee.rs): default ON for Wayland, `=0|false` disables; X11 WM never advertises it.
- Scoped pixel paint: `FLAMEWM_SCOPED_PIXEL_PAINT=1` [off]; redraw.rs scene_paint_plan.
- Gate still unconfirmed: Full comes from exact_area*2 > output_area (damage_plan.rs ~915). Confirm with `FLAMEWM_DEBUG_PLAN=1` after first build.

**Multi-GPU select flag + GS-3 wiring**
- `flamewm-wm-wayland/src/drm/gpu_select.rs` (PlanReason::DiscreteOverIntegrated, SelectionInput.prefer_discrete, cpu_upload_cost_line log_once), `drm/device.rs` (gpu_facts(caps, prefer_discrete), sysfs parse_igpu_hint, PlanError logged once), `gpu_failure.rs` (new), `drm/mod.rs` (Drm.render_decision, cross_failure_streaks, note_cross_copy_failures), `drm/outputs.rs` streak reset under cfg multi-gpu, `drm/commit_errno.rs` IN_FENCE disable transition log.
- Flags: `FLAMEWM_GPU_PREFER_DISCRETE=1` [off, flag-off keeps the 0.2.44 panel-proxy tie-break]. GS-3 DmaBufCopy recovery is always wired under the multi-gpu feature (verify).
- Not done: GS-2 per-card modifier probe; IN_FENCE re-arm (sticky blocking wait remains).

**Desktop widgets (samples-only + O(1) key) and dock revision**
- `flamewm-desktop/src/widgets/render.rs` (samples-only branch, key_is_current), `widgets/samples.rs` (commit() bumps generation, count_cpus once), `widgets/mod.rs` (SampleKey(u64)), `widgets/tests.rs`.
- Proof obligation on first build: samples-only output equals full path for sample slots. Grep `memory_text_eq|rates_match` for stale users.
- `flamewm-applications/src/app_catalog.rs` (AtomicU64 revision, revision_refetch_needed); `flamewm-shell/src/app/dock.rs` (dock_idle compares catalog_revision, pointer_state_changed early-out, catalog_source via Arc); `flamewm-shell/src/dock.rs` (icon_node_id table, MAX_SLOTS=24).
- Dock slide backdrop reuse: `FLAMEWM_DOCK_SLIDE_BACKDROP_REUSE=1` [off]. Slides are off by default (SLIDE_ENABLED=false).
- Usage probe cache: `flamewm-shell/src/app/usage.rs` (mtime key, 600 s backstop, env var in ProbeKey).

**X11 backdrop damage filter + crop reuse**
- `flamewm-render-x11/src/backdrop/live_backdrop.rs` (damage_relevant skip, XDamageNotifyFields, hash 8-byte words, frames_behind reuse), `backdrop/canvas.rs` (CropScratch, crop_into_with), `backdrop/desktop.rs` (DesktopLayer scratch), `app/surface_backdrop.rs` (node_mask cache, one entry).
- Caller `backdrop_shape.rs:131` still allocates via crop. LiveFrame contract still returns Vec by value. XGetImage readback skip on empty damage: NOT done (unsafe).

**Switcher card output**
- `flamewm-wm-wayland/src/control/switcher.rs` (card_bound_for_focus via output_layout::output_for_rect, switcher_card_bound), `drm/scanout_overlay_veto.rs` (switcher_card_overlaps + tests), `drm/mod.rs` scanout_candidate.
- Open: card on its own hardware plane is needed for a real single-output gain. X11 XGetImage->XRender thumb scaling in `flamewm-wm-x11` (switcher_thumb_x11.rs capture_redirected_scaled, x11rb "render" feature).

**Other UNBUILT pieces (not in the 10 areas, but in the queue)**
- Cursor: `drm/cursor_plane.rs` (verdict_for_image, plane_move_opt_in), `drm/mod.rs` cursor-only plan site, `third_party/smithay/.../compositor/mod.rs` move_cursor_plane. Flag: `FLAMEWM_CURSOR_PLANE_MOVE=1` [off]. Vendored smithay is edited (record in CHANGELOG/ledger).
- Screencopy: per-output veto + `render/mod.rs` serve_screencopy_frame (overlay_cursor=false is a behaviour change), ready timestamp Clock<Monotonic>.
- Screencast hardening: `flamewm-screenshot/src/screencast*`, `flamewm-pipewire`, queue budget min(2*w*h*4, 64 MiB). No PipeWire stream owner, no consent UI (CONSENT_SOURCE_AVAILABLE=false).
- Audio: `flamewm-integrations-linux/src/audio_helper.rs` backoff; `flamewm-audio-helper/src/session.rs` publish after set_volume/mute.
- Launch badge: `flamewm-applications/src/launch_feedback.rs` (static pinned dot, tombstones 60 s / 1024 cap), `flamewm-shell/src/startup.rs` call site.
- Hover/apps: `flamewm-render-x11/src/app/event_loop.rs` (ConfigureKey refresh, hover_dispatch_needed), `window_backdrop.rs`.
- Settings off UI thread: `flamewm-finder`, `flamewm-imageviewer` (live_settings_seen), `flamewm-explorer` (Rc<Cell<bool>>).

## 3. First-build checklist (only after the ban is lifted)

Run in order, one command chain per step. Confirm each crate name and feature name in its Cargo.toml first.

1. `cargo fmt --all -- --check`, then `cargo fmt --all` if it fails (rustfmt widths known: session_lock.rs, switcher.rs ~414, long comments in several files).
2. `cargo test -p flamewm-wm-wayland` and `cargo test -p flamewm-wm-wayland --features drm` and `cargo test -p flamewm-wm-wayland --features drm,multi-gpu`.
3. `cargo test -p flamewm-shell`, `-p flamewm-desktop`, `-p flamewm-render-x11`, `-p flamewm-wm-x11`, `-p flamewm-platform`, `-p flamewm-applications`, `-p flamewm-integrations-linux`, `-p flamewm-audio-helper`, `-p flamewm-finder`, `-p flamewm-imageviewer`, `-p flamewm-explorer`, `-p flamewm-screenshot`, `-p flamewm-pipewire`.
4. `cargo clippy -p <each touched crate> -- -D warnings` (plus the drm and multi-gpu feature variants of wm-wayland). Known clippy items: redraw.rs ~853 and ~1072 `map_or(true, ..)` (use is_none_or); drm/mod.rs ~399 already is_none_or (needs Rust >= 1.82).
5. Record real exit codes. No check counts without an exit code.
6. Hardware A/B cadence matrix (FLAMEWM_CADENCE_DIAG=1 in every run), on the same clip and same app:
   - baseline (no flags)
   - FLAMEWM_EARLY_CALLBACK=1
   - FLAMEWM_LEGACY_WAIT_CAP=1
   - both
   Compare counters C1 (vblank-seq delta queue->present, bins 1/2/3+), C2 ((render+wait)/P), C3 (callback phase and throttle suppression), C4 (commit-redraw phase), C5 (per-vblank Draw/Deferred/CallbackOnly/Idle). Discriminator: C2 > P on 2-vblank frames confirms the cause; C2 < P with 2-vblank gaps means check C3; sub-ms callbacks with 2-vblank gaps means check C5 Deferred.
   Read the frames yourself as well as the counters (image review rules).
7. Flag-off regression: run the default path against the 0.2.44 baseline before any default flip.
8. Per-flag decisions after A/B: keep off, or make default. Log in PRECEDENTS and VERIFY-REAL-REGRESSIONS.

## 4. Open items and next units

Known compile risks (from queue; check at first build):
- drm/events: `DrmEventTime::Monotonic(Duration)`; `&mut`->`&` coercions; `WindowId: Clone`.
- redraw/focus: `keyboard_on` closure and filter borrows (keyboard.rs, focus.rs); `Cell` capture in Fn/FnMut wake closure (imageviewer, explorer).
- init.rs: timer closure borrow of `state.lock_surface()`; `LockCommand` Clone/handle signatures (grep-only checked).
- rubber.rs: `let _ = spawned;` in spawn_probe; `cfg(not(test))` placement of probe_capability; BTreeSet via `super::*` in tests.
- capture.rs: visibility of take_timer (state/mod.rs ~395) and relative_motion (~746); `let _ = ...take()`.
- drm/mod.rs: `scene` shadowed or moved before ~2448 (serve_screencopy_frame); until_flip computed under both flags (~2927).
- keyboard.rs: fallback_tests import of clear_stale_swallow; `is_none_or` needs Rust >= 1.82; smithay ModifiersState field names; generic `I` in counts_as_activity_event.
- gpu_select/device: production SelectionInput literals (plan ~391, recover ~431) and test literals.
- explorer main.rs: `_ => false` arm (E0004 fixed; verify). switcher_thumb_provider.rs: test helper `request` return type.
- screencast/stream.rs: long line in FrameRing::with_defaults; Rect field types in scene/marquee code.
- Smithay vendored edit: move_cursor_plane (compositor/mod.rs ~2548): damage clips dropped, element_states geometry unverified, commit uses ALLOW_MODESET (may block).

Open correctness items (behavioural, from queue):
- Lock: locker that dies is relaunched 3/60 s; never unlocks. Lock-before-suspend hold is at 2 s cap. Lock never acts without a lock client.
- Pointer: resume re-applies capture (a7da059e). Idle pointer re-locks on motion only if the resume path did not already re-apply.
- Dock: slide backdrop mid-slide uses the shown-rect snapshot (opt-in).
- Marquee: first BUS send on the UI thread still connects lazily if no client cached.
- Screencopy: wlr field order assumed; Monotonic clock domain not checked vs wlr XML.
- Switcher: shell snapshot focus vs WM focus lag can leave the card unvetoed on another output (gap 1, 2, 3 in acdc7992).
- Activity: DeviceAdded/Removed, TouchFrame, switch events no longer count as wake activity (confirm hotplug-wake intent).
- Audio helper: no Available snapshot on connect failure (confirm in audio-helper main.rs).

Next units (in priority order, all static until the ban lifts):
1. Wire the card-rect publish or own hardware plane for the switcher (NEXT UNIT per queue).
2. Fix the cadence flag-on A/B counters (C1-C5) env-gated; needs build.
3. FLAMEWM_RENDER_TILE_DAMAGE: confirm the live Full gate with FLAMEWM_DEBUG_PLAN=1, then flip default only after measurement.
4. GS-2 per-card modifier probe; GS-1 real iGPU bit (sysfs) validation; PlanReason tests.
5. Screencast U1-U3, U8 (member match done; per-stream cap; FrameRing pool done; SelectOpts.output done); restore_token issuance; PipeWire stream owner; consent UI.
6. Hover position flag (per-owner position-sensitivity) to cut per-motion dispatch.
7. Dock blur/backdrop: compose once at target or skip during motion; dock_backdrop reuse-before-build.
8. Desktop: scoped recapture region; sync_rename_editor / sync_drag_ghost hidden-write flag (low share).
9. Logind: lock-on-sleep config key; verify DPMS wake for pointer/touch.
10. Multi-GPU: `Failure::DmaBufCopy` site located (`render_to_dmabuf|copy_framebuffer|blit`); copy-path bytes/frame log.

## 5. User-facing deliverable state

- The 0.2.45 .deb copied to `/run/media/linsaftw/KINGSTON/` (built 20:50, never verified on hardware) contains NO V14 source. Do not present it as a V14 build.
- No V14 .deb exists. A V14 package needs: the ban lifted, the first-build checklist green with real exits, the cadence A/B read on hardware, then version bump, package, sha256 copy to KINGSTON.
- User-visible asks in V14 (per queue): 60 FPS game cadence (CS / Zsh3D / Jedi), marquee CPU, Jedi capture after Alt+Tab Desktop, fullscreen contract (Meta-drag detach, Alt+Enter true fullscreen, no yellow gaps), top snap = work-area maximize, static launch badge. Status: all UNBUILT.
