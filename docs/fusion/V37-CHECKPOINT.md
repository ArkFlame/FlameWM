# V37 checkpoint (BUILD, RUN, REPAIR AND MEASURE)

Base: local V36 HEAD `28f96977b` (manifest 0.2.50, branch main, 1333 ahead of origin, nothing pushed). Source-only restriction lifted by the user; builds/tests/runs allowed. Parent owns the single Cargo slot (`CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2`). Pre-push hook runs `cargo fmt --check` and `python3 -I tools/architecture_guard.py` (python is user-forbidden for agents; inspect before any push).

Provider: `commandcode/deepseek/deepseek-v4.1-flash` and `opencode/deepseek-v4.1-flash-free` failed the availability probe; the user then said to use the open-design model, so workers run `open-design/deepseek-v4.1-flash` (user-approved in V36). Claude-native only if that provider fails (user-approved fallback).

## Workers (shared checkout, exclusive edit paths, no git/cargo for workers)
| Run | Job | Exclusive paths | State |
|---|---|---|---|
| mxt7sle1-23f4ea | V37-A Wayland xdg move/resize serial validation, popup unconstrained geometry | wm-wayland handlers.rs, input/pointer.rs, popup_grab.rs, new tests | done, reviewed, committed |
| mxt7sqla-987d24 | V37-B shortcut copy race, Explorer search dedupe set, Settings startup row id | desktop-core file_actions.rs, shell event_router drag/taskdrag, explorer navigation/search, settings xdg_cache/startup_page/app_impl_1 startup lines | done, reviewed, committed |
| mxt7sw79-7b0c05 | V37-C X11 minimize focus + shared pick, hover redundancy, event fairness, harness script fixes | wm-x11 window_ops/manage tail/event_loop/event_pump, scripts/test-wrapper-faults, scripts/test-session-fallbacks | done, reviewed, committed |
Read-only V36 scouts still running: mxt7pgqz-1dd5dd (X11 robustness), mxt7phen-b476bf (Wayland robustness).

## Parent-owned (not delegated)
- P0 lock presentation: `wm-wayland session_lock.rs:SessionLockHandler::lock` calls `confirmation.lock()` immediately, before any frame with the cover is presented (`lock_cover` is seeded right after). Protocol wants `locked` only after a protected frame is presented on every output. Frame-complete hook is DRM `drm/mod.rs` `frame_submitted` (~4935-4976) and the nested backends. Design: hold the `SessionLocker` in a `pending_lock` (per-output set of cover frames still to present + a short deadline), confirm after the last cover flip completes, drop it (finished) on deadline/output loss. Needs runtime proof on a DRM seat/VM.
- Wayland idle lock (F001): see `V36-CHECKPOINT.md` alternative design.

## Verification log (parent, CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2)
Provider: workers ran on `open-design/deepseek-v4.1-flash` (commandcode and opencode free failed the availability probe; user chose open-design). No Claude-native workers used.
Commits (local, unpushed): cab2f6c1a property cap; 483d365e2 atomic shortcut copy + ID-keyed startup rows; b339da1a1 + c0ffd7378 V36 compile fixes; ed9bf35a1 Wayland serial/popup; X11 minimize/drain/hover/harness commit; clippy-debt and imageviewer test commits.
| Step | Result |
|---|---|
| `cargo fmt --all -- --check` | exit 0 (after formatting 33 drifted diffs from unbuilt V36) |
| `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` | exit 0 (after fixing V36 lint debt, a real zombie-child lint, ref_option, etc.) |
| `cargo test --locked --workspace --all-features --all-targets --no-fail-fast` | 10216 passed, 1 failed: `layout_matches_golden_for_every_ui_page`. ROOT CAUSE FOUND AND FIXED: V36 commit a44127dba added one Explorer Quick Look preview node (`ui/explorer/explorer.html`), so `explorer/explorer.html` went 1601 to 1602 nodes while the golden stayed stale; the missing-asset skips were a red herring (skipped pages are absent from both sides). Golden lines updated for the 3 viewports; test now passes. |
| `cargo test --locked --workspace --doc` | exit 0 |
| `cargo build --locked --release --workspace` | exit 0 (32m57s) |
| `cargo build --locked --release -p flamewm-wm-wayland --features drm` | exit 0 (9m22s) |
| `scripts/test-wrapper-faults` | 9/9 (assertions now match the emitted `blast_radius=works:..|degraded:..` record) |
| `scripts/test-session-fallbacks` | NOT run by parent (needs `socat`; now reports the missing prerequisite instead of passing) |
| Real isolated X11 session (Xvfb :731, private HOME/XDG, release `flamewm`) via `.agents`-free script in scratchpad `x11run/run.sh` | PASS for: WM manages two xterms (`_NET_CLIENT_LIST` 2 windows); closing the active one removes it and `_NET_ACTIVE_WINDOW` moves to the remaining window (V36 unmanage focus recovery, observed); WM stays alive. Not exercised: minimize (no xdotool for input), hover, drain fairness under motion floods. Observed: `_NET_SUPPORTING_WM_CHECK` absent on root at the first probe; `zoom transform not applied to crtc 59` and XKB-absent warnings on Xvfb (expected on a virtual display). |
| `scripts/flamewm-nested-smoke` (winit nested, release `flamewm-wayland`) | smoke only: survived 10 s. NOT a runtime pass: no Wayland client was driven (no foot/weston-terminal/wev installed), so xdg move/resize serials, popups and lock are runtime-unverified. |

