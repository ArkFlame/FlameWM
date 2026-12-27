# Overnight performance ledger

Base: `fc67eceb2` (0.2.78). Nothing below is built or tested.

## Wave 1: read-only scouts (running)
S01 compositor idle, S02 DRM frame path, S03 render elements, S04 blur, S05 input, S06 XWayland/handlers,
S07 X11 damage, S08 caches, S09 style/layout, S10 panel/dock, S11 start menu, S12 desktop, S13 explorer,
S14 terminal, S15 reactor/D-Bus, S16 integrations, S17 audio, S18 X11 WM, S19 startup/settings, S20 size.

No edits until the 0.2.78 build has finished.

## Units

- U01 queued (S02): cache relocated scene elements per output in drm/mod.rs ~4762-4815; cursor stays outside the cache. Risk medium (stale offset).
- U02 queued (S20): winit nested backend behind a non-default feature (wm-wayland Cargo.toml, main.rs, colour_pass.rs, virtual_output.rs, scripts). Risk medium.
- U03 queued (S20): drop or raise MALLOC_MMAP_THRESHOLD_ in flamewm-session session_env.rs. Risk low-medium.
- U04 queued (S09): one-pass effective visibility for paint/layout (model/document.rs, paint.rs, layout.rs). Risk low.
- U05 queued (S09): reuse row-flex items buffer in layout/engine.rs:192. Risk low.
- U06 queued (S17): do not load the equalizer filter when the curve is flat (graph.rs, audio-helper equalizer.rs). Risk medium (streams move when crossing flat).
- U07 queued (S17): replace 1s owner exit poll with stdout EOF wake (equalizer owner.rs, audio-helper equalizer.rs, main.rs). Risk low-medium.
- U08 queued (S17): compute filter params on settings reload; compare snapshots before encoding (audio-helper). Risk low.
- U09 queued (S06): batch XWayland restack with update_stacking_order_downwards, plus hidden filter (xwayland.rs). High value, risk medium.
- U10 queued (S06): cheap XWayland check on managed commit (state/redraw.rs ~1682). Risk low.
- U11 queued (S05): compute window placement/fit once per motion and use output_name_ref (xwayland.rs, input/pointer.rs, scene.rs). Risk low. Same files as U09: run after it.
- U12 queued (S14): terminal title probe only on real change/key, cache pgrp+cwd (main.rs, app/window_title.rs, session.rs). Risk low-medium.
- U13 queued (S14): read straight into the batch, drop FIONREAD (terminal session.rs). Same file as U12.
- U14 queued (S10): inotify watch for app dirs instead of 5s dock stat sweep (flamewm-applications app_catalog.rs, shell dock.rs, timers.rs). Risk medium.
- U15 queued (S10): drop duplicate dock_catalog copy (shell app.rs, dock.rs). After U14.
- U16 queued (S15): StatusCell::fullscreen_active instead of two status clones (flamewm-api resource_status.rs, control-dbus lib.rs). Risk low.
- U17 queued (S15): owned signal emits in wm-x11 runtime; superseded.insert in control-core mutations.rs. Risk low.
- U18 queued (S01): merge stall_watch tick into the watchdog thread (stall_watch.rs, watchdog.rs, main.rs). Risk low-medium, keep strike timing.
- U19 queued (S01): backdrop readback waits on the fence fd instead of 8ms polling (render/backdrop.rs, dock_backdrop.rs). Risk medium.
- U20 queued (S04): backdrop damage age 1 when texture and tracker are in step (render/backdrop.rs). Risk medium (stale pixels). Same file as U19: run after.
- U21 queued (S04): per-site dock tracker/scratch (dock_backdrop.rs, titlebar.rs); reuse blur buffer (image-core blur.rs); gate unused GPU blur (render/mod.rs, render/blur).
- U22 queued (S13): freedesktop thumbnail cache; fewer row clones in explorer workers; intern atoms once; prewarm fontconfig. RE-VERIFY: scout read the stale main checkout.
- U23 queued (S16): defer brightness persist off the compositor thread (wm-wayland output_brightness.rs, integrations output_brightness_store.rs). Risk low.
- U24 queued (S16): tray refresh uses Properties.Get without icon pixmaps (tray watcher.rs). Risk medium.
- U25 queued (S18): wm-x11 shadow QueryTree only on stacking change; cached damage version; batch expose paints. Risk low-medium.
- U26 queued (S08): load_substitutions false (glyphs.rs, wm-wayland font.rs); cap Xft colour cache; smaller wallpaper memo (image-core decode_cache.rs). Risk low.
- U27 queued (S12): desktop incremental rescan (high risk); O(1) item_count, nth lookup (refresh.rs, slots.rs; low risk).
- U28 queued (S11): app-catalog revalidate window on open (with U14 watcher); canonicalize only symlinks in icon walk.rs. Risk low.
- U29 queued (S07): skip region clear when first command covers it (paint_region.rs, paint_full.rs). Risk low-medium.
- U30 queued (S03): titlebar resize buffer bucketing (titlebar.rs, risk medium); region occlusion and launch-badge early return (render/mod.rs, low-medium).
- U31 queued (S19): font scan only on Fonts page (settings app_impl_1.rs); no sleep forks in flamewm-session-wrapper; skip duplicate systemd probe. Risk low.
- U32 queued (S28): wallpaper pixels held twice (wallpaper_loader.rs memo_pixels, decode_cache.rs composed_memo). Risk low-medium.
- Parked (S28): GPU helper EGL vendor pin and shared helper (hybrid-GPU risk, needs on-device measurement).
- M01 queued (compile time): split wm-wayland drm/render/xwayland crate; slim render-core edge; shell projection crate (check dock.rs duplication first).
- U33 queued (S25): publish generation on None, compare-before-clone output brightness, cached count path (control/publish.rs, service.rs). Risk very low.
- U34 queued (S21): batch log_cap writes (flamewm-api log_cap.rs); single stat per debug line (flamewm-debug). Risk low.
- U35 queued (S23): lock screensaver frame_shared (flamewm-lock wayland.rs, wayland_preview.rs); trim image-viewer caches when obscured; drop screenshot capture before clipboard spawn. Risk low-medium.
- B01 queued HIGH (125% blur follow-up): shell panel placement uses stale device_scale (runtime.rs PanelPlacementContext, runtime/panels.rs, start_status.rs); managed X11 windows not re-configured on XWayland scale change (xwayland.rs sync_xwayland_client_scale). Medium confidence, unverified live.
- B13 queued: screencast idle expiry drops a live static share (screencast.rs:296, session.rs:384); muted replaced toast never signals closed; portal_file_chooser.rs:498 response matching hardening.
- B14 queued HIGH (settings loss): transient read error quarantines valid settings (flamewm-api safe_config.rs:106, platform settings/load.rs:113); orphan temp files never swept.
- B11 queued: large XDND drops silently fail (no INCR, render-x11 app/xdnd.rs:617,1095); copied files/images lost when owner exits (clipboard keeper.rs:297); large copy/paste failures silent. Feature gap: XWayland<->Wayland DnD.
- V03 queued: explorer icons ignore chosen theme (appicon.rs:17); taskbar accent starts grey (panel.rs:150); System mode forces light GTK3 (xsettings lib.rs:83-147); accent guard checks stale literal (tools/accent_default_guard.py:8).
- M02 queued: move inline tests out of damage_plan.rs, backdrop.rs, pointer.rs first (retarget include_str guards); splits do not change release build time.
- B04 queued HIGH: maximized window stays "maximized" after resize (wm-wayland buttons.rs:305, handlers.rs:1311); drag out of maximize jumps a titlebar height (input/snap.rs:39); tiling ignores min size; XWayland resize increments ignored; IPC move-to-monitor frame/client mixup.
- U42 queued (R01): duplicate synchronous priority reset on launch (state/process.rs:280); cache device scale instead of round trip per popup show; shared app catalog for settings actions. Parked: warm Settings/assistant processes.
- B12 queued: key repeat delay 200ms vs KDE 600 (wm-wayland state/mod.rs:996,1000; visible change); sticky latch survives VT switch (drm/events.rs:353); media-key cache not cleared on layout change.
- B08 queued CRITICAL (data loss): archiver --create overwrites existing archive (writer.rs:235); desktop cross-device move can lose concurrent writes (desktop-core paste.rs:312-350); move leftover unnamed; cut+paste same folder renames; copy drops mtime/xattrs; trash fails without NOREPLACE.
- V02 queued (merge with V01): drop hard-coded hinting/rgba from Xft patterns (backend_measure.rs:200, fallback.rs:139); merge not replace RESOURCE_MANAGER (xwayland.rs:643-657); XSETTINGS from user font prefs (flamewm-wm main.rs).
- C01 queued: UI for colour filter, zoom, hot corners, edge snap (backends already exist).
- B10 queued: lock refuses when PAM file missing (install.sh non-root lockout); mimeapps alternative shadows KDE defaults; logout marker location (scripts/flamewm-session-wrapper:93); installer falls back to main.
- B07 queued (low): terminal CNL/CPL ignore scroll margins (screen.rs:1261); cursor hidden in alt screen after scrollback (view.rs:134).
- U41 queued (S31, extends U25): shadow restack only when dirty (wm/shadow.rs:670, event_loop.rs:203); zero-fill snapshot outside ring (frame/shadow.rs). Risk low-medium.
- U40 queued (S33): revision gate for Wayland network/power drains (control/media.rs); move snapshot instead of clone (shell runtime/state.rs); media popup reprojects only on media change. Risk low. Parked: per-domain signals (wire change).
- D01 queued: remove 6 zero-reference functions; take unwired gpu-backend/pipewire crates out of default build (compile time; do not delete); stale allow(dead_code) needs compiler.
- B09 queued: network error lost in batch (quick_controls/host/run.rs:303); false volume OSD after PulseAudio reconnect (taskbar/status/audio.rs:431); bluetooth toggle silent when rfkill blocked; failed volume/brightness actions give no feedback.
- B06 queued HIGH: primary unplug keeps removed monitor size for anchor (drm/outputs.rs:1637, state/outputs.rs:50-76); resume.rs black screen confirmed by second scout.
- B03 queued HIGH: audio_helper.rs lock held across pipe write + unbounded waits (compositor freeze); shell startup.rs:642-718 tray/notifications/polkit/bluetooth never reconnect after D-Bus error; supervision.rs:393-395 stuck child ends session; audio-helper inotify watcher dies silently.
- U39 queued (S30): pidfd waits instead of sleep polls (assistant-core, screenshot record.rs); rustix kill instead of /usr/bin/kill; needs cargo check.
- U38 queued (S27): compute dock rect only during slide, no ids Vec (render-x11 surface_controller/present.rs, very low); register X fd once (surface_controller.rs:444-465). Parked: GL presentation path, idle GL helper release.
- U37 queued (S26): release popup backbuffers on hide (render-x11 app/events/window.rs + recreate on show; verify ghosting); stop idle quick-controls helper after 60s. Risk medium.
- B02 queued CRITICAL (black screen): drm/resume.rs:269-276 rebuild retry gives up after 6 failures (keep retrying like events.rs:478-492); resume.rs:295-299 and events.rs:506-510 retry timer insert failure silently drops chain.
- S24: confirms U19 (fence fd wait). Parked: default hardware cursor plane move (needs on-device test). Async switcher thumbnail readback: fold into U21.
- V01 queued HIGH (125%): XCURSOR_SIZE and named cursor not scaled (process.rs, cursor.rs, api settings.rs); Xft antialias/hint/rgba and XSETTINGS Xft/DPI not published (xwayland.rs ~626-660, xsettings). Merge with V02 when it reports.
- V04 queued: window open/close animation via state/spring.rs; window shadows. Med.
- U36 queued (S29, merges U31/U34): fork-free startup waits in both session wrappers; desktop-services readiness file instead of xprop polling; start polkit/notifier without waiting for dex. Risk low-medium.
- Parked (S16): in-process DDC writes; needs on-device testing, not landed blind.

