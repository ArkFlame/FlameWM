# Reliability parity: native DRM startup and steady state, FlameWM vs upstream

Scope: the failure-handling safeguards that KWin, wlroots, libseat, smithay anvil, systemd-logind,
Plasma startup, Mesa, and Qt D-Bus use on the tty/DRM path, compared with FlameWM's native backend
(`crates/flamewm-wm-wayland/src`). This builds on `docs/KWIN-COMPAT-AUDIT.md` (P1 to P14). It does
not repeat that audit's findings except where a correction or new evidence applies.

Research only. No source file was edited and nothing was committed. No build, test, or hardware run was
made in this pass, so every "PRESENT" below is a code-reading result, not a runtime proof. Treat the
MISSING list as a test plan, not as a measured cause.

Licence note: KWin is GPL-2.0-or-later. Read it for behaviour, and write any port from the behaviour
described here, with FlameWM's own licence checked first.

## 1. Method and what was actually read

Reference trees under `.vendor/` (read-only, git-ignored):

| Reference | State in this pass | Used for |
| --- | --- | --- |
| `kwin-master` (HEAD `b5e8906`) | Was a sparse checkout that omitted `src/backends` and `src/opengl`. Widened with `git sparse-checkout add src/backends src/core src/opengl`. | DRM backend, session_logind, EGL context, commit thread |
| `smithay-master` | Already present. Anvil is at `.vendor/smithay-master/anvil`, not under `third_party/smithay`. | `anvil/src/udev.rs` render-error and pause handling |
| `wlroots` (HEAD `efb9f03`) | Cloned, depth 1. | `backend/drm/drm.c`, `atomic.c` |
| `seatd` (HEAD `92b1617`, supplies libseat) | Cloned, depth 1. | `libseat/backend/logind.c` |
| `labwc` (HEAD `c6a55f3`) | Cloned, depth 1. Not read in this pass. | none |
| `plasma-workspace` (HEAD `09488e5`) | Sparse clone: `startkde`, `ksmserver`, `libkworkspace`. | startup and restart behaviour |
| `systemd` (HEAD `36c8cc5`) | Sparse clone: `src/login`, `man`. | login1 TakeDevice, PauseDevice, error names |
| `libinput` (HEAD `2b2ea5d`), `libdrm` (HEAD `92e145c`) | Cloned, depth 1. Not read in this pass. | none yet |
| `mesa` (HEAD `237a6ae`) | Sparse clone: `docs`. | environment knobs for software fallback |
| `qtbase` (HEAD `0410419`) | Sparse clone: `src/dbus`. | libdbus watch and dispatch model |

Notes on the clones: `ksmserver` and `libkworkspace` were requested but not read. `labwc`, `libinput`,
and `libdrm` are present but unread, so no claim in this document rests on them.

FlameWM was read at the working tree as it stands now. The tree is dirty, and other agents are editing
`drm/*.rs`, `logind/system.rs`, and `state/mod.rs`. Line numbers are current as of this pass and may
drift. The upstream line citations in the "Upstream" column were re-read in this pass unless marked
"audit cite".

## 2. Corrections to `docs/KWIN-COMPAT-AUDIT.md`

Checked against the source now present in `.vendor/kwin-master`:

1. **The audit's KWin paths were not checkable in the default vendor checkout.** The sparse checkout hid
   `backends/drm` and `core/session_logind.cpp`. The audit's KWin line numbers for `drm_backend.cpp`,
   `drm_gpu.cpp`, `session_logind.cpp`, and `drm_layer.cpp` are now verified for the parts checked here
   (retry loop 64-78, EBusy and EAccess mapping 162-165, atomic-to-legacy 183-231, VM cursor 194-201,
   checkCrtcAssignment 370 and 439). `drm_layer.cpp` createSurface (P1) was not re-read.
2. **"KWin does not call Seat.SwitchTo" is true only for startup.** `LogindSession::switchTo` exists
   (`core/session_logind.cpp:203-211`), but its only caller is the Ctrl+Alt+Fn hotkey (`input.cpp:284`).
   Startup never calls it. The audit should say that.
