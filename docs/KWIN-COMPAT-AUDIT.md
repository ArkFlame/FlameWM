# KWin compatibility audit for FlameWM native Wayland startup

Scope: which KWin workarounds apply to FlameWM's native (tty/DRM) startup, and what FlameWM
already does about each. Research only. No source file was edited and nothing was committed.
Behaviour is described in prose. No KWin code is copied, so the GPL-2.0-or-later terms of KWin
apply only to reading it, not to the findings below. Before porting any item, write it from the
behaviour described here and from smithay (MIT) or FlameWM's own code, and check FlameWM's licence
first.

## Versions and how to check them

- Vendored KWin: `.vendor/kwin-master`, HEAD `b5e89065`, CMake `PROJECT_VERSION 6.8.80`,
  `PROJECT_DEP_VERSION 6.7.90`, Qt minimum 6.11.0. The brief cites reference commit `4a4eb466`.
  Findings are against `b5e89065`. Behaviour between the two commits was not diffed.
- Vendored smithay: `.vendor/smithay-master` (plain directory, not a git checkout).
- FlameWM reviewed at working tree on top of HEAD `77cd4493`. The working tree is dirty
  (`crates/flamewm-wm-wayland/src/drm/acquire.rs` is untracked). Line numbers below refer to the
  working tree as read.
- Installed KWin on the target: `dpkg-query -W kwin-wayland` (Debian/Ubuntu) and
  `kwin_wayland --version`. Compare with the vendored 6.8 series before trusting a workaround
  description. Behaviour in the target version may differ.

## Ranking method

Items are ranked by how likely they are to explain "FlameWM dies before the first frame / exit 134
on older Intel or AMD hardware where Plasma works". This is an inference from code reading. No
hardware capture was taken, so treat the ranking as a hypothesis to test, not a measured cause.
Exit 134 is SIGABRT, usually an assertion, an abort in a C library or a panic with abort. The
logs needed to pin it to a stage are the startup stage lines (`startup.rs`, first-frame gate).

## Priority list

### P1. Format and modifier negotiation with linear and dumb fallbacks

- KWin: `backends/drm/drm_layer.cpp` `createSurface` (about 389-440) format loop with
  `renderTestBuffer` (442-462). Dumb target when the device has no linear support (355-370).
  `targetFor` (30-37) picks a dumb cursor when non-atomic or in a VM.
- Trigger: the primary plane does not accept the render format or modifier that the GPU
  allocates, which is common on older Intel and AMD parts with partial modifier lists.
- Bounded behaviour: KWin tries formats in order, test-renders each, and falls back to a dumb
  (CPU-visible) scanout target when no linear format works. It does not abort.
- FlameWM: `drm/outputs.rs:270-280` builds `DrmCompositor::new` with `[Argb8888, Xrgb8888]`
  and `d.formats`. `drm/outputs.rs:189` `create_surface` failure skips the connector
  (`outputs.rs:282-288`). There is no test render per format and no dumb-target path.
- Smithay: `backend/drm/mod.rs:387-399` forces a LINEAR cursor format when the driver has no
  modifiers. `backend/drm/gbm.rs:294-381` tries `add_planar_framebuffer` with the MODIFIERS flag,
  then falls back to legacy `add_framebuffer` (see P4).
- Risk: medium. A wrong format here fails at `DrmCompositor::new` or on the first commit, and
  the connector is skipped with no visible output.
- Size: small to medium (about 80-150 lines). Add a per-format test commit in `outputs.rs`
  before `DrmCompositor::new`, and a dumb-buffer path only if test commits still fail.

### P2. Session activation and refusal of inactive sessions

