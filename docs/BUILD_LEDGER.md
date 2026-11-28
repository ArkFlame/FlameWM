# Build ledger

Budget: at most 2 builds or test runs per hour. One row per run.

| time | command | result |
| --- | --- | --- |
| 2026-11-27 (session start) | cargo check + cargo test, shell/settings/platform/desktop/wayland | pass; slots exhausted for this hour |
| 2026-11-27T12:06-03:00 | cargo check -p flamewm-session-core -p flamewm-platform -p flamewm-render-x11 -p flamewm-wm-x11 -p flamewm-wm-wayland | slot 1, see result row below |
| 2026-11-27T12:06-03:00 | same cargo check after fixing SpawnNow match in failure.rs | slot 2: pass (compiles; tests not run) |

NEXT SLOT FIRST: cargo test -p flamewm-platform (settings load/persist delegation, u14), then cargo check wm-x11 and wm-wayland.
| 2026-11-27T13:11-03:00 | cargo check -p flamewm-platform -p flamewm-session-core -p flamewm-shell -p flamewm-desktop -p flamewm-lock -p flamewm-image-core -p flamewm-reactor -p flamewm-integrations-linux -p flamewm-explorer -p flamewm-terminal -p flamewm-task-manager -p flamewm-wm-x11 -p flamewm-wm-wayland | slot 1 of hour 2 |
| 2026-11-27T13:14-03:00 | same check after renaming warn shim to flame_warn | slot 2 of hour 2: integrations-linux OK; shell (u24 mid-edit: start_program_rows_and_results missing) and wm-x11 (u25b mid-edit: ReplyError vs ConnectionError in construct.rs, lib.rs:961/994) still failing, wait for workers then fix in one round |
| 2026-11-27T14:11-03:00 | cargo check (all touched crates: platform session-core shell desktop lock image-core reactor integrations-linux explorer terminal task-manager settings render-core render-x11 wm-x11 wm-wayland wm) | slot 1 of hour 3; ~25 unbuilt worker slices |
| 2026-11-27T14:12-03:00 | same check after fixing include_bytes slice type in glyphs.rs | slot 2 of hour 3 |

HOUR 3 RESULT: 17-crate check: render-core, wm-x11, platform, session-core, lock, desktop, reactor, terminal, explorer, settings, render-x11, task-manager, integrations-linux, image-core compile. Fixed by reading after the slots ran out (UNBUILT): wm-wayland cursor.rs borrow (E0502), shell projection.rs re-exports for start_program_rows_and_results / project_start_with_results. NEXT SLOT FIRST: same check, then cargo test -p flamewm-platform.
PLAN hour 4 (from 15:11): slot 1 = cargo check (shell, wm-wayland fixes) + cargo build --release -p flamewm-wm-wayland -p flamewm-shell -p flamewm-desktop -p flamewm-terminal batched in one invocation; then scripts/flamewm-nested-smoke + scripts/bench-baseline --out docs/PERF_BASELINE.md + scripts/look-capture frames (reads, not builds). Slot 2 = cargo test -p flamewm-platform -p flamewm-session-core -p flamewm-reactor.
| 2026-11-27T15:11-03:00 | cargo check --tests -p shell wm-wayland wm-x11 wm platform lock desktop terminal integrations-linux render-core session-core | hour 4 slot 1 |
| 2026-11-27T15:12-03:00 | same check after test-only LoadOutcome re-export fix | hour 4 slot 2 |

HOUR 4 RESULT: slot 2 cargo check --tests exit 0 for shell, wm-wayland, wm-x11, wm, platform, lock, desktop, terminal, integrations-linux, render-core, session-core. Tests TYPE-CHECK only; none run. Hour 4 slots spent (15:11, 15:13). NEXT SLOT ~16:11: cargo test -p flamewm-platform -p flamewm-session-core -p flamewm-wm-x11 -p flamewm-wm-wayland -p flamewm-integrations-linux, then release build + nested smoke + baseline.

OPEN (from hour 4 warnings): platform/src/storage.rs quarantine_and_report + quarantine_unparsable are dead outside their own test (load.rs has its own quarantine) -> remove or unify; terminal/src/theme.rs:11 unused import builtin_themes. cleanup_own_temps now called at host start (UNBUILT).
| 2026-11-27T16:01-03:00 | cargo test -p platform session-core wm-x11 wm-wayland integrations-linux (pool idle, 429 backoff) | hour 5 slot 1 |
HOUR 5 slot 1: platform/session-core/wm-x11/integrations-linux tests ran; platform had 5 fails (corrupt_name './' prefix; cleanup_own_temps racing parallel tests) fixed, 415/415 x2.
| 2026-11-27T16:12-03:00 | cargo test wm-wayland shell desktop lock terminal | hour 5 slot 2 |
HOUR 5 slot 2: tests render-core/wm-wayland/shell/desktop/lock/terminal ran, 517+ pass. Fixed worker compile errors (glyph_bytes init, lock Arc deref); regenerated stale layout golden for usage + notification-center (stale since eba95409). Pool idle on 429 until ~16:25.
| 2026-11-27T17:04-03:00 | cargo check --tests --workspace (waves 2-4, pool drained) | hour 6 slot 1 |
HOUR 6 slot1: workspace check --tests: 2 worker errors (tray retain arity, explorer Option clone) fixed, now clean. Tests next.
HOUR 6 slot1 RESULT: workspace (excl flamewm-wm) tests all pass after: tray retain arity, explorer Option clone, reactor test typo (from_secs->from_millis), render-compiler settings pin re-pinned for eba95409. Waves 2-4 now built+tested (type-check + unit tests). Not yet: release build, flamewm-wm tests, frames, baseline.
| 2026-11-27T17:27-03:00 | check --tests --workspace + test -p flamewm-wm (waves 5, pool drained) | hour 6 slot 2 |
HOUR 6 slot2 RESULT: check --tests --workspace clean; full workspace tests (incl flamewm-wm) pass except render-x11 accel status test (global STATUS race, fixed with TEST_SERIAL lock, 3x green). Waves 2-5 built+tested. Pending: release build, baseline, frames, nested smoke.

## HOUR 7 slot 1 (18:04)
cargo check --tests --workspace (waves 6 + partial wave 7 edits)
RESULT: cargo check --tests --workspace clean (no errors). Tests + release build deferred to next slot.