3. **P4 cite is wrong.** `drm_pipeline_legacy.cpp:223` is a gamma transfer-function workaround for
   Radeon, amdgpu, and nouveau (lines 221-226). It is not a legacy modeset special case. Remove it as
   evidence for the legacy path.
4. **KWin does not call `Session.Activate` either.** Its session code calls `TakeControl`,
   `ReleaseControl`, `SwitchTo` (hotkey only), `PauseDeviceComplete`, and subscribes to
   `PrepareForSleep`, `PauseDevice`, `ResumeDevice` (`session_logind.cpp:295-307`). libseat
   (`seatd/libseat/backend/logind.c`) also never calls `Activate`. It only polls the `Active` property
   (line 292). FlameWM's `activate()` (`logind.rs:439`) is therefore an outlier among the references
   checked. See S4.
5. **New evidence for P2.** The systemd login1 documentation says `TakeDevice` works on an inactive
   session because logind mutes the device and resumes it on activation (`man/org.freedesktop.login1.xml`
   around lines 1451-1457). That supports dropping the hard refusal at `drm/init.rs:47-54`. The audit
   stated the case from KWin's retry only.
6. **`drm/acquire.rs` is no longer untracked.** It does not appear in `git status` now. Verify whether
   it has been committed before citing "untracked" anywhere.
7. **KWin has a steady-state pageflip watchdog the audit does not mention.** See S11.

## 3. Safeguard table

Each row: upstream file and function, the failure it prevents, the FlameWM implementation at file:line
or MISSING, the proposed adaptation, and the regression test. Rows marked PRESENT need no new work unless
the test column is empty. "PARTIAL" means the mechanism exists but misses a case.

