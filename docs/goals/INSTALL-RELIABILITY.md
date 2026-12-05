# GOAL: flamewm .deb installs and starts on every Ubuntu/Debian-family system

## Objective
`sudo apt install ./flamewm_*.deb` must give a working X11 and Wayland session on Ubuntu, Lubuntu, Kubuntu, antiX and MX Linux (sysvinit/runit/elogind, no systemd, old and new glibc, minimal and heavy desktops, no or broken GPU, VM, nested). Past failure: flamewm did not start at all from missing or mishandled libraries and dependencies. Take the lead: keep finding unreliable areas, fix each at the root, never wait for direction.

## Method: diffusion, not batches
Use Claude Code native subagents only (Agent tool or Workflow), no OpenCode MCP. Run 8-15 in parallel, each owning disjoint areas and files; refill the moment one finishes. Subagents research, read and EDIT; they run NO cargo, build, test or git. Land edits at once in the shared checkout; re-read a file right before editing. Read `.vendor/**` first (sddm, lightdm, xfce, mate, icewm, kwin session scripts) and port proven behavior.

## Postpone compilation
Land code first. Build/test ONLY when no new area remains, in ONE batched round: cargo fmt, then only the required gates (`scripts/test-session-fallbacks`, `scripts/x11-startup-faults`, `packaging/debian/build-deb`, clean-container install). Fix stacked errors in one pass. Never build to "check"; log builds in `docs/BUILD_LEDGER.md`.

## Areas (start here, then discover more)
1. `packaging/debian/control.in`: every lib the shipped binaries NEED (`readelf -d`) is in Depends or has a runtime fallback; alternatives for antiX/MX/Debian package names; glibc floor matches oldest target; python3 hard-dep dropped if avoidable; Recommends never needed to start.
2. Maintainer scripts: none exist. Add idempotent postinst/prerm/postrm: update-alternatives for x-session-manager, refresh desktop/mime/icon/font caches, never fail install, clean purge.
3. Session files: `.desktop` Exec paths exist and are executable; lightdm, sddm, gdm, lxdm, slim, startx/xinit all find the session; `scripts/flamewm-session-wrapper` and `flamewm-wayland-session` run under dash with unset XDG_*, no dbus, no logind, no XDG_RUNTIME_DIR, read-only HOME, odd locale.
4. Dynamic loading: missing libxkbcommon/libinput/libgbm/EGL/Xwayland/pulse/dbus/portal/polkit/notifier, fonts, icon and cursor themes: detect at startup and degrade (software render, X11 only), never abort.
5. Staged startup with failure record (stage, cause, blast radius) in a user-visible log; fallback chain to minimal mode, no black screen or bounce to login. Fault-injection test per fallback.
6. Upgrade, downgrade, reinstall, remove, purge, `--no-install-recommends`, amd64/arm64, `/usr/lib` layouts, permissions, PAM (`packaging/pam.d`), lock screen without extra modules.
7. Config: corrupt/missing settings, stale old-version state, empty HOME, absent XDG dirs: quarantine, defaults, one notice.
8. `docs/INSTALL.md` troubleshooting and a `--doctor` diagnostic listing missing libs with fixes.
Record each finding in `docs/goals/INSTALL-RELIABILITY-LEDGER.md` (area, finding, fix, status).

## Stop condition
When all areas and newly found ones are fixed and the single final build/test/install round is green, run one last discovery sweep with fresh subagents. Stop only when it reports "no new areas to improve found"; otherwise continue. On stop: bump to 0.1.8, commit, push, upload the release.
