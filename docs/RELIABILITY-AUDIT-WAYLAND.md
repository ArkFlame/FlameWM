# Reliability audit: flamewm-wm-wayland startup and first minutes

Scope: `crates/flamewm-wm-wayland/src` startup, seat/logind, DRM/GBM/EGL, outputs, bus fd
registration, input, first frame, VT switch, pause/resume and hotplug. The release profile is
`panic = "abort"` (`Cargo.toml`, `[profile.release]`), so every production panic, unwrap, expect,
assert and out-of-range index is a process abort (exit 134) at login.

Not edited, by ownership: `logind/system.rs` `connect()`/`from_channel`, `crates/flamewm-dbus-reactor`,
`scripts/**`, `packaging/**`, and the lead's D-Bus `Channel::watch()` fix.

## Counts

Production code only (text after the first `#[cfg(test)] mod` in each file is excluded):

| Pattern | In owned scope | Notes |
| --- | --- | --- |
| `unwrap()`, `expect()`, `panic!`, `unreachable!`, `assert*!`, `todo!` | 0 | Every error on the startup path is a `?`, a `match`, or a logged degrade. |
| `unsafe` blocks / `unsafe extern` | 9 | `fatal_signal.rs` 4, `drm/init.rs` 2, `drm/resume.rs` 2, `render/gl_probe.rs` 1 (`#[allow]`-marked read-only `glGetString`). `main.rs` and `probe.rs` hits are comments only. |
| Explicit `Option`/index assumptions changed | 2 | `drm/outputs.rs` mode index, `drm/device.rs` GPU list. |
| Degrade paths added or widened | 3 | GPU enumeration, keymap, libinput seat assignment. |