| ID | Safeguard | Upstream (file, function) | Failure prevented | FlameWM | Proposed adaptation | Regression test | Status |
| --- | --- | --- | --- | --- | --- | --- | --- |
| S1 | DRM master and EBUSY/EACCES retry | `kwin/src/backends/drm/drm_backend.cpp` `DrmAuthHandle` ctor (64-78): retries EBusy and EAccess, 100 ms steps, 5 s | Previous owner (greeter, old compositor) still holds the card during handover | PRESENT: `drm/acquire.rs:27-30` (`KWIN_LIKE`), `:51-56` (`classify_errno`), `:120-146` (`retry`); `drm/device.rs:45-52` per card | None. Note the bound is a retry count (51 tries), not elapsed time as in KWin | `acquire.rs` tests `transient_busy_is_retried_until_it_clears`, `persistent_busy_stops_at_the_budget` | |
| S2 | D-Bus error name to errno | `kwin/src/core/session_logind.cpp` `openRestricted` (162-165): `System.Error.EBUSY`, `EACCES`, `AccessDenied` | Retry logic sees a D-Bus name, not an errno, and gives up at once | PRESENT (audit P3): `drm/acquire.rs:100-106` (`dbus_error_errno`); `logind.rs` `LogindError` carries a `cause` io error | None | `acquire.rs` `dbus_names_map_to_their_errno`, `permanent_dbus_errors_are_not_transient`; `logind/tests.rs` `dbus_names_carry_errno_to_the_classifier` | |
| S3 | PauseDevice ack ordering | `kwin/src/core/session_logind.cpp` `handlePauseDevice` (325-337): acks only `pause`. libseat `libseat/backend/logind.c` (380-402): acks `pause` immediately and ignores `gone`. systemd login1 `PauseDeviceComplete` | logind waits for the ack; no ack or a double ack strands a VT switch | PRESENT and stronger than both references: `drm/events.rs:94-124` acks only after `d.quiesce()`; `gone` is never answered; pending list in `logind.rs` module header (lines 9-15) | None for the ack itself. Gap is S5 (bus error path) | `logind/tests.rs` FakeBus pause handshake tests | |
| S4 | Session activation and the inactive refusal | KWin: no Activate, retries open (`drm_backend.cpp:76`). systemd login1 (`man/org.freedesktop.login1.xml` ~1451-1457): TakeDevice on an inactive session is muted, not refused. libseat: polls `Active` (`logind.c:292`) | Dies right after login when the session is not yet active (greeter still owns the VT) | PARTIAL, over-strict: `drm/init.rs:47-54` refuses before any GPU open. Bounded wait is `logind.rs` `ActiveWait` (370-377), `wait_for_active` (401), `activate` (439), `validate_session` (510), `new` (561-604) | Drop the hard refusal at `init.rs:47-54` for an own user session; keep it for a foreign session. Let the bounded wait and the muted device handle timing. Audit P2 | Add a `logind/tests.rs` case: own session, `Active=false` then `true` after one poll, open succeeds. Add an init-level check that the refusal line is gone | IMPLEMENTED: bounded wait replaces the refusal (init.rs active_wait_tests, 3 tests). Foreign sessions still refused by logind. Logind FakeBus case not added because logind is not owned here. |
| S5 | D-Bus watch enable, pump, and error recovery | Qt `src/dbus/qdbusintegrator.cpp` (1765, 1832): `dbus_connection_set_watch_functions`; dispatch loops (1131, 1202). dbus-rs requires `set_watch_enabled(true)` before `Channel::watch()` | Abort (SIGABRT, exit 134) on first `watch_fd`; silent stall when a queued write is not flushed | Enable: FIXED IN WORKING TREE, uncommitted: `logind/system.rs:37-50`. Gap: `drm/init.rs:183-200` arms `Interest::READ` only, `Mode::Level`. `logind/system.rs:220-232` logs a bus error and breaks, with no re-arm and no removal | Watch the fd for WRITE while a message is queued. On `process` error, mark the bus dead, log one stage line (`detail=bus_lost`), and stop the compositor with a stage code instead of continuing silently. Keep Level but drop the source on error to avoid a busy loop | No real-bus test exists (see section 5). Add a `--features drm` test that calls `SystemBus::connect` and `watch_fd` against a private `dbus-daemon` | PARTIAL: release-on-failure and the FakeBus bus-failure tests landed, not the input-side write interest (drm/init.rs is not mine). Real-bus test covers connect and dead daemon. Not run on hardware. |
| S6 | Partial-init cleanup and device release | systemd login1 (`man` ~1451-1470): TakeDevice is refused until ReleaseDevice; ReleaseControl releases devices implicitly. `src/login/logind-session-dbus.c:614`: duplicate TakeDevice gets "Device already taken". libseat `close_device` releases | A discarded or failed card stays "taken". A later TakeDevice fails with a non-transient error, and the retry reports the wrong reason | PARTIAL: `drm/device.rs:92-95` drops non-chosen cards without ReleaseDevice. `device.rs:117` (`DrmDevice::new(...)?`) drops the taken fd on error with no release. `logind.rs:818-824` `close` calls ReleaseDevice only when invoked through `Session::close`. `logind.rs:250-265` releases control on Drop | Add `LogindSession::release_device(path)` and call it wherever an opened `OpenedGpu` is discarded or `DrmDevice::new` fails | `logind/tests.rs` FakeBus records `release_device` calls for a discarded card and for a failed `DrmDevice::new` | IMPLEMENTED: `release_device` for discarded cards (device.rs, after close) and for failed `DrmDevice::new` (device.rs open_gpu). DeviceIsTaken already classifies as permanent (no errno). Tests: logind tests released_device_* and refused_release_*. Not run on hardware. |
| S7 | Atomic to legacy KMS | KWin `drm_gpu.cpp` `initDrmResources` (183-231), warning at 228. KWin `drm_gpu.cpp` 194-201 (VM). wlroots `backend/drm/drm.c` 98-114: `WLR_DRM_NO_ATOMIC` or `drmSetClientCap` failure picks legacy | Driver accepts the atomic cap but fails at probe or first commit; the compositor never starts | PARTIAL (audit P4): smithay falls back only at `set_client_capability(Atomic)` (smithay `device/mod.rs:241-257`, audit cite). `drm/outputs.rs` `build_output` (271) has no legacy retry after a failed first commit | Decide with evidence: after a first-commit `TestFailed` on an atomic device, re-open with the legacy interface, or re-exec with `SMITHAY_USE_LEGACY=1` for that GPU only | Pure decision function in `outputs.rs` tests: given the error sequence, return the next action | IMPLEMENTED: linear rung ladder plus one legacy re-exec (outputs tests legacy_retry_only and rejections_reach). Not run on a device. |
| S8 | Format and modifier negotiation | KWin `drm_layer.cpp` createSurface (389-462, audit cite, not re-read). wlroots `backend/drm/atomic.c` 666-705: test-only commit before the real commit | Primary plane rejects the render format or modifier. Common on old Intel (linear or X-tiled only) and on AMD with partial modifier lists | PARTIAL (audit P1): `drm/outputs.rs:504` `scanout_format_order`, `:517` `first_working`. Two formats only; no linear or no-modifier attempt, no dumb scanout | Add a third rung: `Xrgb8888` with `DRM_FORMAT_MOD_LINEAR` only, then the dumb-buffer path. Keep the first working candidate's surface | `outputs.rs` tests (`first_working` ladder); add a case where only the linear modifier succeeds | PARTIAL: linear rung added as the third rung (outputs tests ladder and linear_rung). Dumb-buffer rung not done. |
| S9 | Plane and CRTC assignment | KWin `drm_gpu.cpp` `checkCrtcAssignment` (370-441) with backtracking and a 3 s bound (`s_checkCrtcTimeout`, 439). wlroots `drm.c` 1530-1541: encoder fallback | Multi-output on one GPU where greedy CRTC choice leaves a connector with no CRTC | PRESENT (audit P5): `drm/outputs.rs:209` `assign_crtcs`, two-pass `scan_connectors` (51-104), step bound 4096. `outputs.rs:163` `is_nvidia` clears overlay planes | None. Optional: wall-clock bound to match KWin's 3 s | `outputs::tests` backtrack, chain, bound, empty-input cases | |
| S10 | Mode and EDID fallback | KWin `drm_connector.cpp` `modes` (25-44), preferred flag. KWin `drm_gpu.cpp` 342 `modes().front()` (audit cite) | Connector reports connected with no usable mode; or the first mode is wrong | PARTIAL: `drm/outputs.rs:67-75` forced probe when modes are empty; `:90-93` `skip_connector(... "no-mode")`. No fallback mode | When the forced probe still gives no mode, build one CVT mode (1024x768@60) and log `detail=fallback_mode`. Otherwise keep skipping | `output_layout` unit test for the fallback mode and for the empty list | |
| S11 | Steady-state pageflip watchdog and stall detection | KWin `backends/drm/drm_commit_thread.cpp` 36-68: waits `s_pageflipTimeout` (1 s, `drm_gpu.h:77`) after a commit; on timeout, pings the main thread, then logs critical text naming the driver. 383-385: a late flip clears the flag | A flip that never completes after startup: the compositor freezes with no log, holds master, and shows a black panel | MISSING after first present. `drm/mod.rs:673` arms `FIRST_FRAME_DEADLINE` (8 s); `drm/events.rs:24-73` fires it only before first present. Timers in `drm/` are hotplug settle, frame retry, first-frame deadline, input retry only | Arm a per-CRTC flip timer on each `queue_frame` (`drm/mod.rs` near 524). On stall: log `flamewm-wayland: pageflip stall detail=driver=<name> crtc=<id> elapsed=<ms>`, run one `device.reset_state()` and re-render, and if still stalled, stop with a stage code | `startup.rs` style tests: queued flip with no completion triggers stall; a late flip clears it | IMPLEMENTED: 1 s per-output watchdog, 2 bounded recoveries, stall line with driver (startup tests stalled_flip, late_flip, stall_line). Not run on a GPU. |
| S12 | Device reset after kernel rejection | anvil `anvil/src/udev.rs` 1510-1521: `TestFailed` gives `device.reset_state()` and reschedules. Anvil 1503-1507: `DeviceInactive` and `PermissionDenied` reschedule | Stale KMS state from the previous owner | PRESENT for `TestFailed`: `drm/mod.rs:404-425`, `drm/sync.rs:52-64`. MISSING for `DrmEvent::Error`: `drm/events.rs:89` only logs | Treat `DrmEvent::Error` with EIO or ENODEV as device lost: stage line, stop, report. Keep the reset path | `sync.rs` tests for classification | |
| S13 | EGL context loss and robust context | KWin `opengl/egl_context_attribute_builder.cpp` 21-26: `EGL_CONTEXT_OPENGL_ROBUST_ACCESS_EXT` and `LOSE_CONTEXT_ON_RESET`. KWin `opengl/eglcontext.cpp` 194-198: detect the extension. 540-568 `checkGraphicsReset`: `glGetGraphicsResetStatus`, then `setFailed()` | GPU reset kills the GL context. The compositor keeps issuing dead calls and never presents again | MISSING: `drm/init.rs:91` `EGLContext::new` and `drm/resume.rs` rebuild use smithay defaults; smithay `backend/egl/context.rs` has no robust attribute (grep empty). `render/mod.rs:971` records an earlier `EGL_BAD_ALLOC` context loss, a comment only | Create the context with robust attributes when `EGL_EXT_create_context_robustness` is present. After a failed `render_frame`, call `glGetGraphicsResetStatus`. On a non-zero status, mark the device failed and run the rebuild path | Pure function that builds the attribute list; test with and without the extension | NOT DONE: needs a raw eglCreateContext with robust attributes, because smithay 0.7 EGLContext has no attribute hook. Nothing wired. |
| S14 | EGL extension requirements | KWin `opengl/egldisplay.cpp` 81-90: `EGL_KHR_no_config_context`, `EGL_KHR_surfaceless_context` | Missing extension gives a null display, reported late | PRESENT (audit P8): smithay `egl/context.rs:227-244` (audit cite). `drm/init.rs:89-91` | None | Existing init stage tests | |
| S15 | Software-render fallback | KWin `core/renderdevice.cpp` 370-382: enumerate EGL devices, pick `EGL_MESA_device_software`. Mesa `docs/envvars.rst` 28-30 `LIBGL_ALWAYS_SOFTWARE`; 471-473 `MESA_LOADER_DRIVER_OVERRIDE`; 1209-1210 softpipe and llvmpipe | No usable hardware GL (broken or missing Mesa driver, VM without 3D) and the compositor fails outright | MISSING on DRM: `drm/init.rs:103` `GlowRenderer::new` has no fallback. Software detection exists for nested only: `render/gl_probe.rs:6`, `render/renderer_class_tests.rs` | Keep the scanout path. On renderer failure, try EGL device software on a GBM-less path, or re-exec with `MESA_LOADER_DRIVER_OVERRIDE=swrast`, and log `renderer=software` | `renderer_class_tests.rs` extended with the DRM stage name | |
| S16 | Resume, kept fd, and rebuild | KWin `session_logind.cpp` 325-337 (pause), 339-356 (resume), 295-297 and 357-361 (PrepareForSleep, `aboutToSleep`) | Suspend or VT return leaves a dead device or a stale renderer | PRESENT for pause and resume: `drm/events.rs:94-145`; `drm/resume.rs` (`kept_fd_resume`, `resume_device`, `rebuild`). MISSING for PrepareForSleep: grep finds no reference in `src/` | Subscribe to `PrepareForSleep` in `logind/system.rs:176-218`; on sleep, run `quiesce` and ack. On wake, reuse the resume path | `logind/tests.rs` FakeBus delivers `PrepareForSleep(true)` then `false` | PARTIAL: `PrepareForSleep` is subscribed and queued (`take_sleep_events`, tests prepare_for_sleep_* and real_bus). The consumer in drm/events.rs is not wired, so no quiesce or rebuild runs yet. |
| S17 | Hotplug and udev events | KWin udev coalescing (audit cite). FlameWM `drm/hotplug.rs` (`HOTPLUG_SETTLE` 250 ms, `HotplugDebounce`) | One hotplug is a burst of uevents. A removed or added primary card is not noticed | PARTIAL: `drm/init.rs:205-229`. Only `UdevEvent::Changed` on the primary (`:209-211`). `Added` and `Removed` are ignored, and other cards are never added | Handle `Removed` on the primary as device lost (stage line). Handle `Added` for a card on the seat by re-running `open_scanout_gpu` only when no output is up | `hotplug.rs` tests for add and remove bursts | IMPLEMENTED: primary Removed marks lost, Added clears it, still lost at settle stops (hotplug tests, 3). Not run on a dock. |
| S18 | Multi-GPU selection | KWin `KWIN_DRM_DEVICES` and boot-GPU preference (audit cite) | Hybrid laptop: panel on the second card | PRESENT: `drm/device.rs:23-96` (boot GPU first, short-circuit only on an internal panel, `pick_gpu` in `state`). Gap: discarded cards not released (S6) | Fix S6 | `state::pick_gpu` tests | |
| S19 | Startup watchdog and first-frame deadline | KWin has no startup deadline. Its only flip watchdog is S11. Plasma: `plasma-workspace/startkde/plasma-session/startup.cpp:145` starts `kwin_wayland_wrapper`; the unit has no `Restart=` (`kwin-master/plasma-kwin_wayland.service.in`) | Hang before first present leaves the VT black | PRESENT and stronger than KWin: `startup.rs:33` (8 s), `drm/mod.rs:673`, `drm/events.rs:24-73` exits non-zero. Wrapper gate `scripts/flamewm-wayland-session` READY_TIMEOUT 25 s with TERM, 2 s, KILL. Gap: before the deadline is armed, `GlowRenderer::new` can block for up to the wrapper's 25 s | Arm a short deadline before EGL init as well (`drm/init.rs` near 85), so a hang names its stage | `startup.rs` tests 236-269 exist; add one for the pre-arm stage | |
| S20 | Native-to-nested fallback | KWin `main_wayland.cpp` 566-572 exits 1 with a fatal message when no session is acquired (audit cite) | Native failure hidden by a nested window | PARTIAL (audit P13): `backend.rs:62-66` default is `Nested`; `:109-115` `next_backend`; `main.rs:401-404` nested fallback. `main.rs:390-396` exits `EXIT_DRM_MASTER_BUSY` correctly | Exit with the stage code when `Backend::Native` was requested explicitly | `backend_fallback_tests.rs` | |
| S21 | Virtual machine quirks | KWin `drm_gpu.cpp` 194-201: VM plus failed `CURSOR_PLANE_HOTSPOT` disables atomic. KWin `drm_buffer.cpp` 53-56: vmwgfx disables buffer-wait | Virtual GPUs show cursor offset errors and delayed frames | MISSING: no VM or vmwgfx detection in `drm/` (grep) | Detect `vmwgfx` and `virtio_gpu` from the driver name (`device.rs` `probe_gpu`). Apply the same two decisions | Pure function on the driver name | PARTIAL: driver detection and quirk table (device.rs driver_quirks, vmwgfx and virtio_gpu) logged at open. The degrade (legacy KMS or skip buffer wait) is not applied: smithay reads SMITHAY_USE_LEGACY from the env only and the output layer is not mine. |
| S22 | Input retry after failed seat assignment | none needed; bounded retry | libinput seat assignment fails once | PRESENT: `drm/mod.rs:732-745` `schedule_input_retry`, bounded by `input_retry_delay` | None | Existing input tests | |

