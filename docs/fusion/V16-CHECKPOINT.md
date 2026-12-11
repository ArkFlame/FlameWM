# V16 checkpoint (overnight fusion, ZERO builds)
Baseline SHA at V16 start: 6e972fff6991dfa24e3621868921f154c3aab1f9 (branch wip/overnight-v15, local; push blocked by the pre-push cargo fmt hook, not bypassed).
Provider: SubQ Savant 1.4 requested; no SubQ agent/tool/model discoverable (ToolSearch "subq savant" empty; no agent/settings/plugin entry). Fallback in force: native Claude agents. OpenCode MCP: no new delegations from V16 on.
Ownership transfer: OpenCode Terra runs already in flight were NOT aborted (killing mid-edit risks half-written files). They finish under their original single-file ownership; results are harvested by native Claude and reviewed. In flight at V16 start: mxidix7u (frame-source book.rs + profiler point.rs), mxidiv3q (image-core decode_cache.rs), mxidisrl (window-core lib.rs top snap), mxidht3y (settings_persist.rs), mxidhtej (audio-helper), mxidhtos (removable_mounts.rs), mxidi57z (dock_backdrop.rs), mxidi7hx (render/mod.rs), mxidi99a (render/backdrop.rs), scouts mxidcgv6 xwayland, mxidcl6r caches, mxidcnaq switcher/capture review, mxidcpo1 cadence, mxidczrn session/portals, mxidd3i8 marquee, mxidd75f shell UI, mxiddwon/ddy7g/ddzm8/de12s/de41o crate scouts. Native a4e45ad968e7b01ee owns xwayland_fullscreen.rs + fullscreen lines of xwayland.rs.
Unrelated OpenCode runs (b14-r3-*, pool:u124) belong to other projects/sessions; ignored.
V15 state: see V15-QUEUE.md / V15-CHECKPOINT.md (UNBUILT).

## Checkpoint 2026-12-11 (native agents, SubQ free limit still refusing new runs)
All work above is local commits on wip/overnight-v15, UNBUILT, no build/test/rustfmt run. Push still blocked by the pre-push cargo fmt hook (not bypassed). Index: see V16-QUEUE.md V16-001..049.
Landed (all UNBUILT): frame-source lease tokens (022); resize configure no-poll hold + deadline flush + ack-commit settle (023,039,040); exact tile damage (025); capture lifecycle: switcher releases capture, hidden owner restore, no clamp teleport, resync paths (034-036,038); Alt+Enter borderless restore, capture-aware toggle, per-output guard (043); pointer-press wake swallow opt-in (029); PendingFrame tracker inert wiring (030); failed-scanout key on buffer with budget (028); configurable scanout enter frames (032); opt-in borderless-cover scanout candidate (033,037); OSD/assistant idle (044); shortcut result drain (045); titlebar src-only move + capture buffer reuse (049).
Decisions awaiting the user: panel scanout exemption needs a real panel identity (046); inhibitor exemption for Alt+Enter (041 defect 4); Alt+Return on constraint-holding windows (048 item 4); python3 in scripts/version, check, lint, release-gate, pre-push guard; 60->30 FPS needs runtime A/B (024, 026: A0 baseline, A1 LEGACY_WAIT_CAP, A2 PREPAINT_CALLBACK, A3 both, with FLAMEWM_CADENCE_DIAG=1).
First build-return risks: 048 open items, 023 resize latency, 037 namespace guess, 038 hand-wrapped fmt (run cargo fmt once, review diff), thread-local/borrow items in capture.rs, Cell::take (Rust >=1.73).

## Checkpoint 3 (2026-12-11, native Claude, ZERO builds)
Baseline SHA: 6e972fff6991dfa24e3621868921f154c3aab1f9 (branch wip/overnight-v15). Covers V16-050..107 since Checkpoint 2. Owners: native Claude for every entry below (scouts, writers, reviewers, coordinator fixes). No SubQ or OpenCode run was started in this range. Nothing below is built, tested, rustfmt-checked or runtime-verified. Status tags: UNBUILT = edit landed; SCOUT = static finding, no edit; REVIEW = compile review, edit only where stated.

