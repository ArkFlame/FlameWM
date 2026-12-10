# 0.2.36 startup regression: shell, desktop, reactor, settings, session wrapper (static review)

Range: `git diff 4c3e83d09 HEAD -- crates` (excluding wm-wayland/src/drm and wm-x11). Static only, no build or run. Nothing here is proven live.

Ranked suspects:
1. `scripts/flamewm-wayland-session:113-120` fail-closed preflight: exits 78 when `flamewm-session-concurrency.sh` is not next to the resolved wrapper. Check that file exists beside the wrapper (installed via packaging/install-manifest.txt:62). Fix: install it with the wrapper, or run from the repo scripts dir.
2. `scripts/flamewm-wayland-session:1180-1186` socket path guard: exits 78 when `XDG_RUNTIME_DIR/wayland-flame-<token>` exceeds 107 bytes. Token is `$$-RANDOM RANDOM` (about 16 chars), so only a very long XDG_RUNTIME_DIR trips it. Verify `echo $XDG_RUNTIME_DIR`.
3. `scripts/flamewm-wayland-session:826-834` socket name is now per-session (`wayland-flame-<token>`), exported as FLAMEWM_WAYLAND_SOCKET. Any external client hardcoding `wayland-flame` breaks. Fix: export the legacy name when not a chain child, or keep the default.
4. `scripts/flamewm-session-systemd.sh:114-124` plus `scripts/flamewm-session-wrapper:705-712`: pre-launch `systemctl --user` calls, bounded at 10 s and 20 s. A slow user manager delays the compositor start by up to 30 s but does not fail it (SYSD_STEM is cleared).
5. `crates/flamewm-platform/src/settings/snapshot_parse.rs` and `load.rs:74-84`: missing `fullscreenScaling` or `idleDisplayOffMinutes` is safe (defaults). Only a bad value (not stretch/fit/integer) quarantines the whole settings.toml to a backup and resets defaults. No startup failure for an old file.
6. `crates/flamewm-wm-wayland/src/control/service.rs:265-281` plus `crates/flamewm-dbus-reactor/src/lib.rs:138-160`: bounded bus drain with backlog wake. The re-arm logic is sound; no hang found.
7. `crates/flamewm-reactor/src/child_pipe.rs:358-372`: Drop now close_stdin, detaches a reaper, kills after 5 s (was immediate). Only the polkit helper uses ChildPipe. Not a startup blocker.
8. `crates/flamewm-shell/src/settings_projection/start.rs:126-150` (open with O_NONBLOCK, fstat). Looks correct, rustix is a dependency. Not a suspect.

Next: run `scripts/flamewm-wayland-session` once with `bash -x` on the user's session to see which of 1-4 exits or stalls.