- KWin: `core/session_logind.cpp` `initialize()` reads `Active`, `VTNr` and `Seat` and subscribes
  to PauseDevice, ResumeDevice, PropertiesChanged and PrepareForSleep. It does not wait for
  `Active` and does not call `Seat.SwitchTo`. KWin proceeds, and the DRM backend retries.
  `backends/drm/drm_backend.cpp` `DrmAuthHandle` ctor retries `openRestricted` while the error is
  EBUSY or EACCES, for at most 5 s, sleeping 100 ms, and logs "Retrying openRestricted". The
  comment says the session may not be active yet, which fails as EACCES.
- Trigger: the display manager has just handed the session over, and logind has not yet flagged
  `Active`. Typical on autologin and fast login.
- Bounded behaviour: 5 s of retry on transient errors, then a clear failure.
- FlameWM: `drm/init.rs:47-54` refuses with "logind session is not active; refusing to take DRM
  master" as soon as `session.is_active()` is false. This happens after the open in
  `drm/device.rs` (`open_gpu` at 106-125), so the refusal is immediate and not retried.
  FlameWM does have bounded waits in `logind.rs`: `ActiveWait::DEFAULT` 10 x 300 ms (352-377) and
  `AFTER_ACTIVATE` 20 x 100 ms. `logind.rs:421-451` `activate()` calls `Session.Activate` and
  `Seat.SwitchTo`, which KWin does not do. `logind.rs:548-604` `open_with_bus_waiting` fails
  closed with `inactive_after_activate`.
- Risk: high. This is the most likely cause of "dies before first frame" right after login. The
  refusal happens on a state KWin treats as transient.
- Size: small (about 20-40 lines). In `init.rs`, drop the hard refusal when the session is
  `user` class and owned, log a stage detail, and rely on the existing `ActiveWait` plus the
  DRM open retry. Keep the refusal only for a session that is not ours.

### P3. Retry classification on DRM open (transient errors)

- KWin: `drm_backend.cpp` `DrmAuthHandle` (above). `core/session_logind.cpp` `openRestricted`
  maps `System.Error.EBUSY` to EBusy and `System.Error.EACCES` plus
  `org.freedesktop.DBus.Error.AccessDenied` to EAccess.
- Trigger: the same as P2, but seen at open time, and the error arrives as a D-Bus error name,
  not as an errno.
- FlameWM: `drm/acquire.rs` implements the 100 ms / 5 s window (`RetryPolicy::KWIN_LIKE`,
  27-30). `classify_errno` retries EBUSY (16) and EACCES (13) only (51-56). `errno_of` (60-87)
  matches io `raw_os_error`, then the text "os error N", "device or resource busy" and
  "permission denied". The D-Bus names are not matched structurally. `device.rs:45-52` calls the
  retry for each card. The file is untracked, so it is not yet in HEAD.
- Gap: a `dbus::Error` renders as "name: message" (`logind.rs:747-754`) and `as_errno` returns
  None (`logind.rs:740-743`). A D-Bus `AccessDenied` or `System.Error.EACCES` therefore reaches
  `classify` as text. Text matching may catch it by luck and not by design.
- Risk: medium. It turns P2 into a retry instead of a refusal, but only if the classifier sees
  the error.
- Size: small (about 30 lines). Map D-Bus error names to a kind in `logind.rs` (`From<dbus::Error>`)
  and make `errno_of` check the structured kind first. Add a unit test for each name.

### P4. Legacy KMS (no atomic) and legacy framebuffer creation

- KWin: `backends/drm/drm_gpu.cpp` `initDrmResources` (183-231) tries atomic, then falls back to
  the legacy pipeline (`backends/drm/drm_pipeline_legacy.cpp`). Legacy framebuffers use
  `drmModeAddFB` for single-plane 24/32 bpp (framebuffer creation around 993-1031, the
  `-EOPNOTSUPP` path). `drm_pipeline_legacy.cpp:223` special-cases Radeon, amdgpu and nouveau.
- Trigger: the driver accepts `SET_CLIENT_CAP ATOMIC` but fails the atomic probe, or only
  accepts `ADDFB` without modifiers. Common on older drivers and on some AMD and Intel parts.
