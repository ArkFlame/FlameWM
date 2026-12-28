# Runtime dependencies

Table of record for what FlameWM needs at runtime and how each need is packaged.
`packaging/debian/control.in` and the `depends`/`optdepends` arrays in
`packaging/arch/PKGBUILD` (mirrored in `.SRCINFO`) must match the rows below.
`tools/test_flamewm_package_dependencies.py` enforces that.

## Evidence

- Shared-library requirements: `readelf -d` NEEDED entries of the release binaries
  in `target-rel/release` (flamewm-apps, flamewm-wayland, flamewm-lock, flamewm-session,
  flamewm-audio-helper, flamewm-render-x11, flamewm-render-compile,
  flamewm-render-inspect, flamewm-screenshot, flamefetch).
- Runtime-loaded libraries: `dlopen` names in `crates/**/*.rs` and sonames present
  in the binary strings. These are not in NEEDED, so the binary starts without them.
- External programs: every `Command::new("...")` under `crates/`. Programs used only by
  test harnesses (`crates/flamewm-x11-canary`, `crates/*/tests`) are not listed.
- Package names: `apt-cache policy` on Ubuntu 26.04 (Debian-derived) for every Debian
  name below. MX Linux 23 is Debian 12 (bookworm); bookworm itself was not available
  locally, so bookworm names are not separately verified. Arch names are not verified
  (no pacman here).

## Classes

- **Depends**: a shipped binary links it (NEEDED), or a shipped session cannot start
  without it.
- **Recommends**: an optional feature that is installed by default on Debian. Light
  packages only.
- **Suggests**: a heavy or niche optional tool. Not installed by default. Arch has no
  Recommends, so Recommends and Suggests both become `optdepends`.

## Table

