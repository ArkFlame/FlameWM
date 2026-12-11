# V14 queue (UNBUILT). Lanes G (gaming), M (marquee), I (input), F (fullscreen), B (badge), E (efficiency E001-E200 seeds)
Dispatched wave 1: see V14-CHECKPOINT.md for agent ids/status.

## Wave-1 scout results (static, UNBUILT)
FULLSCREEN (agent a38bf61948828735e):
- Meta-drag of a fullscreen window (input/buttons.rs:186-200,230 -> state/mod.rs:541-580 move_window -> model.rs:909 set_rect) keeps Mode::Fullscreen while rect moves; window_fit (xwayland.rs:1136) stretches client into the moved rect; restore state inconsistent; capture.rs:194 still treats it as captured. USER LIKES this feature: fix must keep borderless detached behaviour (needs a borderless/detached flag; decorated() model.rs:232 only drops chrome for Fullscreen) and clear fullscreen-only optimization eligibility. DESIGN DECISION pending.
- game fast path (state/redraw.rs:843 can_fast_path, :1039) does NOT check fullscreen coverage: add fullscreen_exact fact. Only caller drm/mod.rs:1913; gated FLAMEWM_GAME_FAST_PATH (:809).
- Alt+Enter: no compositor binding (default fullscreen Super+Shift+F, flamewm-platform shortcuts.rs:340; dispatch input/shortcuts.rs:102). Forward Alt+Return to focused fullscreen X11 client instead of consuming.
- Top snap is already work-area maximize (window-core lib.rs:127-131, input/snap.rs:99-123). Chrome policy for snapped-maximized borderless-origin undecided.
- Yellow: no yellow literal in render/drm; likely uncovered backdrop; unconfirmed.
BADGE: flamewm-shell/src/launch_feedback.rs: animation 120 ms x4 frames (:27,:401); static = pin frame 0 + skip indicator_deadline; game_mode.rs:23/36 focused_fullscreen/observe exist but have no callers -> wire to hide badge.
MARQUEE desktop side (agent a9622e2e50db95eab): per-motion doc/tile writes already 0 with compositor band; fallback path (no capability) writes node per motion; sync_selection_visuals full BTreeSet eq per call; refresh_all every flush (refresh.rs:220) suspect; Ctrl-drag first step may replace selection (confirm intent). Added 3 tests rubber.rs (UNBUILT).

## Input capture (agent aa7962f819784badb) UNBUILT
reveal_desktop now refocus()+capture_owner_transition(); root cause: minimised game stayed keyboard-focused so lock/capture/hidden cursor survived. pointer.rs: CAPTURE_OWNER_GENERATION, capture_owner_transition (bump gen, drop stale lock hint, re-hit-test w/o motion, reset Hidden cursor), relative_target no longer falls back to non-keyboard-owner. Tests capture_owner_tests.
OPEN: stamp generation onto deferred resync (capture.rs drain_capture_resync / state/mod.rs capture_resync_pending); cursor stays desktop after returning to game until client re-sends hidden cursor; hover-only windows lose relative deltas (intended).

## Same-frame fence submit (agent a07fe434f3aeebb77) UNBUILT, opt-in only
drm/sync.rs: Readiness/HeldFrame/held_frame_action (+test). drm/mod.rs: on_render_fence -> resolve_held_frame -> submit_held_frame (queue_frame, mirrors draw_pass Ok arm) else arm_fence_repaint; hung guard tries queue first; cancel_fence_watch extracted (cancel_surface_timers, escalate_retry). Default legacy unchanged.
RISKS: queued-after-watch sets dirty (one extra empty render); hung-guard queue arms 1 s stall watchdog (possible recovery reset); drm/resume.rs kept_fd_resume (13-22) does not cancel fence watch (UNOWNED gap, TODO); outputs.rs ~370-378 reset path unverified; device reset cancels only escalating output's watch. vblank frame_submitted()==None: no provably safe fix, left to watchdog.

## Game cadence scout (agent ab735c6318f288808), static, UNBUILT
G1 (likely 30 Hz cause): frame callbacks go out AFTER compositor render+fence wait+queue_frame (drm/mod.rs:2507/2781, events.rs:940), so client budget = 16.67 - (delta+p); misses alternate vblanks. Fix: in on_vblank before paint (drm/mod.rs:3229) send owed callbacks for that output (gamescope steamcompmgr.cpp ~11005-11036 does frame-done at vblank). Needs hardware A/B; log callback-send vs commit-arrival.
G2: sync wait budget floor = >=1 vblank (sync.rs:167) and Defer once waited>=budget (frame_pacing.rs:203-209,383-388) => frame lands 2 vblanks late. Fix: cap budget at next_flip_deadline - now - margin.
G3: windowed game never direct-scans (drm/mod.rs:397-399 not_fullscreen); fullscreen A/B is a quick test for the user.
G4: throttle no-op: events.rs:957/969/980 pass same output as primary, so OCCLUDED_FRAME_INTERVAL/COVER_STREAKS never apply (CPU cost only).
G5-G7: deferred/keep_callback, classify_commit, opt-in pacing: no skip found.
STATUS: G1/G2 blocked on drm/mod.rs single-writer (agent a7c0f594297176d9f owns drm/{mod,resume,outputs}.rs). Dispatch after it finishes.

## Capture resync stamp (agent abdfc4d303f5b7827) UNBUILT
state/mod.rs capture_resync_pending bool->Option<u64>; capture.rs on_client_cursor_image stamps generation, drain_capture_resync drops stale (resync_applies, 3 tests). Stale dropped, not re-armed. RISK: if game does not resend cursor after return and HIDDEN_CURSOR cleared elsewhere, capture resumes only on next cursor image. Needs hardware check.

## Static launch badge (agent a0081a62c81363afc) UNBUILT
launch_feedback.rs: frame cycling removed (pinned dot 0, painted once per key), no animation timer, GameMode gating via observe_focused_fullscreen + badge_shown, generic icon fallback; tests updated/added. Call site added in startup.rs (~787) by integrator. Residual: icon raster None keeps dots until expiry; Sequences::accept ring (flamewm-applications launch_feedback.rs:159, 128) could re-admit an evicted id; hide latency <=250 ms poll; run fmt --check later.

## Marquee capability latch (agent a7f670c383b445880) UNBUILT
rubber.rs: ensure_capable_at caches only definitive replies (true kept; false rechecked 60 s; failure backoff 1,2,4,8,16,30 s); mode latched at press (gesture_bus); stderr line on fallback/gain; tests. Open: send() reconnects per motion while bus down mid-drag; Motion 'fired' return lives in render-x11 event_loop.rs:320-324 (unowned, queued); icon-tile border writes, scale!=1.0 forces Full (damage_plan.rs:291).

## render-x11 redraw gating (agent aa73cc8d6654c19ac) UNBUILT
event_loop.rs: drag Motion no longer force-marks input repaint; non-drag Motion repaints only on hover-node change (motion_needs_repaint + test); fire_node bool (true on any actioned node = dispatch, not visible change) no longer drives repaint. damage_plan.rs: scale!=1.0 stays Full, documented (region path is opt-in FLAMEWM_RENDER_REGION=1 anyway). OPEN: per-motion Hover dispatch kept (consumers: desktop events.rs:61-73 convert wheel, terminal/pointer.rs, explorer main.rs:620, task-manager app.rs:606, dock.rs:734); needs per-node position-hover flag. RISK: handler mutating non-document state without revision bump would skip repaint; verify with menu hover + slider drag frames.