- FlameWM: smithay's `DrmDevice::new` falls back to `LegacyDrmDevice` only when
  `set_client_capability(Atomic)` fails (`.vendor/smithay-master/src/backend/drm/device/mod.rs:241-257`).
  It does not fall back when the atomic probe or first commit fails later. FlameWM calls
  `DrmDevice::new(fd, true)` in `drm/device.rs:117`. Smithay's `framebuffer_from_bo` (`gbm.rs:186-200`)
  and the exporter (`exporter/gbm.rs:82-84`) both pass `allow_legacy = true`. So the legacy
  `add_framebuffer` path is on for FlameWM, and it logs "using legacy fbadd". `DrmCompositor`
  disables direct scan-out and overlay use on legacy surfaces, as KWin does.
- Gap: no legacy modeset pipeline is wired for an atomic-capable device that fails its first
  commit. FlameWM's `DrmCompositor` depends on atomic commits for planes.
- Risk: medium to high on old hardware. It is the path where KWin keeps running and FlameWM does
  not start.
- Size: medium to large (about 200+ lines). First, confirm in `drm/outputs.rs` that a failed
  first atomic commit is logged with its stage. Then decide whether to force
  `SMITHAY_USE_LEGACY=1` for that GPU as a retry, rather than writing a second modeset path.

### P5. CRTC assignment without backtracking

- KWin: `backends/drm/drm_gpu.cpp` `checkCrtcAssignment` (370-441) backtracks over connectors and
  CRTCs. `testPendingConfiguration` (443-487) retries at low bandwidth when `addFB2` modifiers or
  `PreferAccuracy` are involved. `s_checkCrtcTimeout` is 3 s.
- Trigger: two or more outputs on one GPU where the greedy CRTC choice leaves a later connector
  with no valid CRTC. Also a clone or encoder constraint on older hardware.
- FlameWM: `drm/outputs.rs:159-176` `pick_crtc` takes the first unused CRTC from the encoder
  candidates and does not backtrack. A connector that gets no CRTC is skipped
  (`outputs.rs:78-80`, "no-crtc"). Nothing retries the assignment as a whole.
- Risk: medium. Affects multi-monitor on older Intel. A single internal panel is unlikely to
  hit this.
- Size: medium (about 60-100 lines). Replace `pick_crtc` with a small search over connectors
  that tries alternatives when one connector is left without a CRTC. Keep it bounded.

### P6. Mode selection

- KWin: `backends/drm/drm_connector.cpp` `modes` (25-44) keeps the preferred flag.
  `drm_gpu.cpp:342` uses `conn->modes().front()`.
- Trigger: the first mode in the list is not the preferred one. Affects panels that list a
  non-native mode first.
- FlameWM: `drm/outputs.rs:84-93` builds candidates with a `preferred` flag and calls
  `select_mode`, which picks preferred first and then the highest refresh (the sort is near
  line 93). KWin's choice is simpler.
- Risk: low to medium. The mode choice is not the crash cause. It can cause a wrong or
  unstable refresh.
- Size: small. Keep FlameWM's choice, and add a log line with the chosen mode and flags.

### P7. Connector setup failures are isolated

- KWin: `drm_gpu.cpp` `initDrmResources` isolates each connector. `drm_pipeline.cpp:331` and
  `drm_crtc.cpp:67` apply NVIDIA-specific paths.
- FlameWM: `drm/outputs.rs:24-106` `scan_connectors` skips a connector on failure and does not
  abort. `outputs.rs:120-133` resets state after a failed build. This is aligned with KWin.
- Status: already present. No action beyond keeping the tests.

### P8. EGL requirements and GLES context ladder

- KWin: `opengl/egldisplay.cpp:81-90` requires only `EGL_KHR_no_config_context` and
  `EGL_KHR_surfaceless_context`. `opengl/eglbackend.cpp:160-183` requires
  `EGL_EXT_platform_base` and `EGL_KHR_platform_gbm`. `opengl/eglcontext.cpp:194-264` tries a
  ladder of GLES versions, ending in GLES 2.0. `core/renderdevice.cpp:356-367` uses the GBM
  platform, and `:369+` creates a software device with `EGL_MESA_device_software`.