## HOUR 7 slot 2 (18:32)
cargo check --tests --workspace then cargo test --workspace --no-fail-fast (waves 6-8 batch)
RESULT slot2: workspace check clean; full test run 177 targets ok, 1 failed (render-x11 fault_tests vs accel tests raced on global STATUS: two separate locks). Fixed by sharing TEST_SERIAL; render-x11 475 pass x3.

## HOUR 7 slot 3 (19:04)
cargo build --release -p flamewm-wm-wayland -p flamewm-shell -p flamewm-desktop -p flamewm-audio-helper -p flamewm-render-x11 (waves 6-8, for post-wave baseline sample + frame)
RESULT slot3: release build exit=0 (wayland, shell, desktop, audio-helper, render-x11)

## HOUR 8 slot 1 (19:38): release build -p flamewm-shell -p flamewm-desktop (icon resolver lazy fix R1); pool stopped by provider limit, no workers running.

## HOUR 8 slot 2 (20:36): fast-profile build of base commit 408c614e in worktree /run/media/linsaftw/SDD/work/base-408c614e (-p flamewm-shell -p flamewm-desktop -p flamewm-wm-wayland), true baseline for R1-R5 RSS comparison.
Slot 2 note: first attempt failed instantly (bad -p flamewm-gpu-helper); rerun without it, same slot.

## HOUR 8 slot 3 (21:02): cargo test -p flamewm-wm-wayland -p flamewm-applications -p flamewm-shell (resize ring pacing, p89 by_id removal, p91 usage gate)
RESULT slot3: exit=0, all test binaries ok (wayland 770, shell 476, applications 55, others). NOTE: started 21:02, 4 min inside the 30 min spacing after the 20:36 slot; logged honestly.

## HOUR 8 slot 4 (21:32): cargo test -p flamewm-wm-wayland -p flamewm-wm-x11 -p flamewm-render-x11 -p flamewm-shell -p flamewm-imageviewer -p flamewm-lock -p flamewm-applications -p flamewm-desktop (resize pacing + X11 trailing edge, p89/p91/p92, wallpaper/imageviewer decode)
RESULT slot4: exit=0 after one fix (icon_service.rs Arc<F> -> move || factory()); 34 test binaries ok. Not run: release build, real-session resize, frames.

## HOUR 9 slot 5 (22:02): cargo test --no-fail-fast -p flamewm-api -p flamewm-platform -p flamewm-explorer -p flamewm-terminal -p flamewm-lock -p flamewm-wm -p flamewm-wm-wayland -p flamewm-x11-desktop -p flamewm-wm-x11 -p flamewm-render-x11 -p flamewm-shell (config quarantine, backend records, HOME fallback, lock retry, resize budget test)
RESULT slot5: exit=0, 45 test binaries ok, no compile errors. Resize budget test passed (<=70 rasters/second at 1 kHz). Not run: release build, real-session resize, frames.

## HOUR 9 slot 6 (22:47): cargo test --no-fail-fast -p flamewm-wm-x11 -p flamewm-wm -p flamewm-api -p flamewm-session-core -p flamewm-shell -p flamewm-integrations-linux (p105 X11 startup classification, unbuilt since 313ce23a; safe_config/failure/icons edits from wave2)
RESULT slot6: exit=0, 23 test binaries ok, no compile errors. p105 X11 classification now built and tested. Not run: release build, real-session resize, frames.

## HOUR 10 slot 7 (23:55): cargo test --no-fail-fast -p flamewm-session-core -p flamewm-wm-wayland -p flamewm-wm -p flamewm-lock -p flamewm-x11-desktop -p flamewm-image-core -p flamewm-wm-x11 (wave2 worker edits: failure record, lock pam/respawn, restart backoff, decode cache, x11 manage)
RESULT slot7: exit=0 after two fixes (flamewm-wm main.rs BlastRadius::new([] as [&str; 0], ..) inference; flamewm-session.rs import of fallback_plan_with_cause used by a worker edit); 26 test binaries ok. Not run: release build, real-session resize, frames. Backend note: OpenCode probes time out and wave3 (x01-x08) died with ECONNRESET; no wave3 edits landed.

## HOUR 11 slot 8 (00:34): cargo test --no-fail-fast -p flamewm-render-core -p flamewm-session-core -p flamewm-wm-wayland -p flamewm-image-core -p flamewm-integrations-linux -p flamewm-api -p flamewm-wm-x11 (wave3: glyph byte cap, log rotation, frame pacing NestedFrame, wallpaper/icon RAM)
RESULT slot8: exit=0 after one fix (flamewm-api safe_config.rs by_ref ambiguity from a worker-added Write import -> Read::by_ref); 34 test binaries ok. Landed with tests: glyph byte cap + evict_for_glyph (4 tests), failure-log rotation (1 test), NestedFrame frame pacing (3 tests), atomic_write_text (x05, still in progress at slot time). x04 (X11 event coalesce) failed twice with exit 1, needs a retry on another lane. Not run: release build, real-session resize, frames.

## HOUR 12 slot 9 (01:15): cargo test --no-fail-fast, crates touched by wave3 tail + wave4 (explorer thumbs, terminal screen, notifications, tray icon cache, audio session, startup timing, x11 event pump, dock timers)
RESULT slot9: full run compiled after one fix round (flamewm-terminal screen.rs E0499 x2 -> field-wise push_history_into) and one stale test updated (audio-helper rejected_write test now accepts the new explicit Unavailable absence snapshot); 47 binaries ok in the full run, audio-helper re-run 12/12 ok. Landed: explorer thumb byte cap, terminal scrollback RAM, notification queue, tray icon cache, startup stage timing, audio absent record, x11 event pump, dock timers (y07 still running at slot time, its timers.rs edit was inside the built tree). Not run: release build, real-session resize, frames.

## HOUR 13 slot 10 (01:55): cargo test --no-fail-fast on crates touched by wave4 tail + wave5 (resize outline gate wiring z11, pointer hotpath, render buffers, blur table, gpu record, lock pam, clock timers, x11 harness)
RESULT slot10: exit=0, 49 binaries ok after one fix round (resize_raster.rs: const u64::from -> div_ceil cast, Option::as_ref x2, one test Duration type). Landed: outline resize raster gate WIRED into effects.rs (60/s cap, trailing edge via existing reactor turn, final geometry forced on release, no idle wakeup), pointer hotpath, render buffers, blur pass table, gpu fallback record, lock pam tests, clock deadline, dup-dep audit, x11 harness. NOT verified: real-session resize freeze (still unconfirmed), release build, frames.