## 4. MISSING and PARTIAL rows ranked by likelihood

Likelihood is an inference from the code and the known failure classes. Nothing here was measured on
the target machines.

Bay Trail note: Gen7 Valleyview is handled by Mesa's classic i965 driver rather than iris. This is
from Mesa driver support and was not checked against the target's `glxinfo`. Verify on the machine.

1. **S11, steady-state flip watchdog.** Likelihood high on every GPU that hangs mid-session. Old i915
   (including Bay Trail), amdgpu rings, and nvidia all show flips that never return. FlameWM freezes with
   no log line after the first frame. KWin logs the stall and names the driver.
2. **S13, robust EGL context and reset status.** Likelihood high on Bay Trail and AMD after a GPU reset.
   Without robustness, a reset is an error on every later call, and FlameWM has no detection.
3. **S4, inactive refusal (audit P2).** Likelihood high on autologin, where `Active` is not yet set.
   It is the most direct cause of "dies before first frame" from the audit. The systemd contract
   supports the fix.
4. **S7, legacy retry after a failed first commit.** Likelihood medium-high on old Intel and AMD where
   the atomic cap is accepted but the first commit fails.
5. **S6, discarded device not released.** Likelihood medium-high on any multi-GPU laptop (AMD plus
   Intel, Intel plus NVIDIA). The retry then reports `Device already taken` instead of the real cause.
