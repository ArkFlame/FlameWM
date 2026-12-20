# V38 checkpoint (antiX compatibility, concise docs, verified efficiency)

V38 is a campaign ID; the application version stays as in `Cargo.toml`. Base: V37 end `364265b5b`.
Nothing is pushed: `.githooks/pre-push` runs `python3 -I tools/architecture_guard.py` and agents may
not run Python (see Push state).

## Evidence so far (read this before trusting any claim below)

| Fact | Evidence |
|---|---|
| antiX 26.1 x64 Full ISO and i386 Full ISO match the official SHA-256 | `sha256sum -c` on both files from the official mirror (`antiX-26.1_x64-full.iso`, `antiX-26.1_386-full.iso`), kept outside the repo in `/run/media/linsaftw/SDD/work/antix-lab` |
| The x64 guest boots under QEMU/KVM, private unix sockets only (VNC + QMP, no host input) | screenshots taken with QMP `screendump` (`scripts/vm-qmp`) |
| Guest PID 1 is `runit`, arch `amd64`, `/run/seatd.sock` present, `sshd`/`seatd` installed, `libseat1 0.9.3-1.0antix1`, no `loginctl`/`systemctl`, `turnstiled` running, system `dbus-daemon` running | read inside the guest through `scripts/vm-run` |
| `sudo -n /sbin/poweroff`, `/sbin/reboot`, `/sbin/halt` are passwordless for the live user | `sudo -n -l` in the guest |
| Before V38 the native Wayland backend could not start there: `LogindSession::new()` needs login1 | source (`drm/init.rs`), lane 1 scout |

## Landed this campaign

- `4d12362b6` installer: `ID_LIKE` and antiX detection (dry-run tested with fake os-release files).
- `4df8a3a6b` README prose simplified; image, badge and link lines unchanged (14 before, 14 after);
  Recommended distros lists Ubuntu, Kubuntu and Lubuntu only.
- `658ce3d57` seatd/libseat seat backend (`logind/seatd.rs`): logind first, libseat only when login1 is
  unreachable (`FLAMEWM_SEAT=logind|seatd` overrides). Compiled and unit-tested on the jammy
  (glibc 2.35, rust 1.89) builder. Runtime on seatd NOT yet proven.
- `7c6a02b48` power actions without systemd (`flamewm_api::session::plan_power`), unit-tested.
- `b2278bc64` `scripts/vm-qmp`, `scripts/vm-run`: private QMP/guest-command helpers.

## Claim ledger (agent runs)

| Run | Lane | Owner paths | State |
|---|---|---|---|
| mxtiai6i-2cd33a | 1 seat acquisition scout | read-only | done |
| mxtiaimj-2102e5 | 2 systemd/login1 audit | read-only | done |
| mxtiakwv-6ead2f | 3+4 packaging and i686 scout | read-only | done |
| mxtiaoxx-877014 | 10 README | `README.md` | done, reviewed, committed |
| mxtjq2rc-45655d | 8a XDG autostart runner | `crates/flamewm-wm/src/bin/flamewm-session/**` | running |
| mxtjq3mw-a2bdeb | 7 Explorer | `crates/flamewm-explorer/**` | running |
| mxtjq5r4-0c31a2 | 8b Settings/launcher | settings, settings-core, finder | running |
| mxtjq9w8-4584d5 | 5 X11 focus | `crates/flamewm-wm-x11/src/wm/**` | running |
| mxtjqdh8-8b76b7 | 4 i686 fixes | `screencopy.rs`, `watchdog.rs`, `flamewm-render-core` | running |

Worker model: the OpenCode route resolved to `openai/gpt-6-luna` (the V37 DeepSeek IDs were not
re-probed). Workers do not build, test or commit; the parent reviews and commits.

## Known gaps carried forward

- Lock on native DRM, multi-output lock and the idle lock via logind remain unproven (no real seat).
- Findings from lane 2 not yet fixed: `launch.rs` scope probe leaves a waiter blocked on timeout and a
  failed scope loses the launch; `session_capabilities().lock` is gated on `/usr/bin/loginctl` although
  the X11 lock screen does not use it; X11 idle watchdog can delay re-evaluation after resume by up to
  five minutes.
- antiX is NOT in the README recommendation: no X11 or native Wayland pass on an antiX guest yet.

## Push state

Blocked: the pre-push hook needs `python3 -I tools/architecture_guard.py`. A native replacement would be a
port of a 1,167-line guard with parity tests; not done. The hook is not bypassed.

## Update: antiX 26.1 x64 guest results (QEMU/KVM, virtio-vga, runit + seatd, no logind)

Evidence screenshots live outside Git in `/run/media/linsaftw/SDD/work/antix-lab/evidence/`.

