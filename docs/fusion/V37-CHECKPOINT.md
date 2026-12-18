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
| `cargo test --locked --workspace --all-features --all-targets --no-fail-fast` | 10216 passed, 1 failed: `flamewm-render-core` `layout_matches_golden_for_every_ui_page` (25 UI pages skipped because staged image assets are absent in this checkout: `ui/shell/assets -> ../../assets` has no `breeze/`; `build.rs` stages from `assets/web/breeze`). Environmental, not weakened, root cause not yet proven against a baseline checkout. |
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