- FlameWM: `drm/init.rs:89-91` creates the display and a configless context. Smithay's
  `EGLContext::new` (`.vendor/smithay-master/src/backend/egl/context.rs:133-135`) sets
  `CONTEXT_CLIENT_VERSION 2` when no config is given (context.rs:278-282), which is the same
  last rung KWin uses. The required extensions match KWin (context.rs:227-244).
- Gap: `drm/init.rs:103` `GlowRenderer::new` has no software fallback. KWin's
  `EGL_MESA_device_software` path is a different case (no hardware GPU), so this is low
  probability for "Plasma works on this box".
- Status: aligned. Risk low. Size: none unless a software renderer is wanted for a headless
  fallback.

### P9. Dmabuf EGL bind failure is not fatal

- KWin: `opengl/egldisplay.cpp:436` gates udmabuf use on NVIDIA and i915. Behaviour is per
  feature, not fatal.
- FlameWM: `dmabuf.rs:62-70` logs "dmabuf egl bind unavailable" and clients fall back to
  `wl_shm`. Aligned.
- Status: already present. Risk low.

### P10. Hot-plug settle and rescan

- KWin: `drm_backend.cpp` and the udev path coalesce change events.
- FlameWM: `drm/hotplug.rs` (`HOTPLUG_SETTLE` 250 ms debounce). Aligned in intent. Not a
  start-up cause.
- Status: already present.

### P11. Virtual machine and NVIDIA quirks

- KWin: `drm_gpu.cpp:194-201` and `drm_layer.cpp:32` make cursor and rotation choices in VMs.
  `drm_gpu.cpp:98-101` reads the NVIDIA driver version. `drm_output.cpp:223-226` gates colour
  space on NVIDIA and i915. `drm_buffer.cpp:55` disables buffer wait on VMware.
- FlameWM: `drm/outputs.rs:150-156` `is_nvidia` and `outputs.rs:263-268` clear overlay planes on
  NVIDIA. This matches the spirit of KWin's NVIDIA handling for planes. No VM detection exists.
- Gap: no dumb cursor in VMs. Matters for VM tests only, not for older Intel or AMD hardware.
- Risk: low for the target hardware. Size: small if VM tests are needed.

### P12. GPU selection across seat devices

- KWin: udev enumeration with `KWIN_DRM_DEVICES` and a boot-GPU preference.
- FlameWM: `drm/device.rs:23-96` `open_scanout_gpu` opens the boot GPU first (smithay
  `primary_gpu` prefers `boot_vga`), then the rest of the seat. It stops early only when the
  boot GPU has an internal panel. `device.rs:100-103` `is_drm_master_busy` matches text
  ("os error 16", "device or resource busy"). Aligned in intent, and it is more thorough than
  KWin on hybrid laptops.
- Risk: low. Keep it.

### P13. Native-to-nested fallback

- KWin: `main_wayland.cpp:566-572` exits 1 with a fatal message when no session can be acquired.
  It does not start a nested compositor.
- FlameWM: `backend.rs:107-115` `next_backend` moves NativeFailed to Nested, and NestedFailed to
  Headless. `main.rs:401-404` starts the nested winit window when native init fails with a
  recoverable stage. `backend.rs:186-195` `choose_native_fallback` exits with `EXIT_NO_SEAT` only
  when the seat is missing.
- Conflict: the brief (section 5.2) says native must not silently nest. The current fallback
  makes a failed native start look like a successful one from the session wrapper's view.
- Risk: not a crash cause, but it hides the native failure. Size: small (about 20 lines). Exit
  non-zero with a stage code instead of nesting when `Backend::Native` was requested explicitly.

### P14. Probe and first-frame gate