## Lessons

- Always start with `cd <eqlive path> && pwd`; never fall back to another checkout (the main one is 1267 commits stale). Stop and report if eqlive is missing.

- Implementation wave 1 started: B02 B06 B08 B14 B03 B01 V01 V02 B04 B11 B09 B13 B07 U34 U36 U04 U14 U33/U40.

## Wave 2 state (supersedes the "wave 1 started" line)

Running, implementation: I01 resume black screen, I02 anchor size, I03 archiver overwrite, I04 desktop move, I05 settings quarantine, I06 audio helper lock, I07 shell D-Bus reconnect, I08 session/watcher, I09 panel scale, I10 XWayland scale/restack, I11 cursor scale, I12 font prefs, I13 window management, I14 XDND INCR, I15 clipboard, I16 audio/net/bt UI, I17 screencast/notifications, I18 terminal, I19 log/layout allocs, I20 control publish.

Refill queue, in priority order (launch the first whose files are free):
1. Review R1 on the first 3 finished units (compile errors, callers, behaviour); then one reviewer per 3 units.
2. lock: refuse to lock when the PAM service file is missing; U35 frame_shared cost (crates/flamewm-lock).
3. session wrappers + install.sh: fork-free waits, U31/U36 (scripts/).
4. app catalog: U14 inotify instead of 5s sweep, U15, U28 (flamewm-applications, shell app/).
5. wallpaper double copy U32.
6. desktop incremental rescan and O(1) counts U27 (after I04).
7. render-x11 dock rect U38 and popup backbuffer release U37 (after I14).
8. explorer thumbnail cache, row clones, atoms U22; grey accent V03.
9. shadow restack dirty flag U41 (after I10, I13).
10. assistant-core and screenshot record pidfd waits U39 (after I17).
11. compile time: move large inline test modules out M02 (only files no one holds).
12. dead code removal D01, zero-reference functions, verified with rg.
13. window open/close animation and shadows V04 (needs care; visible change).
14. customization settings survey C01.
Scouts to feed the queue: greeter, settings app, XWayland selection bridge, portal backend, input method, startup time.