- X11 session: passes. FlameWM started as a real session through slimski and `desktop-session`.
  The panel, Explorer and Settings were seen. XDG autostart ran once. The X11 lock covered the
  screen, rejected a wrong password and unlocked on the right one.
- Native Wayland on the seatd seat: passes startup, display and VT handling. `flamewm-wayland --backend=drm`
  took the seat through libseat and presented frames on card0. With Xwayland installed (antiX
  does not ship it by default) the shell, Explorer and Settings drew. Ctrl+Alt+F2 paused the
  compositor (`render gate closed detail=session-paused`) and Ctrl+Alt+F7 resumed it
  (`session_resumed`, `render gate open`) with the same windows visible.
- Without Xwayland the compositor runs but the X11-only shell and apps cannot start, so the probe
  keeps Xwayland required. The deb Depends and the install docs already say so.
- Wayland lock safety: NOT proven, so antiX stays out of the README. The Wayland Lock shortcut
  only logs "session lock is a later phase", and `flamewm-lock` in this build was compiled
  without its `wayland` feature, so it refuses to lock a Wayland session (a safe failure).
- Not done: 32-bit guest and i686 runtime, IceWM vs FlameWM measurements, the full workspace
  gate, and the push (the pre-push hook needs Python, which is forbidden here).

### First FlameWM idle measurement (antiX x64 guest, X11 session, virtio-vga, KVM, one run)

Two runs of the script overlapped through the command channel, so the sample lines are interleaved.
System used memory (MemTotal - MemAvailable) stayed at about 1.04 GB across samples, which includes
the antiX live system and the Conky desktop widget. Process PSS: `flamewm` 10.7 MB,
`flamewm-shell` 18.0 MB, `flamewm-desktop` 14.8 MB (about 43.5 MB together). The audio helper
was not measured (name over 15 characters for `pgrep -x`). CPU ticks are system-wide and noisy.
There is no IceWM baseline yet, so this supports no comparison or ranking.

### Rebuilt x64 binaries on the guest (HEAD c21ae3ffe, jammy container, 18m54s)

`flamewm-wayland --probe` on antiX now ends `result: PASS` with `[ok] seatd seat` and no false FAILs.

### Next unit: Wayland session lock (blocks the antiX README entry)

The pieces exist but are not joined:
- `flamewm-lock` has a Wayland presenter behind its `wayland` feature, which no packaged build enables.
- The compositor implements ext-session-lock (`session_lock.rs`, `lock_global.rs`).
- The Lock shortcut (`input/shortcuts.rs`, `ACTION_SESSION_LOCK`) only logs, and `session_capabilities` reports `lock: false`.
- X11 has a supervisor that respawns a dead locker (`flamewm-x11-desktop/src/lock.rs`); Wayland needs the equivalent rule:
  a dead lock client must leave the session locked, and the compositor must respawn it or show a lock-only surface.

Acceptance: build `flamewm-lock` with `wayland`, launch it from the shortcut and idle path, report `lock: true`
only when the binary is present, then prove on the guest that a wrong password stays locked, the right one unlocks,
and killing the locker leaves input to other clients blocked.

### IceWM idle baseline, same antiX x64 guest (X11, KVM, virtio-vga)

Four 10-second samples after a 20 s settle: system used memory 1,121,068 to 1,121,880 kB, system-wide CPU
busy 32 to 35 ticks against about 1,962 idle ticks (about 1.7 percent busy, 200 ticks per 10 s on 2 vCPUs).
`icewm` PSS 10.5 MB (the other session processes were not all captured: results came back one call late).

These two runs are NOT matched, so they support no ranking: the FlameWM run was taken with a Conky widget
and a calculator window open and overlapped scripts; the IceWM run had its own panel apps. A matched run needs
the same background processes, the same settle time, and the same sampling script in both sessions, repeated.

### Workspace tests in the jammy container (source commit c21ae3ffe): NOT a valid gate

`cargo test --workspace --no-fail-fast`: 181 test binaries passed; 9 packages reported failures.
Every failure I inspected is the container, not product code:
- the source is mounted read-only, so tests that create a test dir fail (`flamewm-assistant-core`, 15 tests);
- `dbus-daemon`, `zstd` and `curl` are missing (`flamewm-dbus-reactor` real-bus tests, `flamewm-archiver`, downloads);
- `git archive` omits the ignored `wallpaper.ppm` and the IBM Plex font is not installed (`flamewm-render-core`).
Not inspected: `flamewm-explorer` (progress), `flamewm-integrations-linux` (backlight, pulse_stress), `flamewm-shell --lib`.
A valid gate needs a container with those tools, a writable source copy that includes the generated assets,
or the host run. Clippy `-D warnings` and the DRM build were not repeated here.

