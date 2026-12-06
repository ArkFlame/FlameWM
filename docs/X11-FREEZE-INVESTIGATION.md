# X11 system-wide freeze: evidence procedure and FlameWM-side review (goal section 9, Agent 4)

Status: procedure and code review only. No freeze was reproduced here, and the affected PC was not
accessed. The freeze also hits LXQt, so its cause is almost certainly outside FlameWM. This file
exists so the affected PC can be checked without guesswork. Run the collection before any
configuration change: the goal says "Collect evidence before changing system configuration".

Rules for the affected PC:

- Read only. Do not run `Xorg -configure`, do not edit `/etc/X11`, do not `modprobe -r`, do not
  restart the display manager, and do not change kernel parameters until the evidence is saved.
- Save everything under a new directory, `~/flamewm-x11-evidence-$(date +%Y%m%d-%H%M)/`, and keep it
  out of any public paste. It can contain serial numbers, hostnames and user names.
- Some commands need root (`dmesg` on hardened kernels, `/sys/kernel/debug`). Run them with `sudo`
  only when the owner agrees. Mark any output that is missing for that reason.

## 1. Collect the evidence

### 1.1 From the working Plasma Wayland session (goal section 10)

Run from a working KWin Wayland session, not from X.

```bash
mkdir -p "$HOME/flamewm-x11-evidence-$(date +%Y%m%d-%H%M)" && cd "$_"
{ cat /etc/os-release; uname -a; lscpu; lspci -nnk; } > system.txt 2>&1
loginctl list-sessions; loginctl list-seats
systemctl status display-manager --no-pager
cat /etc/X11/default-display-manager 2>/dev/null
ls -l /dev/dri /dev/dri/by-path
journalctl --list-boots
journalctl -b -k --no-pager > kernel-b0.txt
journalctl -b -1 -k --no-pager > kernel-b-1.txt        # the boot that froze, if already rebooted
journalctl -b -u systemd-logind --no-pager > logind-b0.txt
journalctl -b -u display-manager --no-pager > dm-b0.txt
journalctl -b _COMM=Xorg --no-pager > xorg-journal-b0.txt
journalctl -b _COMM=kwin_wayland --no-pager > kwin-b0.txt
journalctl --user -b --no-pager > user-b0.txt
coredumpctl list --no-pager > coredumps.txt 2>&1
dpkg-query -W 'flamewm*' 'kwin*' 'plasma-workspace*' 'xserver-xorg*' 'xwayland' 'libegl*' 'libgbm*' 'libgl1-mesa*' 'linux-image*' > packages.txt 2>&1
ls -la "$HOME/.cache/flamewm" > flamewm-cache-list.txt 2>&1
```

Session environment (goal section 10):

```bash
printf 'Session: %s\nType: %s\nSeat: %s\nVT: %s\nWayland: %s\nX11: %s\nRuntime: %s\n' \
  "$XDG_SESSION_ID" "$XDG_SESSION_TYPE" "$XDG_SEAT" "$XDG_VTNR" \
  "$WAYLAND_DISPLAY" "$DISPLAY" "$XDG_RUNTIME_DIR" > session-env.txt
```

KWin graphics (only if installed):

```bash
qdbus6 org.kde.KWin /KWin supportInformation > kwin-support.txt 2>&1
kscreen-doctor -o > kscreen.txt 2>&1
eglinfo -B > eglinfo.txt 2>&1
```

### 1.2 The Xorg log and configuration

```bash
ls -l /var/log/Xorg.*.log* ~/.local/share/xorg/Xorg.*.log* 2>/dev/null > xorg-files.txt
cp -p /var/log/Xorg.0.log xorg-0.log 2>/dev/null
cp -p /var/log/Xorg.0.log.old xorg-0.log.old 2>/dev/null
cp -p ~/.local/share/xorg/Xorg.0.log xorg-user-0.log 2>/dev/null
cp -p ~/.local/share/xorg/Xorg.0.log.old xorg-user-0.log.old 2>/dev/null
ls -la /etc/X11/xorg.conf /etc/X11/xorg.conf.d/ /usr/share/X11/xorg.conf.d/ > xorg-conf-list.txt 2>&1
cp -rp /etc/X11/xorg.conf.d xorg-etc-conf.d 2>/dev/null
cp -p /etc/X11/xorg.conf xorg.conf 2>/dev/null
ls /usr/lib/xorg/modules/drivers/ > xorg-drivers.txt 2>&1
dpkg-query -W 'xserver-xorg*' 'xserver-xorg-video-*' 'libgl1-mesa-dri' 'linux-image-*' > xorg-packages.txt 2>&1
```

Process state (a `D` state means the process waits in the kernel, typically the GPU):