## Self-review of the run (lessons)
- Never list units as started before the launch call returned.
- Refill from a written queue; replacements must not own a file a running worker holds.
- Nothing compiles, so review is the gate: a unit is "landed, needs build" only after its diff is read.
- Snapshot (refs/overnight/HHMM) before reviewing each batch.

## Results
- I08 landed, needs build + review. Follow-up: WM-restart path (supervision.rs, stop_dependents) can still end the session.
- I01 landed, needs build + review. Follow-up: once rebuild/kept-fd retries are exhausted, the ERROR line and backend-failure record repeat every 2s; log once per outage and use a non-fallback status (drm/resume.rs, events.rs).
- Launched: I21 lock, I22 session wrappers.
- Landed, needs build: I02 I03 I05 I06 I07 I09 I10 I12 I15 I16 I17 I18 I20. R1 passed I08/I01/I02 (fixed repeat logging and EINTR).
- Follow-ups: screen-second-output 'unavailable' (I30); portal match-rule change to log in VERIFY-REAL-REGRESSIONS.md; X11 restack direction needs a runtime check (R2); shadow-mask greyscale needs a real frame check.
- Also landed, needs build: I04 I11 I13(callers: I34) I22 I24 I25 I26 I27 I31 I32 I33.
- Queued when owners free: session_teardown spawn_in_own_group_unreset (after I23); refuse to store client selections while locked (protocols/clipboard.rs, after I35); share one X connection for explorer open (after I30/I40).
- R2: X11 restack batching reverted (override-redirect windows would not restack); rest of its scope clean. Open: create-refusal surfacing in archiver GUI, DPI GetProperty round trip per scale sync, Xft frame check.
- Launched I55 Wayland text-input/input-method (new feature, highest compile risk).
- Queued (after I62 frees wm-x11): X11 lock shield — black override-redirect window while the session-locked property is set and no lock client is mapped.
- Queued: trim install.sh offline/rate-limit behaviour only on user decision.