- FlameWM: `probe.rs:229-308` mirrors the native session resolution (GetSessionByPID first, then
  `XDG_SESSION_ID` as hint). It reports "not an active user session" and does not activate
  (`probe.rs:288-308`). `startup.rs:33` `FIRST_FRAME_DEADLINE` 8 s. `drm/mod.rs:607-645` records
  first-frame queued and presented.
- Gap: the probe and the native path disagree on activation (native activates, probe only
  reports). A probe that says "inactive" while native would succeed is misleading to operators.
- Risk: low, diagnostic only. Size: small.

## Smithay coverage

Smithay already provides, and FlameWM uses or can use:

- `DrmDevice::new` atomic first, legacy on `set_client_capability` failure (P4).
- `framebuffer_from_bo` with modifiers first, legacy `add_framebuffer` second, gated by
  `allow_legacy`, which is `true` on FlameWM's exporter path (P1, P4).
- `DrmCompositor` with legacy surfaces and no direct scan-out on legacy (P4).
- Overlay and cursor planes only with universal planes (`backend/drm/mod.rs:214-215`).
- `primary_gpu` with `boot_vga` preference (P12).
- `EGLContext::new` configless, GLES 2 final rung, the same required extensions as KWin (P8).

Smithay does not provide: session activation (`logind.rs` does it), the per-format test commit
(P1), CRTC backtracking (P5), or a dumb-buffer scanout path (P1).

## Recommended order of work

1. P2 (activation and inactive refusal). Smallest change with the highest chance of fixing an
   early exit after login. Change `init.rs:47-54` to rely on the bounded wait and retry.
2. P3 (structured D-Bus error mapping). Makes P2's retry reliable. Commit with the untracked
   `acquire.rs` after review.
3. P1 (per-format test commit before `DrmCompositor::new`). Diagnose with the stage detail first.
4. P4 (legacy retry on atomic commit failure). Larger change. Only after P1 and P2 are tested on
   hardware.
5. P5 (CRTC backtracking), then P13 (no silent nesting), then P6 and P14 as cleanup.

## Verification to run before any of this is called fixed

- Capture the startup stage lines from a failing Intel or AMD boot. Note which stage precedes the
  exit, and the exit code. Do not assume the stage from this audit.
- For P2, reproduce with an autologin where the session is not yet `Active`, and confirm the
  refusal line in `init.rs` is the one that fires.
- For P3, confirm the D-Bus error name reaches `classify` as a kind and not as text.
- For P1 and P4, read the first-frame gate result. A frame that is queued but never presented is
  a commit problem, not a start-up problem.

## Implemented adaptations

Each entry gives the trigger, the bound and the cleanup. Code is in `crates/flamewm-wm-wayland/src`.
Behaviour that KWin has and FlameWM does not is not claimed here; the adaptations below are the ones
this pass made. P2, P4, P6 to P14 are unchanged by this section.

### P5. Backtracking CRTC assignment (`drm/outputs.rs`, `assign_crtcs`)

- Trigger: two or more connectors on one GPU whose CRTC options overlap, so the first connector's
  greedy pick takes the only CRTC a later connector can use.
- Change: `scan_connectors` now runs in two passes. Pass 1 reads each new connected connector and
  selects its mode. Pass 2 collects `crtc_options` for all of them (the encoder's current CRTC, then
  its possible CRTCs, duplicates dropped) and calls `assign_crtcs` once for the batch. CRTCs held by
  existing outputs are excluded, since a live output is never moved.
- Bound: `CRTC_SEARCH_STEPS` = 4096 search steps. When the budget runs out, the best assignment found
  so far is used. Pruning stops a branch that cannot beat the best count.
- Ordering: the first complete assignment found follows option order, so whenever the greedy choice
  already covers every connector, the result is identical to before.