6. **S8, linear and dumb format rung.** Likelihood medium on Bay Trail and old AMD, which lack modifiers
   for scanout.
7. **S21, VM quirks.** Likelihood high for virtual GPUs, low for real hardware.
8. **S15, software render fallback.** Likelihood medium for virtual machines without 3D acceleration.
   Likelihood low on the target hardware.
9. **S17, primary Removed and Added.** Likelihood medium-low on hybrid laptops and docks.
10. **S5, bus write interest and error recovery.** Likelihood low-medium, but silent when it happens. A
    queued `PauseDeviceComplete` that is never flushed looks like a frozen VT switch.
11. **S16, PrepareForSleep.** Likelihood low-medium on laptops that suspend mid-session.
12. **S10, mode fallback.** Likelihood low. The kernel supplies default modes when EDID fails.
13. **S12, DrmEvent::Error.** Likelihood low, but when it fires there is no recovery.

NVIDIA: a card without `nvidia-drm.modeset=1` exposes no atomic KMS. KWin's NVIDIA-specific paths
(`drm_pipeline.cpp:331`, `drm_crtc.cpp:67`) are audit cites and were not re-read. FlameWM's `is_nvidia`
overlay clear (`outputs.rs:163`, `:263-268` per audit) matches the spirit of those paths. No NVIDIA
modeset-absent check was found in FlameWM, and that is worth a probe-stage line.

