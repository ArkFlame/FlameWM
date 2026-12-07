# Session logout and return to the display manager

## Ownership of the logout sequence

Read from the local `.vendor` corpora (evidence only, never a dependency or runtime input). The
session process and the display manager have different jobs:

1. **User requests logout.** `ksmserver` records `Shutdown`, asks clients to save themselves, then
   `startKilling()` sets KWin to `Quitting` and sends `SmsDie`; `killingCompleted()` emits
   `logoutFinished(true)` even if clients misbehave
   (`.vendor/plasma-workspace/ksmserver/logout.cpp:86`, `:194`, `:386`, `:409`). The compositor
   stops its own event loop and returns: labwc `exit(0)` after signalling itself
   (`.vendor/labwc/src/main.c:204`), MangoWM destroys clients/XWayland and waits for its child
   (`.vendor/mangowm/src/main.c:248-259`), tinywl returns 0 after `wl_display_run`
   (`.vendor/wlroots/tinywl/tinywl.c:1070-1100`). `(EE) failed to read Wayland events: Connection
   reset by peer` is XWayland observing that socket close, not a failure.
2. **Session wrapper tears down what it owns.** `startplasma-wayland` waits for both
   `org.kde.KWinWrapper` and `org.kde.Shutdown` to unregister, restores the activation environment
   best effort (D-Bus errors are logged, never used as the exit status), stops its own systemd user
   target and returns 0 (`.vendor/plasma-workspace/startkde/startplasma.cpp:469-496`, `:691-742`,
   `:871-881`). COSMIC does the same in one bounded loop: compositor exit 0 means
   `SessionRequest::Exit`, anything else means restart; the user target is stopped with `--no-block`
   (`.vendor/cosmic-epoch/cosmic-session/src/comp.rs:136-149`, `main.rs:466-507`,
   `systemd.rs:23-27`).
3. **The display manager ends the logind session.** SDDM does not call `TerminateSession` on a user
   logout. Its helper waits for the session process, then exits with that exact status
   (`HelperApp::sessionFinished(int status) { exit(status); }`,
   `.vendor/sddm-develop/src/helper/HelperApp.cpp:196-198`; `UserSession::stop()` only terminates
   when the display manager itself is stopping, `UserSession.cpp:146-162`). Only status 0 is
   `HELPER_SUCCESS`; a helper exit 2 reaches `Greeter::failed()`
   (`.vendor/sddm-develop/src/daemon/Greeter.cpp:315-332`, `auth/Auth.h:83-90`), and the helper then
   closes PAM, which ends the logind session. LightDM's `TerminateSession` call is root-owned
   display-manager code in `session_stop()`, not session code
   (`.vendor/lightdm-main/src/session.c:939-953`; `login1.c:441-467`).

Consequence: **the session wrapper must not call `loginctl terminate-session`.** That call signals
every process in the logind session, including the parent `sddm-helper`. The helper's SIGTERM
handler exits -1 (`HelperApp.cpp:56-58`) before it can reap our 0, so SDDM reports an internal
error/failure screen instead of restarting the greeter. The earlier session-side terminate was
borrowed from LightDM's root-side cleanup and was the wrong owner.

## Current implementation

- `crates/flamewm-wm-wayland/src/control/apply.rs`: `Command::Logout` calls
  `session::record_intentional_logout()` before `loop_signal.stop()`. The marker path is exported
  by the wrappers, fresh per session; `control/session.rs` also hides the menu action unless the
  compositor's parent is the wrapper that owns logout.
- `scripts/flamewm-wayland-session` and `scripts/flamewm-session-wrapper`: the supervised chain
  consumes the marker when a stage exits and records `cause=intentional_logout`, regardless of the
  raw teardown status. The finalizer ends only owned descendants (`chain_cleanup`), restores the
  activation environment best effort, then `chain_release_session` hands the logind session back
  to the display manager and exits 0. No session-side `loginctl terminate-session` remains.
- The single-attempt path keeps a `FLAMEWM_LOGOUT_REQUESTED` flag after consuming the marker, so
  a failed D-Bus/systemd restore, a signal-shaped exit or a late readiness timeout cannot turn a
  requested logout into a failure report or a non-zero exit. A stage re-exec leaves the marker for
  its supervisor to consume.
- A nested/winit fallback is still a real graphical login: it reaches the same clean finalizer.
  Console and `startx` runs never reach the chain finalizer and return to their shell.
- `flamewm-services: WM was not ready; skipped autostart/providers`
  (`tools/flamewm_desktop_services.py:272-274`) can be printed while the compositor is already
  gone. The wrapper does not use the bridge's exit status, so this is teardown noise, not a logout
  failure.

## Verification

- `scripts/tests/session-handoff.sh`: R09/R11 prove the marker is honoured on DRM and nested
  fallback; R10/R11 now assert that no session-side terminate is issued and the entrypoint exits 0;
  R12 exercises the shipped activation-restore exit function with and without a logout marker;
  R13 reproduces the full graphical logout with a stub compositor, stub loginctl and a stub helper.
- `scripts/tests/wayland-session-matrix.sh`: case 24 drives the direct (non-chain) entrypoint with
  a failing activation-environment restore plus a logout marker and requires exit 0 and no failure
  report. Case 22 still requires a failed restore without a marker to fail the session.
- Rust unit tests cover the marker writers in `flamewm-wm-wayland` and `flamewm-x11-desktop`.
