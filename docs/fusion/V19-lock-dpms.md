# V19: lock DPMS on-path (source-only analysis)

Scope: read-only. No cargo, no tests, no lock code edits. Vendor reference only (git-ignored `.vendor/`, cloned `--depth 1`):

- `.vendor/xserver` @ `0a1055c` (Xext/dpms.c)
- `.vendor/libxext` @ `870ee96` (src/DPMS.c)
- `.vendor/libx11` @ `1b16905` (src/XlibInt.c)

## Correction to the gap scout

`docs/fusion/gaps-x11-wms.md` row "DPMS" said the lock lacks DPMS. That was wrong. The lock loads DPMS at run time from libXext:

- `crates/flamewm-lock/src/x11.rs:149-189`: `dlopen("libXext.so.6")`, `dlsym("DPMSEnable")`, `dlsym("DPMSForceLevel")`, `Dpms::load`.
- `crates/flamewm-lock/src/x11.rs:515-529`: `Session::set_display_power` drives `set_power` through `XDpms`.

The WM side is separate: `crates/flamewm-wm-x11/src/idle.rs:110-111` is the x11rb screensaver `ms_since_user_input` query. `crates/flamewm-wm-x11/Cargo.toml:32` enables `screensaver` only (no `dpms` feature). The WM makes no DPMS calls.

## Server behaviour (xserver `Xext/dpms.c`)

- `dpms.c:587` `DPMSEnabled = DPMSSupported();` at init. A DPMS-capable server starts with DPMS enabled.
- `dpms.c:388-397` `ProcDPMSEnable` sets `DPMSEnabled = TRUE`.
- `dpms.c:404-418` `ProcDPMSDisable` calls `DPMSSet(ON)`, then sets `DPMSEnabled = FALSE`.
- `dpms.c:422-441` `ProcDPMSForceLevel`: `if (!DPMSEnabled) return BadMatch;` at `dpms.c:428-429`. Level validation is at `dpms.c:431-436`. `DPMSSet` at `dpms.c:438`.
- `DPMSEnabled` is assigned only at `dpms.c:394`, `:414` and `:587`. Client disconnect does not reset it.

So `DPMSForceLevel(ON)` is refused with `BadMatch` whenever some client has disabled DPMS (`xset -dpms`, a power manager) and nothing has re-enabled it since. Forcing OFF is refused the same way, which is why the lock's off path calls `DPMSEnable` first.

## Client behaviour (libXext `src/DPMS.c`)

- `DPMS.c:239-261` `DPMSForceLevel` sends the request, then `SyncHandle()` (`:259`), then `return 1;` (`:260`). It never reads a server reply, so a server `BadMatch` is not returned to the caller. The error arrives asynchronously.
- `DPMS.c:263+` `DPMSInfo` does read a reply (`_XReply`), so it can report the real state.

## What the process does with the async error (libX11)

- `XlibInt.c:1427-1443` `_XDefaultError` prints the error and calls `exit(1)` (`:1442`).
- `crates/flamewm-lock` installs no `XSetErrorHandler` (rg over `crates/flamewm-lock/src`: no hits).

## Lock on-path verdict

Path: `run/idle.rs:73` calls `set_display_power(true)`, which runs `set_power(on=true)` (`x11.rs:210-212`). That calls only `force_level(DPMS_MODE_ON)`. Unit test `display_on_forces_on_without_enable` (`x11.rs:649-657`) pins this exact call sequence (`["force(0)"]`).

Failure, when DPMS was disabled by another client after the lock turned the display off:

1. `force_level(0)` is refused with `BadMatch` (`dpms.c:428-429`).
2. libXext returns `1` (`DPMS.c:260`), so `set_display_power` returns `true` (`x11.rs:519-528`). `set_display_power` returns `ok`, which is always `true` on this path.
3. `run/idle.rs:74` clears `display_on_pending`. The "refused, retrying" branch (`idle.rs:75-80`) is never reached on a real server, so there is no retry and no warning.
4. The async `BadMatch` reaches Xlib's default handler, which `exit(1)`s the lock process (`XlibInt.c:1442`). This is not silent: the locker dies, and the display may stay off.

The off path is safe in the same way. `set_power(false)` calls `enable()` before `force(OFF)` (`x11.rs:214-215`). A side effect: `DPMSEnable` overrides a user's `xset -dpms` while the lock is in charge. That is intended for the lock, but it is a behaviour change to note.

Trigger frequency is low: it needs DPMS disabled by another client between the lock's display-off and the next input. It is still a crash path and it makes the retry branch dead.

## Minimal safe change (text only, not applied)

Step 1 (required, small): make the on path mirror the off path, so `force(ON)` never reaches a disabled server.

```rust
pub fn set_power(calls: &mut impl DpmsCalls, on: bool) -> bool {
    // DPMSForceLevel is refused with BadMatch unless DPMS is enabled (dpms.c:428).
    // Enable first on both paths, as the off path already does.
    calls.enable();
    if on {
        calls.force_level(DPMS_MODE_ON)
    } else {
        calls.force_level(DPMS_MODE_OFF)
    }
}
```

Update `display_on_forces_on_without_enable` to expect `["enable", "force(0)"]`, and rename it. `DPMSEnable` is idempotent on the server (it only sends DPMSInfoNotify on a state change), so this is safe to repeat.

Step 2 (so the return means something): add `DPMSInfo` to `DpmsCalls` and return `power_level == 0 && state` after the force. A `false` result then re-enables the existing retry branch at `run/idle.rs:75-80`. Do not rely on the `force_level` return value: libXext always returns `1`.

Optional, larger, separate unit: an `XSetErrorHandler` in the lock that logs instead of exiting. That is process-wide and changes how every Xlib error in the locker behaves, so it needs its own review.

Tradeoff to record: step 1 re-enables DPMS globally after another client disabled it. The lock already does this on the off path, so it is consistent with current behaviour.

## Status

Analysis complete from vendor source. Not verified at run time: no X server was driven, and the libXext and libX11 facts are read from the cloned sources at the commits above, not from a live server.