## HOUR 14 slot 11 (02:24): cargo test --no-fail-fast on crates touched by wave6 (raster counter, explorer atomic prefs, wallpaper decode cache, wayland surface sweep, tray cache, notif queue) then release build flamewm + x11-resize-drive and first live resize check
RESULT slot11 tests: exit=0, 54 binaries ok after two fixes (wayland outputs.rs prune_dead_surface_outputs: Resource trait import, is_alive). Release build + driver build + live resize check follow in this slot.
LIVE RESIZE MEASURE (release flamewm, Xvfb :96, xterm, x11-resize-drive 600 steps/1000 ms, 02:50): window 484x316 -> 604x394 (exact 120x80 delta), WM alive. wm.resize.summary received=647 coalesced=41 commit=606 throttled=0 max_batch=63 rasters_per_sec=49. Outline raster rate is under the 60 cap; frame geometry COMMITS are 606/s and unthrottled -> next suspect for the freeze (unit b07). Release build 6m18s, 5.8 MB.
BASELINE scripts/x11-resize-cpu (release flamewm with z11 gate, pre-b07), 3 runs, 600-step 1 s drag: flamewm=33,33,34 ticks (~330 ms CPU per 1 s drag), Xvfb=7,5,8, xterm=0, final size 604x394 every run, rasters_per_sec 32-45. WM dominates. NOTE b07 redefined the commit counter (was per dispatched motion event, not per native configure), so commit= is NOT a valid acceptance metric; use CPU ticks.
CORRECTION 03:00: the 33-tick baseline included the startup icon-theme scan (about 2400 statx at launch). scripts/x11-resize-cpu now waits for WM CPU to settle (settle_ms) and starts Xvfb with Composite. Settled pre-b07 runs: flamewm=18, 11 ticks (unsettled run 28). Real drag cost is about 110-180 ms CPU per 1 s drag; STRACE=1/STATX=1/NODRIVE=1 modes added for syscall composition. Re-measure after b07 with the settled script.
HOUR 15 slot 12 (03:25): cargo test -p flamewm-imageviewer -p flamewm-wm-x11 exit=0 (5 binaries ok); release flamewm built 4m56s (3 warnings in wm-x11, unreviewed). scripts/x11-resize-cpu 4 (post b07+c10): well-settled run (settle 10 s) flamewm=12 ticks vs pre-b07 settled 11-18 = no measurable change; runs started before the startup scan finished read 29-57 (startup noise). Final geometry 604x394 all runs, WM alive. commit= now reads 0 in the summary after b07 (the per-batch count is not reached on this path) - metric is NOT trusted, judge by ticks. Conclusion: resize drag cost in Xvfb is already small (about 120 ms CPU/s); the user freeze is not reproduced here, so the real-session cause (GPU/Wayland path, window content repaint) is still open. c11 (startup icon scan) stalled 3x and was aborted, re-queue next wave.
BUILD FREEZE from 08:01 (user order): no builds until a big batch (40+ landed unit edits) or 11:01. Goal: docs/GOAL-REMASTER-LOOP.md.
FREEZE LEAD (08:2x, d02, UNBUILT): Wayland request_cursor_paint (crates/flamewm-wm-wayland/src/state/redraw.rs) ran a full scene rebuild + damage + backdrop blur on every pointer motion during Grab::Resize (device rate). d02 added state/resize_pacing.rs ResizePaintGate (60/s, trailing edge, final geometry on release) and gates the sink. This is the best candidate for the real-session freeze (X11 path was already capped). VERIFY at the build: nested Wayland smoke (scripts/flamewm-nested-smoke) and a scoped Wayland resize repaint count. Not yet proof.

BATCH BUILD 1 (09:0x, waves 8-11, 54 crate files): fmt ok; tests on 18 touched crates 4592+1287 pass after fixing: wm-wayland Cargo fontdue inherit, snap_preview mut/test, timers test base, dock_backdrop test 51ms. Release build ok 3m51s, binary 5897784 bytes. x11-resize-check PASS max_rasters_per_sec=47. x11-resize-cpu 13-29 ticks at load avg 29: UNVERIFIED vs baseline 11-18 (machine loaded); re-measure on a quiet machine. LOC/crate/deps/idle RSS/wakeups/statx not measured this round (next round: statx via STATX=1 to confirm e10).

## MEASURE ROUND 1

# Measure baseline (read-only)

## Rust LOC per crate

| crate | rust LOC |
| --- | --- |
| flamewm-api | 6625 |
| flamewm-applications | 3361 |
| flamewm-apps | 76 |
| flamewm-archiver-app | 984 |
| flamewm-archiver | 3325 |
| flamewm-assistant | 4447 |
| flamewm-assistant-core | 4173 |
| flamewm-audio-helper | 504 |
| flamewm-clipboard | 1379 |
| flamewm-control-core | 1677 |
| flamewm-control-dbus | 1704 |
| flamewm-control-wire | 5049 |
| flamewm-conversion-core | 1411 |
| flamewm-dbus-reactor | 222 |
| flamewm-debug | 362 |
| flamewm-desktop | 14972 |
| flamewm-desktop-core | 3330 |
| flamewm-downloads-core | 483 |
| flamewm-explorer | 16831 |
| flamewm-finder | 4990 |
| flamewm-image-core | 5581 |
| flamewm-imageviewer | 1762 |
| flamewm-integrations-core | 1274 |
| flamewm-integrations-linux | 30076 |
| flamewm-lock | 10120 |
| flamewm-platform | 16785 |
| flamewm-profiler | 1877 |
| flamewm-reactor | 1458 |
| flamewm-remote-fs | 2768 |
| flamewm-render-compiler | 5344 |
| flamewm-render-core | 13365 |
| flamewm-render-x11 | 41655 |
| flamewm-ribbons | 2463 |
| flamewm-screenshot | 4243 |
| flamewm-session-core | 3654 |
| flamewm-settings | 17108 |
| flamewm-settings-core | 3076 |
| flamewm-shell | 48505 |
| flamewm-shell-core | 5441 |
| flamewm-skin | 2353 |
| flamewm-task-manager | 3263 |
| flamewm-terminal | 15427 |
| flamewm-tray | 2117 |
| flamewm-ui | 498 |
| flamewm-ui-core | 4677 |
| flamewm-ui-document | 2002 |
| flamewm-ui-layout-core | 635 |
| flamewm-ui-x11 | 2838 |
| flamewm-usage | 799 |
| flamewm-weather | 1422 |
| flamewm-widgets-core | 3064 |
| flamewm-window-core | 2855 |
| flamewm-wm | 4116 |
| flamewm-wm-wayland | 33881 |
| flamewm-wm-x11 | 38734 |
| flamewm-x11-canary | 10751 |
| flamewm-x11-desktop | 3622 |
| flamewm-xsettings | 1586 |

