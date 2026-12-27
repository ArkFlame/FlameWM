# Session startup, recovery and acceptance

## Lifecycle (both sessions)
startup -> validated ready -> running -> failure/cleanup -> exit to the original login manager.

* **Wayland** (`scripts/flamewm-wayland-session`): chain drm -> nested winit -> x11 -> safe. `stage=ready` is
  emitted only after the compositor reports a presented frame (code 8) and the socket is reachable. Env sync,
  Xwayland and probes are optional and never imply readiness. The requested backend flag is de-duplicated and
  must equal the initialized backend.
* **Wayland timing and restarts** (`scripts/flamewm-wayland-session`, `crates/flamewm-wm-wayland`): a slow start is
  never killed. `FLAMEWM_WAYLAND_READY_TIMEOUT_MS` (default 90 s) logs `stage=presented status=fail code=0
  detail=slow_not_presented,continuing` once and keeps waiting. A dead start is ended by the compositor's own
  first-frame deadline (`startup::FIRST_FRAME_DEADLINE`, 30 s after backend init; `detail=no_first_queue` or
  `pageflip_timeout`). XWayland's `CONTENT_DEADLINE_MS` (90 s) is diagnostic only. A frozen main loop is declared
  "not responding" after 15 s (`FLAMEWM_WATCHDOG_MS`), the wrapper shows the countdown on the VT, and the process
  aborts only if it is still stalled after the 30 s wait (`RESTART_WAIT_MS`). A compositor that fails before
  `presented` is retried every 5 s, with at most 3 restarts per 600 s; then the session ends and the display
  manager takes over. A failed start is reported as `reason=died_before_ready detail=queued_but_not_presented`
  (black panel: a flip was queued) or `detail=no_frame_queued`.
* **X11** (`scripts/flamewm-session-wrapper`): `flamewm-session` writes `$FLAMEWM_SESSION_READY_FILE` after the WM
  gate and desktop roles. No marker within `FLAMEWM_X11_READY_TIMEOUT_S` (default 90, 0 = off) -> TERM, 5 s grace,
  KILL on that pid and its direct children, record `no_ready_timeout`, exit 124. Every pre-WM subprocess
  (keyring, systemctl, busctl, dbus-update-activation-environment, xrandr) has a 5 s limit.
* **Last screen** (`scripts/flamewm-session-recovery`): plain text on the session terminal, no compositor/X needed:
  reason, log paths, "Press Enter to return to the login screen". Enter, EOF/hang-up, TERM, or the timeout
  (`FLAMEWM_RECOVERY_TIMEOUT_S`, default 90) all end only the owned session; the DM shows the login again.
  Safe mode no longer starts an invisible Xvfb or a shell unless `FLAMEWM_SAFE_ALLOW_XVFB=1` / `FLAMEWM_SAFE_SHELL=1`.

## Evidence
* Native aborts: the compositor installs SIGABRT/SEGV/BUS/FPE/ILL handlers that append a raw backtrace to
  `~/.local/state/flamewm/session.log` and re-raise (exit stays 134). Resolve offline:
  `addr2line -f -C -e <binary> <offset>` for `binary(+0xOFF)` lines.
* Logs: `~/.cache/flamewm/session-chain.log`, `wayland-session-last-failure.log`, `~/.local/state/flamewm/session.log`.
* Not proven: the root cause of the SIGABRT on the target PC (probably a native Mesa/gbm/EGL abort) and of the X11
  black screen. Both need the trace from the fixed build on that machine. A kernel/driver hard lock cannot be
  guaranteed away by user-space code.

## Tests (no live desktop)
`scripts/test-session-fallbacks` (113), `scripts/tests/wayland-session-matrix.sh` (148: abort-before-frame, missing
runtime, false ready, ...), `scripts/tests/session-recovery.sh` (14, Enter/EOF/timeout via PTY),
`scripts/tests/x11-session-watchdog.sh` (12: hang, TERM-ignoring child, ready, legacy binary),
`scripts/tests/fatal-signal.sh` (abort trace), `cargo test -p flamewm-wm --bin flamewm-session`.
Run Cargo with `CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2`. The Python package tests under `tools/` were not run.
Against the 0de3a2ea wrapper the hung-session case never returns; the fixed wrapper exits 124 in ~3 s.

## Dependency delta
TigerVNC is not referenced anywhere (nothing to remove). Debian: `xvfb`, `xterm | x-terminal-emulator` added to
Suggests (opt-in safe mode only); `x11-utils` moved Suggests -> Recommends. Arch: optdepends `xorg-server-xvfb`, `xterm`.
No new hard dependency.

## Acceptance on the affected machine
1. Install the build; log in via the FlameWM Wayland entry. Expected: desktop. A dead start is named within ~30 s of
   backend init (failure block on the VT); a slow start is logged at 90 s and keeps waiting.