- Failure: a connector with no CRTC in the best assignment is skipped with `status=skip detail=... no-crtc`.
- Cleanup: the search holds only `Vec`s on the stack of one call; there is nothing to release.
- Tests: `outputs::tests` covers the shared-CRTC backtrack, a three-way chain, preference order, used
  CRTCs, no free CRTC, more connectors than CRTCs, the step bound with 40 connectors, and empty input.

### P1. Scanout format ladder (`drm/outputs.rs`, `build_output`, `scanout_format_order`, `first_working`)

- Trigger: the primary plane rejects the format `DrmCompositor::new` first tries. Before this change,
  smithay tried `[Argb8888, Xrgb8888]` inside one call, so a failure of both lost the per-format reason.
- Change: `build_output` calls `DrmCompositor::new` once per format with a single-element list.
  The order is `[Argb8888, Xrgb8888]` when the primary plane advertises Argb8888 (modern hardware, the
  unchanged path), and `[Xrgb8888, Argb8888]` when it does not. This is data-driven on purpose: making
  Xrgb first unconditionally would change the opaque/alpha choice on hardware that already works.
- Bound: at most two attempts, one per candidate in `first_working`.
- Stage detail: each failure is logged as `init phase=compositor format=<F> status=fail detail=<reason>`.
  The winner is logged as `status=ok`. If all fail, the error lists every `format: reason` and the
  connector is skipped, as before.
- Cost on the working path: the surface made for the first attempt is reused, so the first format
  that works costs no extra `create_surface`. Only a failed format pays for a fresh surface.
- Cleanup: a failed attempt consumes its surface, allocator and exporter inside `DrmCompositor::new`,
  so they are dropped before the next attempt. The output's wayland global is removed on total failure.
- Tests: `outputs::tests` covers order for both plane kinds, first-success short circuit, a logged
  first failure with the second winning, and all-fail with reasons in order.

### P3. Structural D-Bus error names (`drm/acquire.rs` `dbus_error_errno`, `logind.rs` `From<dbus::Error>`)

- Trigger: logind refuses `TakeDevice` with a D-Bus error name, not an errno, so the text-based
  `errno_of` fallback was the only match.
- Change: `dbus_error_errno` maps exact names only. `org.freedesktop.DBus.Error.AccessDenied` and
  `System.Error.EACCES` map to EACCES, and `System.Error.EBUSY` maps to EBUSY, matching KWin's
  `openRestricted`. Every other name, including `System.Error.EPERM` and look-alikes such as
  `AccessDeniedPermanently`, has no errno and stays permanent.
- Carrying the errno: `LogindError` is now a struct with `text` and an optional `cause` io error. The
  cause is returned from `source()` and `AsErrno`, so `errno_of` finds it through the chain before it
  looks at text. Message text is unchanged, so logs read the same.
- Bound: the retry window is unchanged (`RetryPolicy::KWIN_LIKE`, 100 ms for 5 s, transient only).
- Cleanup: none new; the cause is an owned `io::Error` dropped with the error.
- Tests: `acquire::tests` (name mapping, look-alike rejection) and `logind::tests`
  (`dbus_names_carry_errno_to_the_classifier`, which goes from a `dbus::Error` to `classify`).

### P2 gap. Failed GetSessionByPID is not "ours" (`logind.rs` `is_own_session`)

- Trigger: an inactive session when the process's own `GetSessionByPID` lookup fails. Before this
  change a failed lookup returned "ours" without checking anything.
- Change: `is_own_session` returns `Result<bool, LogindError>`. On a failed PID lookup it accepts the
  session only as a verified hint: the owner uid must equal ours. The class `user` was already checked
  by `validate_session` before this point. A different uid is rejected as `foreign-session`. An owner
  that cannot be read is rejected as `no-session`, with both the PID error and the owner error in the
  message.
- Bound: no new waits. The existing `ActiveWait` budget applies after the session is accepted.
- Cleanup: no resource is taken before the decision, so a rejection leaves nothing to release.
- Tests: `logind::tests` covers a foreign uid, a verified own-uid hint that is accepted and still
  inactive, and an unreadable owner.