### Landed edits since Checkpoint 2 (all UNBUILT)
- 051 X11 pipelined reads: wm-x11 switcher_thumb_x11.rs, wm/events.rs, manage.rs, wm/mod.rs, construct.rs, switcher.rs.
- 052 pending-frame counter: drm/pacing.rs, drm/mod.rs (cap default stays 1).
- 053 XWayland map reads and dock poll throttle: xwayland.rs.
- 054 is_capturing() read-only: capture.rs, keyboard.rs, scene.rs.
- 056 + 060 + 066 + 069 depth-aware FlipFifo and flag alignment: state/frame_pacing.rs, drm/mod.rs, drm/events.rs, drm/outputs.rs, drm/resume.rs, state/mod.rs, state/tests.rs.
- 061 render-x11 text allocation fixes: external_drawable.rs, external_decoration.rs, xft/fallback.rs.
- 062 explorer wake/tick coalescing and reapers: explorer main.rs, workers.rs; control/ports.rs (power reaper thread); screenshot record.rs.
- 064 VRR exit hold, kept-fd resume, cached power props, hotplug settle: drm/vrr.rs, drm/mod.rs, drm/resume.rs, drm/outputs.rs, drm/init.rs.
- 068 FLAMEWM_CALLBACK_BEFORE_WAIT=1 (opt-in, default off): state/frame_pacing.rs, state/mod.rs, drm/mod.rs, drm/init.rs.
- 071 + 073 settings observer key, display_order fsync, EDID range cache, pool_dirty: flamewm-wm main.rs, session-core display_order.rs, drm/outputs.rs, drm/init.rs.
- 075 + 077 + 078 per-output scanout feedback and per-output hint slots: drm/outputs.rs, dmabuf.rs, handlers.rs.
- 079 shell idle-wake reductions: flamewm-shell app/timers.rs, app/usage.rs, app/projection.rs, notification_host.rs.
- 081 fixed missing UiDocumentAccess import in timers.rs (was a HIGH compile error).
- 082 + 083 shell/desktop allocation cuts: flamewm-desktop drag.rs, state.rs, events.rs, slots.rs; flamewm-shell switcher.rs, icon_loader.rs, task_slots.rs, icon_binding.rs.
- 085 remote-fs exit backoff: flamewm-remote-fs transport.rs.
- 087 cadence diag counters (env-gated): drm/cadence_diag.rs, drm/mod.rs.
- 090 cache bounds: flamewm-shell icon_loader.rs (PENDING_PER_TARGET_CAP=32), flamewm-render-core glyphs.rs (batch eviction for fallbacks).
- 092 + 093 X11 property pipelining: third_party/smithay xwm/surface.rs (+ FLAMEWM-PATCH.md), wm-x11 wm/events.rs, event_pump.rs, xwayland.rs, wm/window_state.rs. 093 fixed a nonexistent x11rb PropertyState import.
- 095 + 096 + 097 capture lifecycle: input/pointer.rs, input/capture.rs, handlers.rs, control/switcher.rs.
- 099 + 101 GL per-frame reuse: render/mod.rs, render/titlebar.rs, render/dock_backdrop.rs.
- 103 borderless cover fullscreen restore: model.rs, model/tests/fullscreen.rs.
- 105 outline ring skipped for Fullscreen and borderless cover: render/titlebar.rs, render/mod.rs, render/outline_tests.rs.
- 107 covering_fullscreen uses rect_covers_output (>= output rect): scene.rs.
Scouts and reviews with no edit: 050, 055, 057 (comments only), 058, 059, 063, 065, 067, 070, 072 (review), 074, 076, 080, 084, 086 (cadence, supersedes 024/026), 088, 089, 091, 094, 098, 100, 102, 104, 106.
Declined or skipped by design, recorded in queue: 056 cap stays 1; 068 is opt-in; 066/069 deliberate depth-1 deviation (park/wake drop stale FIFO entry: verify no stuck frame after retry escalation).

### Compile-risk list (re-verify on build return, static reading only)
- 051: Cookie held across calls; test constructors gained a render field; Xvfb #[ignore] tests needed.
- 052: flip_clock_now_ns &mut vs & coercion; smithay queue_frame may refuse a second queue; mode-change reset may admit one extra frame.
- 053: let-chains, Option::is_none_or, try_into to [Vec<u32>;3] (rust-version 1.89 covers them).
- 056: copy_within on [Option<FlipSlot>;4]; super::frame_pacing::FlipFifo path from state::tests.
- 062: matches!/tick_clear near main.rs ~595; closure ~521 must stay move; Write in scope for wake_tests.
- 064: let-chain in commit_power; PowerProps derive Debug needs drm property::Handle: Debug; calloop TimeoutAction::ToDuration; iter_mut borrow vs &drm.device.
- 066: hand-counted model array (OPS 18); wrapped lines in explorer main.rs 462/606.
- 068: Some(&[rect]) coercion; self.occluded beside surfaces.iter_mut(); `index` inside render_and_record!.
- 069: closure capturing state.output_power while state.screencopy_pending is taken.
- 071: u32::from(connector::Handle); pool_dirty moves into udev and settle closures; RawSettingsKey PartialEq over SettingValue; AppearanceMode Copy.
- 075/077/078: ScanoutOutput Copy+Hash; output_name_of and Output::name() must return the same string; current_feedback_snapshot cfg_attr.
- 079: closure annotation Result<bool,String>; thread_local const{}; FileStamp fields may warn never-read under denied warnings.
- 082/083: &Cow<str> -> &str deref at callers; Cow vs &str PartialEq.
- 087: smithay::utils::Clock::<Monotonic> resolution; on_queued closure borrowck in the Ok arm; static [None; OUTPUT_SLOTS] const init.
- 092/093: x11rb::cookie::Cookie path and reply_unchecked signature in smithay; value32 closures in window_state.rs.
- 095/096: RefMut deref assignment in capture.rs; relative_order_tests are source-text tests and will break on any reformat of flush_relative_motion/release_constraint/switcher bodies.
- 097: switcher_step holds RefMut guards on Service while flush_relative_motion runs; runtime BorrowMutError not ruled out for the send path (V16-098 says no, by reading only).
- 099 + 101: mem.copy_from_slice length equality (guard added in 101); Ok::<_,Infallible>(vec![full]) inference; in-place titlebar repaint keeps MemoryRenderBuffer id.
- 101: CommitCounter needs PartialEq+Debug (test repaint_feedback_with_no_visible_change_skips_the_buffer).
- 103: Managed init in constructor, reset in clear_fullscreen_state; cover-exit arm drops the Mode::Normal guard (safe only because cover entry is Normal-only).
- 105: Mode and outline_allowed via use super::* and pub use titlebar::*.
- Whole range: rustfmt --check is NOT clean. Known diffs in drm/cadence_diag.rs, drm/mod.rs, drm/init.rs, frame_pacing.rs, state/mod.rs, handlers.rs, dmabuf.rs, drm/outputs.rs (about 56 long lines), shell timers.rs. Run cargo fmt once on build return, then review the diff.