2. If it fails: read `wayland-session-last-failure.log` and `grep -A25 FATAL ~/.local/state/flamewm/session.log`;
   send both. Press Enter: the login screen must return without reboot.
3. X11 entry: black screen must end by itself within `FLAMEWM_X11_READY_TIMEOUT_S` + ~10 s and show recovery.
4. Test the abort path: `FLAMEWM_DEBUG_ABORT_AT_START=1 flamewm-wayland` from a TTY: exit 134 and a FATAL trace.
5. Failure to return to login, or a frozen screen with no keyboard, is a kernel/driver issue: collect `journalctl -b -1`.

## Real-binary runs on this dev machine (Xvfb, debug build; not hardware proof)
* X11: real `flamewm-session` through the wrapper on Xvfb: ready marker written, no watchdog action, nothing left running.
* Wayland `--backend=drm` with a build lacking the `drm` feature: refused at the capability gate in ~250 ms
  (`drm_feature_missing`, exit 2): the requested backend is never silently replaced.
* Wayland `--backend=nested` on Xvfb (no usable GL): real compositor produced no first frame; the wrapper stopped
  it at 25.1 s (`no_first_frame_timeout`, `no_frame_queued`, TERM), wrote the durable report, left no process. This was the
  pre-2026-12-27 policy. The current one never stops a slow start; the same case now reports
  `reason=died_before_ready detail=no_frame_queued` when the compositor exits on its own 30 s deadline.

## Last-good vs fixed (wrapper scripts, same 26-case matrix)
Wrapper from 0de3a2ea: 145/148 (fails `abort-before-frame` raw-output and not-ready-after-env-sync, and the `envsync`
stage). Fixed wrapper: 148/148. The compositor binary itself was not rebuilt at the old commit.

## Hardware-only blockers (cannot be closed in this environment)
* Root cause of the SIGABRT (exit 134) and of the X11 black screen on the Kubuntu 26.04 secondary PC: needs the fixed
  build run there; the FATAL backtrace in `session.log` is the evidence to collect.
* Kernel/driver hard locks: not preventable from user space.
* Arch package build (`makepkg` absent here) and the PKGBUILD optdepends edit are untested.

## `.vendor` and licensing audit (this work)
`.vendor/**` is git-ignored reference only. Nothing in this change copies or links vendor code: the diff adds
zero references to `.vendor` and no new crate dependency (the abort handler declares glibc `signal`, `open`,
`backtrace`, `backtrace_symbols_fd` itself, the same way the existing `mallopt` declaration does). Design
precedents consulted conceptually: display managers (`lightdm-main`, `sddm-develop`) end a session when the
session process exits, which is why the wrappers exit non-zero instead of restarting the DM; `cosmic-epoch` and
`kwin-master` run their session/keyring helpers as children with their own lifetimes, matching the bounded-child
approach. These are behavioural observations, not ported code, so no licence obligations were incurred. No
audit of every `.vendor` project's licence was done.

## Reading exit=134 on the affected machine
The release profile uses `panic=abort`, so a plain Rust panic also ends as SIGABRT / 134 (the only explicit `abort()`
in the compositor tree is the inert `FLAMEWM_DEBUG_ABORT_AT_START` test hook). Check in this order:
1. `~/.local/state/flamewm/session.log` for a `panic` line from the existing panic hook: a Rust panic, the message
   and location name the failing initialization step.
2. No panic line but a `FATAL SIGABRT backtrace`: native abort (Mesa/gbm/EGL/glibc). Resolve frames with
   `addr2line -f -C -e /usr/bin/flamewm-wayland <offset>` (release builds are stripped; use the matching
   unstripped build or the module+offset of the libraries).
3. Neither: the process was killed from outside (OOM, sandbox); look at `journalctl -b`.

## Hardware-blocked acceptance items (0.2.0)

Closed by deterministic tests (stub compositors, PTY, session matrix): L/G/W/R/X/S cases in `scripts/tests/`.
Cannot be closed without the affected machine; each needs a run there and the matching log:

| Item | Needs | Evidence to collect |
| --- | --- | --- |
| Native Wayland starts on the Conectar Igualdad laptop | the laptop, 0.2.0 deb | `~/.cache/flamewm/session-chain.log`, `FLAMEWM-WAYLAND-STARTUP` / `FLAMEWM-WAYLAND-EXIT` lines |
| Root cause of the silent compositor exit (`compositor_exited_before_presented_frame`) | same run; exit code and `FATAL` backtrace in `session.log` | see "Reading exit=134" above |
| Enter/OK returns to the real DM greeter | a real display manager (SDDM/LightDM/GDM) | session-chain.log `session_exit` and the greeter appearing |
| Older-GPU format/modifier ladder | the laptop GPU | `drm` stage detail lines |
| Arch package build | a host with `makepkg` | `scripts/build-arch` output |
| X11 system freeze | reproduction on hardware | `docs/X11-FREEZE-INVESTIGATION.md` procedure |
