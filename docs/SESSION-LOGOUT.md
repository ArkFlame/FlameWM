# Session logout and return to the display manager

## Symptom and root cause

Choosing **Log Out** in a FlameWM session must end the session with a clean exit and
let SDDM/LightDM show the greeter again. Instead a logout could show
`FlameWM could not start your desktop session` (reason `chain_exhausted`), and pressing
Enter then hung on `Returning to the login screen`.

Two independent gaps caused it:

1. **A requested logout was indistinguishable from a crash.** The supervised chains
   only accepted exit codes `0`, `129`, `130` and `143` as an intentional stop
   (`scripts/flamewm-wayland-session` `chain_supervisor_stages`,
   `scripts/flamewm-session-wrapper` `chain_supervisor`). A logout whose teardown
   ended with any other status (for example `134`/ABRT after a compositor or helper
   abort) was recorded as a failed stage and fell through to
   `chain_recover`/`flamewm-session-recovery`, which printed the startup-error dialog.
2. **Nothing ended the logind session.** The recovery screen returned after Enter,
   but the wrapper only exited its own process. When other session processes survived,
   the logind session stayed active and the display manager kept waiting, so the
   `Returning to the login screen...` message never became a greeter.

## Fix

### Deliberate-logout marker

The session wrapper mints one fresh marker path per session
(`FLAMEWM_SESSION_LOGOUT_MARKER`, under `XDG_RUNTIME_DIR`, pid + random suffix),
exports it, and passes it to the process that owns logout:

- `crates/flamewm-wm-wayland/src/control/apply.rs`: `Command::Logout` calls
  `record_intentional_logout()` before `loop_signal.stop()`.
- `crates/flamewm-x11-desktop/src/session.rs`: `request_session_logout()` records
  the marker before setting the exit flag consumed by
  `crates/flamewm-wm-x11/src/wm/event_loop.rs`.

After a stage exits, both wrappers consume the marker (`chain_logout_requested`).
When present, the stage is recorded as
`status=ok cause=intentional_logout ... detail=chain_stopped`, the chain returns 0,
and no recovery dialog is started regardless of the teardown exit status. The marker
is removed after use, so a later crash is still a crash. Launched applications and
non-WM session roles have the variable removed from their environment.

### Bounded session termination

`chain_terminate_session` runs as the last step of the chain (after owned-descendant
cleanup, with the hard watchdog already disarmed):

1. It acts only for a graphical login session (`XDG_SESSION_CLASS=user`,
   `XDG_SESSION_TYPE=wayland|x11`) and not for a nested `winit` run, so a console or
   `startx` session returns to its shell instead of logging it out.
2. It runs `loginctl terminate-session "$XDG_SESSION_ID"` with a 5 s bound
   (`timeout -k 2`, or a `read -t` poll with TERM then KILL when `timeout` is
   missing). TERM/INT/HUP are ignored in the wrapper meanwhile, because logind
   signals the whole session.