### Open items
1. 60 -> 30 FPS A/B (V16-086, supersedes 024/026). Matrix: A0 baseline, A1 FLAMEWM_LEGACY_WAIT_CAP=1, A2 FLAMEWM_PREPAINT_CALLBACK=1, A3 A1+A2, A4 FLAMEWM_CALLBACK_BEFORE_WAIT=1, A5 A4+A1. Read FLAMEWM_CADENCE_DIAG=1 counters c1_delta, c2_ratio, c3_phase, c4_lost, c5_qlat_max_us, c6_gap2 on one clip per arm. Corrections found: H1 callback throttle is inert on DRM (send_frame_callback predicate is always true); H2 default callbacks already go before the per-output loop, so A1/A2 compare against an early baseline. Lost-vblank mechanism is the working hypothesis. Needs a real session; no runtime evidence exists yet.
2. Cross-GPU copy gap (V16-074 item 5): smithay MultiFrame falls back to CPU copy_framebuffer/map_texture when the target has no texture. Possible full CPU readback on the multi-GPU path. HIGH risk; needs a CPU-copy counter before any change. Not started.
3. Oneshot lock re-arm (V16-094 item 2, V16-095 skipped 2): smithay destroys the oneshot constraint on release and it cannot be reactivated, so a visible-cursor locked game gets no clamp on return. Clamp-only restore needs a new capture mode. Not started; check SDL re-request behaviour with a real client.
4. X11 dirty _NET_WM_STATE batching (V16-053 skipped 5, V16-050 item 5, V16-091 item 4): medium risk, placement order, and in the XWayland deadlock class (V16-050 warning). Needs a live XWayland session before any change.
5. python3 in scripts/version, check, lint, release-gate and pre-push guard. USER DECISION NEEDED. Not touched by this checkpoint.
6. Yellow gap: source NOT identified (V16-106/107). Hypothesis H3 is the blue-light amber veil (default blueLightFilter 40, overlay alpha 0.1, pushed last). H1 and H2 were ruled out by reading. Recapture with blueLightFilter=0 and default, same 1280x720 game frame, plus logs of covering_fullscreen and fullscreen_phase. Requires a runtime frame.
7. Marquee list damage: control/service.rs:416-423 unions edges into one bbox (V16-102 G4). Fix needs a list-based damage model in state/redraw.rs (note_scene_damage is private, merge_scene_damage is a deliberate bbox union). Skipped in V16-103. Multi-rect SceneDamage (V16-104 B) is LOW priority.
8. Pre-push blocker: cargo fmt --check fails (rustfmt diffs above). The push is blocked by the pre-push hook. It is NOT bypassed. The branch has local commits only.
9. Other user decisions still open: Alt+Return on constraint-holding windows (V16-048 item 4, V16-094 item 4); panel scanout exemption needs the real panel layer namespace (V16-046: SHELL_PANEL_NAMESPACE "flamewm-panel" is a placeholder, so FLAMEWM_SCANOUT_IGNORE_PANEL cannot fire for the real panel); inhibitor exemption for Alt+Enter (V16-041 item 4).

### Next actions
1. Build return (user-run, no cargo here): cargo fmt once, review the diff, then rebuild and run the existing tests. Re-verify the compile-risk list above.
2. Runtime checks in order: capture lifecycle (Alt+Tab release, Alt+Enter round trip, borderless cover restore), resize smoothness (023/039/040), stuck resize, FlipFifo at depth 1 (no stuck frame after retry escalation), multi-output feedback dump (075/077).
3. 60 -> 30 FPS A/B matrix A0..A5 with FLAMEWM_CADENCE_DIAG=1, one clip per arm, read the counters listed in open item 1.
4. Yellow gap: blueLightFilter=0 recapture, then decide between the veil and a new source.
5. Get the user decision on python3 in the scripts, then unblock the pre-push hook through a real fmt pass, not a bypass.
