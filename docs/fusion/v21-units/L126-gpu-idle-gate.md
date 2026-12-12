V21-DONE
# L126-gpu-idle-gate

## Ownership
May edit crates/flamewm-render-x11/src/app/**. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code already committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
When no surface is dirty and no animation active, ensure the render loop blocks with no timer wake; list each remaining periodic wake.

## Evidence

- Current source, idle wait: `crates/flamewm-render-x11/src/app/events.rs:25-35` (`reactor_wait_timeout`) returns `None` when no event is queued, no damage is latched, no resize is pending and no backdrop/XDND deadline exists; `crates/flamewm-render-x11/src/app/events/window.rs:83-85` then calls `Reactor::dispatch(None)`, which parks in epoll. `crates/flamewm-reactor/src/lib.rs:509-530` only shortens that wait for a consumer-owned wake deadline (`earliest_wake`), so the render loop itself contributes no periodic wake.
- Current source, backdrop deadline: `crates/flamewm-render-x11/src/app/window_backdrop.rs:356-402,646-664` arm `backdrop_deadline` only while a recapture is owed (live composition paced by `live_backdrop.rs:29` `LIVE_INTERVAL` = 50 ms, non-live move recapture by `window_backdrop.rs:68` `MOVE_BACKDROP_INTERVAL` = 16 ms). The deadline wake in `events/window.rs:86-104` previously latched a Full repaint unconditionally, even when `LiveScene::compose` (`live_backdrop.rs:722-805`) returned `LiveFrame::Unchanged` or the crop was unchanged (`window_backdrop.rs:428-430,459-467,494-509`), and a successful recapture left the old deadline armed.
- Change: on deadline expiry the loop now runs the owed recapture itself and latches `mark_full` only when `WindowBackdropState::generation` changed; `refresh_window_backdrop` clears `backdrop_deadline` once it actually recaptures. A no-op composition returns to blocking with no paint.
- Remaining periodic / timer wakes (source:line):
  1. `backdrop_deadline` - 50 ms live / 16 ms move pacing while a recapture is owed; now cleared as soon as the recapture runs (app-owned).
  2. XDND stage timeout - `SELECTION_STAGE_TIMEOUT` 5 s while a drop waits on a silent source (`app/xdnd.rs:356,537-568`).
  3. Popup slide/overlay loop - `FRAME_INTERVAL` while a slide runs, zero wait only on its landing cycle, `None` when idle (`surface_controller/slide.rs:184-186,408-423`, dispatched at `surface_controller.rs:370`; same crate, outside this unit's path).
  4. XDND modal drag loop - a 1 ms `thread::sleep` poll with a 100 ms button re-check while this window owns a file drag (`app/xdnd.rs:897-918`); a busy poll, not a reactor timer, unchanged here.
  5. Reactor timers owned by consumers outside this crate (they bound `dispatch` via `earliest_wake`): shell clock chain (1 s with seconds, 60 s minutes, only while the clock is shown), OSD hide, switcher hold, chrono settle, task-progress gate, weather, dock auto-hide grace, dock launch bounce 16 ms while visible, Bluetooth prompt, usage refresh/reproject, bus retry backoff, startup heap-trim one-shot (`flamewm-shell/src/app/timers.rs`, `flamewm-shell/src/startup.rs:451-461`); desktop profiler repeat timer when enabled, heap-trim one-shot, downloads organizer, widget sampling (4 s) and per-widget wakes, marquee flush, sticky persist, menu/trash/drop-dialog wakes (`flamewm-desktop/src/main.rs:332-353,420-430,523-666`).
  6. fd sources wake only while readable (X connection, D-Bus clients, worker pipes); they are not timers.
- The GPU frame painter itself owns no timer: `app/render/gpu.rs:35-165` runs only from a damage-triggered `paint_full`, and `app/gpu_frame.rs` is pure lowering. The GPU helper child does stay resident between paints (see next problems).
- No `.vendor` precedent was used: this was a source-local wake audit, not a behavior to port. No vendor source, revision or license is claimed.
- Checks intentionally not run: no cargo/rustc build, check, test, clippy, run, bench, fmt, no runtime session, no python, no git. Static review only.

## Delivery

- Status: landed (source-only, UNBUILT / UNTESTED).
- Files changed:
  - `crates/flamewm-render-x11/src/app/events/window.rs` - deadline expiry runs the owed recapture and repaints only on a real backdrop generation change.
  - `crates/flamewm-render-x11/src/app/window_backdrop.rs` - a running recapture clears its pending deadline wake.
  - `docs/fusion/v21-units/L126-gpu-idle-gate.md` - this record.
- Blockers: runtime wake counts and the visual result cannot be verified under the source-only restriction.
- Next worst problems found:
  - `crates/flamewm-render-x11/src/accel/device.rs:176-195`: the GPU helper child (and its driver memory) is kept for the thread's lifetime; no idle hook releases it, so an idle GPU mode keeps the helper resident. An idle release needs a hysteresis timer, which would itself be an idle wake, so it needs a measured policy before landing, not a blind hook.
  - `crates/flamewm-render-x11/src/app/xdnd.rs:897-918`: the drag loop sleep-polls at 1 ms instead of blocking on the X fd with a bounded button-check timeout (needs a poll-capable dependency or an FFI poll, so it was not changed here).
  - `crates/flamewm-render-x11/src/app/live_backdrop.rs:531-538`: every `_FLAMEWM_DESKTOP_FRAME` property write invalidates the live frame even when the published pixmap/origin/size are unchanged; the pixel-hash gate later skips the upload but the compose round trips still run.
- Future acceptance observations (not tests): with the desktop static and no popup animating, a timer trace (`FLAMEWM_TIMER_TRACE=1`) or epoll wait should show no timeout on the render loop; a live-backdrop refresh that composes identical pixels should produce no present; after any recapture no backdrop deadline should remain armed.