```bash
ps -eo pid,ppid,stat,wchan:32,etime,cmd | rg -i 'Xorg|Xwayland|kwin|display|flamewm|lightdm|sddm|gdm' > processes.txt
```

### 1.3 After a freeze (reboot first, then read the previous boot)

Only after the machine is back, read the previous boot. The kernel journal of a frozen
boot is the most valuable item.

```bash
journalctl --list-boots
journalctl -b -1 -k --no-pager | rg -i 'i915|amdgpu|radeon|nouveau|nvidia|drm|gpu|ring|hang|reset|timeout|flip|BUG|Oops|WARNING|hung task|blocked for more' > kernel-frozen-boot-gpu.txt
journalctl -b -1 --no-pager | rg -i 'Xorg|display-manager|logind|seat|session|VT|switch|drm|master' > frozen-boot-userspace.txt
journalctl -b -1 -p err --no-pager > frozen-boot-errors.txt
```

### 1.4 Keep this from a frozen machine (if reachable)

- Ctrl+Alt+F3 (or another text VT): if it switches, X is not the blocked party. The compositor
  or X is blocked, and the kernel is responsive.
- `fgconsole`, `cat /sys/class/tty/tty0/active`: the foreground VT number.
- SysRq: `echo 1 | sudo tee /proc/sys/kernel/sysrq`, then Alt+SysRq+R, E, I, S, U, B. Each key
  must be read on its own. Record which keys respond. A response to S and U means the kernel and
  disk are alive, which points to a graphics hang rather than a kernel panic.
- From another machine over SSH: `ssh <pc> 'journalctl -b -k --no-pager | tail -n 300'`.

## 2. Xorg log checklist

For each of `xorg-0.log`, `xorg-user-0.log` (note the `(II)`, `(WW)` and `(EE)` markers):

1. Version and build: the first lines (`X.Org X Server <version>`, the kernel command line). Note the
   version; it matters for known regressions.
2. Which DDX loaded: `LoadModule` and `Loading ... _drv.so`. Expected on a modern GPU:
   `modesetting_drv.so` or the vendor driver (`amdgpu_drv.so`, `intel_drv.so`, `nouveau_drv.so`,
   `nvidia_drv.so`). `fbdev` or `vesa` on a modern GPU means the DRM driver did not start.
3. DRM master and logind: `drmSetMaster failed: Permission denied` means another DRM master holds the
   device (another X or a Wayland compositor). `systemd-logind: failed to take device` or
   `Failed to open /dev/dri/card0` means the seat or session is not active for this user.
4. Driver and kernel modesetting: `Failed to set mode`, `no usable configuration`, `Screen(s) found,
   but none have a usable configuration`. These are output or modeset failures.
5. Glamor and acceleration: `glamor initialization failed`, `AIGLX`, `DRI3`, `DRI2`, `AccelMethod`.
   A glamor failure falls back to software and is not a freeze by itself.
6. The last line. A log that ends after `Initializing extension ...`, `AIGLX` or `Loading
   ... glx` with no `Server terminated successfully` means X hung inside its own initialization.
   A log that ends with `Server terminated successfully` means X exited normally and the
   freeze was elsewhere (the session, the WM or the driver below X).
7. Config overrides: which files set `Driver`, `AccelMethod`, `DRI`, `TearFree`, `NoAccel`,
   `DontVTSwitch`, `DontZap`, `ServerFlags`, `Option "PageFlip"`. A `DontVTSwitch` option makes
   Ctrl+Alt+Fn fail by design, which looks like a freeze.
8. Monitor and EDID: `EDID`, `Monitor name`, `Mode`, `modeset(0)`. A wrong mode on one output can
   look like a frozen screen while input still works.
9. Repeated starts: count `Xorg terminated`, `Server terminated`, `Fatal server error` in the
   journal. A display manager that restarts X in a loop looks like a freeze.

Check the xorg.conf.d overrides, in this order: `/etc/X11/xorg.conf`, `/etc/X11/xorg.conf.d/*`,
then `/usr/share/X11/xorg.conf.d/*`. The first file that sets a `Driver` for the GPU wins.

## 3. Decision table

Each row is one observation. The owner says who can fix it.