## 5. Why the D-Bus watch bug was invisible

The bug is in `docs/FLAMEWM_DETAILS_DBUS.txt`. The dbus-rs `Channel::watch()` panics unless
`set_watch_enabled(true)` was called first. The fix is in the working tree at `logind/system.rs:37-50`
and is not committed (`git status` shows `M`).

The panic became SIGABRT, exit 134, because the release profile is `panic = "abort"` (`Cargo.toml:72`).
That matches the reported symptom exactly. The chain that hid it:

1. **Test seam hides the real bus.** Every logind test uses `FakeBus` (`logind/tests.rs:24`, `:101`),
   whose `watch_fd` never calls dbus-rs. `logind/system.rs` has no `#[test]` at all. The real
   `connect` to `from_channel` to `watch_fd` path ran only in a live session.
2. **Feature gate.** The real bus is compiled only with the `drm` feature (`logind.rs:60-63`,
   `:777`; `Cargo.toml` 74-86, where `drm` is not a default feature). A default `cargo test` never
   compiles it. Whether the gate scheduler's `test --offline` enables `drm` was not checked in this pass,
   so confirm that before assuming the gate was blind.
3. **The failing step had no stage line.** `init.rs:177-181` calls `bus_fd()` after seat, GPU, GBM, EGL,
   and renderer had all logged `status=ok`. Nothing logged the bus step, so the last visible stage looked
   healthy.