| Debian/Ubuntu package | Arch package | Class | Needed by | Without it |
| --- | --- | --- | --- | --- |
| libc6 | glibc | Depends | Every ELF binary (NEEDED libc.so.6) | Binaries do not start |
| libgcc-s1 | libgcc | Depends | Every ELF binary (NEEDED libgcc_s.so.1) | Binaries do not start |
| libx11-6 | libx11 | Depends | flamewm-apps, flamewm-lock, flamewm-render-x11 (NEEDED) | Binaries do not start |
| libxi6 | libxi | Depends | flamewm-apps, flamewm-lock, flamewm-render-x11 (NEEDED, XInput2) | Binaries do not start |
| libxkbcommon0 | libxkbcommon | Depends | flamewm-wayland (NEEDED) | Wayland binary does not start |
| libwayland-server0 | wayland | Depends | flamewm-wayland (NEEDED; wayland-server via smithay use_system_lib for EGL/dmabuf) | Wayland binary does not start |
| libdbus-1-3 | dbus | Depends | flamewm-apps, flamewm-session, flamewm-lock, flamewm-wayland (NEEDED); control bus | Binaries do not start |
| libpulse0 | libpulse | Depends | flamewm-audio-helper (NEEDED) | Audio helper does not start |
| libpam0g | pam | Depends | flamewm-lock loads libpam.so.0 | Lock screen cannot authenticate |
| libpam-runtime | pambase | Depends | packaging/pam.d/flamewm-lock includes common-auth and common-account | Lock screen cannot authenticate |
| libpam-modules | pam | Depends | pam_unix, pam_deny, pam_permit loaded by common-auth and common-account (the only modules the lock service reaches) | Lock screen cannot authenticate |
| libxft2 | libxft | Depends | flamewm-render-x11 text (Xft loads on first text draw) | Text falls back to core X11 fonts (degraded, not fatal) |
| libfontconfig1 | fontconfig | Depends | Xft font discovery; flamewm-lock and flamewm-render-x11 load libfontconfig | Same fallback as libxft2 |
| libgbm1 | mesa | Depends | flamewm-wayland (NEEDED); DRM backend buffers | Wayland binary does not start |
| libdrm2 | libdrm | Depends | flamewm-wayland DRM backend (dlopen libdrm.so.2; probe requires it for native) | DRM Wayland session fails its probe |
| libinput10 | libinput | Depends | flamewm-wayland (NEEDED); native input devices | Wayland binary does not start |
| libudev1 | systemd-libs | Depends | flamewm-wayland (NEEDED); device enumeration | Wayland binary does not start |
| libseat1 | seatd | Depends | flamewm-wayland drm build (NEEDED libseat.so.1; libseat.pc at build time); seatd backend in logind/seatd.rs when login1 does not answer | Wayland binary does not start |
| libegl1 | libglvnd | Depends | Wayland EGL renderer (probe requires it on both backends); flamewm-apps GPU blur (dlopen, CPU fallback) | Wayland session fails its probe; X11 uses CPU blur |
| libgles2 | libglvnd | Depends | Wayland GLES renderer (probe requires it on both backends); flamewm-apps GPU blur (dlopen, CPU fallback) | Wayland session fails its probe; X11 uses CPU blur |
| libegl-mesa0 | mesa | Depends | Mesa EGL vendor library that glvnd loads behind libegl1 (Wayland EGL renderer) | No Mesa EGL vendor; Wayland session fails its probe |
| libgl1-mesa-dri | mesa | Depends | Mesa DRI and Gallium drivers loaded by libgbm and EGL (Wayland DRM backend, GPU blur) | No hardware or software GL driver; Wayland DRM session fails its probe |
| python3 | python | Depends | `tools/flamewm_desktop_services.py`, installed as `usr/libexec/flamewm/flamewm-desktop-services` (autostart, polkit, notifications bridge) | Session starts without the services bridge (degraded) |
| pipewire-bin | pipewire | Depends | `pw-cli` run by flamewm-equalizer (`owner.rs`, `load-module libpipewire-module-filter-chain`) and the audio helper's equalizer path. pipewire-bin Depends on libpipewire-0.3-modules, which ships the filter-chain module (`apt-cache depends pipewire-bin`) | Equalizer graph cannot load; audio plays without the equalizer |
| greetd | greetd | Depends | FlameDM: `scripts/package` installs the `greetd.service.d/flamedm.conf` drop-in and the greetd config templates, which need the greetd unit they extend | FlameDM drop-ins and templates have no greetd to apply to |
| xwayland | xorg-xwayland | Depends | flamewm-wayland spawns Xwayland for X11 clients (probe requires it) | Wayland session fails its probe; X11 session unaffected |
| xclip | xclip | Depends | Helper Claude Code (and other X11 clients) run to read a pasted image/png from CLIPBOARD on X11/XWayland; FlameWM children get DISPLAY only, so this is the reader | Pasting a screenshot into Claude Code reports "Install xclip" and reads nothing |
| xkb-data | xkeyboard-config | Depends | XKB rules, symbols and models read by libxkbcommon keymap compile (Wayland DRM and nested keyboard) | No keymap: keyboard input is dead on the Wayland path |
| hicolor-icon-theme | hicolor-icon-theme | Depends | Fallback icon theme required by the icon loader when no theme supplies an icon | Icons render as missing glyphs |
| fonts-dejavu-core | ttf-dejavu | Recommends | Default sans UI font when no other font is installed (fontconfig fallback) | Only the bundled DejaVuSansMono is available; sans text may fall back to nothing |
| polkitd | polkit | Recommends | Authorization backend the FlameWM polkit agent registers with. Soft dependency: `policykit-1` is only a transitional name on older Ubuntu and is no longer published on 25.04+, so it is an alternative, never a hard Depends | Agent cannot register; privileged actions get no prompt (session still starts) |
| dbus-user-session | dbus | Recommends | Per-session `dbus-daemon --user` so the polkit agent and portals share the login session bus | No session bus; polkit agent and portals degrade |
| fonts-noto-core | - | Recommends | Noto Sans fallback for the UI when DejaVu is unavailable (Arch users install `noto-fonts`) | Font falls back to DejaVu |
| fonts-noto-color-emoji | - | Recommends | Colour emoji glyphs in chat and notifications (Arch users install `noto-fonts-emoji`) | Emoji render as missing glyphs |
| sddm | sddm | Recommends | Display manager option; lists the X11 and Wayland FlameWM sessions from `/usr/share/xsessions` and `/usr/share/wayland-sessions` | Session starts only through another display manager or `startx` |
| rtkit | rtkit | Recommends | Realtime scheduling request over rtkit D-Bus (`crates/flamewm-integrations-linux/src/realtime.rs`) | Realtime priority requests are refused; threads keep normal scheduling |
| fonts-liberation | ttf-liberation | Recommends | Liberation families named in the UI font fallback list (`crates/flamewm-skin/src/typography.rs`) | Falls back to the other installed families |
| dbus-daemon | dbus | Recommends | Owns `dbus-run-session`, which the Wayland session wrapper uses to start a private bus when none exists (Arch `dbus` ships it too) | Wrapper runs `dbus-launch` if present, else no bus: portals, notifications and D-Bus activation degrade |
| xdg-utils | xdg-utils | Depends | xdg-open and xdg-mime (Explorer `mime.rs` shells out to xdg-mime; portal file and URL opening) | Explorer MIME lookup and file/URL opening fail |
| shared-mime-info | shared-mime-info | Depends | MIME type database read by xdg-mime (Explorer `mime.rs`) | MIME types unknown; default-app lookup fails |
| breeze-icon-theme | breeze-icons | Recommends | Default icon theme Breeze (LGPL-3.0+); bundled glyphs cover shell only | App icons fall back to hicolor |
| adwaita-icon-theme | adwaita-icon-theme | Recommends | Fallback icon theme after Breeze (LGPL-3.0 or CC-BY-SA) | App icons fall back to hicolor |
| papirus-icon-theme | papirus-icon-theme | Recommends | Optional Papirus icons (GPL-3.0, selectable, not bundled) | Papirus unavailable; choose another theme |
| libxcursor1 | libxcursor | Recommends | Cursor theme loading (dlopen, `.ok()` in native/cursor.rs) | Cursor theme loading disabled |
| libxext6 | libxext | Recommends | XShape window masks (dlopen; rectangle fallback) | Rectangle masks instead of shaped windows |
| libxrender1 | libxrender | Recommends | Render extension (dlopen; core fallback) | Core rendering path |
| libxcomposite1 | libxcomposite | Recommends | Live backdrop for glass blur (optional `Option`) | No live backdrop |
| libxdamage1 | libxdamage | Recommends | Live backdrop damage tracking (with libxcomposite) | No live backdrop |
| libx11-xcb1 | libx11 | Recommends | Nested X11 host backend (flamewm-wayland dlopen) | Nested X11 backend unavailable |
| libwayland-client0 | wayland | Recommends | Nested Wayland host backend (flamewm-wayland dlopen) | Nested Wayland backend unavailable |
| libwayland-egl1 | wayland | Recommends | Nested Wayland host backend EGL window | Nested Wayland backend unavailable |
| libnotify-bin | libnotify | Recommends | notify-send (Explorer notifications) | Notifications silently skipped |
| dunst | dunst | Recommends | Notification daemon; bundled packaging/notifications/dunstrc | No notification popups (another daemon can be used) |
| fontconfig | - | Recommends | fc-list font enumeration (covered on Arch by libfontconfig1 to fontconfig) | Font enumeration unavailable |
| elogind | elogind | Recommends | logind seat for the Wayland DRM session on non-systemd systems (sysvinit, runit); same D-Bus API as systemd-logind. Alternative: systemd | DRM Wayland session cannot take the seat; power actions fail |
| libpam-elogind | elogind | Recommends | PAM session module that registers the login session with elogind (alternative: libpam-systemd) | Sessions are not registered with logind; DRM seat may be denied |
| xinit | xorg-xinit | Recommends | `startx` and `xinit` launch of the X11 session on systems without a display manager | Session starts only through a display manager |
| xserver-xorg-core | xorg-server | Recommends | X server for the X11 session when no display manager supplies one (alternative: xserver-xorg) | Nothing to start the X11 session on a bare system |
| xdg-desktop-portal | xdg-desktop-portal | Recommends | Portal frontend for packaging/xdg-desktop-portal/flamewm-portals.conf | No portal dialogs |
| xdg-desktop-portal-gtk | xdg-desktop-portal-gtk | Recommends | Default portal backend (`default=gtk`) | No GTK portal backend |
| x11-xserver-utils | xorg-xrandr | Suggests | xrandr layout query and restore at login (flamewm-x11-desktop, flamewm-wm) | Display layout not restored |
| x11-utils | xorg-xprop | Recommends | xprop readiness gate for deferred autostart (tools/flamewm_desktop_services.py) | Autostart gate degrades |
| xterm | xterm | Suggests | Terminal for the safe-mode recovery shell (alternative: x-terminal-emulator) | Recovery shell falls back to another terminal |
| dex | dex | Recommends | `dex --autostart` for XDG autostart entries | XDG autostart entries do not run |
| ffmpeg | ffmpeg | Suggests | Screen recording (flamewm-screenshot, flamewm-explorer) | Recording disabled |
| imagemagick | imagemagick | Suggests | `convert` and `import` (Convert wheel, screenshot tools) | Convert wheel disabled |
| ark | ark | Suggests | Archive extraction from Explorer | Extraction disabled |
| zip | zip | Suggests | Archive creation (flamewm-desktop-core conversion) | Zip creation disabled |
| curl | curl | Suggests | Weather data fetch (flamewm-shell weather_provider) | Weather widget has no data |
| kwallet6 | kwallet6 | Suggests | KWallet 6 daemon and `org.freedesktop.secrets` for browsers, Telegram, git, NetworkManager (see docs/KWALLET.md) | Secret Service unavailable; existing wallet untouched |
| libpam-kwallet5 | kwallet-pam | Suggests | PAM handoff to unlock the existing KWallet at login (`pam_kwallet_init`) | Wallet needs manual unlock |
| python3-venv | python | Suggests | Assistant voice setup: private venv for the speech runtimes (`python3 -m venv`) | Voice setup stops with the install hint; the rest of the assistant works |
| udisks2 | udisks2 | Suggests | udisksctl mount of removable drives (Explorer) | Mount disabled |
| policykit-1-gnome | polkit-gnome | Suggests | Polkit authentication agent fallback | Privileged actions have no prompt agent |
| polkit-kde-agent-1 | polkit-kde-agent | Suggests | Preferred polkit authentication agent | Privileged actions have no prompt agent |
| xdg-desktop-portal-kde | xdg-desktop-portal-kde | Suggests | Preferred AppChooser and FileChooser backend | GTK backend is used |
| libxkbcommon-x11-0 | libxkbcommon-x11 | Suggests | Nested X11 keyboard support in flamewm-wayland (dlopen) | Nested X11 backend keyboard fails |
| fonts-ibm-plex | ttf-ibm-plex | Suggests | Default interface font | Falls back to Noto Sans or DejaVu Sans |

