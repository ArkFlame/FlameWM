# V19 Wayland compositor idle loop audit

Source-only audit. No builds, tests or git writes were run. Scope: the idle loop with nothing moving,
one static client, on the tty (DRM) and nested (winit) backends. Owned edits were limited to
`crates/flamewm-wm-wayland/src/state/**` (except `state/redraw.rs`) and `protocols/**`.

## Result

No owned-path change is needed. Every timer and wake source in the owned files is either
event-driven or one-shot and bounded. No provably output-identical trim was found that would reduce
idle cost, so no files were changed.

The remaining periodic or per-frame costs live in files I do not own. They are listed below with
the exact proposed change for each.

## Idle-state wake sources

| Source | Location | Idle cost class | Notes |
| --- | --- | --- | --- |
| Main loop | `main.rs` (`event_loop.run(None, ...)`, around line 739) | zero: blocks with no timeout | Parked marker `ParkedMarker` (`watchdog.rs`) announces every poll. |
| Watchdog fallback beat, 1 Hz | `main.rs:729-737` | periodic, only when `/proc` is unreadable | `watchdog::parked_probe_available()` false path only. Normal sessions get no timer. |
| Watchdog thread | `watchdog.rs:26`, `:240-243`, `:272-276` | periodic thread, 2 s at default 8 s limit | `check_period_for(limit)` = limit/4 clamped 1..10 s. Runs off the loop, reads `/proc` state. |
| DRM wake pipe | `drm/init.rs:425-446`; `state/redraw.rs:497-510` | event, edge-gated | `ping_drm` writes only on the edge where no ping is outstanding; the gate clears before dispatch, so no spin. Paint deferred to one idle callback. |
| Geometry ack timer | `state/mod.rs:1704-1740` (armed from `note_geometry_configure`) | one-shot, 150 ms | Armed only while a configure is outstanding (`GEOMETRY_ACK_TIMEOUT`, `state/mod.rs:118`). Re-arms only for an unexpired configure. |
| Nested winit frame timer | `state/redraw.rs:711-752` (`request_winit_frame`) | one-shot, <=16 ms | Armed only by a request inside the interval; `winit_frame_armed` coalesces. |
| Idle-off DPMS timer | `protocols/idle_notify.rs:76-113` | one-shot to the remaining idle time | `fire_idle_timer` returns `ToDuration(rest)` only for input that arrived after arming; `reschedule_idle_timer` arms only with `has_idle_candidates()`. |
| ext-idle-notify timers | smithay internal, driven by `note_activity` (`idle_notify.rs:50-53`) | one-shot per notification | Called once per input event, motion coalesced upstream (`input/activity.rs:132-134`, `note_input_activity`). |
| Inhibit publish | `protocols/compat.rs:231-238` (`publish_idle_inhibition`) | event (inhibit/uninhibit) | Not per frame. Removes the DPMS timer on inhibit, reschedules on release. |
| Child exit | `state/process.rs:228-245` (`watch_exit`) | event, pidfd readable | No polling for exits. |
| Relative motion age | `input/pointer.rs:1000-1015` | one-shot per batch | Cancelled on early flush. |
| Clipboard read | `protocols/clipboard.rs:366` | one-shot per paste | `READ_TIMEOUT` bounds the wait. |
| Ramp / dump timers | `main.rs:566-700` | finite steps | Ramp steps end at the step count. Dump timer is bounded by `DUMP_MAX_ATTEMPTS`; its env gate was not re-verified. |
| logind pump | `logind/system.rs:355-372` | event on fd readiness | `process(Duration::ZERO)` is a drain loop that ends when libdbus has no buffered messages. Not a spin. |
| Spring animation | `state/spring.rs` | no consumer | `mod spring` has no caller (`state/mod.rs:7-9`). Zero idle cost. |

Zero-timeout spin class: none found in the owned paths. The only zero-timeout calls are the logind
drain (`logind/system.rs:356`, `:371`), which run only on fd readiness.

## Frame callbacks and throttling

Owned paths do not send frame callbacks. The sending code is outside owned paths:

- DRM: `drm/events.rs:1098-1140` (`send_frame_callbacks_with`). Visits only surfaces with
  `has_pending_frame_callback`. Hidden or occluded windows get a 1 s throttle
  (`toplevel_throttle(limited, ...)`). Dock and below-windows covered by a fullscreen cover get the
  same cadence (`drm/events.rs:1118-1130`).
- Nested: `render/mod.rs:2816-2850` (`send_frame_callbacks`). 16 ms throttle, with the same
  occlusion rule (one callback per second for fully occluded windows) and a monotonic clock.

Both are correct for idle: an idle surface with no pending callback costs nothing.

## Frame planning and output damage

- `state/frame_pacing.rs:29-42` (`plan_frame`): `(false, false, _)` returns `Idle` or `CallbackOnly`.
  An idle output never schedules a timer. The doc comment states this as the invariant.
- `arm_retry` (`:103`) and `retry_deadline` (`:145`) are marked `#[allow(dead_code)]` with
  "no live caller yet". They are not wake sources.
- Owned redraw requests are all event-driven: `state/focus.rs:315`, `:378`; `state/mod.rs:1192`,
  `:1617`, `:1742`, `:1784`. None fires per frame.
- Unconditional repaint is not present in the owned paths. `request_full_redraw` (`state/redraw.rs:377`)
  is called only from event sites. Pointer-only motion is paced (`state/redraw.rs:428-450`).

## Cursor image upload

`cursor.rs:391` builds a `MemoryRenderBufferRenderElement` per frame from `named.buffer`, which is a
`MemoryRenderBuffer` cached once per icon (`cursor.rs:454`, `:530`). The texture is not re-uploaded
per frame, only the element is rebuilt. `debug_cursor_enabled()` (`cursor.rs:35-38`) is a `OnceLock`,
so no environment read occurs per frame. Cost class: O(1) per frame, no upload when unchanged.

## Ping, pong and idle-inhibit

- No ping/pong timer exists in the owned paths. The `ping` names in `drm/init.rs` and `redraw.rs`
  refer to the edge-gated DRM wake pipe, not a periodic timer.
- Idle-inhibit publishes only on inhibit and uninhibit (`protocols/compat.rs:231-238`). Calls
  `set_inhibited` and `on_inhibit_changed`, which take the one-timer path.

## Proposed changes for files I do not own

No change is required for idle efficiency. The following are optional and each changes behavior
(detection latency or diagnostics), so none is output-identical:

1. `watchdog.rs:240-243` and `:272-276`: the 2 s thread wake is the cost of freeze detection. Lengthening
   it raises the freeze-detection latency. Recommend keeping it; per wake it is one `/proc` read.
2. `main.rs:729-737`: the 1 Hz fallback timer exists only where `/proc` is unreadable. Recommend keeping
   it; it is correct and absent on normal sessions.
3. `state/redraw.rs:711-752`: the 16 ms nested pacing is one-shot. No change.

## Per-wake cost classes

- Class A, zero: main loop blocked in poll, DPMS timer disarmed, spring unused, no frame planned.
- Class B, one-shot event: geometry ack, winit frame, relative motion, clipboard read, pidfd exit,
  DRM wake pipe. Each costs one wake when triggered by an event.
- Class C, periodic: watchdog thread at 2 s (default limit), and the 1 Hz fallback timer only on
  systems without `/proc` syscall probing. These are the only steady-state wakes in the audit.

## Verification

Source-only. No build or runtime evidence was produced. This audit does not claim a measured idle
frame rate; a runtime check would need a capture from the tty or nested backend, which was not run
under the no-build rule.

Status: DONE
