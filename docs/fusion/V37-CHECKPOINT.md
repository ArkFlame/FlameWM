# V37 checkpoint (BUILD, RUN, REPAIR AND MEASURE)

Base: local V36 HEAD `28f96977b` (manifest 0.2.50, branch main, 1333 ahead of origin, nothing pushed). Source-only restriction lifted by the user; builds/tests/runs allowed. Parent owns the single Cargo slot (`CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2`). Pre-push hook runs `cargo fmt --check` and `python3 -I tools/architecture_guard.py` (python is user-forbidden for agents; inspect before any push).

Provider: `commandcode/deepseek/deepseek-v4.1-flash` and `opencode/deepseek-v4.1-flash-free` failed the availability probe; the user then said to use the open-design model, so workers run `open-design/deepseek-v4.1-flash` (user-approved in V36). Claude-native only if that provider fails (user-approved fallback).

## Workers (shared checkout, exclusive edit paths, no git/cargo for workers)
| Run | Job | Exclusive paths | State |
|---|---|---|---|
| mxt7sle1-23f4ea | V37-A Wayland xdg move/resize serial validation, popup unconstrained geometry | wm-wayland handlers.rs, input/pointer.rs, popup_grab.rs, new tests | running |
| mxt7sqla-987d24 | V37-B shortcut copy race, Explorer search dedupe set, Settings startup row id | desktop-core file_actions.rs, shell event_router drag/taskdrag, explorer navigation/search, settings xdg_cache/startup_page/app_impl_1 startup lines | running |
| mxt7sw79-7b0c05 | V37-C X11 minimize focus + shared pick, hover redundancy, event fairness, harness script fixes | wm-x11 window_ops/manage tail/event_loop/event_pump, scripts/test-wrapper-faults, scripts/test-session-fallbacks | running |
Read-only V36 scouts still running: mxt7pgqz-1dd5dd (X11 robustness), mxt7phen-b476bf (Wayland robustness).

## Parent-owned (not delegated)
- P0 lock presentation: `wm-wayland session_lock.rs:SessionLockHandler::lock` calls `confirmation.lock()` immediately, before any frame with the cover is presented (`lock_cover` is seeded right after). Protocol wants `locked` only after a protected frame is presented on every output. Frame-complete hook is DRM `drm/mod.rs` `frame_submitted` (~4935-4976) and the nested backends. Design: hold the `SessionLocker` in a `pending_lock` (per-output set of cover frames still to present + a short deadline), confirm after the last cover flip completes, drop it (finished) on deadline/output loss. Needs runtime proof on a DRM seat/VM.
- Wayland idle lock (F001): see `V36-CHECKPOINT.md` alternative design.

## Verification log
(none yet: baseline build pending while workers edit)