| Evidence | Likely cause | Owner | Action |
|---|---|---|---|
| `journalctl -b -1 -k` shows GPU reset, `ring timeout`, `GPU HANG`, `amdgpu ... timeout` or `i915 ... reset` before the freeze | GPU hang in the kernel driver | Kernel or driver | Record kernel version, firmware and GPU. Try a newer or LTS kernel or firmware. Not a FlameWM change. |
| `hung task ... blocked for more than 120 seconds` naming Xorg, kwin or a graphics thread | Kernel wait in a driver or DRM call | Kernel or driver | As above. Check the process `wchan` (`processes.txt`). |
| Ctrl+Alt+F3 works, X and the session are frozen | X or the compositor is blocked, the kernel is alive | Depends on who is blocked: X (driver or config), or the WM (FlameWM) | Read `xorg-0.log` last line. If X ends normally, look at the WM logs (section 4). |
| Ctrl+Alt+Fn does nothing, SysRq S and U respond | X holds the VT or the DRM master and does not release it | Xorg or DRM master (driver) | Check `DontVTSwitch` in config. Check `drmSetMaster` lines. |
| Ctrl+Alt+Fn does nothing, SysRq does nothing | Kernel or GPU hard hang | Kernel or driver | Only the previous-boot journal helps (section 1.3). |
| Xorg log stops before any WM or client start, no `Server terminated successfully` | X hangs in initialization | Xorg, DDX or driver | Check DDX choice (section 2.2) and glamor (2.5). A FlameWM watchdog cannot help here. |
| `drmSetMaster failed` or `Failed to open /dev/dri/card0` with logind not active | Seat or session not active for this user | Display manager or logind | `loginctl show-session "$XDG_SESSION_ID" -p Active -p Type`. Not FlameWM: nothing before the WM touches DRM in the X11 path. |
| Log: `Failed to set mode`, `none have a usable configuration`, wrong EDID | Output or monitor configuration | Monitor or xorg config | Check EDID lines and the xorg.conf.d overrides. Not a freeze, but it looks like one. |
| Log: `glamor initialization failed`, session still usable | Acceleration fallback | Driver or config | Not a freeze. Record only. |
| Freeze shows the FlameWM lock screen (`flamewm-lock`) and input is dead | Lock screen keyboard grab (section 4.3) | FlameWM, but only if VT switch works | Check if Ctrl+Alt+F3 works. If yes, FlameWM lock or WM. If no, see the rows above. |
| Pointer frozen, keyboard alive, WM not responding | WM stalled while a sync pointer grab is held (section 4.4) | FlameWM | Check `session-chain.log`, `wayland-session.log` and the WM process state. |
| The X11 session repeats `Xorg terminated`, the display manager keeps restarting it | Display manager or xorg loop | Display manager or driver | Count restarts (2.9). The FlameWM chain limiter only covers the FlameWM chain. |

Rule of thumb: if the kernel journal of the frozen boot has a GPU or hung-task line, the cause is
below FlameWM. If X's own log ends without `Server terminated successfully`, the cause is in
X or the driver. Only a blocked WM with a responsive X and VT is a FlameWM candidate.

## 4. FlameWM-side review (read only)

Question: can FlameWM freeze X before its WM starts, or grab the keyboard or VT keys so that the
user cannot leave?

### 4.1 Before the WM starts

- `scripts/flamewm-startx` (27 lines) only checks for `startx` and execs it. It has no wait loop.
- `scripts/flamewm-session-wrapper`:
  - `find_own_x_display` (line 151-158) probes displays with `timeout 2 xdpyinfo`. Bounded.
  - The Xvfb `:99` fallback (lines 172-175, 207-208) runs only when `FLAMEWM_SAFE_ALLOW_XVFB=1`. Opt-in.
  - The X11 ready watchdog (lines 456-497) is armed only after `$SESSION` starts. Default 90 s
    (`FLAMEWM_X11_READY_TIMEOUT_S`), then TERM, a 5 s grace, then KILL to its own child and that
    child's direct children (`pkill -P`). It can not act before the WM exists, and it can not touch Xorg.
- No `XGrabKeyboard`, no `XGrabServer`, no `xorg.conf` write and no DRM access in these scripts.
  Checked with `rg -n 'xorg\.conf|Xorg\.conf|xorg\.conf\.d|DontVTSwitch|modesetting|\bXorg\b' crates scripts packaging
  install.sh`: the only hit in the WM code is a comment in `crates/flamewm-wm-x11/src/zoom_transform.rs:8`.

Conclusion: nothing FlameWM does before the WM starts can freeze X. A freeze before the WM is
X, the driver or the kernel.

### 4.2 Server grabs (`GrabServer`)

A server grab blocks all clients, so a grab that is not released on an error path freezes the whole
screen. Every grab site was read:

| Site | Release | Verdict |
|---|---|---|
| `crates/flamewm-wm-x11/src/wm/workspace.rs:17-19` (workspace switch) | `let _ = self.conn.ungrab_server()` runs after `apply_workspace_visibility`, whose result is stored, not `?`-propagated, before it | Paired |
| `crates/flamewm-wm-x11/src/wm/workspace.rs:129-158` | Work in a closure, `ungrab_server()` always runs before `ungrab?` | Paired |
| `crates/flamewm-wm-x11/src/wm/manage.rs:435-497` | Closure, then `ungrab_server()` always runs; comment at 433 states the rule | Paired |
| `crates/flamewm-x11-desktop/src/lib.rs:518-520` | `writes()` closure, then `ungrab_server()` | Paired |