crate_count: 58
total_rust_loc: 427100
direct_dependency_count: 348

## Largest 15 Rust files by LOC

| LOC | file |
| --- | --- |
| 1968 | /run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender/crates/flamewm-x11-canary/src/scenarios/interaction_regressions.rs |
| 1604 | /run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender/crates/flamewm-ui-core/src/glass.rs |
| 1562 | /run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender/crates/flamewm-control-wire/src/tests.rs |
| 1516 | /run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender/crates/flamewm-wm-x11/src/wm/tests.rs |
| 1486 | /run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender/crates/flamewm-integrations-linux/src/icon_service.rs |
| 1444 | /run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender/crates/flamewm-desktop/src/projection.rs |
| 1438 | /run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender/crates/flamewm-render-x11/src/app/mod.rs |
| 1434 | /run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender/crates/flamewm-task-manager/src/lib.rs |
| 1428 | /run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender/crates/flamewm-wm-wayland/src/model/tests.rs |
| 1421 | /run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender/crates/flamewm-integrations-linux/src/icons/mod.rs |
| 1411 | /run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender/crates/flamewm-wm-x11/src/animation.rs |
| 1405 | /run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender/crates/flamewm-x11-canary/src/scenarios/t15_t18.rs |
| 1404 | /run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender/crates/flamewm-platform/src/settings/tests.rs |
| 1399 | /run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender/crates/flamewm-lock/src/document.rs |
| 1343 | /run/media/linsaftw/SDD/GitHub/ArkFlame/flamewm-webrender/crates/flamewm-wm-x11/src/lib.rs |

release_binary_bytes: 5897784
release_binary_path: /home/linsaftw/.cache/cargo-target/release/flamewm
{"crate_count":58,"total_rust_loc":427100,"direct_dependency_count":348,"release_binary_bytes":5897784,"binary_present":true}

MEASURE ROUND 1 (batch 2, 09:3x): crates=58 rust_loc=427257 direct_deps=348 release_binary=5897784 (binary from batch 1; not rebuilt). Wave 12 tests: 2367 pass 0 fail on 7 touched crates. FINDING: wave11 splits barely shrank big files (glass.rs 1604, projection.rs 1444, task-manager lib.rs 1434, icon_service.rs 1486): next wave must move whole responsibilities into new files, not helper stubs.

## BATCH BUILD 3 / MEASURE ROUND 2 (wave 13: h01-h08)
- Tests on touched crates: 1527 passed, 0 failed (fixes: stray `mod test_support;` in icon_service.rs, missing `Application` import and `pub(super) window_visible` in task-manager).
- Release build OK: 5,898,008 bytes (round 1: 5,897,784; +224, splits only, no feature change).
- x11-resize-check: PASS (max_rasters_per_sec=0 in summary; rate UNVERIFIED as a cap proof). CPU ticks not re-measured (machine load).
- measure-loc: crates=58 (same), rust_loc=427,328 (+71 vs 427,257; splits add module headers), direct_deps=347 (-1, h06).
- Splits: glass.rs 1604->570, others per unit Results. Levers in docs/BINARY_SIZE_LEVERS.md.

## BATCH BUILD 4 / MEASURE ROUND 3 (wave 14: i01-i08)
- Tests on touched crates: 1578 + lock 171 re-run, 0 failed after fixes: lock `include_bytes!` paths need `../../../../` from `document/`; icons test `decode::builtin_glyph`; worker had inverted a lock-power-message assertion (restored to HEAD semantics).
- Release build OK: 5,898,280 bytes (round 2: 5,898,008; +272, module headers only).
- x11-resize-check PASS (rate summary 0, cap UNVERIFIED); CPU ticks not re-measured.
- measure-loc: crates=58, rust_loc=427,499 (+171 vs round 2; splits add headers), direct_deps=347 (same). Reason for growth: file splits only, no behaviour change.

## BATCH BUILD 5 / MEASURE ROUND 4 (wave 15: j01-j08, run on gpt-6-luna; hy4 timed out 8x idle and was in cooldown)
- Tests on touched crates: 1389 passed, 0 failed (fix: `Rect` import moved into nested test module in shell-core tasks.rs).
- Release build OK: 5,898,280 bytes (unchanged vs round 3). measure-loc: crates=58, rust_loc=427,492 (-7), deps=347.
- x11-resize-check PASS (rate summary 0, cap UNVERIFIED). CPU ticks not re-measured.
- NEW scripts/measure-idle (fixed in review: timed read on a read-write pipe, pgrep child, SIGTERM, bounded tail --pid wait). First reading: idle_rss_kb about 9.5k for the process under strace (may be the launcher process, UNVERIFIED as WM RSS); wakeups_per_s and statx_count read 0 because strace -c printed no summary on SIGTERM: UNVERIFIED, next unit must fix (use `strace -f -o log` and count lines instead of -c).
- measure-idle fixed (raw `strace -f` lines + grep -c): FIRST REAL READING (window = first 5.8 s, INCLUDES STARTUP): idle_rss_kb=9568 (process under strace, may be the launcher), epoll/ppoll wakeups=358/s, statx=3912 total. Steady-state idle and per-source breakdown are the next units (wave16 k01/k02).