## apt-intel verification (2026-12-07)

`apt-intel_compare_packages` against signed archive indexes (amd64, fetched
2026-12-07T17:10:49Z, `trust=signed-apt-index`, `status=verified`) reports:
`policykit-1` is `present` on Ubuntu 24.04 noble and `source_only` on 26.04
resolute, 26.10 stonking and Debian 13 trixie; `polkitd` is `present` on all
four. This is why the deb Recommends `polkitd | policykit-1` instead of
depending on the transitional binary. The repeatable native-APT matrix
(`scripts/check-package-matrix`) independently passed on Ubuntu
22.04/24.04/24.10/25.04/25.10/26.04/26.10 and Debian 12/13.

## Deliberately not declared

- **Display manager**: the package does not depend on one. `xinit` and
  `xserver-xorg-core` are Recommends (not Depends) so `startx` and bare-system X11
  sessions work; a display manager that brings its own X server still works.
- **Xvfb (xvfb)**: used only by `crates/*/tests`. Not runtime.
- **tesseract (tesseract-ocr)**: used only by `crates/flamewm-x11-canary` (test harness). Not runtime.
  (`pw-cli` from pipewire-bin is runtime for the equalizer; see the table.)
- **libseat**: linked (NEEDED) by the `drm` build, so it is listed in the table. Seat access tries systemd-logind over D-Bus first, and uses seatd through libseat only when login1 does not answer. The session chain runs the drm stage on that path when a seatd socket exists (`SEATD_SOCK`, default `/run/seatd.sock`).
- **kwallet-pam and KWallet packages**: a display-manager PAM concern, not a FlameWM binary
  requirement.