4. **The panic text was lost.** `panic = "abort"` skips the normal panic message. The full text went only
   to `wayland-session.log` (`FLAMEWM_DETAILS_DBUS.txt` section 1). The abbreviated failure report omitted
   it. `fatal_signal.rs` was added for forensics, but its output has to be read.
5. **The fallback chain turned failure into a green result.** The session wrapper's chain
   (`scripts/flamewm-wayland-session`, header lines 90-95) moved to nested winit, and the nested
   attempt worked. The blast-radius record read "works", so the DRM failure looked like a display
   problem, not a startup defect.
6. **The contract lived only in dbus-rs documentation.** The `Bus` trait abstracts it away. Qt avoids
   the problem by installing libdbus watch functions and never reading a single watch fd by hand
   (`qdbusintegrator.cpp` 1765, 1832).

Systemic fix: a `drm`-feature integration test that calls `SystemBus::connect()` and `watch_fd()`
against a private `dbus-daemon --session --print-address`. Add one stage line for the bus step before
`bus_fd()` (`init.rs:177`), so a future failure names its stage. Keep the `FakeBus` tests for the
handshake logic.

## 6. Top 10 safeguards to implement next

Exact file targets. Each names its regression test. None is committed or started by this document.

1. **S11, steady-state pageflip watchdog.** `crates/flamewm-wm-wayland/src/drm/mod.rs` (arm near the
   `queue_frame` call, ~524; the first-frame deadline is at 673). New stall reason constant in
   `src/startup.rs` next to `PAGEFLIP_TIMEOUT` (line 42). Test: `startup.rs` tests after line 251.
