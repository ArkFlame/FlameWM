# Dependency audit (incident: Wayland startup recovery, goal sections 9, 14, Agent 5)

Scope: every dependency that reaches a desktop start, a graphics init, a session recovery,
a display-server path, the test suite or the package. Sources read: `packaging/debian/control.in`,
`packaging/arch/PKGBUILD`, `install.sh`, `scripts/install-deps-ubuntu.sh`,
`scripts/install-deps-arch.sh`, `Cargo.toml`, `crates/flamewm-wm-wayland/Cargo.toml`,
`crates/flamewm-wm-wayland/src/probe.rs`, `scripts/flamewm-wayland-session`,
`scripts/flamewm-session-wrapper`, `docs/DEPENDENCIES.md` (the table of record), the built
0.1.9 `.deb`, and the 0.1.9 stage tree (`.target/stage/flamewm-0.1.9`).

Result in one line: no Depends entry is removable with proof, no X server, Xvfb, VNC or KDE
library is required by a Wayland-only login, and one test/packaging conflict (xvfb) needs a
decision by the lead. No packaging file was changed in this pass (see "Edits made").

## Method and evidence

| Check | Command or source | Result |
|---|---|---|
| Linked libraries of every shipped ELF | `ldd` and `readelf -d` on `.target/stage/flamewm-0.1.9/usr/bin/*` and `usr/libexec/flamewm/*` | `flamewm-wayland` NEEDED: libdbus-1, libgbm, libudev, libinput, libxkbcommon, libdrm, libsystemd (no libX11, no Xorg, no KDE). X11 binaries NEEDED: libX11, libxcb, libdbus-1, libsystemd. `flamewm-audio-helper`: libpulse, libX11-xcb. |
| dlopen'd sonames | `strings -a` and `rg` over `crates/` | libEGL.so.1, libGLESv2.so.2, libwayland-server.so.0 (via `use_system_lib`), libfontconfig.so.1, libXft.so.2, libXi.so.6, libXrender, libXext, libXcomposite, libXdamage, libXcursor, libpam.so.0, libseat.so.1 (never required, see probe.rs:90) |
| Owner of every linked library | Clean `ubuntu:22.04` container, `apt-get install --no-install-recommends` of the 0.1.9 `.deb`, `ldd` then `dpkg -S` | Every linked library is owned by a package in Depends or by a transitive dependency of one. `libsystemd0` comes in through `libdbus-1-3`. Nothing is linked that the package does not pull in. |
| cargo tree, wayland binary | `cargo tree --offline --frozen -p flamewm-wm-wayland --features drm -e normal` (423 lines, scratchpad) | Native `-sys` crates: gbm-sys, drm-sys, input-sys, libudev-sys, libdbus-sys, wayland-sys. No x11 `-sys` crate. `x11-dl` and `xkbcommon-dl` present (dlopen). |
| cargo tree, WM binary | `cargo tree --offline --frozen -p flamewm-wm` (211 lines) and `-p flamewm-wm-x11` (193 lines) | X11 path uses pure-Rust `x11rb`. libX11 is linked by `flamewm-render-x11` through `#[link(name = "X11")]` (overlay.rs:62, xlib.rs:532), not by a `-sys` crate. No libseat anywhere. |
| Wayland session launches | `scripts/flamewm-wayland-session` | Compositor (`flamewm-wayland`) under `dbus-run-session` or `dbus-launch` (lines 733-744), then Xwayland (spawned by the compositor), then `flamewm-desktop-services`, then autostart `flamewm-desktop:flamewm-shell` (line 786). Recovery: `flamewm-session-recovery` (line 389). No Xorg, no Xvfb, no KDE binary. |
| Xvfb in the Wayland path | `rg -n Xvfb scripts/flamewm-wayland-session` | Only a comment at line 435: "Native X11 and Xvfb are NOT part of it". |
| Xvfb in the X11 path | `scripts/flamewm-session-wrapper:172-175, 207-208` | Xvfb `:99` is started only with `FLAMEWM_SAFE_ALLOW_XVFB=1` (opt-in safe mode). |
| TigerVNC / VNC / Xvnc | `rg -i 'tigervnc|\bvnc|xvnc'` over the whole repo, excluding build output, then over `.target*`, `.vendor`, `project_sources` | See the TigerVNC section below. |
| Package install dry-run | `sh scripts/tests/install-dry-run.sh` | exit 0, `OK install.sh dry-run checks`. |
| Clean container, minimal Depends | `docker run ubuntu:22.04` and `ubuntu:24.04` with the 0.1.9 `.deb` and `--no-install-recommends` | `install_exit=0` on both. Wayland `Exec=/usr/libexec/flamewm/flamewm-wayland-session --backend=drm` target exists and is executable on both. `flamewm-doctor`: 29 OK, 6 WARN, 2 FAIL, exit 1 on both (see the Recommends section). |
| Clean container, default apt install | `docker run ubuntu:22.04`, `apt-get install /pkg/flamewm.deb` (Recommends on) | apt exit 0; `flamewm-doctor` 33 OK, 4 WARN, 0 FAIL, `doctor_exit=0`. The 4 WARNs are environment (no `XDG_RUNTIME_DIR`, no session bus, no `/dev/input`, no `/dev/dri`). |
| `install.sh` route, deb installs | `install.sh:116-119` (`install_deb_deps`): `dpkg-deb -f ... Depends`, then `apt-get install` of that list | Installs Depends only, so Recommends (`fontconfig`, `hicolor` via adwaita) are skipped. Same result as the minimal container run: 2 FAIL on the doctor. This is the route that differs from a plain `apt install ./flamewm.deb`. |