## Cadence G1/G2 (agent a20826e8c2cc90d1a) UNBUILT, opt-in FLAMEWM_EARLY_CALLBACK=1 (default OFF)
sync.rs: early_callback_enabled, flip_capped_budget (until_flip-2ms, floor 2ms, 250 ms max), rate-limited log, render_budget(until_flip), 3 tests. events.rs: send_frame_callbacks_with + send_frame_callbacks_at_vblank (streak step on a copy). mod.rs: on_vblank sends owed callbacks before paint; budget cap at render call site. G4 not a bug (closures already pass the window's own output).
RISKS: more commits/period => CPU up on fast clients; hidden windows answered each vblank (1 s throttle); cursor frame each vblank; 2 ms wait can defer more on slow GPU. Compile risks: DrmEventTime::Monotonic(Duration), &mut->& coercions, WindowId: Clone, rustfmt widths.
NEXT (needs builds lifted): cargo fmt/test, A/B capture flag on/off reading frame timing; also hold: drm/mod.rs ~2424 and ~3316 reset_state sites still lack cancel_fence_watch.

## Fullscreen Meta-drag (agent a588665b1da818696) UNBUILT
model.rs: Managed.detached_borderless, detach_fullscreen_borderless(id, anchor) (Fullscreen->Normal at restore size centred on anchor, clamped, fullscreen state cleared), decorated() false when detached, set_fullscreen_on clears flag. buttons.rs: Super+left move / Ctrl+Super+right resize detach at grab start. redraw.rs: FastPathFacts.fullscreen_exact (all fullscreen windows exactly cover owner output) required by can_fast_path. drm/mod.rs: cancel_fence_watch at the 2 remaining reset sites. 4 model tests.
RISKS: detach fires on PRESS so a bare Super+click drops fullscreen (FIX QUEUED: detach on first motion past threshold); maximize/snap of a detached window shows band, no clear path back to borderless; X11 _NET_WM_STATE not verified; FullscreenPhase set Windowed without client ack; fullscreen_exact is all-windows not per-window.

## Detach on motion (agent a1da50f9e4ba2e156) UNBUILT
buttons.rs: press no longer detaches; release w/o threshold drops pending grab (settle_fullscreen_grab None). pointer.rs: grab_detach_due (4 px), State::settle_fullscreen_grab (lazy detach, rebase Move/Resize), motion hook, 2 tests. RISKS: is_none_or needs Rust>=1.82; titlebar Move on fullscreen now detaches past threshold; restore rect overwritten on detach; snap behaviour after detach untested.

## Alt+Tab / Alt+Enter scout (agent a45b35419ccd237ac), static
Alt+Tab costs ranked: (1) open switcher vetoes game scanout (drm/mod.rs:771,802; scene.rs:267); (2) game re-captured every 200 ms while open (handlers.rs:407 note_switcher_commit, control/switcher.rs:31 MIN_REFRESH, readback render/switcher_thumbs.rs:150); (3) first open captures <=24 windows and resends all RGBA (switcher.rs:89-144); (4) full emit per capture (:325-495); (5) X11 full-size XGetImage (wm-x11 switcher_thumbs.rs:107); (6) X11 pick un-fullscreens+minimises fullscreen client holding kb grab (wm-x11 wm/switcher.rs:843-866) => configure storm on Jedi restore; (7) Desktop row minimises everything incl. fullscreen (control/switcher.rs:157-175).
Alt+Enter: hook input/keyboard.rs:268-350 -> shortcuts.rs:~102 set_fullscreen_id; default Super+Shift+F (flamewm-platform shortcuts.rs:~340). Forward to client when focused fullscreen client owns hotkey (shortcut-inhibit/kb grab/XGrabKey); restore via fullscreen_restore_* (model.rs:1266-1330); detach leaves stale restore rect. Dispatched as writers W-AltEnter and W-Switcher.

## Switcher cheap wins (agent a9e79ec18946a20d7) UNBUILT
control/switcher.rs: EAGER_CAPTURES=4, origin window excluded from capture/refresh, only highlighted entry refreshed, one emit per capture pass (flush_switcher_thumbs), reveal_desktop skips (redraw only) when a visible fullscreen window exists. render/switcher_thumbs.rs: flush once after loop. wm-x11 switcher.rs: fullscreen kb-grab client stacked BELOW, no un-fullscreen/minimize.
RISKS: origin window shows no preview first open; Desktop row is a no-op while a fullscreen window is visible (X11 untouched) - REVISIT: user expects Desktop to reveal desktop; State.focused type assumed Option<WindowId> (state/mod.rs:681); rustfmt width ~line 414.
QUEUED (drm slot): stop vetoing scanout while switcher open; composite only when card visible (drm/mod.rs:771,802; scene.rs:267). X11 XGetImage->XRender downscale (wm-x11 switcher_thumbs.rs:107).

## Alt+Enter (agent a56a61d0d7324a6b0) UNBUILT
platform shortcuts.rs: ACTION_WINDOW_TRUE_FULLSCREEN (not a registry default: X11 passively grabs every registry chord, would eat games' Alt+Enter). keyboard.rs: bare Alt+Return/KP_Enter matched pre-registry; forwarded when focused window is Fullscreen+X11; repeat guard. shortcuts.rs: toggle_true_fullscreen (zero-size refused, set_fullscreen_id). model.rs: detach sets fullscreen_restore_* to detached rect (+2 tests).
RISKS: Alt+Return is consumed in ALL non-fullscreen-X11 windows (apps that use Alt+Enter, e.g. properties dialogs, terminals) - REVIEW; no Wayland shortcuts-inhibitor tracking; restore from Maximized returns to maximized rect; smithay ModifiersState field names assumed.

## Scanout veto / Desktop row (agent a191579f407205b52) UNBUILT
A: scanout_overlay_veto.rs switcher_card_overlaps (+tests); drm/mod.rs scanout_candidate routes via helper passing None (behaviour unchanged). No gain until shell publishes the card rect to the WM (card is centred on the fullscreen output, so veto must hold anyway) -> NEXT UNIT: publish card rect / own hardware plane.
B: reveal_desktop early return removed: Desktop minimises fullscreen windows (mode kept, restore exact), refocus + capture_owner_transition run. RISK: game exit/restore path on minimise; no model test.

## Cross-review round 1 (a8360ea5f9e630509, abefcb298de714e3b; ab4dbb68360867efc pending) - applied by integrator, UNBUILT
APPLIED: drm/mod.rs early callbacks only on VblankDisposition::Presented; escalate_retry wakes all outputs after device reset; launch_feedback.rs removed stale indicator_deadline test (compile error); rubber.rs send() failure now backs off (capable_retry_at/capable_failures) and drops latched gesture_bus to node path.
NOTED: redraw.rs fullscreen_exact is DEFAULT-ON fast-path precondition (intended: only exact fullscreen takes it); focus.rs capture_owner_transition re-entry from pointer dispatch unverified; duplicate cancel_fence_watch cosmetic; stale cursor attr until pointer moves (pre-existing); repaint gating assumes every visible drag effect bumps revision.

## Card bound (agent ab47e432cfef0ba66) UNBUILT
No new wire: control/switcher.rs State::switcher_card_bound() (cfg drm) = focused fullscreen window's output rect; drm/mod.rs scanout_candidate passes it. Card is centred on the focused fullscreen window's output, so same-output case still vetoes (correct); gain only when focused fullscreen window is on another output than the scanned-out game. Real gain for single-output needs the card on its own hardware plane (OPEN). Needs State test under drm feature.
Review round 2 (ab4dbb68360867efc): fixes dispatched to af356191f00bed546 (capture re-stamp when Hidden, fullscreen_windows excludes minimized/other workspace, X11 raise target, sticky detached flag, pointer.rs `?`) and Alt+Return switcher-open passthrough to acd1337643c012252.

## Alt+Return narrowed (acd1337643c012252) UNBUILT
keyboard.rs: AltReturnFocus/AltReturnRoute/alt_return_route (pure, 6 tests): forwards unless Toggle; open switcher forwards. OPEN: asked_fullscreen hardcoded false (no per-window fullscreen-request record) so Alt+Enter from a windowed state no longer toggles in; shortcuts_inhibited hardcoded false (no zwp_keyboard_shortcuts_inhibit tracking). NEXT: record fullscreen request per window (model field set in handlers.rs set_fullscreen_requested ~1242) and read it in keyboard.rs; wire smithay shortcuts-inhibit. Blocked on model.rs owner (af356191f00bed546) finishing.
## DPMS/systemd scout (af25a6f3cfbf1fac8)
1 VT pause doesn't clear pointer capture (drm/events.rs:319-351); 2 lock() skips capture_owner_transition and pin_focus_to_lock bypasses on_keyboard_focus_changed (session_lock.rs:150-190, focus.rs:312-320); 3 destroyed focused window's constraint release maybe skipped (handlers.rs:1184 before refocus 1193); 4 output_power in_flight may wedge if commit dropped while paused (output_power.rs:149-272); 5 two inhibitor APIs. No portal/pipewire code in wm-wayland (crates/flamewm-pipewire unreviewed). Dispatched writer for 1,2,4.

## GPU/backends scout (a9120c83442802a77), partial coverage
1 scanout reject reasons misattributed: top==None reports topmost_not_buffer, not_fullscreen unreachable (drm/mod.rs:392-400,784-786) -> fix order + test. 2 cursor image_fits never called (cursor_plane.rs:292-296, :17 allow(dead_code)); oversize cursors classified Hardware. 3 cursor plane move/reload/hide plan not mapped to programming; plane move still re-renders and queues a flip per pointer motion (drm/mod.rs:2263-2271) - V14 'HW cursor actually programmed' OPEN. 4 ALLOW_OVERLAY_PLANE_SCANOUT removed unconditionally (drm/mod.rs:1038-1040) contradicting comment 1030-1034: DECISION needed (overlay planes unused for composited frames). 5 anchor copy format vs output format double conversion (allocator.rs:60, dmabuf.rs:1032) unverified. 6 secondary-GPU copy every paint, unverified. 7 silent offload disable (multi_gpu.rs:146-158,324-333). 8 screencopy veto global across outputs (drm/mod.rs:803); layer_map scan per call. 9 no pixman/CPU fallback in wm-wayland. 10 VRR_ENABLED commit unverified. Not read: gpu_select.rs, scaling.rs, dmabuf.rs most, Vulkan in device.rs.

## Review round 2 applied (af356191f00bed546) UNBUILT
capture.rs stale resync re-stamps when cursor Hidden (stale_resync_restamp + 2 tests); model.rs fullscreen_windows excludes minimized/other workspace; detached_borderless cleared on snap_to/maximize_to/toggle_maximize (+3 tests); pointer.rs `?`. X11 raise: focus(target) already raises (focus_with_stacking) - no change.

## Hover/blur/UI damage scout (a876fb73b31550cbb), static
1 dock_backdrop.rs:583 builds scene_beneath before reuse check (stamp check first like backdrop.rs:1204/collect_tree_stamp:1066) [needs build]; 2 every scene damage Full (redraw.rs:237-241; request_paint_in :247 zero callers; use client_backdrop_rect+CLIENT_OVERFLOW_MARGIN for SurfaceLocalPixels/Decoration; multi-output payoff only) [needs build; also marquee scoped paint design in V13-QUEUE, owner handlers.rs/redraw.rs]; 3 desktop recapture region = whole window rect (backdrop.rs:1146-1165) [needs build]; 4 dock_pointer calls sync_dock on every Hover (flamewm-shell app/dock.rs:706-734,853) [dispatched]; 5 scene_elements Vec unpooled (render/mod.rs:1236-1246, dock_backdrop.rs:482-505) [dispatched].

## Apps/IPC/IO scout (ae462b39d910f20b6), static
1 PanelsSnapshotChanged (tasks churn) sets panels_flag with no payload compare (desktop main.rs:748-751) -> synchronous resolve_output_layout GetDisplays+GetPanels (2 s timeouts, fresh bus connect each) on UI thread (main.rs:495-502, output_layout.rs:22-296) [dispatched]; 2 desktop startup: 3 serial sync queries each new connection, 250 ms each (main.rs:173,240,297; refresh.rs:34-82), +2s+2s layout [dispatched with 1]; 3 dock catalog discovered synchronously once, never refreshed (shell app/dock.rs:207-209) [queued behind dock.rs writer a1be8586e186e210a]; 4 startup GetSettings 250-300 ms sync in finder/imageviewer/task-manager/archiver (unverified UI thread); 5 usage credential probe each 30 s (usage.rs:73-98, cache by mtime); 6 notification icon poll bounded OK.

## Scanout reasons / cursor fit (a517a24b9402186bc) UNBUILT
drm/mod.rs scanout_eligible checks fullscreen first (not_fullscreen truthful, +test); cursor_plane.rs verdict_for_image + log_software_reason_once (+tests), NOT WIRED: device cursor max_size computed only in drm/outputs.rs:756-771, needs storing on state.cursors then call at cursor-only plan site (mod.rs ~2231). frame_flags comments corrected: ALLOW_OVERLAY_PLANE_SCANOUT cleared on every frame (flag unchanged; decision open).

## Fullscreen-request record (ab3582699863d6071) UNBUILT
Managed.fullscreen_requested sticky, asked_fullscreen(), note_fullscreen_requested; handlers.rs set_fullscreen_requested marks on client request, set_fullscreen_id saves/restores so compositor toggles never set it; keyboard.rs reads it. OPEN: state/mod.rs:1461 output-return re-request calls set_fullscreen_requested(on=true) and could flag a compositor-toggled window; model.remove on unmap not traced; shortcuts_inhibited still hardcoded false.
## VT/lock capture release (a8f0eed19f9872524) UNBUILT
drm/events.rs: drop_capture_for_pause on Pause, refresh_capture on Resume/Activate; session_lock.rs lock() calls capture_owner_transition; focus.rs pin_focus_to_lock runs on_keyboard_focus_changed + capture_owner_transition. output_power: no edit needed (pending/in_flight intact when paused, every Apply reaches finish_apply). Trade-off: pause clears hidden-cursor owner, so a game regains hide only after resending its cursor. CHECK borrow in focus.rs.

## Scene element pooling (ac20720f8edfa8214) UNBUILT
render/mod.rs SCENE_BUFFER take/give (+test); dock_backdrop.rs scene_beneath and per-window occluder build use pooled buffer. NOT done: reuse check before scene_beneath (stamp needs elements; needs test), HashMap/front_to_back rebuild, overlapping Vec.

## Dock pointer early-out (a1be8586e186e210a) UNBUILT
shell app/dock.rs: dock_idle extracted from sync_dock; DockStage.pointer_last; pure pointer_state_changed (+5 tests); dock_pointer skips sync_dock when unchanged and idle. Verify with cargo test -p flamewm-shell and clippy Option<AutoHide> compare when ban lifts.

## Output-return fullscreen flag (a3b48d2e66c4526d7) UNBUILT
handlers.rs: set_fullscreen_requested marks then delegates to reapply_fullscreen_on (no mark); state/mod.rs:1461 uses reapply_fullscreen_on. model.remove drops the record on unmap (traced). set_fullscreen_id still relies on save/restore (cleaner: switch it to reapply_fullscreen_on).

## Cursor max-size wiring (af8e5e40138c809b1) UNBUILT
OutputSurface.cursor_verdict set in outputs.rs from probe; cursor-only plan loop calls verdict_for_image and log_software_reason_once. Log only; plane programming unchanged (HW cursor explicit programming still OPEN).

## Desktop panel gate + startup client (a54869197da3b7347) UNBUILT
output_layout.rs panel_layout_key/PanelLayoutGate (+4 tests); main.rs PanelsSnapshotChanged sets panels_flag only on key change (legacy/display signals unconditional); one shared startup ControlClient for settings/workspaces/weather. RISK: late reply after timeout on shared connection (verify serial discard). Remaining from scout: dock catalog async+refresh (app/dock.rs:207), usage probe mtime cache, startup GetSettings in finder/imageviewer/task-manager/archiver.

## Dock catalog + usage probe (a1a9a53225249c7ef) UNBUILT
dock.rs reads SharedApplicationCatalog::current() (no UI-thread discover), catalog_source staleness via Arc change (+3 tests); usage.rs probe_widget_visible_cached keyed on provider+credential mtimes, 10 min backstop (+4 tests). OPEN: no watcher wired (invalidate_from_watch only test caller), so dock refresh only when refresh_if_dirs_changed runs; static Mutex cache; COMMAND_CODE_API_KEY not in key; empty fallback before shared catalog ready.

## Marquee scoped pixel paint (a549ac8bdea77c2f4) UNBUILT, opt-in FLAMEWM_SCOPED_PIXEL_PAINT=1
redraw.rs: invalidate() routes SurfaceLocalPixels/Decoration via request_paint_in(window rect + CLIENT_OVERFLOW_MARGIN); marquee exempt from game_fast_path_overlay_clear only when flag on and ring rect unchanged (MARQUEE_PAINTED); pure helpers + tests. LIMITS: PAINT_DAMAGE has no consumer until the frame_pacing/scene_owed_to_output hunk lands (no paint saved yet); Decoration branch has no production call site; XWayland marquee surface may not set SCENE_CONTEXT (handlers.rs:480-493). Rect field types need compile check. NEXT: wire consumer in drm/mod.rs scene_owed_to_output + verify XWayland SCENE_CONTEXT.

## Shortcuts-inhibit (adbf056467d30b030) UNBUILT
state/mod.rs keyboard_shortcuts_inhibit + active inhibitor; handlers.rs handler impl + delegate macro, focus_changed sync; keyboard.rs alt_return_focus reads inhibited-for-focus, inhibited_press_forwards (+test), all chords forwarded while inhibited except Escape. Global was NOT created before (now created in new()); verify sandbox filter still hides it (PRIVILEGED_INTERFACES). Third_party smithay vs registry smithay-0.7.0 path: confirm module exists in vendored copy.

## Client settings off UI thread (a0516e3a1c34100cf) UNBUILT
finder (lib.rs, state.rs accept_settings) and imageviewer now use defaults for first paint and a settings worker; task-manager and archiver already off-thread (no change). RISK: late startup snapshot may overwrite a newer SettingsSnapshotChanged (explorer pattern too); backdrop/wallpaper now applies after snapshot, not first paint. NEXT: guard with a 'live snapshot seen' flag in finder/imageviewer (and explorer).

## HW cursor plane + X11 thumbs scout (aa8f84bfd1e13bc7c)
A: CursorPlan PlaneMove/Reload/Hide computed (cursor_plane.rs:214-263) but drm/mod.rs:2277-2285 only acts on Idle; dirty stays true so a pointer-only move = full render_frame + queue_frame (:2717,:2921). Smithay 0.7 has no public cursor-only commit; SKIP_CURSOR_ONLY_UPDATES (compositor/mod.rs:2371) would drop position if set (frame_flags never sets). Design: dispatch on plan; PlaneMove writes CRTC_X/Y via atomic on compositor.plane() (TEST_ONLY then NONBLOCK) only when CursorPath::Hardware, identity transform, no queued frame, opt-in env; else render. UNVERIFIED: whether DrmSurface exposes a helper or drm-rs atomic is needed. RISK high (VRR, rotation, multi-output) - opt-in only. Needs hardware A/B.
B: NameWindowPixmap already used (switcher_thumb_x11.rs:72-89); cost = full GetImage (~8 MB at 1080p) + CPU downscale to 160x100. Fix: RENDER scaled composite into 160x100 dst pixmap, GetImage only that (~64 KB); keep capture_redirected fallback. [dispatched]

## Late startup settings guard (aa03249ed01c4aa9c) UNBUILT
imageviewer live_settings_seen + startup_settings_apply (+test); explorer same via Rc<Cell<bool>> (+tests); finder has no live subscription so no guard (race can't occur; add when live settings wired). Check Cell capture in Fn/FnMut wake closure. NOTE: docs/fusion/hunks/APPLIED.md says scene-damage Hunk A already reads scene_damage in drm/mod.rs; the scoped-paint writer found PAINT_DAMAGE unread: reconcile which consumer is live.

## XRender scaled switcher thumb (aa15e2124d946a9f0) UNBUILT
wm-x11 switcher_thumb_x11.rs capture_redirected_scaled (RENDER composite into thumb-sized pixmap, get_image dst only), falls back to capture_redirected; scale_matrix pure fn + test + ignored Xvfb test; Cargo.toml x11rb gains "render". FOLLOW-UP: hoist per-capture version/format/geometry queries into a cache; fidelity vs box filter unmeasured.

## Shell/desktop review fixes (a010d5adb5ccc9b20) UNBUILT
render-x11 event_loop.rs: drag path mark_input_repaint restored when fired (coverage unproven); wm-x11 switcher.rs: fullscreen grab clients stacked BELOW via frame with sibling(target frame) (matches stack_layer.rs:113); shell dock.rs dock_idle: catalog read last in && chain. Cross-review (abb693c1455aa16ff) found no compile error; shared ControlClient safe (serial match).
## wm-wayland review (a175ec1e2280effef): findings dispatched to a62c44b088d059846: Hung readiness must map to Repaint (arm_hung_fence_guard queued with unsignaled fence), set_focus/pin_focus_to_lock capture_owner_transition reentrancy trace, cursor log dedupe on (output,reason), stale inhibit comment.

## wm-wayland review fixes (a62c44b088d059846) UNBUILT
sync.rs held_frame_action: Hung -> Repaint (+test); mod.rs header/eprintln updated; cursor_plane.rs LOGGED_REASONS keyed (output,reason) (+test); keyboard.rs shortcuts_inhibited field is live (doc fixed); focus.rs: TRACED, no set_focus/pin_focus_to_lock caller reachable inside PointerHandle dispatch, no deferral needed.

## GPU select/scaling/dmabuf scout (afaddbdccd9a38c73), static
Renderer is GLES-only (Vulkan not compiled: device.rs:248-254; CPU disabled on real path :325,:360). 1 PlanError dropped silently (device.rs:329 unwrap_or_else output_only) [log-only writer dispatched]; 2 full-frame cross-GPU copy every frame when plan.render != output (device.rs:341-349, multi_gpu.rs:563; 33 MB/frame at 4K) - keep render local when all outputs on one card + log needs_copy bytes [needs build]; 3 copy route silently CpuUpload (gpu_select.rs:229,472-491; gpu_facts assumes dmabuf import/export = GLES flag, device.rs:285) - log downgrades [log writer], probe is needs-build; 4 integrated = internal_panel proxy (device.rs:283, gpu_select.rs:393) can pick wrong card on hybrid laptops [needs build]; 5 plane scaling never read (outputs.rs:847 passes None -> GpuOnePass always) [hardware]; 6 IN_FENCE disable sticky -> blocking frame_sync_wait (commit_errno.rs:78-79,129,206; sync.rs:229,384) - log transition + re-arm [log now, re-arm needs build]; 7 VRR ok; 8 LinearOnly fallback present.

## GPU diagnostics logging (a01adac5cdddb4f71) UNBUILT
gpu_select.rs log_once + copy_fallback_line/dmabuf_downgrade_line (+tests), device.rs logs PlanError once, commit_errno.rs logs IN_FENCE disable transition (+test). GAPS: cost line lacks w,h (formula only); Failure::DmaBufCopy never constructed so downgrade log unreachable; no code clears FenceState.disabled (no re-enable) = sticky blocking wait remains (needs design + build).

## PipeWire/portal/screencopy scout (a301b58a6b0c5c9ff), static
1 capture costs an extra full repaint + sync readback per batch (render/mod.rs:2259-2318: new GlesTexture+OutputDamageTracker per call) [needs build]; 2 any pending screencopy vetoes direct scanout on ALL outputs (drm/mod.rs:807,420-421; state/redraw.rs:1021 also blocks game fast path) [per-output veto, needs build]; 3 screencopy.rs:526 ignores wl_output and overlay_cursor (wrong monitor/no cursor) [needs build]; 4 ready timestamp uses SystemTime (screencopy.rs:395-401) not CLOCK_MONOTONIC [safe, dispatched]; 5 DmabufExport dead code, no dmabuf screencopy; 6 portal Screenshot fail-closed (CONSENT_SOURCE_AVAILABLE=false), ScreenCast Start refused (pipewire crate is codec only) - features unbuilt, not a bug; 7 3 CPU copies/frame at 4K once wired; 8 audio-helper success path doesn't publish snapshot (session.rs:77-82) [safe, dispatched]; 9 audio helper respawn storm while PulseAudio down (no backoff; spawn site unreviewed). Not read: screencast/frame_sink.rs, session.rs, flamewm-screenshot record.rs.

## Audio helper publish (a712a867fff1fa83b) UNBUILT
session.rs set_volume/set_mute Ok arms publish backend.snapshot() via reconcile; tests updated/added (accepted_write_publishes..., mute test; key write then ack expects two identical entries). No dedupe (subscription publishes outside serve; duplicates identical).

## Screencopy monotonic timestamp (a376da47e6b01a45b) UNBUILT
screencopy.rs timestamp() uses smithay Clock<Monotonic> (like presentation_scale.rs); pure split_timestamp_nanos + test. Clock domain vs wlr-screencopy spec unverified (no XML local; matches wp_presentation stamps).

## Switcher card bound tests (ac790b970721ae503) UNBUILT
control/switcher.rs card_bound_for_focus pure fn (cfg drm) + card_bound_tests; scanout_overlay_veto.rs tests (None vetoes, other output no veto, overlap vetoes, touching edge no veto, 1px overlap vetoes). State::switcher_card_bound itself untested (needs State).
## Launch feedback: shell file blocked (accept lives in flamewm-applications/src/launch_feedback.rs); tombstone writer dispatched (a83fb3bd0ed354e8f).

## Audio helper respawn backoff (a048ee3bba15f9c0d) UNBUILT
Real site: flamewm-integrations-linux/src/audio_helper.rs. Backoff existed but deliver() reset failures on every accepted stdin write so a helper dying at PulseAudio connect stuck at ~600 ms. Fix: pure backoff_delay 1,2,4,8,16,30 s cap; only an Available snapshot (read_events) resets failures (+test). UNVERIFIED: helper sends no Available snapshot on connect failure (confirm in audio-helper main.rs).

## Launch feedback tombstones (a83fb3bd0ed354e8f) UNBUILT
flamewm-applications launch_feedback.rs: completed ring -> tombstones BTreeMap<String,Instant>, 60 s window (matches pending_changes merge), pruned in expire(), MAX_TOMBSTONES 1024 backstop; 3 tests.

## Screencopy output/cursor (ab118880ca7a0bddc) UNBUILT
screencopy.rs: PendingCopy.output:String + overlay_cursor:bool; capture_output_name pure fn; CaptureOutput refuses unknown/non-exported outputs (+4 tests); CaptureOutputRegion still refuses. TODO readers: render/mod.rs serve_screencopy ~2306-2318 partition by copy.output == state.output.name(), fail mismatched, pass overlay_cursor into readback elements; drm/mod.rs ~807 per-output veto (dispatched to a5d1de0ee841ccaae, owner of drm/mod.rs). Only primary output exported; non-primary refused. ASSUMED wlr field order (frame, overlay_cursor:i32, output).

## Scene damage consumer + per-output veto (a5d1de0ee841ccaae) UNBUILT
CORRECTION: scene damage consumer IS wired (drm/mod.rs:2028 paint_scene_damage, :2139 scene_owed_to_output); scout was wrong; stale dead_code allows replaced by cfg_attr(not drm) in redraw.rs; +test a_merged_two_output_damage_reaches_both_outputs. drm/mod.rs: pure screencopy_vetoes_output + test, caller still maps every copy to None (all outputs vetoed) pending PendingCopy.output (now exists) -> wiring dispatched (adbf83a0f3f330f94). Game fast path overlay_clear still global (only caller before per-output loop). frame_pacing.rs:1326 dead_code allow cosmetic.

## Dock backdrop reuse (a066df8d4a6a27352) UNBUILT
dock_backdrop.rs: pure reuse_decision -> Reuse{SkipBuild,NeedElements}; skip real only for non-same-fields window moves/resizes (same-rect sites still build: stamp_matches_damage mutates commit counters); scene_beneath takes pre-sliced below from one scene_order walk (second front_to_back removed); 2 tests. Needs fmt --check; HashMap position maps left.

## Per-output screencopy veto wired (adbf83a0f3f330f94) UNBUILT
drm/mod.rs maps each PendingCopy to Some(c.output.as_str()) so only the targeted output is vetoed (+test cases); frame_pacing.rs dead_code allow -> cfg_attr(not drm). Remaining: render/mod.rs partition+overlay_cursor (dispatched a1294129052413c1a); game fast path overlay_clear still global.

## Screencopy render+DRM readback (a1294129052413c1a, ac4197ed2dde42a5d) UNBUILT
render/mod.rs serve_screencopy_frame: other-output copies fail(), overlay_cursor=false copies read elements[cursor_len..] (BEHAVIOUR CHANGE: old readback always included cursor), mixed frame = 2 readbacks; tests screencopy_routing_tests. drm/mod.rs ~2448 now calls serve_screencopy_frame with scene.cursor_len (cursor-first verified: elements start from cursor vec). Unchecked: `scene` not shadowed/moved before 2448. Remaining: persistent offscreen texture/damage tracker + async readback (needs build), dmabuf export, game fast path per output.

## HW cursor plane move (ac214ef5d2089b3b3) UNBUILT, BLOCKED on primitive
cursor_plane.rs: plane_move_opt_in (FLAMEWM_CURSOR_PLANE_MOVE=1) + pure plane_move_may_bypass + 5 tests. drm/mod.rs not wired. MISSING: no public smithay API moves the cursor plane without an fb; cursor fb handle is inside DrmCompositor; raw flip would desync its plane state. NEEDS: DrmCompositor::move_cursor(origin) in third_party/smithay/src/backend/drm/compositor/mod.rs updating CRTC_X/Y + tracked state (vendored, editable). Also wiring needs identity_transform/vrr_changing from output state.

## smithay DrmCompositor::move_cursor_plane (a01e8f2d6ef54e7b5) UNBUILT
third_party/smithay/.../compositor/mod.rs: pub fn move_cursor_plane(&mut self, Point<i32,Physical>) -> Result<bool,drm::error::Error>. Preconditions (else Ok(false)): atomic+active; no next/pending/queued frame or reset pending; no commit_pending; cursor plane in current_frame, needs_test false, Transform::Normal; location differs. Single surface.commit(once(plane), false); updates current_frame cursor dst.loc. Legacy returns Ok(false). RISKS: damage clips dropped; element_states keeps old geometry (next render_frame re-diff unverified); commit uses ALLOW_MODESET, may block. TODO: log patch in CHANGELOG.md + docs/ENGINEERING_LEDGER.md; wire drm/mod.rs plan site (PlaneMove -> plane_move_may_bypass -> move_cursor_plane, fall back on Ok(false)/Err) needing identity_transform/vrr_changing facts.

## Cadence static trace, default path (a80ae5cedc07620dc) read-only
Default 60Hz windowed XWayland timeline: vblank -> paint ~0.2-1.5ms later -> Draw (render_frame mod.rs:2852, render_budget 2903, legacy bounded GPU wait X+Y 2941, queue_frame 2947) -> frame callbacks sent AFTER queue (mod.rs:2664; events.rs:983-1003, throttle 0.9P events.rs:537-549) -> client renders R, commits -> next Draw. Display lands a queued frame on first vblank strictly after t.
RANKED: (1) callback after blocking paint: if P<X+Y(+R)<2P cadence settles at every 2nd vblank = 30Hz look (G1 opt-in removes this term, mod.rs:3333); (2) per-frame cost near P (postfx ~15ms avg per user profile, unverified here); (3) throttle phase suppression when callback sent off-vblank (needs .vendor smithay send_frames > vs >= read); (4) defer_sync late retry (consequence of 1); (5) dropped no-damage commit (not found, low confidence).
COUNTERS to add when build allowed, env-gated: C1 vblank-seq delta queue->present histogram {1,2,3+}; C2 X (render) and Y (fence wait) per Draw as (X+Y)/P histogram; C3 callback send phase since vblank + suppressed-by-throttle count; C4 commit-redraw phase + queued flag; C5 per-vblank Draw/Deferred/CallbackOnly/Idle counts.
DISCRIMINATOR: C2 >P on 2-vblank frames confirms 1+2; C2<P with 2-vblank gaps -> check C3; sub-ms callbacks with 2-vblank gaps -> C5 Deferred.
Screencopy timestamp now Clock<Monotonic> (a376da47e6b01a45b) unverified vs wlr XML (no local copy).

## Cursor plane move wired (ae510891ac0ca7e0e) UNBUILT
drm/mod.rs cursor-only plan site: if plane_move_may_bypass(opt_in, path, plan, identity=current_transform()==Normal, frames.queued, vrr_changing=vrr_candidate!=vrr_enabled) -> compositor.move_cursor_plane(origin). Ok(true) => plane_moved takes the Idle dirty-clear branch; Ok(false)/Err => normal render (Err logged once via log_plane_move_error_once). Flag off identical. CHANGELOG 0.2.35-unreleased + ledger row CUR-PLANE-MOVE (UNVERIFIED). Build checks: smithay drm Error: Display; CursorPath Copy; plan origin assumed output-local physical. Per-output only; other outputs' scene paint still renders. Also: audio-helper publishes snapshot after set_volume/set_mute (a712a867fff1fa83b).

## Review fixes (a6b19c555293f0abc) UNBUILT
explorer main.rs: `_ => false` (E0004). switcher_thumb_provider.rs: capture_fits_key accepts source size OR thumb_size (pub(crate) in switcher_thumbs.rs) + test render_scaled_thumb_size_capture_is_stored. Check: test helper `request` return type unread. a904b61e0ff0edc95 running: dead serve_screencopy removal, is_none_or, scoped Rect arm refreshes_mirror.

## Wayland review fixes (a904b61e0ff0edc95) UNBUILT
Deleted dead serve_screencopy; drm/mod.rs:399 is_none_or; redraw.rs scene arm via pure scene_paint_plan: any refreshes_mirror -> FullRedraw (Decoration loses scoped paint when FLAMEWM_SCOPED_PIXEL_PAINT=1; perf cost, not correctness) + tests. redraw.rs:853,:1072 still map_or(true (pre-existing? clippy may flag; fix next round).

## Multi-GPU scout 2 (a337ff40246ec3784) read-only
plan_render gpu_select.rs:319-364; pick_primary 408-438 (override > game-output card > min_by_key(Reverse(scanout_outputs), integrated, dev_id)); copy_path 483-531; gpu_facts device.rs:271-290 assumes dmabuf=GLES; integrated=internal_panel proxy device.rs:283; DmaBufCopy failure dead_code gpu_select.rs:288. Units: GS-1 real iGPU bit (sysfs boot_vga/PCI class) device.rs [needs-build to run]; GS-2 per-card modifier probe [needs build]; GS-3 wire DmaBufCopy recover (site unlocated); GS-4 PlanReason iGPU-render-avoidance + tests gpu_select.rs [static]; GS-5 bytes/frame log_once per route [static]; GS-6 doc fix. 4K CpuUpload = 33,177,600 B/frame.

## DPMS/logind scout (a1777310f6cd75e5b) read-only, UNVERIFIED parts
Present: ext-idle-notify, idle-inhibit, wlr-output-power-management, ext-session-lock, PrepareForSleep+inhibitor. DPMS paint gate OK (drm/mod.rs:2118-2127). GAPS: (1) no logind Lock/Unlock signal subscription (logind/system.rs:254 only PauseDevice; Active read :187); (2) PrepareForSleep doesn't lock session before suspend (drm/init.rs:318-333); (3) on_input_for_power/note_activity single call site input/keyboard.rs:253-255 - pointer/touch/gesture may not wake DPMS or reset idle; (4) resume.rs/fence_tracker stale fences unaudited; (5) commit_power returns early while paused (outputs.rs:158) so queued DPMS waits for next paint.

## Portal/ScreenCast scout (a7aaff9f40c6b6275) read-only
Fail-closed skeleton: session state machine real+tested; NO consent UI (CONSENT_SOURCE_AVAILABLE=false portal.rs:271), no OpenPipeWireRemote, no PipeWire stream owner (stream.rs NoConnection; flamewm-pipewire codec only), no cursor draw, no restore_token, no per-output select, set_locked (screencast.rs:148) only called from tests, FramePacer::admit and Backend::pump have no production caller. BUGS: stream.rs:18-25 MAX_QUEUE_BYTES 64MiB x16 streams (~1GiB worst); FrameRing::push alloc per frame (to_vec, ~33MB@4K); `dropped` unread; clock domain mixing (Duration offset vs Instant::now); screencast.rs:308-312 catch-all `_ => self.start`. UNITS: U1 explicit member match [static]; U2 per-stream byte cap from mode [static]; U3 FrameRing buffer pool [static]; U8 output id in SelectOpts + restore_token [static]; U4 wire set_locked + VT [needs build]; U5 real PipeWire client (ref .vendor/jay/src/pipewire/) [needs build]; U6 ConsentSource UI [needs build]; U7 wire pacer/pump [needs build].

## Hover/blur/UI damage scout (a9f2ed63b7d90dc24) read-only
1 dock slide recompose blur every tick (dock.rs:696-752 rect key; place_dock 604-640; effect_deps.rs:77) -> compose once at target + translate or skip during motion [design static]. 2 backdrop refresh => Full repaint (damage_plan.rs:71-80) [needs build]. 3 node backdrop per-pixel inside_rounded + per-frame readback (surface_backdrop.rs:523-560) -> hoist mask per (rect,radius) [static]. 4 live compose window-size Vec<u32> per refresh (live_backdrop.rs ~760-768, 1001) -> reuse buffers [static]. 5 byte-serial hash_pixels (live_backdrop.rs:314-318) -> 8B step [static]. 6 per-hover Vec::new (dock.rs:1054) trivial. Cost composition by reading: live compose ~half, upscale+alloc ~1/3, blur+hash rest. No idle repaint timer found.

## Marquee end-to-end trace (ad0394fd4389df217) read-only, UNVERIFIED runtime
Retained outline path reachable by default only if wm-wayland advertises desktop.marquee-overlay (default ON unless FLAMEWM_MARQUEE_OVERLAY=0|false, marquee.rs:25-38; X11 WM never) AND first GetCapabilities answers within 250ms (rubber.rs:613-635). Zero-upload holds only for motion that toggles NO tile. RANKED: 1 any tile toggle = full desktop repaint + full upload (render.rs:299-356, damage_plan.rs region path opt-in FLAMEWM_RENDER_REGION=1) [needs build: region default for Desktop role or retained outline layer]; 2 each toggled tile = document write -> XWayland commit -> SceneDamage::Full while FLAMEWM_SCOPED_PIXEL_PAINT off (redraw.rs:229-234, 923-933) [needs build]; 3 first failed capability probe latches node path for whole drag (rubber.rs:568-591,759-763; blocking 250ms probe on UI thread) [static: pre-probe at press events.rs:293, don't latch Some(false)]; 4 mid-drag bus failure falls back silently (rubber.rs:706-727) [static: re-arm]; 5 node path 2-3 doc writes per overlay change (772-787); 6 sync_selection_visuals O(N) scan + set clone (rubber.rs:328-368) [static: symmetric diff]; 7 per-motion allocs touched() Vec+sort, id String clone (rubber.rs:77-88,226) [static]; 8 layout-key stability counter refresh.rs:674-683 [needs build]; 9 desktop backdrop readback unconfirmed.

## Input activity wake (ab0d949ab6aade034, a48fbc64c9291296c) UNBUILT
input/activity.rs (pure counts_as_activity, State::note_input_activity; zero-delta relative motion filtered, -0.0 tested); process_input uses one gated call; drm/input.rs PointerMotion arm + VT-switch branch note activity; input/mod.rs `pub(crate) mod activity`. BEHAVIOUR CHANGE: DeviceAdded/Removed, TouchFrame, switch/special events no longer count as activity (confirm hotplug-wake intent). Needs compile check: generic I in counts_as_activity_event.

## Dock slide blur (a6c3696ce8e30b2cf) UNBUILT
dock.rs: place_dock computes moving=dock_offset_moving(offset) (0<o<1); apply_dock_backdrop keyed on shown rect while moving (backdrop_key_rect), one exact recompose on settle (backdrop_settles clears cache); DockStage.backdrop_moving; set_dock_hover_scale uses 2-slot stack array; tests backdrop_motion_tests. CAVEAT: mid-slide backdrop is shown-rect snapshot, may misalign until settle; slides opt-in (SLIDE_ENABLED=false) so inactive by default. Source-text guard strings preserved.

## logind lock signals (a477a191bc73ec276) UNBUILT
logind/system.rs: SessionLockEvent{Lock,Unlock}, session_signal_rule, SystemBus::subscribe_session_lock (+2 tests). drm/init.rs: SleepLockConfig/SleepLockAction/sleep_lock_policy (lock on suspend only with setting AND lock client; default none) + 5 tests. WIRING LEFT: logind.rs root (Bus default method, LogindSession lock queue, subscribe after bus.subscribe_sleep ~696, take_session_lock_events), drm/init.rs loop ~315 drain + Prepare policy, session_lock.rs request path. NOTE: compositor has no lock launcher and no lock-on-sleep config key exists; never lock without a lock client (screen would blank with no unlock).

## Backdrop mask/buffers (a3357c2f0968d57c6) UNBUILT
live_backdrop.rs: hash_pixels 8-byte LE words + tail (FNV-1a), in-run only, test covers every byte; frames_behind pushes into reused self.behind. surface_backdrop.rs: node_mask(key) pure + thread_local NODE_MASK cache (key = clip w,h + node rect relative to clip + radius; ONE entry, alternating sizes rebuild), tests vs per-pixel inside_rounded. NOT DONE: BlurredCanvas::crop reuse needs crop_into in backdrop/canvas.rs (unowned); per-frame capture skip (no generation signal in owned files).

## GPU policy (a3f5fd88205cd2031) UNBUILT
device.rs: GpuCaps.integrated from sysfs (/sys/dev/char/M:m/device) via pure parse_igpu_hint(boot_vga,pci_class,vendor,pci_addr,vram_total), probe failure=false; 7 tests. gpu_select.rs: PlanReason::DiscreteOverIntegrated (game-on-iGPU unchanged) + 5 plan tests; cpu_upload_cost_line log_once (4K=33,177,600 B). BEHAVIOUR CHANGE: hybrid laptops with no game now plan render on dGPU + DmaBuf copy to iGPU panel (planner only; Offload runtime multi-gpu gated). GS-2 modifier probe + GS-3 DmaBufCopy recover not started (need build).

## Screencast hardening (a238b5dcf675e6465) UNBUILT
screencast.rs: explicit dispatch() (unknown member refused), select_opts reads output + restore_token presence; stream.rs: queue_budget(w,h)=min(2*w*h*4,64MiB), FrameRing buffer pool + RingStats{dropped,reused}, 1080p default budget until set_mode wired (no producer caller yet); session.rs SelectOpts.output, restore_token_offered (presence only, never grants consent). Not done: clock unification (FramePacer Duration offset by design), restore_token issuance. Long line in FrameRing::with_defaults may need fmt.

## canvas crop_into (a71a090120bce5b0f) UNBUILT
backdrop/canvas.rs: crop delegates to new crop_into(&self, origin, size, &mut Vec<u32>) + equality test (Scaled/Full, off-canvas origin, junk-prefilled buffer). live_backdrop.rs call site UNCHANGED: compose returns LiveFrame::Pixels(Vec<u32>) by value, owned downstream (surface_controller/backdrop_shape.rs:171, window_backdrop.rs:309); reuse needs LiveFrame contract change handing buffer back (touches those two files). from_scaled does no upscale alloc; crop's cols/top/bottom/out remain.

## Marquee static units (abff9903ff8108eb7) UNBUILT
rubber.rs: paint_overlay uses gesture_bus_mode - undecided probe serves node WITHOUT latching, only definitive Some(bool) latches; refused bus send resets probe+connection and next overlay re-begins band (send_failures counted, logged once); sync_selection_visuals patches via symmetric difference selection_changes (write order now by id not model index); touched() scratch Vec in Cell on GestureIndex; events.rs press calls state.marquee.ensure_capable() (returns at once if cached/backoff). (f) id clone not removable: SelectionModel::select takes impl Into<String> (shared selection crate). 4 tests in marquee_wire_tests. Check: state.marquee visibility from events.rs; BTreeSet via super::* in tests.

## logind wiring (ae3705a4b4e209ee5) UNBUILT
logind.rs: SessionLockEvent moved here, SessionLockQueue, Bus::subscribe_session_lock default Ok(()), fail-open subscribe after subscribe_sleep, pub(crate) take_session_lock_events(); system.rs delegates; session_lock.rs COMPOSITOR_LOCK_LAUNCHER=false + pure lock_client_available(live_surface) + test; drm/init.rs drains events: Lock logs once detail=no_lock_client and is IGNORED when no live lock surface (never locks without a client), Unlock no-op, PrepareForSleep builds SleepLockConfig (FLAMEWM_LOCK_ON_SLEEP, default off) and LOGS only; quiesce/inhibitor unchanged; parse_lock_on_sleep + tests. RESIDUAL: no locker launcher exists in wayland crate (X11 lock.rs only asks loginctl lock-session): Lock never acted on; wire launcher + flip COMPOSITOR_LOCK_LAUNCHER; no settings key for lock_on_sleep; fake-bus test not added.

## Review round 4 fixes (af0f8886b3392d110) UNBUILT
cadence_diag.rs on_failed() + shared retire_in_flight (saturating) + test; drm/mod.rs ~3340 Err branch calls it; stream.rs doc caveat (1080p budget 16,588,800 B rejects 4K 33,177,600 B until set_mode wired). Finding 1 needed no code: stream.rs line 9 has #![cfg_attr(not(test), allow(dead_code))] module-wide. Pending: marquee non-blocking first probe (ac9d9957184d32390). Not reviewed in full: rubber.rs bulk, dock.rs bulk, drm/events.rs/mod.rs bulk, redraw.rs bulk, gpu_select.rs bulk.

## Marquee non-blocking probe (ac9d9957184d32390) UNBUILT
rubber.rs: ensure_capable only STARTS probe on a `marquee-probe` worker thread (spawn_probe, mpsc, one send/probe, probe_inflight single receiver) or picks up answer on later call; in flight => capable None => node path, no latch; worker opens its own session connection; dead worker = failed probe. Backoff/recheck/exact-release unchanged. Tests rewritten + probe_in_flight_is_started_once_and_answers_once, dead_probe_worker_reads_as_a_failed_probe (hold_probes/release_held seam). Compile risks: `let _ = spawned;` in spawn_probe; cfg(not(test)) probe_capability placement. Caveat: first bus SEND on UI thread still connects lazily if no client cached (follow-up).

## Full-diff review (afc34991e2ea33c61) UNBUILT, no compile errors found by inspection
FINDINGS: (1) gpu_select DiscreteOverIntegrated default-on -> gating behind FLAMEWM_GPU_PREFER_DISCRETE=1 [dispatched]; (2) launch badge now static PINNED_DOT (animation removed): INTENTIONAL per user spec 'static cached app icon', not gated; (3) dock slide backdrop captured on resting `placed` while drawn at `moved` -> wrong blur region mid-slide; gating reuse behind FLAMEWM_DOCK_SLIDE_BACKDROP_REUSE=1 [dispatched]; (4) redraw.rs can_fast_path now requires fullscreen_exact by default: INTENTIONAL per user spec (only exact full-output surfaces get fullscreen optimizations), direction safe; (5) usage.rs PROBE_CACHE: env var not in ProbeKey, 600 s backstop [dispatched]; (6) usage.rs probe_key stats credential files on UI thread every 30 s probe (bounded, accepted); (7) dock_idle catalog compare cheap.

## Opt-in gates after full-diff review (afac59010bb0f37ba / a0bd4f98543b36052) UNBUILT
gpu_select.rs: DiscreteOverIntegrated gated by SelectionInput.prefer_discrete (FLAMEWM_GPU_PREFER_DISCRETE=1, default off = old pick); tests split flag-off/on. device.rs literals need the new field (dispatched). dock.rs/usage.rs: slide-backdrop reuse behind FLAMEWM_DOCK_SLIDE_BACKDROP_REUSE=1 and env var in ProbeKey (writer a0bd4f98543b36052 completed; result text not relayed, verify by diff).

## device.rs prefer_discrete wiring (a247ca005a45af531) UNBUILT
Both production SelectionInput literals (plan ~391, recover ~431) now pass gpu_select::prefer_discrete_enabled(); test literals already false/true. Open note: the tie-break key min_by_key(Reverse(scanout), integrated, dev_id) now uses the real sysfs integrated bit even with the flag off; verify against the old internal-panel proxy if hybrid default pick must be bit-identical to .44.

## GPU tie-break restored flag-off (a2c63f007705dbb97) UNBUILT
device.rs gpu_facts(caps, prefer_discrete): flag off feeds cap.internal_panel (0.2.44 proxy), flag on feeds sysfs cap.integrated; test flag_off_tie_break_uses_the_044_panel_proxy_on_a_hybrid_fixture. Default hybrid pick now equals .44. Pending: lock launcher (a83aa8410fc986160), fence audit (aed1b1347eacc0ff4), marquee damage_plan (a08845cb15841f0c5), pointer-capture audit (a07ca8647bacb7b9d).

## Stale fence / resume audit (aed1b1347eacc0ff4) UNBUILT
No stale fence/IN_FENCE survival (resume.rs:14 cancels watches; mod.rs:1895-1909 quiesce bumps generation; mod.rs:1462 rejects stale gen; fence_tracker.rs:25-28; frame_pacing.rs:76-81). First flip not skipped (startup.rs:236-243, events.rs:58). commit_power while paused: queue drained later by paint (outputs.rs:158-160, mod.rs:1929), both resume paths render_all. ONE FIX: resume.rs kept_fd_resume (~26) and rebuild (~140) now remove retry_token before clearing retry_scheduled so a pre-pause retry timer cannot fire after resume. No test (needs calloop). FOLLOW-UP: quiesce in mod.rs:1881 should also remove retry_token (owner of drm/mod.rs).

## Pointer-lock audit (a07ca8647bacb7b9d) + lock launcher (a83aa8410fc986160) UNBUILT
P0 INPUT DEFECTS (static): (1) focus.rs:130-135,:206-210 layer/popup keyboard focus calls set_focus without on_keyboard_focus_changed(previous): old Locked/Confined stays active; (2) xwayland.rs:1326-1332 same; (3) drm/events.rs:398-404 drop_capture_for_pause never deactivates smithay constraint; (4) pointer.rs:1198/capture.rs:372 release only if window_wl_surface(previous) is Some; (5) capture.rs:306-332 hidden-cursor owner adopts pointer focus; (6) no sync_pointer_constraints after focus change for idle pointer. OK paths: Alt+Tab commit via set_focus->on_keyboard_focus_changed->release_constraint; session lock. UNVERIFIED: window destroy, DPMS, minimize, fullscreen exit (audit dispatched). Fix writer dispatched.
LOCK LAUNCHER: session_lock.rs LockPolicy/LockTrigger/lock_launch_plan/spawn_lock_client (default off, +6 tests); logind.rs fake-bus session_lock_queue_tests; init.rs hook dispatched (+ quiesce retry_token removal).

## Marquee tile damage plan (a08845cb15841f0c5) UNBUILT, NOT WIRED
damage_plan.rs: changed_tile_strips (LCS-changed command bounds + 24 px margin, merged; None on clip/unbounded), plan_tile_damage(old,new,viewport,backdrop_refresh,max_percent)->Empty|Strips|Full (50% cap, backdrop refresh->Full, LCS cell cap 2^20->Full), tile_damage_enabled(region, FLAMEWM_RENDER_TILE_DAMAGE==1) default OFF; 8 tests. KEY FINDING: region_paint_enabled already defaults ON for Desktop role, so today's Full comes from another gate (region_too_large / backdrop_or_clip / surface_backdrop_changed / new_commands_ineligible): check FLAMEWM_PLAN output before wiring. Limitation: Text command_bounds spans whole row. NEXT: wire into render.rs (owner), text-width hint, then frame capture (needs build).

## Lock launcher hooked (a69b0295a024acff7) UNBUILT
drm/init.rs: LockPolicy from FLAMEWM_LOCK_ON_LOGIND (via parse_lock_on_sleep) + lock_on_sleep; env client/default client read once; Session.Lock and PrepareForSleep call lock_launch_plan, spawn_lock_client only on Some and never while a lock surface is live. Default off. mod.rs quiesce removes retry_token before clearing retry_scheduled (matches resume.rs). RISK: spawn is async, so the locker may not paint before quiesce releases the sleep inhibitor: lock-before-suspend not guaranteed visible; needs a wait-for-lock-surface or inhibitor hold (design + build to verify).

## Pointer constraint release on focus (a8f01985a6718711d) UNBUILT
capture.rs: set_keyboard_focus_released(surface, serial) releases old window's constraint only when focus really changes then on_keyboard_focus_changed(previous); choose_release_surface falls back to pointer.current_focus() when previous no longer resolves (+test); release_pointer_constraint_for_pause. state/focus.rs:129-136,204-211 layer/popup focus and xwayland.rs:1326-1329 route through it; drm/events.rs drop_capture_for_pause releases the constraint first. Audit 5: apply_pointer_capture already reaches sync_pointer_constraints, no extra sync. OPEN: resume (events.rs ~380) calls refresh_capture() only, not apply_pointer_capture(): idle pointer won't re-lock until motion (dispatching); release_constraint flushes one relative batch during pause.

## Resume re-apply pointer capture (a7da059e126c74b38) UNBUILT
drm/events.rs: LogindEvent::Resume and ActivateSession call state.apply_pointer_capture() after refresh_capture() (reacquire game lock without motion; desktop pointer re-synced in place, no warp). capture.rs release_pointer_constraint_for_pause discards the pending relative_motion batch and its timer (take_timer + loop_handle.remove) instead of flushing while paused. COMPILE CHECKS: take_timer (state/mod.rs:395) and relative_motion (state/mod.rs:746) visibility from capture.rs; `let _ = ...take()`. Cross-review a4ca6aac62bf8bc51 pending.

## Marquee tile damage wired (a7f77f4c165afaa8d) UNBUILT, default OFF
Live Full gate (static): damage_plan.rs:915 (exact_area*2 > output_area) reached from render.rs:399; strips from stroke_coverage_xor (render.rs:359) and when empty the area falls back to the whole bbox, so a viewport-spanning marquee trips it. region_too_large (409-411) is dead by default (FLAMEWM_REGION_BASE_LATCH default on). Other Full gates on count-changing toggle: 1210-1221 clip push/pop, 376-380 no_local_diff, 385-400 new_commands_ineligible. Wiring: tile_damage_env_override (1145), tile_damage_strips (1161, union of tile+stroke strips, None when flag off/no old list/translucent unsupported), render.rs:373-382 calls it only after plan_region_paint returned Region. 5 tests (tile_strip_wiring_tests). NOT COVERED: when plan_region_paint itself returns Full, flag cannot help. Text width hint not done (needs Xft shaping). Confirm live gate with FLAMEWM_DEBUG_PLAN=1 after build.

## Remaining pointer paths audit (ab6f6e0ecadb4c3d1) static
F1 window destroy/unmap of last hidden-cursor owner: handlers.rs:1191-1194 and xwayland.rs:2015-2017 set focused=None then refocus(); set_focus(None) skips capture_owner_transition (focus.rs:255,294) so HIDDEN_CURSOR keeps dead surface, desktop cursor stays invisible until a client sends an image (constraint itself fine: smithay drops on destroy). F2 fullscreen exit (handlers.rs:1126, xwayland.rs:2357, reapply_fullscreen_on 1263-1291): windowed X11 window keeps hidden cursor neither drawn nor captured. F3 minimize ok; F4 DPMS clean; F5 Alt+Tab commit clean (edge: pick destroyed between prune and Activate -> F1); F6 no deferred re-activation. NOT AUDITED: output unplug (drm/events.rs:350), X11 fullscreen request (xwayland.rs ~1551), idle_notify.rs:79. Fix writer dispatched.

## Destroy / fullscreen-exit cursor fix (ab65cf3ea657b7936) UNBUILT, F1 done, F2 partial
F1: capture_owner_transition() after refocus() in handlers.rs ~1193 and xwayland.rs forget_x11 ~2015. F2: capture_owner_transition() in reapply_fullscreen_on !on branch only; the cursor reset needs hidden_capture_ok (capture.rs:189, private) exposed; `owner` in that fn is an output name not a WindowId. Finisher dispatched (capture.rs + handlers.rs).

## Fullscreen-exit cursor reset (a89d43a01ba29ac0c) UNBUILT
capture.rs: pub(crate) drop_hidden_cursor_if_not_allowed(id) clears HIDDEN_CURSOR + default_named cursor + refresh_cursor_status only when owner==id && !hidden_capture_ok(id) (hidden_capture_ok stays private); pure hidden_owner_released(owned, allowed) + test; handlers.rs reapply_fullscreen_on !on calls it before capture_owner_transition(). P0 INPUT static chain now complete except: output unplug, X11 fullscreen request body, idle_notify.rs:79 unaudited. Cross-review a4ca6aac62bf8bc51 pending.

## Cross-review pointer/lock/resume (a4ca6aac62bf8bc51) UNVERIFIED, 9 findings
1 dead_code COMPOSITOR_LOCK_LAUNCHER/lock_client_available non-drm build; 2 lock-before-suspend does not wait (init.rs:380-389): hold inhibitor until lock_surface or ~2 s; 3 permanent blackout if locker dies (session_lock.rs:489-503, no relaunch): bounded relaunch 3/60 s, never unlock; 4 clamp_enabled kill switch ignored by capture_owner_transition (pointer.rs:1276-1298); 5 doc/behaviour mismatch on COMPOSITOR_LOCK_LAUNCHER vs FLAMEWM_LOCK_ON_LOGIND; 6 duplicate lockers on repeated Lock signal (init.rs:344-346): pending Instant; 7 read-order focus.rs:322-327; 8 rustfmt width in session_lock.rs; 9 HARDWARE: confirm switcher card never draws on a non-fullscreen output (drm/mod.rs scanout_candidate ~563-600). Verified OK: Copy derives, move_cursor_plane exists (smithay compositor/mod.rs:2548), record_draw u128, LockBus complete, quiesce bumps generation, no reentrancy into release_constraint. Fix writers dispatched: session_lock.rs, drm/init.rs, pointer.rs+focus.rs.

## Kill switch / read order (a37d9e5f0cd34571f) UNBUILT
Finding 4 REJECTED with evidence: clamp_enabled (capture.rs:48-54, FLAMEWM_POINTER_CAPTURE_CLAMP=0) is documented to guard only the clamp, lock-hint warp and warped re-delivery; owner-transition cursor reset (pointer.rs:1294-1298) is outside it by design; an early return would break the Jedi cursor restore. Finding 7: focus.rs pin_focus_to_lock reads self.focused into `previous` before keyboard.set_focus (defensive; self.focused not assigned on that path).

## session_lock.rs review fixes (a7640cf7ba23a1148) UNBUILT
dead_code allows; COMPOSITOR_LOCK_LAUNCHER doc states real gating; LockSpawnHandle + take_exited() (AtomicBool), spawn_lock_client_tracked() (reaper sets flag on exit/spawn failure), spawn_lock_client() kept as unit wrapper; pure relaunch_allowed(history, now) (3 per 60 s); long code lines reflowed; 3 tests. OPEN: drm/init.rs (writer abf31a7867e1126d8 running) must switch ~349/382 to spawn_lock_client_tracked and poll take_exited + relaunch_allowed, else the blackout fix is inert; prune_dead_locks unchanged; a few comment lines >100 cols (rustfmt does not wrap comments).

## init.rs lock hook fixes (abf31a7867e1126d8) UNBUILT
Sleep inhibitor held after a locker spawn until lock_surface live or 2 s (50 ms calloop Timer; shared finish_sleep_quiesce; sleep_quiesced now Rc<Cell<bool>>); lock_spawn_pending suppresses duplicate spawn 5 s on Lock and PrepareForSleep; pure spawn_suppressed/hold_inhibitor + sleep_hold_tests; default no-spawn path unchanged. Finding 5: session_lock.rs doc was fixed to the real gating. COMPILE RISK: timer closure borrow of state.lock_surface(). Relaunch wiring dispatched.

## Relaunch wiring (ad98ea797c601a458) UNBUILT
init.rs track_lock_spawn stores handle+plan+Instant in Rc<RefCell<LockRelaunch>>, arms 250 ms Timer; poll_lock_relaunch relaunches only when session_locked && lock_surface().is_none() && relaunch_allowed; never unlocks; logs per relaunch/limit. NOTE timer keeps polling until the current client exits even after normal unlock. LockCommand: Clone / handle signatures checked by grep only.
## DELIVERY (user choice) 
Copied EXISTING flamewm_0.2.45_amd64.deb to /run/media/linsaftw/KINGSTON/ (built 20:50, never verified, contains NO V14 source). V14 source is unbuilt; no new package made.

## GS-3 DmaBufCopy wiring plan (a50a3d2999cef27fb) static scout
Failure enum gpu_select.rs:311-320 (DmaBufCopy{connector} :319 never constructed, allow(dead_code)); recover arm :403-406 already downgrade_route(connector) (:284-298, DmaBuf->CpuUpload that output only, logs once via dmabuf_downgrade_line); wrappers device.rs:437-448 RenderDecision::recover, :487-497 recover_render. note_offload_failure render/multi_gpu.rs:357-364 drops the WHOLE pool: wrong target for per-output copy error. dmabuf.rs:1063-1066 import error must NOT map to DmaBufCopy. NOT FOUND: paint-time cross-GPU copy call; locate via rg 'render_to_dmabuf|copy_framebuffer|blit' drm/mod.rs render/. Plan: map copy Err -> Failure::DmaBufCopy{connector} -> device::recover_render; modifiers (GS-2) not on OutputRoute. TESTS: gpu_select (DmaBuf->CpuUpload only; no-op on InPlace/CpuUpload/unknown connector), device (recover_render logs once), multi_gpu (copy failure does not bump RebuildBackoff).

## Unplug / X11 fullscreen / idle audit (a3ed79c8dcfb441b8) static
(a1) drop_outputs outputs.rs:977-992 leaves first_frame_deadline + retry_token/retry_scheduled live: stale deadline governs new surfaces after rebuild; (a2) fullscreen windows on removed output keep fullscreen record, mode lease, hidden-cursor owner (only retire_output moves them); (a3) connector hot-unplug while seat active: path not traced; (a4) empty layout_outputs fallback in on_motion unconfirmed. (b5) xwayland.rs:1540-1545 note_fullscreen stores fullscreen size on Leave; (b6) CoversOutput->Explicit gives Edge::None so windowed rect never saved (xwayland_fullscreen.rs:130-136); (b7) silent return at :1530. (c) idle_notify no lost wake; drm/input.rs:138-143 duplicates zero-delta rule; absolute motion/tablet hover keep DPMS awake (policy question). Fix writers dispatched (outputs.rs/state/outputs.rs; xwayland.rs/xwayland_fullscreen.rs/drm/input.rs).

## Switcher veto + cadence order audit (acdc7992ddf940dc2) static
PART 1: no leak on static path. No fullscreen focus: card_bound_for_focus(false)=None -> switcher_card_overlaps(None)=true -> veto on every output (control/switcher.rs:280-282; scanout_overlay_veto.rs:26-27) == HEAD. Fullscreen focus: shell clamps card into fullscreen output (shell switcher.rs:98-104,417), WM bound = whole rect of window_output_name(focused); outputs don't overlap so other outputs keep scanout; whole-output bound over-vetoes (safe). GAPS: (1) shell snapshot focus vs WM focus lag: card may land on X while WM bound is Y -> X scans out unvetoed; (2) fullscreen output missing from shell snapshot -> shell falls back to panel P (shell switcher.rs:121-139,405) while WM bound is A -> P unvetoed with card painted; (3) window_output_name uses window rect (state/mod.rs:1413) vs shell window.output: equality assumed. HARDWARE/TEST: assert card output == WM-vetoed output.
PART 2 CADENCE (key): default order vblank(drm/mod.rs:3319) -> early callbacks only if FLAMEWM_EARLY_CALLBACK=1 -> paint 1931 -> draw_pass 2506 -> render budget 2933-2938 -> frame_sync_wait 2971-2972 -> queue_frame 2978 -> frame callbacks 2694 (AFTER queue) -> events.rs:989-1019. Throttle 0.9P=15.0 ms @60Hz not the cause. Model: s_k=V_k-B (B render budget, drm/mod.rs:969-974); callback t=s_k+r, r=paint+wait+queue; client window = P-r. Worst commit->flip ~P+B (~21 ms @B=4). MECHANISM for 30 FPS look: if r+g>P (g client delay after callback) commit lands V_(k+2), next callback follows that pass => steady 2-vblank period. AMPLIFIER: legacy Wait branch (non-exportable fence, mod.rs 2971-2975) with flag off: render_budget=max(estimate,vblank) (sync.rs:218-224) so bounded wait can block a full vblank, r->P, window->0. PROPOSAL: flip_capped_budget(sync_wait_budget(estimate),floor,until_flip) on legacy branch, or default early callback after A/B. Implemented OPT-IN only: FLAMEWM_LEGACY_WAIT_CAP=1 (writer dispatched). A/B plan: CADENCE_DIAG=1 with {baseline, EARLY_CALLBACK=1, LEGACY_WAIT_CAP=1, both}; compare C1 (vblank delta queue->present), C2 (render+wait)/P, C3 callback phase.

## X11 fullscreen record (a45c8fab1f7774d09) UNBUILT
xwayland.rs fullscreen_request stores windowed size only on Edge::Enter via pure remembered_size (xwayland_fullscreen.rs, +2 tests); one-time (std::sync::Once, per process) eprintln when X11 window gone; drm/input.rs PointerMotion uses counts_as_activity_event(&event) computed before the match moves event. Finding 6 NOT a bug: model.rs:1288 set_fullscreen_on saves fullscreen_restore_rect only for Normal/Snapped/Maximized->Fullscreen; CoversOutput->Explicit re-save would store the output rect. OPEN: xwayland.rs:1487 and :1655 still call note_fullscreen with probe/current size unconditionally (same stale-size risk, needs review). drop_outputs writer a0486226f81e585f6 pending.

## drop_outputs timers + fullscreen reset (a0486226f81e585f6) UNBUILT
outputs.rs drop_outputs removes first_frame_deadline + retry_token, clears retry_scheduled; after sync_pointer_layout resets fullscreen (reapply_fullscreen_on(id,None,false)) and drop_hidden_cursor_if_not_allowed for windows whose fullscreen_owner was a removed output; pure owned_by_removed + removed_owner_tests. on_motion with empty layout falls back to primary output_rect (output_layout.rs:119): sane. REGRESSION RISK: drop_outputs runs on every device reset/re-acquire and rebuild does not restore fullscreen => secondary fullscreen windows would drop to windowed each reset; narrowing writer dispatched.

## Legacy wait cap, opt-in (a180f13f0f79a36ee) UNBUILT
sync.rs: FLAMEWM_LEGACY_WAIT_CAP=1 (OnceLock) + pure legacy_wait_budget(capped, estimate, floor, until_flip, _vblank); render_budget legacy branch uses it; flag off byte-identical (sync_wait_budget(estimate).max(floor)); 6 tests; module doc = A/B note with FLAMEWM_EARLY_CALLBACK. Spec note: when until_flip-2ms < floor the deadline wins. BLOCKER (dispatched): drm/mod.rs ~2927 computes until_flip only under early_callback_enabled(); must also compute it under legacy_wait_cap_enabled().

## until_flip under wait cap (a97e27488fc9cf32b) UNBUILT
drm/mod.rs ~2927 until_flip now computed when early_callback_enabled() || legacy_wait_cap_enabled() (sync.rs:177 pub(super)); both off => None. cadence_diag untouched. The opt-in cadence A/B matrix is now complete in source: baseline, FLAMEWM_EARLY_CALLBACK=1, FLAMEWM_LEGACY_WAIT_CAP=1, both, each with FLAMEWM_CADENCE_DIAG=1 (needs build + hardware).

## drop_outputs narrowed (ac3c61412f30e8a38) UNBUILT
outputs.rs: drop_outputs keeps timer cancels only; new pub(crate) reset_fullscreen_on_gone_outputs(state, live_names) (owner not in live set => reapply_fullscreen_on(false) + drop_hidden_cursor_if_not_allowed); owned_by_removed tests the live set. Caller edits dispatched: resume.rs rebuild() after scan_connectors; events.rs on_primary_lost after drop_outputs with &[]. PauseKind::Gone intentionally no reset.

## Fullscreen reset callers (ab609bf1e3d468016) UNBUILT
resume.rs rebuild() calls reset_fullscreen_on_gone_outputs(state, &live_names) after scan_connectors; events.rs on_primary_lost calls it with &[] after the drm borrow is released. Unchecked: whether reapply_fullscreen_on re-borrows drm internally during rebuild.
## USER REQUEST (2026-12-10): borderless windows + Alt+Enter => true fullscreen, not requiring mouse capture
alt_return_route (input/keyboard.rs:138) toggles only when fullscreen_now || asked_fullscreen; borderless windows that never asked fullscreen forward the key. Writer dispatched to add a `borderless` fact (borderless_detached() or covers output) and verify no capture predicate blocks the toggle. UNBUILT.

## USER Alt+Enter + CS capture round (UNBUILT)
Alt+Enter: keyboard.rs two-way toggle (x11_fullscreen early-forward removed; borderless fact; no capture input); xwayland_fullscreen.rs Intent::Left stops leave-bounce (CoversOutput re-entry); keyboard.rs clear_stale_swallow + focus.rs set_focus calls forget_swallowed_keys on focus change. CS capture after desktop switch: capture.rs release_unfocused_capture_owner + RELEASED_OWNER, set_focus/handlers/xwayland call it, pointer.rs Managed arm withholds pointer focus from released owner (click-to-focus kept). Open: pub(crate) HIDDEN_CURSOR owner accessor for exact cursor_reset_on_owner_change; game re-capture needs client cursor resend; compile checks (keyboard_on closure, filter borrows).

## Exact cursor reset (ad2a59dc5cd05d0b7) UNBUILT
capture.rs hidden_cursor_keeps_keyboard(); pointer.rs cursor_reset_on_owner_change(hidden, owner_keeps_keyboard) = hidden && !owner_keeps_keyboard (hover input dropped; resets on the capture_owner_transition itself). Re-lock on return: no change needed, apply_pointer_capture->sync_constraints_for_focus re-activates persistent constraints once pointer is over the owner; oneshot locks are gone after release (a oneshot-lock game must re-request).

## note_fullscreen review (a8e9eb0f58aa9d752) UNBUILT, read-only
xwayland.rs:1487 stores probe size every edge on purpose (feeds size_changed); :1662 map store safe (forget_fullscreen on Remove). Alt+Enter compositor leave reaches explicit_request(off) => Intent::Left via set_fullscreen_id(false)->x11_fullscreen_request: hook exists. Both open items closed, no edits.
## Switcher card output (ae34d5bff1b4bd80d) UNBUILT
control/switcher.rs: pure card_bound_for_focus(fullscreen, focus_rect, outputs) via output_layout::output_for_rect (largest overlap); missing/no-overlap output => None so veto holds; 5 tests. Note: switcher_card_bound as read earlier used output_rect_on(window_output_name); verify the writer's final body replaced it consistently on first build.

## Cross-review round (aa588607d127241df) UNBUILT
FIXED by me: keyboard.rs fallback_tests import clear_stale_swallow (compile error); borderless coverage arm now requires Mode::Normal (maximized/snapped Wayland terminals keep Alt+Enter). OPEN low: (a) Forward route returns before shortcut-registry lookup so a user Alt+Return binding is dead when Forward; (b) set_focus forget_swallowed_keys during Toggle can orphan the Alt+Return release to the new client; (c) unverified whether XWayland/XGrabKeyboard auto-creates a shortcuts inhibitor for games (would Forward Alt+Enter): grep X11 grab path.
## Scout shell/desktop (a15bd21362dbc4244): 8 ranked findings; writers dispatched: widgets samples-only redraw, slots/refresh gating, dock revision + icon ids.

## Desktop slots/refresh gating (a050138c7dc4e9f91): NO EDITS, scout ranks 2/7/8 largely already cheap
launcher_icon/desktop_item_label borrow (no alloc), SlotInputs::matches allocation-free, sync_menu/conversion_preview/poll_persist early-out. Residual: sync_rename_editor and sync_drag_ghost write visible(false) every sync while closed; a last-hidden flag needs DesktopState (main.rs owner). Low share; deferred.

## Alt+Enter inhibitor/fallthrough (a2df6c7e44458275c) UNBUILT
No X11 shortcut inhibitor exists (smithay Wayland protocol only; xwayland.rs has no inhibit/XGrab): XWayland games are NOT blocked by an inhibitor, so that residual is closed. keyboard.rs: AltReturnRoute::Registry added (non-toggle presses fall through to registry lookup; switcher/inhibitor still Forward; Toggle returns early); swallowed keycode re-inserted after dispatch when a focus change cleared it (release no longer orphaned). No default registry Alt+Return, no double fire.
## GS-3 (af2fc2624e9ddb3cd): gpu_failure.rs created, integration dispatched (afe0e3a6ee76f4df3).
## Dock (a0d783ac61422ff49): dock_icon_node_id table; catalog revision dispatched (a224f371e65b9ff61).

## Widgets samples-only (a4458e8f2c4d27122) + dock catalog revision (a224f371e65b9ff61) UNBUILT
desktop widgets/render.rs: samples-only branch (sample_slots/reads_samples), key_is_current split, clock/calendar fast path without widget clone; samples.rs count_cpus only while cpu_count==0; 3 tests. Proof obligation for first build: samples-only output == full path for sample slots. sample_key cheapening dispatched (a5918b66dd53388ed).
applications app_catalog.rs: AtomicU64 revision bumped on replace + revision() + revision_refetch_needed (weak monotonic test); shell app/dock.rs dock_idle compares DockStage.catalog_revision, fetch only on change; shell dock.rs icon_node_id pub (bin crate cannot reach lib pub(crate)); table length MAX_SLOTS=24, 24..31 fall back to format!.

## sample_key O(1) (a5918b66dd53388ed) UNBUILT
desktop widgets: Samples::commit() hashes drawn values, bumps generation on change (end of refresh); sample_key = SampleKey(generation) O(1); key_is_current compares generation; removed memory_key/memory_is_current/rates_match; 4 generation tests. Touched outside list: widgets/mod.rs (SampleKey tuple(u64), PartialEq/memory_text_eq removed), widgets/tests.rs (commit() before sample_key). Open: samples-only vs full-path equivalence is a comment proof obligation; verify no other user of removed helpers (rg memory_text_eq|rates_match) on first build.
## X11 renderer scout (a38f54b904608cbe0): top: live_backdrop XGetImage+hash 20Hz, note_damage unfiltered, canvas.crop allocs. Writer a49d5d4560f4c3c7b + scout ad1e64491b3f7036c running.

## GS-3 wired (aa4e8506b2cefaad0) UNBUILT
drm/mod.rs: Drm gains render_decision, cross_failure_streaks, cross_failure_generation (cfg multi-gpu); settle count feeds Drm::note_cross_copy_failures which downgrades a DmaBuf route once via device::recover_render (Failure::DmaBufCopy); init.rs moves the local decision into Drm; gpu_failure.rs dead_code allow removed (tests need --features multi-gpu); gpu_select keeps allow(dead_code) for non-multi-gpu builds. Risks: RenderDecision/CopyPath paths assumed in scope; streak reset in drop_outputs/rebuild dispatched.

## Streak reset (a5254ef180ac1a18c) UNBUILT
outputs.rs drop_outputs (cfg multi-gpu): clears cross_failure_streaks, cross_failure_generation = next_surface_generation(); resume.rs rebuild already goes through drop_outputs, kept_fd_resume keeps surfaces. GS-3 source-complete pending first build.

## Backdrop damage filter + crop reuse (a49d5d4560f4c3c7b) UNBUILT
live_backdrop.rs: damage notify reads drawable via XDamageNotifyFields; pure damage_relevant skips note_damage when the cached frame rect misses the backdrop (unknown rect stays relevant); canvas.rs CropScratch + crop_into_with (Scaled path reuses taps/line buffers) with reused-scratch equality test; desktop.rs DesktopLayer scratch + crop_into (crop kept as allocating wrapper). NOT DONE: XGetImage readback skip on empty damage (unsafe: stack/geometry changes; capture_drawable_rect in backdrop/mod.rs); caller backdrop_shape.rs:131 still uses crop (writer dispatched). Unverified: drawable == frame assumption (if wrong the event stays relevant: safe).
## Scout render.rs/event_loop (ad1e64491b3f7036c): ranked ConfigureNotify refresh, hover rebuild, Full fallback, motion dispatch. Writers: event_loop (a0fec6de40f20d048), hover delta design (a7eda2f095f21e55c).

## Hover delta design (a7eda2f095f21e55c) static, NO CODE
Premise partly wrong: scene is already memoized per node (PaintNodeCache/paint_memo, scroll.rs:413-432); hover change misses cache_valid (render.rs:273-278) but replays node commands. Remaining O(scene) = assembly pass + stroke_coverage_xor/plan_region_paint old/new diff (render.rs:322-392). Plan: (1) scoped composition measure first (clip_chains, order filter, out assembly, diff) -- needs a build; (2) only if emission is significant: hover_delta_nodes(old,new)->Option<[u32;2]>, per-node spans in CachedPaint (app/mod.rs:109), splice only for contiguous, clip-stable, non-container nodes, else full rebuild; FLAMEWM_RENDER_HOVER_DELTA=1 default off; invariant delta==full. Else cut the diff instead (e.g. diff only around spans). NOT implemented: unmeasured risk > benefit.

## backdrop_shape crop (a78698004a89b12b6): NO EDIT, correct
desktop_backdrop crop runs once per popup first show (not per repaint), Vec is mutated then dropped; threading an out-buffer would touch popup_backdrop_words/popup_backdrop_for for a cold path. Kept allocating crop. crop_into/CropScratch still serve the repaint path in desktop.rs.

## Event loop (a0fec6de40f20d048) UNBUILT
window_backdrop.rs: ConfigureKey(x,y,w,h,above) + configure_requires_refresh(prev,new) + WindowBackdropState.last_configure; event_loop.rs ConfigureNotify marks stale/refresh only on key change (first always); release reuses first hit_test only when no dispatch ran; hover_dispatch_needed + HOVER_OWNERS_TRACK_POSITION=true (behavior identical, item 4 NOT reduced: needs a per-owner position-sensitivity flag). Unverified: whether the backdrop depends on stacking (above included conservatively); window_backdrop.rs 31 KB only partly read.
## Dispatched: cross-review abb2364f41f6d8897, wm-x11/platform scout ad1f55a0aa38d09a8, HANDOFF/CHECKPOINT docs a23ab2a4d64f77a9d.

## X11 zoom early-out (a737583612e9520d9) UNBUILT
wm-x11 zoom_transform.rs: IDENTITY/is_identity/needs_apply(level,last_sent_identity,force); apply() returns early at level 1.0 once identity was sent (skips get_geometry + query_pointer every reactor turn), clears LAST on that path; return to 1.0 sends identity once; 5 tests. No geometry cache at zoom!=1.0 (unsafe without ConfigureNotify hook). Scout ad1f55a0aa38d09a8 ranks 3-5 writers a4479293bc3360c11 (pointer queries), a38550f738a16ed22 (desktop metadata echo + geometry cookies) running.

## Desktop-metadata echo + geometry cookies (a38550f738a16ed22): NO EDIT, correct
lib.rs:265 get_geometry(..).is_ok() only reports queueing (cookie dropped), not blocking; pipelining would add a reply wait and change results. events.rs:616-637 cookies already pipelined (one RTT); PropertyNotify carries no value so an echo is indistinguishable from an external write without reading. Scout items 3 and 4 dropped.

## X11 edge-drag pointer reuse (a4479293bc3360c11) UNBUILT
wm/pointer.rs tick_edge_drag(cached, drained_events): reuses the turn's QueryPointer sample only on the same pending edge with zero drained events; EdgeSample + pure edge_tick_needs_query + 3 tests; event_loop.rs call sites :119/:137 pass sample+drained count, drain_pumped_events now returns the count. Hot-corner query NOT reducible (XIRawMotion has only deltas, no root_x/y). RISK: with corners/shake off and no grab the reused sample may be stale by the hook duration (ms): needs runtime check.

## Cross-review (abb2364f41f6d8897): fixed by me, UNBUILT
Fixed: widgets/tests.rs struct-update on private `drawn` (E0451) -> default+assign; shell app/dock.rs test import catalog_idle_stale (E0425); widgets/paint_test.rs missing samples.commit() after cpu_percent set; drm/mod.rs drop(pool) before note_cross_copy_failures (borrow). Dispatched: samples-only path dead with per-second clock (render.rs). OPEN: init.rs:119 `let mut decision` unused_mut on non-multi-gpu builds (warning); switcher.rs:268 comment says empty list -> no bound but only empty pointer_layout yields None. Review verified OK: Drm field cfg gating, gpu_failure, crop_into/_with equality, XDamageNotifyFields offsets, catalog revision, icon_node_id.

## Samples-only path with clock (a414cf1b550f65603) UNBUILT
render.rs: wall-time slot loop extracted to sync_wall_time_slots; samples-only branch drops the key.time==time_key gate, redraws wall-time slots when time changed (calendar skip kept), stores key.time. No pure test (needs a UiDocumentAccess document).