2. **S13, robust EGL context and reset-status check.** `src/drm/init.rs:91` (context creation),
   `src/drm/resume.rs` (`rebuild`), and `src/drm/mod.rs` (after the failed `render_frame`, ~500-505).
   Attribute builder as a pure function in a new `src/render/egl_robust.rs`. Test: attribute list with
   and without `EGL_EXT_create_context_robustness`.
3. **S4, drop the inactive refusal for an own session (audit P2).** `src/drm/init.rs:47-54`. Keep the
   refusal for a foreign session. Test: `src/logind/tests.rs` case where `Active` becomes true after one
   poll, and the open succeeds.
4. **S6, release discarded and failed devices.** `src/drm/device.rs:92-95` (discarded cards),
   `:117` (`DrmDevice::new` failure), and a new `release_device` on `LogindSession` in `src/logind.rs`
   (near `close`, ~818-824). Test: `src/logind/tests.rs` FakeBus records `release_device` calls. Also
   classify `org.freedesktop.login1.DeviceIsTaken` as permanent.
5. **S7, legacy retry after a failed first commit.** `src/drm/outputs.rs` `build_output` (271). Pure
   decision function with its own tests in `outputs::tests`. Decide on the re-exec mechanism (env
   `SMITHAY_USE_LEGACY=1`) only after the stage log names the failing commit.
6. **S8, linear and dumb format rung.** `src/drm/outputs.rs` `scanout_format_order` (504) and
   `first_working` (517). Test: a `first_working` case where only the linear modifier succeeds.
7. **S5, bus write interest and error recovery.** `src/drm/init.rs:183-200` (interest READ to READ|WRITE
   while a message is queued) and `src/logind/system.rs:220-232` (`pump` error path: stage line and stop,
   not a silent break). Test: a fake bus returning `Err` from `process` must end the loop with a stage
   code. Add the `--features drm` real-bus test from section 5.
8. **S21, VM and vmwgfx quirks.** `src/drm/device.rs` `probe_gpu` (129-153) and `src/drm/outputs.rs`
   `is_nvidia` (163) neighbourhood. Pure function on the driver name. Test: `vmwgfx`, `virtio_gpu`,
   `i915`, `amdgpu`, `nvidia` classified correctly.
9. **S17, primary Removed and Added.** `src/drm/init.rs:205-229` (`UdevEvent` match, currently only
   `Changed`), `src/drm/hotplug.rs` tests. Test: add and remove bursts through `HotplugDebounce`.
10. **S16, PrepareForSleep.** `src/logind/system.rs:176-218` (add a match on `PrepareForSleep`),
    `src/drm/events.rs:94` (`on_logind_event`, quiesce on sleep and reuse the resume path on wake).
    Test: `src/logind/tests.rs` FakeBus delivers `PrepareForSleep(true)` then `false`.

Not in the top 10 but next in line: S12 `DrmEvent::Error` (`src/drm/events.rs:89`), S15 software
renderer (`src/drm/init.rs:103`), S10 fallback mode (`src/drm/outputs.rs:90-93`), and S20 explicit
native exit (`src/backend.rs:109-115`).

## 7. What is not verified

- No build, test, or capture was run. The gate scheduler and `scripts/shots/shot.mjs` were not used.
- No hardware was touched. The Bay Trail, AMD, NVIDIA, and virtual-GPU likelihoods are inferences.
- `labwc`, `libinput`, `libdrm`, `ksmserver`, and `libkworkspace` were cloned or requested but not read.
- The audit cites marked "audit cite" (smithay `device/mod.rs`, `drm_layer.cpp`, `drm_connector.cpp`,
  `drm_pipeline.cpp`, `drm_crtc.cpp`, `main_wayland.cpp`, `KWIN_DRM_DEVICES`) were not re-read.
- The KWin reset path after `setFailed()` (`eglcontext.cpp` 540-568) was read only as far as the
  classification. Its downstream rebuild was not traced.
- The working tree was dirty and changing during the pass, so line numbers in FlameWM files are as of
  this read, not as of any commit.