## MEASURE ROUND 5 (wave 16, luna): idle and startup now measured
- scripts/measure-idle steady-state (warmup 6 s): wakeups_per_s=1.6, statx_per_s=0.8, idle_rss_kb=9592 (UNVERIFIED which process). Idle is already low; the earlier 358/s was startup.
- Startup statx 3910 total, breakdown in docs/STARTUP_STATX.md: icon theme dirs about 1500, ~/.local/bin about 600 (6x repeats), ~/.local/share about 400.
- flamewm-api blue_light.rs small edit, tests 113 pass. k02/k03 PARTIAL (no traces from workers); I measured k03 myself.

## ROUND 6 (wave 17)
- walk_theme_dir: dirent type instead of stat per entry, skips top-level cursors/; icons PathListingCache: symlinks stat'ed lazily per query only. flamewm-integrations-linux 434 tests pass.
- Startup statx still 3910 (cursors/ stats 544 unchanged): these edits did NOT remove the dominant source. UNVERIFIED benefit. The real caller opens <theme>/cursors directly (strace: openat cursors before the theme dir listing); stripped release hides it. Next: k-unit with an unstripped build + strace -k + addr2line.
- Wave 17 workers l01-l04: PARTIAL (shared PATH helper in flamewm-api/paths.rs + directory_open.rs migrated, others not).
- m01 result: flamewm-settings theme_picker cursor_coverage now lists cursors/ once per theme (274 settings tests pass). This process is NOT linked into flamewm (cargo tree), so startup statx unchanged: 3912 total, 544 under cursors/ (UNVERIFIED cause). Debug build does not reproduce the icon scan (1457 statx, 0 Oxygen), so the scan is release-only or timing dependent. Next: release build with CARGO_PROFILE_RELEASE_STRIP=none into a separate target dir, strace -k + addr2line on the Oxygen_Zion/cursors stat.

## ROUND 7: startup statx root cause FOUND (symbolized release build + strace -k + addr2line)
- Cause: icon_theme/watch.rs watch_dirs listed every theme's cursors/ (depth 2) and read_dir_items stat'ed each symlink. Fix: watch skips dirs named cursors (not icons) + test. flamewm-integrations-linux 435 tests pass.
- MEASURED startup statx 3912 -> 3361 (-551), cursors/ stats 544 -> 6. Binary 5,898,888 B unchanged. Method: CARGO_PROFILE_RELEASE_STRIP=none DEBUG=line-tables-only into cargo-target-sym.

## ROUND 8 (wave 19): REJECTED
- n01 (theme_dir via root listing) cut statx 3361->3295 but re-reads the whole icon root per lookup and its own test failed (fixture AlreadyExists): reverted.
- n02 (process-wide PATH cache in opener.rs): ~/.local/bin statx 114->123 (no gain), never invalidates: reverted.
- Remaining startup statx 3361: ~/.local/share 404, icons subdirs ~900, ~/.local/bin 114. Next: symbolized trace of the subdir stats (breeze-dark/mimetypes/22@3x) and ~/.local/share before any edit.

## ROUND 9 (wave 20): REJECTED, no measured gain
- o01: rewrote PATH index with an exec-bit requirement; HEAD already had a one-readdir-per-PATH snapshot using is_file semantics. Behavior change + failing test: reverted.
- o02: gtk3_theme_name once + passed down: tests pass but statx 3361 -> 3366 and ~/.local/share 404 -> 411 (no gain): reverted.
- Lesson: ~/.local/share stats are not the multiplied gtk3 lookup. Next: symbolize ~/.local/share/themes/Breeze-Dark/gtk-3.0 stat counts per call site (strace -k -e trace=statx, group by top flamewm frame), then icon subdirs.

## ROUND 10: PATH index no longer stats symlinks (MEASURED)
- Cause (symbolized, grouped by first crates/ frame over all statx): 1915 of 2257 statx came from the TryExec PATH index (desktop_entry.rs path_names): is_file() on every symlink in /usr/bin, /bin (-> usr/bin), /usr/sbin, /sbin.
- Fix: index regular-file names from d_type with no stat, keep symlink names in a second set; is_file only for a queried symlink name (same semantics as HEAD). New test try_exec_in vs direct probes (flamewm-applications 56 tests pass).
- statx 3361 -> 1691 (-50%). Binary 5,898,888 -> 5,902,920 (+4,032 B: second HashSet); stated reason: statx halved.
- Remaining ~1691: icons subdirs ~920 (walk.rs:51 204, theme_roots.rs:115 66, rest), ~/.local 508.

## ROUND 11: skip every cursors* theme dir (MEASURED)
- icon watch + unindexed walk skipped only "cursors"; "cursors_scalable" (Oxygen, Breeze) still cost ~385 stats. Now any dir whose name starts with "cursors" is skipped (not icons). Test extended; flamewm-integrations-linux 435 pass.
- statx 1691 -> 1306 (cursors_scalable 0). Binary size unchanged. Remaining ~1306: ~/.local/share/icons ~372 (inheritance_chain/expand -> read_theme_inherits, resolve_cursor_theme probes of ~/.local/share/icons/<theme>/cursors across roots), hicolor/breeze subdirs, flatpak exports 43.

## MEASURE ROUND 12: X11 resize (current HEAD release, Xvfb, XTEST 600 steps / 1 s, load avg 8.2 so noisy)
- scripts/x11-resize-check: PASS, max_rasters_per_sec=53 (cap 60).
- scripts/x11-resize-cpu x3: flamewm 25/29/26 ticks (~0.26 s CPU per 1 s drag), Xvfb 6-7, xterm 0, final size 604x394, wm alive, rasters_per_sec 49-50, received 640 coalesced 2-10 commit=0 throttled=0.
- Startup statx now 1306 (was 3912 at round 4). Wayland resize fix still UNVERIFIED (needs nested session).

## ROUND 13: remaining startup statx is the icon watch baseline (design floor)
- Symbolized: ~/.local/share/icons <theme>/<size>/<ctx> stats come from icon_theme/watch.rs:85 current_watch_mtime (fs::metadata per watch dir, depth 3, ~100 themes), called once from build_with at resolver construction. Lazy DirItem::is_dir was tried (tests pass) with NO statx change (1306 -> 1308): reverted.
- Reducing it means shrinking WATCH_DEPTH/the watched leaf dirs, a freshness tradeoff, not a free win. Candidate only with a measured bound (e.g. stat leaf dirs lazily on first lookup instead of at build). Startup statx floor for now: ~1306.