- **Essential or base utilities**: bash, coreutils, util-linux (lsblk, setsid, renice),
  procps (pgrep), tar, xz-utils, sh, env, sleep, kill. Present on every base install.
- **dbus-bin**: provides dbus-update-activation-environment (verified with `dpkg -S`). Used by the
  session wrapper, which degrades portal environment integration without it. Not declared.
- **dbus-run-session**: owned by dbus-daemon (verified with `dpkg -S` on Ubuntu 26.10; declared
  as a Recommends row above). **dbus-launch**: owned by dbus-x11, not declared; the wrapper
  uses it only when present.
- **Desktop applications launched by the user** (dolphin, konsole, flamewm-finder): chosen
  by the user, not dependencies.
- **Hermes model proxy (optional runtime)**: when a Hermes OpenAI-compatible proxy already runs on
  loopback (`127.0.0.1:8645`), `flamewm-assistant` lists its models as a second provider. Hermes is
  not packaged or declared, and FlameWM never installs or starts it. The FlameWM packages work
  without it.
- **Assistant speech models (optional, on-demand)**: Phonon-2 (STT, CC-BY-4.0, ungated, 163 MB, one
  file) and Phonon 31m (TTS, Apache-2.0, ungated, 65 MB across four files at one commit). Pinned in
  `speech.rs`; downloaded only after opt-in and never bundled. Runtimes (`fermion-research`, `ptts`,
  pip-installed) are not declared or packaged. Optional tools used at runtime: `curl` (download),
  `tar` with zstd and `zstd` (unpacking the Phonon-2 archive). Details and gaps are in
  `docs/INSTALL.md` under "Assistant speech (optional)".