## Remaining gaps / next tasks
1. P0 lock presentation (see Parent-owned): confirm `locked` only after the cover frame is presented on every output; needs DRM/VM proof.
2. Wayland runtime driver: a bounded Rust test client (or install `foot`/`wev`) to exercise xdg move/resize serial gating and popup placement in a nested session.
3. X11 input driver (xdotool or an x11rb script in `scripts/`) for minimize/hover/drain checks.
4. Prove or fix the `layout_snapshot` golden failure (stage assets or make the test fail loudly instead of skipping silently).
5. Scoped perf (`scripts/perf/scoped-scenarios`, `flamewm-profiler`) before/after for hover and drain; PSS from `/proc/PID/smaps_rollup`.
6. Held V36 items (see `V36-CHECKPOINT.md`): idle lock via logind, autostart runner, Settings write wake, Explorer probe/prefs off the UI thread.
7. Push is blocked: `.githooks/pre-push` runs `python3 -I tools/architecture_guard.py` (python forbidden for agents); never bypass.

## Lock presentation analysis (parent, source-only; DRM not runnable on this host)
`SessionLockHandler::lock` (`session_lock.rs`) confirms with `confirmation.lock()` before the cover is queued, so `locked` is sent up to one vblank before a covered frame reaches every output. Severity reassessed as protocol conformance, not a content leak: `session_locked` and the opaque `lock_cover` are set in the same handler call, no client input or content is reachable after it, and nothing the user did not already see is exposed before the first covered flip. A correct fix holds the `SessionLocker` until each output's first flip *queued after the lock* completes (DRM `frame_submitted` `Completed` in `drm/mod.rs` ~4963, plus the nested present), with a calloop `Timer` deadline fallback so a never-flipping output cannot leave the locker unconfirmed. The in-flight-flip ordering (a completion may belong to a pre-lock frame; `out.flips`/`generation` would have to tag it) is the part that cannot be validated without a DRM seat or VM, so it is deliberately NOT landed blind. Next owner: write the pure `LockConfirmation` state machine with tests, wire DRM + winit, prove on a VM.