3. The owned-descendant cleanup (`chain_cleanup` in the Wayland wrapper, the session
   supervisor's `stop_all` for X11) is the fallback for systems without logind.

## Activation-environment restore on logout (0.2.12)

The wrapper snapshots the shared D-Bus/systemd activation environment at startup
and restores it on exit. On logout, logind tears the user manager down while the
wrapper is still restoring; the `busctl UnsetAndSetEnvironment` call can then
fail. The old code changed the compositor's clean exit 0 into exit 1 and printed
a failure report (`reason=activation_environment_restore_failed`) on the VT even
though the logout marker was present.

A non-consuming `logout_marker_present` check now keeps that bookkeeping failure
nonfatal when a logout was requested; without a marker, a failed restore is
still a failed session. Real-binary nested reproduction with a failing `busctl`
stub: before the fix `WRAPPER_RC=1` plus a failure report; after it
`WRAPPER_RC=0`, `stage=exit status=ok code=0`, no failure report. Regression R12
exercises the shipped teardown function directly and fails on the old logic.

## Stale XWayland compositor selection (0.2.11)

`Props::claim_compositor` used to refuse to claim `_NET_WM_CM_S0` whenever any
owner was recorded. A selection left by an earlier compositor on the same X
server therefore survived into the next session, and the log read "XWayland
compositor selection already owned"; the backdrop/ARGB handshake then could not
be published. The claim is now unconditional, matching wlroots
(`.vendor/wlroots/xwayland/xwm.c`: `set_selection_owner` for `WM_S0` and
`NET_WM_CM_S0`), and the resulting owner is still verified. A real-binary nested
logout now logs `XWayland ARGB compositor selection active` instead of
"already owned", consumes the logout marker and exits the wrapper with 0.
`(EE) failed to read Wayland events: Connection reset by peer` is XWayland
observing the compositor socket closing and is expected teardown, not a failure.

## Nested fallback regression (0.2.10)

A display-manager session that falls back from DRM to the nested/winit backend
is still a real login session. `chain_terminate_session` used to skip
`loginctl terminate-session` whenever the backend was `winit`, so the compositor
exited with code 0 and the marker was consumed, but logind and SDDM kept waiting
for the session. The backend check is removed; only non-graphical runs (no
`XDG_SESSION_ID`, wrong `XDG_SESSION_CLASS`/`XDG_SESSION_TYPE`) are left alone,
because those never reach the chain finalizer. Script test R11 reproduces the
nested fallback with a stub compositor and asserts `terminate-session` is
called; it fails on the old logic and passes on the fix.

## Competitor precedent

Read from the local `.vendor` corpora (evidence only, never a dependency):

| Project | What it does | Evidence |
| --- | --- | --- |
| labwc | The logout action (`labwc -e`) sends SIGTERM to the running instance and exits 0; the compositor's SIGTERM handler ends the Wayland display. | `.vendor/labwc/src/main.c:204-206`, `.vendor/labwc/src/server.c:139`, `.vendor/labwc/src/server.c:502` |
| MangoWM | `quit` calls `wl_display_terminate`; teardown kills the started child with `kill(-child_pid, SIGTERM)` and reaps it. | `.vendor/mangowm/src/dispatch/bind.c:803-804`, `.vendor/mangowm/src/main.c:257-258` |
| wlroots (tinywl) | Terminate the display, then after the run loop destroy clients and the display. | `.vendor/wlroots/tinywl/tinywl.c:184`, `:1070`, `:1075`, `:1099` |
| IceWM | The session manager's die path is a plain `exit(0)`. | `.vendor/icewm-master/src/wmsession.cc:254` |
| xfwm4 | SIGTERM quits the GTK loop and marks the display quit; the session-manager shutdown hint asks the session to log out. | `.vendor/xfwm4-master/src/main.c:160`, `.vendor/xfwm4-master/src/events.c:478` |
| Plasma | ksmserver performs a coordinated logout and reports `logoutFinished(true)` even when clients misbehave; startplasma treats everything after its run loop as logout. | `.vendor/plasma-workspace/ksmserver/logout.cpp:86`, `:194`, `:409`, `.vendor/plasma-workspace/startkde/startplasma.cpp:871` |
| LightDM | Ends a session through logind's D-Bus `TerminateSession`, not by killing processes itself. | `.vendor/lightdm-main/src/login1.c:441`, `:458` |
| SDDM | Watches the session process's `finished` signal and lets the helper finish the session; helper processes get terminate-then-kill. | `.vendor/sddm-develop/src/helper/UserSession.cpp:50`, `.vendor/sddm-develop/src/helper/HelperApp.cpp:129`, `.vendor/sddm-develop/src/helper/waylandhelper.cpp:52` |
| COSMIC session | A compositor exit with code 0 becomes `SessionRequest::Exit` (anything else is a restart), signal/session requests are selected in one bounded loop, and the systemd target is stopped with `--no-block`. | `.vendor/cosmic-epoch/cosmic-session/src/comp.rs:141-149`, `.vendor/cosmic-epoch/cosmic-session/src/main.rs:466-499`, `.vendor/cosmic-epoch/cosmic-session/src/systemd.rs:23-27` |

The best fit is the combination used here: an explicit intentional-exit record
(COSMIC's "exit 0 means Exit", extended to a marker so teardown status cannot
reclassify it) plus logind-owned session termination (LightDM's `TerminateSession`)
under a hard timeout, with MangoWM-style child cleanup as the fallback.

## Tests

- `scripts/tests/session-handoff.sh` R09: a stage that writes the marker and exits
  non-zero produces `cause=intentional_logout`, no recovery dialog, and the marker is
  consumed.
- `scripts/tests/session-handoff.sh` R10: a graphical session exit invokes
  `loginctl terminate-session`, records `cause=session_terminate`, and stays bounded.
- Rust unit tests cover the marker writers in `flamewm-wm-wayland` and
  `flamewm-x11-desktop`.