## Session registration

- `/usr/share/xsessions/flamewm.desktop`: `Exec=/usr/libexec/flamewm/flamewm-session-wrapper`,
  `TryExec=/usr/bin/flamewm-session`. X11 session; the display manager supplies the X server.
- `/usr/share/wayland-sessions/flamewm-wayland.desktop`: `Exec=/usr/libexec/flamewm/flamewm-wayland-session --backend=drm`,
  `TryExec=/usr/bin/flamewm-wayland`. Needs Xwayland, EGL and GLES, and systemd-logind.

Both entries point at files that `scripts/package` installs. No dependency is needed
to register them, beyond the display manager that lists wayland-sessions and xsessions.

## Linked libraries

Before-set: `readelf -d` NEEDED on the existing `target-rel/release` binaries, which predate the libXi change (sizes in bytes).

| Binary | Size | NEEDED before |
| --- | --- | --- |
| flamewm | 4966160 | libX11, libdbus-1, libgcc_s, libm, libc |
| flamewm-desktop | 9398784 | libX11, libXi, libdbus-1, libgcc_s, libm, libc |
| flamewm-apps | 28709288 | libX11, libXi, libdbus-1, libgcc_s, libm, libc |
| flamewm-settings | 12309704 | libX11, libXi, libdbus-1, libgcc_s, libm, libc |
| flamewm-explorer | 4658448 | libdbus-1, libX11, libXi, libgcc_s, libm, libc |
| flamewm-finder | 2970704 | libX11, libXi, libdbus-1, libgcc_s, libm, libc |
| flamewm-lock | 3613864 | libX11, libdbus-1, libXi, libgcc_s, libm, libc |
| flamewm-session | 871800 | libdbus-1, libgcc_s, libc |
| flamewm-audio-helper | 443288 | libpulse, libgcc_s, libc |
| flamewm-render-x11 | 2372640 | libX11, libXi, libgcc_s, libm, libc |
| flamefetch | 1819416 | libgcc_s, libm, libc |

After-set: not rebuilt. The libXi removal is verified only by `cargo test -p flamewm-render-x11 --lib raw_press` (5 passed). Expected effect is removal of libXi from the render-x11 dependents; confirm with a release build and `readelf -d`.

### Ranking (install risk on Debian/Ubuntu/MX desktop x ease of replacement)

| Rank | Library / executable | Where | Risk | Ease | Decision |
| --- | --- | --- | --- | --- | --- |
| 1 | libXi | render-x11 XInput2 | low | easy | dlopen'd (commit 82528fb2) |
| 2 | libpulse | audio-helper only | low | n/a | already isolated from the WM |
| 3 | libdbus-1 | control bus via `dbus` 0.9.12 in about a dozen crates | very low | high | kept: core IPC transport |
| 4 | libX11 | Xlib FFI boundary for all GUI binaries | none on X desktops | high | kept |
| 5 | libc, libm, libgcc_s | all | none | n/a | kept |

External executables (`Command::new`) are runtime tools (xrandr, xdg-open, systemctl, loginctl, udisksctl, fc-list, ffmpeg, xz) and are not replaced.

### libXi change

`XIQueryVersion` and `XISelectEvents` are resolved with `DynamicLibrary` on first use and the library stays mapped for process lifetime. If libXi is absent, `FLAMEWM_XI unavailable` is logged once and raw-press dismissal is disabled. FocusOut and Escape still dismiss popups.

### Intentionally kept NEEDED libraries

libX11, libdbus-1, libc, libm and libgcc_s stay linked. Each is either the X11 session boundary, the core IPC transport, or part of the base C runtime, and replacing any of them is a multi-crate rewrite with no install-risk gain on the target desktops.