No defect found. The server releases a grab when its client connection closes, so a crash of the WM
also releases it.

### 4.3 Keyboard grabs (`GrabKeyboard`)

| Site | Lifetime | Verdict |
|---|---|---|
| `crates/flamewm-lock/src/x11.rs:249` (`open_grabbed`, `grab_with_retry`) | Only while the lock screen runs. Retries for `GRAB_TIMEOUT` = 2 s (`x11.rs:44`), then refuses to lock ("cannot grab keyboard; not locking"). | Bounded. |
| `crates/flamewm-lock/src/x11.rs:398-405` (`impl Drop for Session`) | `XUngrabKeyboard` on drop | Paired. A SIGKILL releases it, because the server drops a grab when the connection closes. |
| `crates/flamewm-lock` is spawned only by the WM on Super+L (`crates/flamewm-x11-desktop/src/lock.rs`), not at login | | No keyboard grab at login. |
| `crates/flamewm-wm-x11/src/wm/keyboard_grab.rs:40-75` (keyboard move and resize) | Ends on Escape or Return (`:102`), a pointer button (`pointer.rs:49`), or the target being unmanaged (`manage.rs:632`). `end_keyboard_grab` at `:110-120`. | Modal by design. Not timed. A WM stall keeps the keyboard grabbed until the WM dies. Watch item, not a defect. |
| `keyboard_grab.rs:87-104` (`keyboard_grab_key`) | `get_keyboard_mapping(...)?.reply()?` before the grab is checked. A reply error returns while the grab stays open. | Minor. Reply errors on a live connection are unlikely. Watch item. |

### 4.4 Passive key and button grabs

- `crates/flamewm-x11-desktop/src/shortcuts.rs:505-538`: passive `grab_key` on the root window
  for the configured shortcuts only.
- `crates/flamewm-platform/src/shortcuts.rs:446`: `Ctrl+Alt+F` is bound to "open Finder"
  (`ACTION_OPEN_FINDER_CTRL_ALT`). It is the letter F, not a function key.
- No binding for Ctrl+Alt+F1 to F12, Ctrl+Alt+Backspace or any `XF86Switch_VT_*` keysym (the
  `XF86` names in `shortcuts.rs:77-96` are media and browser keys only, and the F1 to F12 names at
  lines 65-76 are a name-to-keysym table, not bindings).

No FlameWM passive key grab can take VT switching away. Whether Xorg processes Ctrl+Alt+Fn before
client grabs was not verified here; it is a hardware check (section 5).

- `crates/flamewm-wm-x11/src/wm/manage.rs:452-462`: a passive `grab_button` on every client window
  with `ButtonIndex::ANY`, `ModMask::ANY`, `GrabMode::SYNC` for the pointer. Intentional, so the WM
  sees a click before the client. While the WM is stalled, that window's pointer events wait for
  `AllowEvents`. It needs a WM stall, so it is a watch item, not a pre-WM cause.

### 4.5 Confirmed FlameWM-specific defects that could freeze X

None confirmed from the code. The findings above are either paired and bounded, or need the WM to
be stalled first. The lead should only reopen this if the frozen-boot evidence shows the WM alive
and X or VT blocked at the same time.

## 5. Hardware-only items (cannot be closed in this environment)

- Which driver and DDX the affected PC selects (section 2.2) and whether `DontVTSwitch` is set.
- Whether Ctrl+Alt+F3 works during a freeze, and the SysRq results (section 1.4).
- The previous-boot kernel journal of the frozen boot (section 1.3).
- Whether a newer kernel, firmware or driver changes the result. Test only after the evidence is
  saved, and one change at a time.
- Whether the FlameWM X11 session freezes where LXQt does not: the same boot, the same driver, two
  sessions. Run the Plasma Wayland evidence (1.1) first.
- Whether the lock screen (Super+L) freezes input on the affected PC.
- Whether Xorg's keyboard VT switching is processed before client grabs on the affected system
  (a short test with `xkbcomp` output and Ctrl+Alt+F3 while `flamewm-lock` holds the keyboard).

## 6. Report back to the lead

Send these items, not the raw logs:

1. Kernel, Xorg and driver versions, and the DDX that loaded.
2. Whether X ended normally or hung (last line of the log).
3. The kernel-journal lines (GPU or hung-task) from the frozen boot, with timestamps.
4. The Ctrl+Alt+F3 and SysRq results.
5. The decision-table row that matches, and the owner.