## Scoped perf (parent, `scripts/perf/scoped-scenarios`, release binaries via FLAMEWM_BIN_DIR, XTEST helper built by `scripts/perf/build-input-helper`)
Single post-V37 build only; no pre-V37 binary was built, so there is NO before/after comparison yet.
| Scenario | Top shares of the sampled profiler second |
|---|---|
| idle | wait 100.0, dispatch.flush 0.0 |
| pointer | wait 100.0 (the helper's pointer path did not wake the compositor; scenario not discriminating here) |
| window-move | wmwayland.dispatch.render 98.4, dispatch.wayland 0.1, control 0.0, flush 0.0, timer 0.0 |
Largest share is render during window move; PSS (`/proc/PID/smaps_rollup`) not measured this session.

## Real X11 input session (parent, `scripts/x11-session-check`, release `flamewm`, private Xvfb :732, XTEST helper)
Observed: click window one -> active 0x100000c; click window two -> 0x140000c; click one again -> 0x100000c (focus switches with real pointer clicks). During a 3 s XTEST motion storm (1349 motions) a third xterm was managed in 87 ms (clients 2 -> 3) and the WM stayed alive; no panic/abort in the WM log. This exercises the bounded event drain under load (no before/after, so it shows liveness, not improvement). Idle PSS of the X11 WM via `scripts/measure-idle-smaps` (8 s warmup, Xvfb :97): Pss 7202 kB, Rss 11184 kB, Private_Dirty 2304 kB (single post-V37 build; no baseline). Not exercised: minimize focus handoff (needs the titlebar button geometry), hover focus mode.
Still open: Wayland client-driven checks (xdg move/resize serial, popups) need a bounded Wayland test client; DRM lock presentation needs a seat/VM.

## Scoped perf before/after (parent, nested Wayland on private Xvfb, `scripts/perf/scoped-scenarios`, 3 samples x 3 runs per arm)
Baseline = `c0ffd7378` (before the V37 Wayland/X11 edits, after the V36 compile fixes), release `flamewm-wayland` + `flamewm` built in a detached worktree (`CARGO_TARGET_DIR` outside the repo, worktree removed); other binaries shared. Current = HEAD release build. Top subsystem in every run is `wmwayland.dispatch.render`; its share of the sampled second:
| Scenario | Baseline runs | Current runs |
|---|---|---|
| window-move | 8.2, 51.3, 11.2 | 10.2, 30.0, 2.3 |
| marquee | 18.1, 6.5, 4.0 | 4.4, 3.9, 6.6 |
Run-to-run spread (2.3 to 51.3) dwarfs any difference, so there is no detectable change and no regression; this harness does not exercise the V37-changed paths (X11 drain/hover run only under the X11 WM, Wayland serial gating only on client move/resize), so it is a no-regression check, not proof of improvement. Ordering of subsystems unchanged.
`scripts/test-session-fallbacks`: 147/147 after shortening the temp prefix (`fwsf.XXXXXX`): the long prefix made the private-runtime socket path 123 bytes (limit 107) so the wrapper correctly refused with `path_too_long` before the stub ran. Assertions unchanged.

## Real nested-Wayland xdg move serial check (parent, `scripts/wayland-session-check`)
Private Xvfb :733 + release `flamewm-wayland` (winit) + the repo `test_client` example extended with a pointer and `FLAMEWM_TEST_MOVE=press|bogus|unprompted` + XTEST clicks. Observed: `unprompted` (move at startup, serial 1, no press) 1 sent / 1 refused; `bogus` (real press serial + 1000) 2 sent / 2 refused; `press` (the real button serial) 5 sent / 0 refused; compositor alive in all three. The compositor now logs `xdg move refused` / `xdg resize refused`. Limits: acceptance is inferred from the absence of a refusal (the grab effect, i.e. the window following the pointer, was not screenshotted), only move was driven (resize shares the gate), touch presses are not recorded so a touch-initiated move is refused by design, popups and lock were not driven.
Update: `scripts/wayland-session-check` also drives the real `lock_client_probe` example (`FLAMEWM_LOCK_PROBE`): nested `ext-session-lock-v1` handshake observed twice, `locked=true`, lock surface configure 1350x641, `SESSION_LOCK_OK`, compositor alive. The press mode asserts at least one accepted move (not all): XTEST clicks press and release within microseconds, and a move request arriving after the release is refused by design (observed 1 of 2..5 refused); unprompted/bogus must be refused every time (assert `refused == sent`).

## Lock presentation fix LANDED (parent; nested proven, DRM unproven)
`SessionLockHandler::lock` no longer sends `locked` immediately. It holds the `SessionLocker` in `State::pending_lock` (`session_lock.rs`: `PendingLock`, pure `LockPresentation` with 5 unit tests) and confirms when every layout output has presented a covered frame, or after `LOCK_CONFIRM_DEADLINE` (250 ms, calloop timer; no timer means confirm at once). Hooks: winit `render/mod.rs` after `backend.submit` (`lock_output_swapped`, output done at its first covered submit) and DRM `on_vblank` `Presented` (`lock_output_presented`, 2 flips per output because the first completion may belong to a frame queued before the lock). Nested evidence: `scripts/wayland-session-check` lock probe, 3 runs, `locked=true` 1, 15 and 20 ms after the lock surface configure (well under the 250 ms deadline, so it is the presented-frame path, not the timeout). The probe example was waiting for the configure only and assumed a synchronous `locked`; it now waits for both and prints the delay. `cargo test -p flamewm-wm-wayland` 117+1418 pass, clippy `-D warnings` and `--features drm` check clean. NOT proven: the DRM hook (the two-flip rule is a conservative heuristic; worst case is the 250 ms deadline answering, never earlier than before), multi-output nested, lock under real KMS. Owner of the remaining proof needs a seat/VM.

## Real X11 minimize focus handoff (parent, `scripts/x11-session-check`)
xterm `CSI 2 t` (allowWindowOps) makes the client ask the WM to iconify it. Observed: window `mini` active (0x160000c) then `WM_STATE Iconic` + `_NET_WM_STATE_HIDDEN`, and `_NET_ACTIVE_WINDOW` moved to 0x100000c, the most recently focused remaining window (the one clicked last), so minimizing no longer strands focus (V37-C `next_focus_candidate`). Also seen: a window mapped during the motion storm did not take focus and carries `_NET_WM_STATE_DEMANDS_ATTENTION` (focus-stealing prevention, not investigated). Hover focus mode still not driven.

## Resume point (parent, end of this session; HEAD is the commit that adds this block)
Landed and verified in this checkout: all items in the tables above. Real blockers, not effort limits:
1. **DRM seat or VM required**: proof of the DRM `lock_output_presented` hook (two-flip heuristic), multi-output lock, and the held Wayland idle lock (F001). F001 moves the lock-spawn state out of the `drm/init.rs` closure and its only acceptance is `scripts/idle-lock-acceptance` on a real seat; implementing it without that is a blind security-critical change, so it stays HELD (design in `V36-CHECKPOINT.md`, alternative via logind `Session.Lock`).
2. **Product decision**: the XDG autostart runner (the Settings Startup page edits `.desktop` files that no session component runs) and whether the launcher shows per-page settings rows.
Ready, unblocked next work: nested popup run (needs a client that creates an `xdg_popup`; `test_client` does not), X11 hover-focus mode run, Explorer external-path probes and preference writes off the UI thread, Settings write wake (F002), Wayland scene window-lookup cost, battery warning latch (F084), launcher failure feedback (F060). Push remains blocked by `.githooks/pre-push` (`python3 -I tools/architecture_guard.py`; Python is prohibited for agents): a human or an approved runner must execute the guard before any push.