Not run: `tools/test_flamewm_package_dependencies.py` (the repository's dependency-consistency test).
It is Python, and this pass was run under a no-Python rule. Its assertions were read and its
result is inferred from the source, see "Test conflict".

## Dependency table

Classification: R = required for the feature it serves (no degradation path), O = optional
(a clean degradation path is verified in code), D = development or build only, T = test only,
U = unused. "Wayland-only" means a login through the FlameWM Wayland entry with no X session.

### Debian Depends (26 entries, `packaging/debian/control.in`)

| Package | Consumer (evidence) | Wayland-only | Class |
|---|---|---|---|
| libc6 (>= 2.35), libgcc-s1 | every ELF | yes | R |
| libx11-6 | `flamewm-render-x11`, every X11 client; the Wayland shell and desktop are X11 clients under Xwayland | yes (X11 clients) | R |
| libxi6 | dlopen `libXi.so.6` (1 site, crates) | yes if loaded | R for the X11 input path; not a link-time need |
| libxkbcommon0 | `flamewm-wayland` NEEDED | yes | R |
| libdbus-1-3 | every ELF with D-Bus (NEEDED) | yes | R |
| libpulse0 | `flamewm-audio-helper` NEEDED | audio helper only | O (feature), kept in Depends |
| libpam0g, libpam-runtime, libpam-modules | `flamewm-lock` dlopen `libpam.so.0`; `/etc/pam.d/flamewm-lock` (doctor: OK) | yes | R for lock screen |
| libxft2 | dlopen `libXft.so.2`; X11 clients | yes (X11 clients) | R |
| libfontconfig1 | dlopen `libfontconfig.so.1` | yes | R |
| libgbm1, libdrm2, libinput10, libudev1 | `flamewm-wayland` NEEDED (the binary will not load without them, even nested) | yes | R (native DRM backend) |
| libegl1, libgles2, libegl-mesa0, libgl1-mesa-dri | dlopen `libEGL.so.1` and `libGLESv2.so.2`; Mesa DRI | yes | R (renderer) |
| libwayland-server0 | `use_system_lib` (`crates/flamewm-wm-wayland/Cargo.toml:67-70`); `libwayland-server.so.0` string in the binary | yes | R for EGL and dmabuf clients (absence not tested) |
| python3 | `crates/flamewm-assistant/src/voice_setup.rs` (opt-in speech setup, runtime only); `scripts/package` (build) | yes, not needed unless voice is enabled | O at runtime. Kept: the repo test requires it (see below). |
| xwayland | Compositor starts Xwayland. `scripts/flamewm-wayland-session:1016-1043`: without it the launcher stops the session with `exit 3`, `xwayland_unavailable`, "the shell and desktop cannot start (would be a black screen)" | yes | R. Not downgradable (see below). |
| xdg-utils | `xdg-open` in `crates/flamewm-applications/src/opener.rs` and others | yes | R for "open link or file" |
| shared-mime-info | MIME database for Explorer and file types | yes | R (data) |
| xkb-data | XKB keymaps for X11 and xkbcommon | yes | R (data) |

### Debian Recommends (24 entries)

| Package | Consumer | Class |
|---|---|---|
| dbus-daemon | Provides `dbus-run-session`. Without it and without `dbus-x11`, the launcher continues with no bus and records `degraded:dbus-activation,settings-services` (`flamewm-wayland-session:748`). | O, clean degradation verified in code |
| elogind \| systemd, libpam-elogind \| libpam-systemd | logind seat for the native DRM session (`crates/flamewm-wm-wayland/src/logind.rs`) | O on systemd systems; needed for the DRM session |
| xinit, xserver-xorg-core \| xserver-xorg | `startx` and bare-system X11 only (`scripts/flamewm-startx`); not used by a Wayland-only login | O. apt installs them by default. See "Xorg by default". |
| fontconfig | `fc-list` and `fc-match` (`crates/flamewm-settings/src/installed_fonts.rs:132`, `crates/flamewm-render-core/src/glyphs.rs:229`); both fall back to a directory scan when missing | O at runtime. Doctor reports FAIL. See "Doctor severity". |
| adwaita-icon-theme, breeze-icon-theme, papirus-icon-theme, fonts-dejavu-core, hicolor (via adwaita) | icon and font themes | O |
| policykit-1, xdg-desktop-portal, xdg-desktop-portal-gtk, dunst, libnotify-bin, x11-utils | agent, portals, notifications, diagnostics | O |
| libxcursor1, libxext6, libxrender1, libxcomposite1, libxdamage1, libx11-xcb1 | dlopen libraries with fallbacks (Arch optdepends say "fallback without it") | O |
| libwayland-client0, libwayland-egl1 | nested Wayland host backend | O |

### Debian Suggests (17 entries)

| Package | Consumer | Class |
|---|---|---|
| xvfb | `scripts/flamewm-session-wrapper:172-175,207-208`, opt-in `FLAMEWM_SAFE_ALLOW_XVFB=1` only | O (opt-in). Conflicts with the repo test, see below. |
| xterm \| x-terminal-emulator | safe-mode shell | O |
| x11-xserver-utils | `xrandr` for X11 layout | O |
| python3-venv | voice setup venv route | O |
| dex, ffmpeg, imagemagick, ark, zip, curl, udisks2, policykit-1-gnome, polkit-kde-agent-1, xdg-desktop-portal-kde, libxkbcommon-x11-0, fonts-ibm-plex, kwallet6, libpam-kwallet5 | feature helpers | O |

### Arch PKGBUILD

`depends` (23 entries) covers all Debian Depends. It adds `fontconfig` and `xorg-xwayland` (Debian
Recommends for fontconfig, Depends for xwayland). `optdepends` covers every Debian Recommends and
Suggests entry, and each optdepend has a reason string (the repo test checks this). `makedepends`:
cargo, git, pkgconf. `options=('!lto')` is a build workaround for zstd-sys, not a dependency.

### Build, test and developer installs (D or T)

| File | Packages | Class |
|---|---|---|
| `install.sh` `APT_DEPS`, `DNF_DEPS`, `ARCH_DEPS` | build-essential, pkg-config, python3, libx11-dev, libxi-dev, libxft-dev, libdbus-1-dev, libpam0g-dev, libpulse-dev, libinput-dev, libdrm-dev, libgbm-dev, libudev-dev, libegl-dev, libgles-dev, libxkbcommon-dev, libwayland-dev, xwayland (and dnf/pacman equivalents) | D. `xwayland` in these lists is for the build-from-source path. |
| `scripts/install-deps-ubuntu.sh` | xserver-xephyr, xvfb, x11-utils, x11-apps, xterm, dbus-bin, unzip, imagemagick, inkscape | T and D (headless test servers and screenshot tools) |
| `scripts/install-deps-arch.sh` | xorg-server-xephyr, xorg-server-xvfb, xorg-xdpyinfo, xorg-xwininfo, xorg-xwd, xorg-xclock, xterm, unzip, imagemagick, inkscape | T and D |

## TigerVNC: verdict

Verdict: unused. Not in any runtime, build, package, install or test dependency.

- `packaging/debian/control.in`, `packaging/arch/PKGBUILD`, `install.sh`, both
  `scripts/install-deps-*.sh`, `Cargo.toml`, `Cargo.lock`, `crates/`, `scripts/`, `tools/`
  (except one count, below): zero matches for `tigervnc`, `Xvnc` or `vncserver`.
- The 0.1.9 `.deb`, the stage tree and the built binaries contain no VNC library or program.
- `docs/SESSION-RECOVERY.md:37` already states "TigerVNC is not referenced anywhere (nothing to remove)".
- Remaining mentions, all documentation or a reference tree:
  - `docs/FLAMEWM-INCIDENT-REPORT.md:154,283-298` and `docs/WAYLAND STARTUP RECOVERY AND FAILURE.txt:517,884,896`: the incident itself (the reporter's question).
  - `docs/FLAMEWM-CLAUDE-GOAL.md:16`, `docs/BACKLOG.md:67`, `docs/TERRA_RESULTS.md:417`: notes.
  - `tools/flamewm_settings_acceptance.py:4261,4295`: a display-probe name list (`Xvnc`, `Xdummy`); reported as "not installed on this host: unprobed". It is a probe for X outputs, not a dependency.
  - `.vendor/lightdm-main/**` (src/x-server-xvnc.c, tests/scripts/vnc-*.conf): read-only reference from the LightDM project. It is not built or shipped.
- The Wayland session does not use VNC, Xvnc or Xvfb. The recovery design already excludes them (goal section 7 and `flamewm-wayland-session:435`).

Consequence: there is nothing to remove for TigerVNC, and nothing to add. The reporter's concern is
answered: no feature depends on it.

## Xvfb and Xorg for a Wayland-only login

| Component | Needed by a Wayland-only login? | Evidence |
|---|---|---|
| Xorg server (xserver-xorg-core) | No | The Wayland launcher never starts an X server. It is a Recommends of the package, so apt installs it by default on Debian and Ubuntu. |
| Xvfb | No | Opt-in safe mode only (`FLAMEWM_SAFE_ALLOW_XVFB=1`). |
| XWayland (xwayland) | Yes | Started by the compositor. The shell and desktop are X11 clients. The launcher fails the session without it (`flamewm-wayland-session:1016-1043`). |
| KDE, Plasma, KWin, Qt, KF libs | No | No ELF in the package links a Qt or KF library (ldd). KDE packages appear only in Suggests. |
| libseat / seatd | No | `probe.rs:90-91` says "not required: logind session". |

### XWayland: keep in Depends

The question was whether `xwayland` can move to Recommends. It cannot, with evidence:

1. The compositor degrades cleanly on its own (`crates/flamewm-wm-wayland/src/main.rs:472`: "continuing without X11 clients").
2. The session launcher does not degrade: it stops the session with `exit 3`, reason
   `xwayland_unavailable`, and writes "the shell and desktop cannot start (would be a black
   screen)" (`scripts/flamewm-wayland-session:1030-1043`).
3. The existing repo test `test_wayland_and_session_requirements_are_depends` asserts `xwayland`
   and `python3` are in Depends (`tools/test_flamewm_package_dependencies.py:76-81`).

Moving xwayland to Recommends would make the install succeed and the session fail. Keep it in Depends.

### Xorg by default (Recommends)

`xserver-xorg-core | xserver-xorg` and `xinit` are Recommends, so a default apt install of the
package pulls an X server even on a Wayland-only machine. This is a conscious choice in the
repo test (`tools/test_flamewm_package_dependencies.py:85`: "xinit and xserver-xorg-core/xserver-xorg
are Recommends by design (startx, bare-system X11)"). Changing it to Suggests would stop bare
`startx` installs from pulling an X server. That is a behaviour change for X11 users and needs
`docs/DEPENDENCIES.md` and the test updated together. Not changed here.

## Install-time verification (this pass)

| Check | Real result |
|---|---|
| `scripts/tests/install-dry-run.sh` | exit 0, `OK install.sh dry-run checks` |
| Clean `ubuntu:22.04`, `--no-install-recommends`, 0.1.9 `.deb` | apt exit 0; `flamewm-doctor` 29 OK, 6 WARN, 2 FAIL, `doctor_exit=1`. The FAILs: `fc-list is missing (fontconfig)`, `hicolor base icon theme is missing`. All binaries' shared libraries resolve (OK). Wayland `.desktop` Exec target present and executable. |
| Clean `ubuntu:24.04`, `--no-install-recommends` | apt exit 0; same doctor result: 29 OK, 6 WARN, 2 FAIL, `doctor_exit=1`. Same two FAILs. |
| `flamewm-session-recovery` in the package | `/usr/libexec/flamewm/flamewm-session-recovery`, mode 0755, 5796 bytes, present in both installs. |
| `flamewm-wayland-session` and Exec path | `/usr/libexec/flamewm/flamewm-wayland-session --backend=drm` (`/usr/share/wayland-sessions/flamewm-wayland.desktop`), exists and is executable in both installs. TryExec `/usr/bin/flamewm-wayland` is also present. |

Doctor severity: the two FAILs are the doctor's own classification, and they clear on a default
apt install (33 OK, 0 FAIL). Runtime code treats `fc-list` as optional (it scans font directories
when it is missing), and the hicolor theme is only needed for app icon lookup. So the doctor is
stricter than the runtime. Whether a FAIL line blocks a session start was not tested; the doctor's
footer says "Fix the FAIL lines first; the WARN lines degrade the session but do not stop it", which
implies FAIL lines do matter.

## Dependency delta

### Applied in this pass

None. No edit met the bar of "proven safe, consistent with the repo tests and docs", and the
allowed edit scope (`packaging/**`, `install.sh`) cannot update the table of record
(`docs/DEPENDENCIES.md`) that the repo test checks against `control.in`.

### Proposed for the lead (each needs a coupled edit outside this scope)

The two doctor FAILs (`fc-list`, hicolor) appear only when Recommends are skipped. A plain
`apt install ./flamewm.deb` has them installed, but `install.sh` does not. So the install.sh route
is the one that needs a decision. Options, in order of preference:

1. Make install.sh install the same set as `apt install ./flamewm.deb`: Depends plus Recommends
   (`install.sh:116-119`). Effect: install.sh matches the documented apt route, the doctor reports
   0 FAIL, and X server packages (xserver-xorg-core, xinit) come in as they already do on apt. This
   is a footprint decision: it is the apt default, but it is not what install.sh does today. Not
   applied here because it changes what install.sh installs.
2. Move `fontconfig` into Debian Depends (Arch `depends` already lists it) and `hicolor-icon-theme`
   into Debian and Arch Depends. Effect: both FAILs go away on every route. Requires `docs/DEPENDENCIES.md`
   rows and the PKGBUILD change, and the repo test then checks them.
3. Downgrade the doctor's `fc-list` and hicolor checks from FAIL to WARN. The runtime already
   falls back for `fc-list` (`installed_fonts.rs:5`), so this matches behaviour. Lives in
   `scripts/flamewm-doctor` (not in this scope).

xvfb (Suggests) against the repo test: see the next section.

## Test conflict (static reading, not executed)

`tools/test_flamewm_package_dependencies.py:83-89` asserts that none of
`xvfb, pipewire-bin, tesseract-ocr, kwallet-pam, libseat1, ttf-ibm-plex` appear in any control
field. `packaging/debian/control.in:Suggests` contains `xvfb`. `docs/SESSION-RECOVERY.md:37` says xvfb was added to
Suggests in the 0.1.9 recovery work. So the test as written would fail on the current tree. It was not
executed here because of the no-Python rule; the lead should run
`python3 -I -m unittest discover -s tools -p 'test_flamewm_package_dependencies.py' -q` once.

## Open items

- `install.sh` deb route on Ubuntu (Depends only) leaves two doctor FAILs. Decision needed (see the
  proposed options above). Not reproduced end to end: `install.sh` downloads the release `.deb`
  from GitHub, so the route was checked by reading `install.sh:116-119` and by the minimal-container install.
- Physical hardware: a real Wayland-only login on the affected PC is not covered by any container
  check. Containers have no DRM node, no logind seat and no input devices.
- `libwayland-server0` removal behaviour is not tested. Keep it.
- `xwayland` must be tested under a real KWin Wayland session as stated in goal section 10.