Outside owned scope (found while auditing, not edited): `xwayland.rs` 1 `expect`, `session_lock.rs` 1 `expect`,
`screencopy.rs` 1 `unsafe` (bounds checked above it), `logind/system.rs` 2 (lead's file).

Tests: `cargo test -p flamewm-wm-wayland --features drm --bin flamewm-wayland` passes, 554 passed,
0 failed (`CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2`). Formatting: every owned file is clean; the only
remaining `cargo fmt --check` diff is `logind/tests.rs:797`, which is the lead's in-progress file.

## Fixed

| Site | Why reachable | Fix | Test |
| --- | --- | --- | --- |
| `drm/device.rs` `open_scanout_gpu`: `udev::primary_gpu(seat)?` and `udev::all_gpus(seat)?` | A udev enumeration error aborted the whole seat open, even when the boot GPU was usable. This ran before any output existed, so the session fell back to nested or exited. | Each lookup degrades: a failure is logged, the boot GPU alone is used, and "no DRM device" is reported only when nothing was found. `merge_gpu_paths` holds the ordering and dedupe rules as a pure function. | `drm::device::tests` (4): boot first and deduped, failed enumeration keeps the boot GPU, no candidate at all, seat order without a boot GPU. Real udev failure not injected. |
| `state/mod.rs` `State::new`: `seat.add_keyboard(saved_xkb_config(), ..)?` | xkbcommon refuses a keymap when xkeyboard-config data is missing or the layout cannot compile. The `?` made `State::new` fail and the compositor exited before it had a socket. | The saved layout falls back to the default layout (`input::default_xkb_config`), and only a failure of the default is fatal. | `input::keyboard::fallback_tests` (2): the default is a supported layout, and any unsupported saved value resolves to the default keymap. The real `add_keyboard` failure needs a seat and was not injected. |
| `drm/mod.rs` `start_input`: a libinput `udev_assign_seat` error returned once and never retried | `start_input` runs once at init. The VT keyboard is already `K_OFF` (`TakeControl`), so a single transient assignment error left the whole session without keyboard or pointer, with no way out but the first-frame deadline. | Bounded retry on `input_retry_delay`: 250 ms doubling, 5 failures, then the failure stays logged. A new `Drm::input_failures` counter tracks the attempts; `schedule_input_retry` arms a calloop timer that calls `start_input` again. | `drm::input_retry_tests` (2): no delay before a failure, backoff is 250/500/1000/2000/4000 ms, and no delay past the budget. The timer path itself was not exercised with a real libinput. |
| `drm/outputs.rs` `scan_connectors`: `info.modes()[index]` | The index comes from `select_mode` over candidates built from the same list, so it holds by construction. A future chooser that answered out of range would panic. | `.get(index).copied()`, so the connector is skipped (`no-mode`) instead of aborting. | Existing `select_mode` tests in `output_layout.rs`; no new test, the change is behaviour-equal for valid indices. |

## Reviewed, not changed

| Site | Why it looked risky | Reason left as is |
| --- | --- | --- |
| `drm/init.rs:89`, `:103`; `drm/resume.rs:102`, `:105` `EGLDisplay::new` / `GlowRenderer::new` (`unsafe`) | Contract: the context must be current on the one compositor thread and must outlive the renderer. | Both are `?` into an error path, the SAFETY comments state the contract, and the renderer and context live in the same `Drm`. No fault path left. |
| `drm/init.rs:177-181` `bus_fd().ok_or(..)?` after DRM master is taken | An early error returns with master held. | `Inner::drop` calls `ReleaseControl` and `Drm` drops the GPU, so the error path releases everything. |
| `drm/mod.rs` `on_vblank` `surfaces[index]` (`:741`, `:764`) | Index from `position` in the same borrow. | Safe by construction. |
| `drm/mod.rs` `paint` `splice(0..scene.cursor_len, ..)` | Requires `cursor_len <= elements.len()`. | Both fields are written together in `SceneCache` construction and only the cursor slice is replaced. A checked `splice` would add a branch for an invariant that cannot break. |
| `drm/events.rs` `on_drm_event` VBlank: `try_borrow_mut` failure returns silently | A vblank dropped during a paint could leave a flip unacknowledged. | Events are dispatched from calloop, outside every `Drm` borrow, so the failure branch is not reached today. Recommended: re-run `paint` on the next idle instead of dropping (not done: no test seam). |
| `drm/events.rs` `on_first_frame_deadline`: `try_borrow_mut` failure returns `Drop` with `first_frame_deadline` still `Some` | The bounded exit could be lost. | Same reason: the borrow is free when a timer fires. Recommended: return `ToDuration` for a retry (not done, same test-seam reason). |
| `drm/acquire.rs:72` `text[at + 9..]` | Byte slicing of an error string. | `"os error "` is ASCII, so `at + 9` is a char boundary and `to_ascii_lowercase` keeps byte offsets. |
| `probe.rs:285-286` `properties[2]`, `[3]` | Index into a Vec. | The vector is filled by a fixed 8-element loop. `--probe` only. |
| `probe.rs:531` `text[..end]` | Byte slicing around `"`. | ASCII delimiter, char boundary. |
| `probe.rs:291` `sleep` (5 x 300 ms) | Blocking call. | `--probe` diagnostic only, bounded, never on the session path. |
| `logind.rs:404` `wait_for_active` `sleep` | Blocking call while the VT is switching. | Bounded by `ActiveWait`; the caller decides on timeout. |
| `logind.rs` `RefCell` borrows (`take_events`, `ack_pause`, `Inner`) | A nested `borrow_mut` would panic. | No bus callback touches `Inner`; callbacks only push to the `Mutex` queue, so no nested borrow exists. |
| `logind.rs:285`, `:289` `major()`/`minor()` | Bit arithmetic on `dev_t`. | Matches glibc's `major`/`minor` formulas; wrapping cast, no panic. |
| `fatal_signal.rs` handler | Not async-signal-safe in general. | `backtrace` is warmed at install; the handler only uses `write`, `backtrace_symbols_fd`, `signal` and `raise`, then re-raises with `SIG_DFL`, so the exit status is unchanged. |
| `render/backdrop.rs:422` `read_reduced_cpu` loop, `vec![0u8; sw*sh*4]` | Loop step zero would never end; the size product can wrap in release. | The step is `min(DESKTOP_STRIP_ROWS, rest)` with a non-zero constant. The product wraps only for sizes no connector reports. Not changed. |
| `render/backdrop.rs:68` `sync.wait()` | Blocking GPU wait. | Profiling-only (`gpu_wait` returns when the clock is disabled). |
| `drm/device.rs:92` `swap_remove(chosen)` | Index from `pick_gpu`. | `pick_gpu` returns an index into `probes`, built 1:1 from `opened`. |

## Outside owned scope: found, not edited

1. **Highest leverage: `panic = "abort"` makes `guard()` a no-op.** `Cargo.toml:72` sets
   `panic = "abort"` for the release profile, and `flamewm-session-core::diagnostics::guard`
   (`failure.rs:191`) uses `catch_unwind`. Under abort, a panic in any `guard_startup` subsystem
   (`control`, `xwayland`, `profiling`, `debug-outputs`, `session-protocols`) still exits the process,
   so the "continuing without it" path never runs in the shipped binary. Decision for the lead: either
   `panic = "unwind"` for the wayland binary (size and speed cost, to be measured), or accept abort and
   stop describing `guard_startup` as a degrade.
2. `xwayland.rs:832` `XwmHandler::xwm_state` `.expect("XWayland handlers fire only while the X11 window manager runs")`.
   Reachable if a late XWayland callback fires after `xwm` was cleared (XWayland exit or restart).
   Fix: have the handler return early when `xwm` is `None`, which needs a `Option`-returning helper
   instead of `&mut X11Wm`.
3. `session_lock.rs:141` `lock_state` `.expect("session lock global is created at startup")`. Reachable
   only if `init_session_lock` was skipped by a guard. Fix: an `Option` check in each handler.

## Honest limits

- Hardware was not exercised. The three fixes were covered by pure-function tests and the existing
  suite, not by a seat, a real libinput failure, or a missing xkb data directory.
- Not every index and arithmetic site in `render/**`, `state/**` and `input/**` was read; the audit
  concentrated on the startup, DRM, logind, keyboard and first-frame paths.
- The `RefCell` review covered the startup and DRM borrows, not every `Rc<RefCell<State>>` user.
- Release behaviour under `panic = "abort"` was reasoned from the profile, not measured with a crash.