### Host workspace tests (`cargo test --workspace --no-fail-fast`, 2 jobs, 2 test threads, HEAD 0779c36a5)

188 test binaries passed; 2 tests failed in the full run:
- `flamewm-integrations-linux realtime::tests::children_get_reset_priority_not_the_shells` (priority read back `(0, 200)`, expected `(5, 200)`);
- `flamewm-terminal pty::tests::closing_hangs_up_a_shell_that_saves_state...` (HUP trap shell did not exit in time).
Both pass when rerun alone (terminal test twice, realtime test once), so they are load or ordering sensitive.
The realtime test changes process-wide priority state, which another test in the same binary can race with;
this is a suspicion, not a verified cause. They stay listed as open flakes, not fixed. Clippy, doc tests and the DRM
feature build were not run on the host in this pass, so the gate is incomplete.

### Clippy `-D warnings` (gate incomplete)

- Host, pinned nightly, default features (`cargo clippy --keep-going --workspace --all-targets`): the only errors are in
  `flamewm-wm-wayland`. Most are dead code that exists only without the `drm` feature (`dmabuf.rs`, `state/frame_pacing.rs`,
  `scanout_overlay_veto.rs`, `session_lock.rs`, `input/pointer.rs`) plus duplicated `#[allow(dead_code)]` lines in two of
  those files. I did not touch them. The host has no `libseat-dev`, so `--features drm` cannot be linted there.
- Two errors came from this campaign and are fixed: the autostart runner lints (8f7fc9e56) and the unused test imports in `probe.rs`.
- Container (rust 1.89, jammy) with `--features drm`: stops at `flamewm-integrations-linux/src/resource_conflicts.rs:127`
  (`needless_range_loop`), a lint this older toolchain raises and the pinned nightly does not, in a file I did not touch.
  The container toolchain is not the repo gate, so that run proves nothing either way.
A clean gate needs nightly with `libseat-dev` and `libsystemd-dev` installed on the host, plus a decision on the
no-`drm` dead code (gate it behind the feature or lint the workspace with the feature on).

## Update: antiX 26.1 i386 (32-bit) guest (QEMU/KVM, virtio-vga, runit + seatd, kernel 5.10 686-smp)

Built natively: `i386/debian:bookworm` container with an i686 Rust 1.89 toolchain, `cargo build --release --workspace
--features flamewm-wm-wayland/drm` exits 0 (22 flamewm binaries, ELF 32-bit). It first failed with 56 type errors in
`flamewm-render-x11` (Xlib ids are `c_ulong`, 32-bit on i686); fixed in e5c592d62 and verified on x86_64 (clippy and 631 tests).
The old claim "i686 works" came from a cross-build; this one is a native build plus a booted guest.

Guest results (evidence in `antix-lab/evidence/i386-*`):
- `uname -m` i686, `getconf LONG_BIT` 32, PID 1 runit, seatd present, no loginctl/systemctl.
- `flamewm-wayland --probe`: PASS (after `apt install xwayland`; `[ok] seatd seat`).
- X11 session: PASS. Panel, Explorer and Settings drew; the X11 lock covered the screen, a wrong password gave
  "Authentication failed", the right one returned to the same windows.
- Native Wayland on seatd: starts and draws (frames presented on card0, Explorer and Settings visible), but the VT
  round trip FAILS: after Ctrl+Alt+F2 the compositor logs `render gate closed detail=session-paused`; after returning to
  tty7 there is no `session_resumed`, and the screen stays black (reproduced twice, F2 and F3). The x64 guest resumed fine
  with the same steps. The i386 log also shows `stage=drm status=fail detail=render_retry_exhausted` at t=16 s, and
  a software renderer (llvmpipe), which the x64 run also used. Cause not found.

Gate: the 32-bit guest fails the native Wayland check, so antiX 32-bit stays out of the README. The x64 entry is still
blocked by the Wayland lock.

## Update: native Wayland session lock (x64 antiX guest, runit + seatd)

Source: the lock shortcut (`Super+L`) now starts `flamewm-lock` with the compositor's `WAYLAND_DISPLAY`
(`State::lock_session_now`), and `flamewm-lock` is built with its `wayland` feature (`--features flamewm-lock/wayland`).
Guest evidence (live ISO guest, native DRM on seatd, shell + Explorer running):
- Super+L: the lock screen (clock, user, password field) covers the output.
- Wrong password: "Authentication failed", still locked.
- Locker killed with SIGKILL: the screen goes opaque black, Ctrl+Alt+T and Super+E start nothing (input blocked).
- First build could not re-lock after that (the shortcut returned early while `session_locked`); fixed to relaunch when no live
  lock surface exists. Re-verification of the relaunch and the correct-password unlock is below when recorded.