## Open items from later waves (for the first build session)
- Lock shield (black cover when the lock client cannot run): wait for reliable lock-flag clearing + a build.
- Data-control device creation during lock needs a vendored smithay change (clipboard).
- Explorer/terminal 500 ms open: unsolved; use the x11.window.open / x11.first_paint / explorer.startup.* spans.
- Terminal clipboard opens a second X connection before first paint.
- Root X event mask, finder search thread: in progress.
- File move fallback on filesystems without no-replace rename: in progress.
- Decisions for the owner: install.sh offline behaviour; start menu ranking kind-first vs field-first.

## Idle wakeups pass (no build, no run; estimates from reading code)
- W01 landed, needs build + test: `flamewm-wm-wayland/src/stall_watch.rs`. The stall reporter thread slept 1 s forever (60 wakes/min, each reading `/proc/<tid>/syscall` while the loop sat in poll). It now sleeps 3 s after an Idle or Suspended sample (20 wakes/min idle). Busy cadence unchanged. Pure `sample_period_after` plus 2 tests. Cost: a stall that starts right after idle is reported one gap later (at most about 6 s, not 3 s). Estimate: -40 wakes/min and -40 `/proc` reads/min when idle. `rustfmt --check --edition 2024` passes.
- Next, largest remaining: wayland watchdog thread, 30 wakes/min (`watchdog.rs` `run_checks`, period limit/4 = 2 s). Left alone: it sets freeze-detection latency. Candidate: a parked-aware cadence that keeps detection within the limit.
- Next: shell icon loader theme watch, 12 wakes/min (`icon_loader.rs` `recv_timeout(WATCH_INTERVAL)`), each check stats up to 2048 cold dirs on the rebuild thread (`icon_theme/watch.rs` `changed`). Candidate: inotify on theme roots (`flamewm-shell/src/app/catalog_watch.rs` pattern) or backoff after N unchanged checks.
- Next: wm-x11 idle recheck, 2 wakes/min while an idle timeout is set (`idle.rs` `MAX_IDLE_RECHECK`). Candidate: XScreenSaver notify instead of polling.