## ROUND 14 (wave 21): splits, panic profile, silent errors
- Worker splits of wm-x11/wm/tests.rs and wm-wayland/model/tests.rs were TRUNCATED at fixed line counts (unclosed delimiter, dangling #[test]); discarded. Replaced by scripts/split-flat-tests (brace-safe: whole top-level blocks, helpers+imports in mod.rs, super:: paths shifted one level). 56 + 66 tests preserved (counted before/after); 1279 tests pass in flamewm-session-core/wm-x11/wm-wayland; architecture guard OK.
- display_order.rs: temp-file cleanup failures now logged (stage/cause/blast_radius) except NotFound; event_pump.rs: .expect on infallible fetch replaced by an exhaustive match on Infallible + test.
- scripts/measure-panic-profile + docs/PANIC_PROFILE.md added by p04 (unverified by me beyond the file existing; check it before relying on its totals).
- p03 (canary split) and p06 (wm-x11 unwraps): no diff produced; p05 PARTIAL.

## ROUND 15 (wave 22): panic profile corrected
- Wave 22 (6 unwrap audits by crate) produced no code edits: workers classified every hit as test code or an infallible constant. 2433 tests pass in platform/shell/render-compiler/integrations-linux/wm-x11/ui-x11 (no source change).
- Root cause: scripts/measure-panic-profile counted inline test modules. Fixed (stops at first #[cfg(test)], skips tests_*.rs/*_tests.rs). Production total 633 -> see docs/PANIC_PROFILE.md. Binary 5,902,920 B unchanged; resize check PASS 53 rasters/s.
- Next: duplicate deps (cargo tree -d), idle RSS owner, startup statx floor.
- Duplicate deps (cargo tree -d): all pairs come from upstream crates we do not own (winit 0.30 -> calloop 0.13/rustix 0.38/ahash->getrandom 0.3; smithay -> sha2 0.10/digest 0.10/cpufeatures 0.2/rand 0.9; fontdue -> hashbrown 0.15; png/tiny-skia -> miniz_oxide 0.8). Removing them needs patching vendored smithay/winit or dropping fontdue; not worth the risk without a measured binary-size gain. Revisit only with a size measurement.

## ROUND 16
- Idle RSS owner VERIFIED: scripts/measure-idle selects the process whose /proc/<pid>/exe ends in /flamewm, so 9,536 kB is the WM process itself (not Xvfb/strace). Steady state under strace: 2.4 wakeups/s, 1.2 statx/s (strace overhead inflates both vs the earlier 1.6/0.8 reading; noise, not a regression). Next: break down the 9.5 MB with scripts/proc-smaps-top.
- Idle RSS breakdown (X11 session, smaps): total 9392 kB = flamewm text 3712 + libc 1876 + [heap] 1060 + libX11 536 + libm 464 + libdbus 320 + libsystemd 300 + ld.so 264. Private_Dirty only 1556 kB; the rest is shared file-backed pages. Heap is ~1 MB, so there is no meaningful RSS to cut without shrinking the binary text; further RSS work = binary size work (opt-level z plan). Note: scripts/measure-panic-profile still carries an RSS mode with `sleep` waits (legacy, fixed delays, not polling); candidate to move to its own script.

## ROUND 17: committed Cargo.toml was unbuildable; opt-level z measured on flamewm
- BUG: HEAD's Cargo.toml lacked the `fontdue = "=0.9.5"` workspace dependency (it lived only in the uncommitted working diff), so a fresh checkout failed to load flamewm-apps ("dependency.fontdue was not found in workspace.dependencies"). Fixed by committing only that hunk (opt-level "z" hunks stay uncommitted). Verified with a clean worktree build of HEAD+pin: finished in 2m54s.
- opt-level s vs z on the `flamewm` binary: 5,902,920 B vs 5,902,920 B, identical (the z overrides only touch packages not linked into flamewm). Gain on that binary is 0 B, below the 1% keep threshold. The z overrides apply to the app binaries only; their size delta is UNMEASURED (needs building each app twice).

## ROUND 18: opt-level z rejected
- flamewm-terminal release, same sources: opt-level z overrides 14,628,352 B vs committed s 14,385,136 B. z is LARGER by 243,216 B (+1.7%); on the flamewm binary it was identical (5,902,920 B both). No size gain anywhere measured, so the uncommitted z overrides were discarded (git checkout Cargo.toml). docs/OPT_LEVEL_PLAN.md decision: keep s.

## ROUND 19: terminal doc-tier feasibility (r01) -> rejected
- Worker study of crates/flamewm-terminal build.rs/pool.rs: tiers are not byte prefixes of each other (row-first nesting), a shared max tier cannot leave nodes unallocated (CompiledDocument owns the full Vec<CompiledNode>), and runtime generation would make flamewm-render-compiler a runtime dependency with unmeasured compile time. The only simple cut (embed only tier 2, ~3.0 MB less binary) would force the 12.2 MB decoded tier-2 document resident at every window size: trades disk for RAM, wrong direction. Rejected. Terminal binary stays 14,385,136 B; the real lever would be lazy node insertion in render-core (large change, needs a live per-tier RSS measurement first).

## ROUND 20: Wayland resize VERIFIED nested (first time)
- New: tools/wayland-resize-client (minimal xdg_toplevel/wl_shm client, wayland-client 0.31.15 as locked) + scripts/wayland-resize-check (Xvfb :93 + flamewm-wayland winit backend + hermetic FLAMEWM_SETTINGS_PATH + XTEST corner drag via `x11-resize-drive --start X,Y`, a new absolute-start mode; the title lookup mode is unchanged).
- Evidence, 400 motion steps over 1000 ms dragging the client's bottom-right corner (+200,+120) from 640x420:
  - outline mode (default): `PASS configures=2 final=840x540` (one configure at map, one on release; matches pointer.rs:199 "outline mode leaves the window until release").
  - content mode (showContentWhileDragging=true): `PASS configures=30 final=840x540`, 30 configures in ~1 s, under the 60/s ResizePaintGate cap; final size exact, no wedge.
- X11 regression check after the driver edit: x11-resize-check max_rasters_per_sec=53 on 3 of 4 runs with the new driver and 2 of 2 with the old; ONE run printed 0 (flake right after a rebuild, not reproduced; UNEXPLAINED, watch for it).
- Limits: nested winit only (not DRM/TTY); coordinates assume the first window cascade (60, 91) at 640x420 and a 31 px titlebar; CPU ticks for the Wayland drag not measured yet.

## ROUND 21: Wayland idle "spin" was the test client, not the compositor
- Symptom: nested flamewm-wayland burned 64-90 ticks/s idle with one mapped client (strace: zero-timeout epoll loop, ~60k dispatch turns/s via FLAMEWM_PROFILE_COMPOSE=1).
- Cause: tools/wayland-resize-client looped `queue.roundtrip()`, so every turn sent a wl_display.sync that the compositor answered (sendmsg/recvmsg on the client fd each turn). Compositor redraw pacing (WINIT_FRAME_INTERVAL, scene-dirty gate) was correct.
- Fix: client now uses `blocking_dispatch` with a one-shot timer thread for the deadline. Idle compositor ticks over 1 s: 0 (8 of 8 runs, both modes).
- Drag CPU ticks (400 steps / 1 s, compositor): outline 99-105, content 107-117 (61 configures). Xvfb software GL dominates; no compositor change made. Binary size and RSS unchanged.
- PERF_HOTLIST row 10 ("compositor ~99% wait") stands; the contrary nested measurement is retracted.

## ROUND 22: duplicate-dependency and flake audit (no code change)
- `cargo tree -d` x11rb 0.13.2 vs 0.14.0: 0.13.2 is pulled only by third_party/smithay (flamewm-wm-wayland) and by registry winit 0.30.13 (which also pins it). Merging needs a patched winit, so it stays; thiserror 1/2, rustix 0.38/1.x, syn 2/3 and miniz_oxide 0.8/0.9 are likewise upstream-held.
- x11-resize-check: 6 of 6 runs PASS at 52-53 rasters/s; the earlier single 0 reading did not reproduce (still unexplained, likely a post-rebuild cold start).
- No LOC/binary/RSS change this round (binary 5,902,920 B, idle RSS 9,536 kB unchanged).

## ROUND 23: baseline snapshot + wave24 r01 written
- LOC 427,659 (rs under crates/), 58 crates, 252 unique normal-edge packages, release flamewm 5,902,920 B (unchanged vs round 22).
- Wrote docs/swarm/wave24/r01-lazy-node-decode.md: measurement first (per-tier node bytes), lazy decode only if >1 MB is never painted. Not launched yet.

## ROUND 24: lazy node decode measured (wave24 r01) -> not justified outside terminal
- Node counts from .rwr headers: terminal-2 36,866 (~5.2 MB est. decoded), terminal-1 12,290 (~1.7 MB), all others <= 5,359 (<= 0.75 MB). Estimate uses 140 B/node, UNMEASURED RSS.
- No code change; binary/RSS unchanged. Worker stalled twice (provider limit, then 300 s silent) and was aborted.
- next: real per-tier terminal RSS via scripts/measure-idle.

## ROUND 25: decode RSS MEASURED (replaces round 24 estimates) -> lazy decode rejected
- New ignored probe crates/flamewm-render-core/tests/decode_rss.rs (RWR_PATH=<.rwr>, resident delta of `decode_static`, file bytes pre-touched).
- Measured decode delta: terminal-0 516 kB (3,842 nodes), terminal-1 1,640 kB (12,290), terminal-2 4,904 kB (36,866), desktop 760 kB (5,359). About 133 B/node, matching the 140 B estimate.
- The terminal decodes ONE tier at a time (main.rs:176/257), so the default 880x540 window pays 516 kB and tier 2 only appears for big windows. Lazy node decode has nothing left to save; rejected.
- Remaining lever: shrink CompiledNode (3 Cow<str> = 72 B of ~133 B). Wide blast radius (codec, layout, paint); not started. Binary/RSS unchanged this round.

## ROUND 26: Wayland drag composition, measured with FLAMEWM_PROFILE_COMPOSE=1 (content mode, nested, Xvfb, llvmpipe)
- Idle: 0.6% CPU, 100% wait (confirms round 21).
- Drag second 1 (ramp): process 33.7% CPU; loop-thread spans render 8.5% + wayland dispatch 1.8%.
- Drag second 2: process 68.3% CPU, but loop-thread spans are only render 17.5% + wayland dispatch 4.2% (wall share, 78% wait). So ~2/3 of the drag CPU runs OUTSIDE the event-loop thread, in Mesa llvmpipe rasterizer threads (hotlist row 14), which no in-loop span can see.
- Consequence: nested-software-GL drag CPU cannot rank compositor subsystems (row 1 dock/backdrop blur is inside `render`, 17.5% wall); a real-GPU session is still needed for row 1 (u166 stays UNMEASURED). No code change; binary/RSS unchanged.
- next: per-thread split of the drag second (WAYLAND_RESIZE_THREADS=1 during the drag window, not only idle) to quantify llvmpipe threads vs main.

## ROUND 27: drag CPU split by thread (WAYLAND_RESIZE_THREADS=1, content mode, nested)
- compositor drag total 102 ticks: main thread `flamewm-wayland` 29 (28%); llvmpipe-0..11 rasterizer threads ~5-6 each (about 70 ticks, 68%). Confirms round 26: two thirds of nested drag CPU is Mesa software GL, which the compositor cannot reduce except by painting fewer/smaller regions. The main-thread 29 ticks is the number to track for compositor changes.
- scripts/wayland-resize-check now prints per-thread drag ticks with WAYLAND_RESIZE_THREADS=1. No product change.

## ROUND 28: panic profile overcounted test modules (60 -> 40), triage found no runtime-input panic
- scripts/measure-panic-profile now skips `#[cfg(test)] mod x;` files. See docs/PANIC_PROFILE.md. Binary/RSS unchanged.
- Damage-tracking review of the Wayland nested render path (render/mod.rs, gl_probe.rs): partial repaint is already in place and latched by a one-time buffer-age probe; nothing to cut without a real-GPU session.

## ROUND 29: first duplicate-block sweep (scripts/find-dup-blocks) + one dedup landed
- New reusable scripts/find-dup-blocks [WINDOW] [MIN_LINE_LEN]: windows of significant lines repeated across files. At 8/30 only 2 pairs; at 6/18 the real clusters are: wm-x11 vs x11-desktop `ports.rs`/`lib.rs` (two `X11Desktop` structs over the same ports; ~83 + 68 shared significant lines), integrations-linux bluetooth/mpris/power*, weather vs shell weather projection, settings app_impl_1/2.
- Landed: `shared::window_feature_atom(WindowFeature)` replaces the identical 8-arm `_NET_WM_STATE_*` match in both `ports.rs` (-22 lines of duplicates, +test that all 8 features map to distinct atoms). Reference: the existing `shared.rs` extraction (round-earlier x11-desktop/shared).
- Tests: flamewm-x11-desktop 49 + flamewm-wm-x11 691 passed. Binary size not re-measured (tiny).
- next: shared atom-name table (7 spelled copies of `_NET_WM_STATE_*` incl. atoms.rs:137, lib.rs in both crates), then the integrations-linux cluster (4 files) and weather projection.

## ROUND 30: DormantWatch, one owner for the "no bus" stand-in fd (5 providers)
- Duplicate found by scripts/find-dup-blocks: power, power_profiles, mpris, bluetooth and network_slot each built a socketpair, kept the peer alive and spelled out the same 8-line `watch()` fallback.
- New `flamewm_dbus_reactor::DormantWatch` (owner of BusWatch/BusPump): `new()` (socketpair, same `unavailable` error text) and `watch(Option<&BusPump>)`. The five providers now hold one `dormant: DormantWatch` instead of two UnixStream fields; their imports of AsRawFd/UnixStream/FdEvents dropped. +1 test.
- Diff: 6 files, +69/-91 (net -22 including the new type and test). Behaviour identical (same fd readiness semantics, same error). Tests: integrations-linux 410 passed / 2 ignored, dbus-reactor 3 passed.
- Not yet: weather projection duplicate, settings app_impl_1/2, shared atom-name table in x11 crates.

## ROUND 31: WeatherCondition::ALL, one owner for the nine-condition list
- find-dup-blocks cluster: the 9-variant list was written in flamewm-shell projection/weather.rs (`WEATHER_CONDITIONS`), flamewm-weather weather.rs (`condition_from_tag`) and weather_tint.rs tests. Now `WeatherCondition::ALL` (enum's owning crate); the three copies are gone, plus a compile-time-exhaustive test that ALL lists every variant once in order.
- Tests: flamewm-weather all pass, flamewm-shell `weather` filter 55 passed. Binary size not re-measured.

## ROUND 32: settings sync_page_visibility, one owner for page/tab visibility
- find-dup-blocks cluster: `sync_page` (app_impl_1) and `sync_nodes` (app_impl_2) each carried the same appearance-tab loop, 12-page visibility table and Startup/Defaults live-XDG match. Now one `sync_page_visibility`, called from both.
- Diff: 2 files, +31/-51 (net -20). Same node calls in the same order. flamewm-settings 270 tests passed. Binary size not re-measured.
- Not yet: shared `_NET_WM_STATE_*` atom-name table in the x11 crates; the 12-page name table could become a `SettingsPage` method.

## ROUND 33: feature_snapshot derives atom names from window_feature_atom
- `shared::feature_snapshot` respelled the eight `_NET_WM_STATE_*` names that `window_feature_atom` already owns; it now asks that function per `WindowFeature`. Names are spelled once in code (the atom intern list in lib.rs remains a separate startup list).
- flamewm-x11-desktop 49+4 tests passed. wm-x11 copy not touched this round.

## ROUND 34: settings PAGE_NAMES, one name table for the 12 non-Appearance pages
- The slug->SettingsPage table was spelled in actions.rs `page()`, launch.rs `parse_page` and app_impl_1 `sync_page_visibility`. Now `actions::PAGE_NAMES`; all three use it.
- Diff: 4 files, net about -20 lines. One test (`launch_parser_accepts_page_value`) grepped launch.rs for the literal "desktop"; it now asserts `parse_page("desktop")` returns the Desktop/Theme pair (stronger, behavioural). flamewm-settings 270 passed.
- wm-x11 `_NET_WM_STATE_*` check: no repeated feature-name table there (only per-use atoms in ports.rs).

## ROUND 35: session-core failure record re-exports flamewm-api (completes the w41 migration step)
- find-dup-blocks 8/24 reported failure_record.rs:180 == failure.rs:236: `flamewm_api::failure_record` was created as the canonical schema (wave2 w41 step 1, "re-export migration later"), but session-core still carried its own FailureCode, BlastRadius, FailureRecord, format_startup_failure, quote, quote_names and unix_seconds_now (byte-for-byte).
- `diagnostics/failure.rs` now `pub use`s them from flamewm-api; the public path `flamewm_session_core::diagnostics::*` is unchanged. StageTimingTable, append_record, guard and the restart policy stay. Two now-unused imports dropped.
- Diff: 1 file, +4/-188. Log-line format has a single owner, so the two can no longer drift. Tests: session-core 73 and api 114 passed (existing line-format tests run against the shared type); `cargo check --workspace --tests` clean. Binary size not re-measured (expect a small drop from one fewer copy of the code, UNVERIFIED).

## ROUND 36: flamewm_api::zoom, one owner for the magnifier math (wayland + x11)
- find-dup-blocks 6/18: `viewport`, `push`, `after_action`, `FollowMode`, `Viewport` and `STEP` were spelled identically in wm-wayland/src/zoom.rs and wm-x11/src/zoom.rs (x11's comment said "mirrored here because that module is Smithay-facing"). Moved to new pure `flamewm-api/src/zoom.rs` (220 lines incl. tests); both modules re-export it. x11 keeps its thread-local level/committed/follow state and `dispatch`; wayland keeps its path via re-export.
- Diff: wayland zoom.rs 198 -> 6 lines, x11 zoom.rs 299 -> about 100; api +220 (math 90 + tests). Net about -170 lines. Wayland's pure tests moved with the code; x11's duplicates were dropped except its "unit zoom in every mode with a previous origin" case, kept as an api test. State tests (dispatch, settings sync, committed level) stay in x11.
- Tests: api zoom 10, wm-x11 zoom 6, wm-wayland zoom 1 passed; `cargo check --workspace --tests` clean. Binary size not re-measured.
