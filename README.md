<img width="2172" height="724" alt="image" src="https://github.com/user-attachments/assets/026cd639-61b3-4eff-9f07-b886ba6366c0" />
<div align="center">

  # FlameWM

**A window manager and desktop shell for Linux, written in Rust, with its UI in HTML and CSS compiled to native code.**

Two sessions are available: X11 and Wayland.

[![License: LGPL-2.0-only](https://img.shields.io/badge/license-LGPL--2.0--only-blue)](LICENSE)
![Rust](https://img.shields.io/badge/Rust-workspace-b7410e)
![X11](https://img.shields.io/badge/session-X11-4b8bbe)
![Wayland](https://img.shields.io/badge/session-Wayland-f5a623)

<sub>✨ **Featured on** &nbsp;
[![OSTechNix](https://img.shields.io/badge/OSTechNix-FlameWM%20review-e44d26?style=flat-square&logo=linux&logoColor=white)](https://ostechnix.com/flamewm-rust-linux-desktop-environment/)
[![LinuxLinks](https://img.shields.io/badge/LinuxLinks-FlameWM%20spotlight-2c7be5?style=flat-square&logo=linux&logoColor=white)](https://www.linuxlinks.com/flamewm-lightweight-window-manager-desktop-shell/)
</sub>

<a href="https://discord.gg/EJpg3degr"><img src="https://img.shields.io/badge/Join%20the%20FlameWM%20Discord-5865F2?style=for-the-badge&logo=discord&logoColor=white" alt="Join the FlameWM Discord"></a>

[Screenshots](#screenshots) · [Features](#features) · [Release](#release) · [Install](#install) · [Build](#build-from-source) · [Architecture](docs/ARCHITECTURE.md) · [Contributing](#contributing)

<img src="assets/screenshots/overview.webp" alt="FlameWM desktop with a Terminal running flamefetch, an Explorer window, desktop widgets (clock, CPU, memory, media) and the taskbar" width="100%">

</div>

---

## Why FlameWM

- The shell uses HTML and CSS compiled at build time; it does not embed a browser.
- The window manager, shell, settings, lock screen and apps are separate crates. See [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).
- Open work is tracked in [`docs/TODO.md`](docs/TODO.md).

## Screenshots

| Explorer and Terminal | Start menu |
| --- | --- |
| ![Explorer and Terminal over a blurred wallpaper, with the Dock enabled at the bottom](assets/screenshots/desktop.webp) | ![Start menu over translucent windows](assets/screenshots/start-menu.webp) |

The screenshots come from an isolated FlameWM session on a private Xvfb display, with the default wallpaper, sample files and a neutral profile.

## Features

- X11 window management, workspaces, desktop icons, wallpapers and panels.
- Settings, widgets, notifications, screenshots, audio controls and built-in apps.
- Optional features include ARK AI and weather.
- Automatic weather location (opt-in) asks ipwho.is, then ipinfo.io, then IP2Location.io. FlameWM uses IP2Location.io [IP geolocation](https://www.ip2location.io) web service.
- Wayland runs native Wayland and XWayland clients, with DRM/KMS and nested backends. See [`docs/WAYLAND_PLAN.md`](docs/WAYLAND_PLAN.md).
- Some display features and the Dock are incomplete; see [`docs/WINDOW_MANAGEMENT.md`](docs/WINDOW_MANAGEMENT.md) and [`docs/DOCK_DESIGN.md`](docs/DOCK_DESIGN.md).

Full comparison with another desktop is in [`docs/competitors/`](docs/competitors/README.md).

## Window management, workspaces and multiple displays

See [`docs/WINDOW_MANAGEMENT.md`](docs/WINDOW_MANAGEMENT.md) for window behavior, workspaces and display support.

## Release

Release history is in [`CHANGELOG.md`](CHANGELOG.md). The current version is printed by `./scripts/version`.

Choose X11 or Wayland from your display manager. Wayland runs native Wayland and XWayland clients; the shell, desktop and settings run through XWayland. Install from a working X11 session first. If Wayland fails, choose **FlameWM** at the login screen; its wrapper does not fall back to X11.

To diagnose Wayland:

```bash
flamewm-wayland --capabilities                  # build facts only
flamewm-wayland --probe                         # read-only report
tail -n 200 ~/.cache/flamewm/wayland-session.log
```

## ARK AI

The ARK AI assistant is an optional chat window. It is off by default.

1. Open **Settings > ARK AI** and enable it. Super+C and Ctrl+Alt+C are grabbed only while it is enabled.
2. Press Super+C or Ctrl+Alt+C. The assistant uses the shared public ARK AI key by default. Set your own key (starts with `ark_`) in Settings > ARK AI.
3. Optional: a Hermes model proxy on `127.0.0.1:8645` is detected automatically and listed as its own group in the model menu. FlameWM does not install or start it.

Voice is optional. The assistant window can run a one-click setup that creates a private Python virtual environment and downloads the speech models. See [`docs/INSTALL.md`](docs/INSTALL.md#assistant-speech-optional) and [the proxy provider](docs/ASSISTANT.md).

## Keyboard shortcuts

Defaults come from `crates/flamewm-platform/src/shortcuts.rs`. All bindings can be changed in Settings.

| Action | Default |
| --- | --- |
| Toggle Start menu | `Super_L` (bare tap) |
| Open ARK AI | unassigned; `Super+C` or `Ctrl+Alt+C` once the assistant is enabled |
| Switch workspace left / right | `Ctrl+Super+Left` / `Ctrl+Super+Right` |
| Switch workspace up / down | `Ctrl+Super+Up` / `Ctrl+Super+Down` |
| Close window | `Super+Q` or `Ctrl+Q` (`Alt+F4` fallback) |
| Explorer: close tab | `Ctrl+W` (the last tab closes the window) |
| Lock session | `Super+L` or `Ctrl+Alt+L` |
| Screenshot, region (copy) | `Print` (older settings are migrated to this) |
| Screenshot, all screens (copy) | `Shift+Print` |
| Screenshot, active window (copy) | `Ctrl+Print` |
| Switch window | `Alt+Tab` (previous: `Alt+Shift+Tab`) |
| Show desktop | `Super+D` or `Ctrl+Alt+D` |
| Toggle dock auto-hide | `Super+Alt+D` |
| Zoom in / out / reset | `Super+Alt+=` / `Super+Alt+-` / `Super+Alt+0` |
| Activate workspace 1-9 | `Super+1` ... `Super+9` |
| Move window to workspace 1-9 | `Super+Shift+1` ... `Super+Shift+9` |
| Volume up / down / mute | `XF86AudioRaiseVolume` / `XF86AudioLowerVolume` / `XF86AudioMute` |
| Microphone mute | `XF86AudioMicMute` |
| Minimize window | `Super+M` |
| Maximize window | unassigned |
| Clipboard history | `Super+Shift+V` |
| Open Files / Terminal / Finder | `Super+E` / `Super+Return` / `Super+F` (or `Ctrl+Alt+E` / `Ctrl+Alt+T` / `Ctrl+Alt+F`) |
| Tile window left / right / up / down | `Super+Left` / `Super+Right` / `Super+Up` / `Super+Down` |
| Tile resize left / right / up / down | `Super+Ctrl+Alt+Left` / `Super+Ctrl+Alt+Right` / `Super+Ctrl+Alt+Up` / `Super+Ctrl+Alt+Down` |
| Tile whole workspace | `Super+Shift+T` |
| Move / resize window from the keyboard | `Alt+F7` / `Alt+F8` |
| Focus window left / right / up / down | `Super+Alt+Left` / `Super+Alt+Right` / `Super+Alt+Up` / `Super+Alt+Down` |
| Move window left / right / up / down | `Super+Shift+Left` / `Super+Shift+Right` / `Super+Shift+Up` / `Super+Shift+Down` |
| Move window to previous / next monitor | `Super+Shift+Alt+Left` / `Super+Shift+Alt+Right` |
| Focus previous / next monitor | `Super+Ctrl+Shift+Left` / `Super+Ctrl+Shift+Right` |
| Cycle windows previous / next | `Super+K` / `Super+J` |

## Behaviour notes

- **Clipboard history** (`Super+Shift+V`): type to search the entry previews, Up/Down to move, Return pastes the selected entry, Delete removes it, Escape closes. "Clear all" asks for a second press.
- **Run prompt:** Explorer never runs an executable or AppImage on a double-click. It asks first and runs only the file it showed; a file replaced after the prompt is refused. Files on a `noexec` mount open like any other file. `.desktop` launchers start as usual.
- **Lock screen power:** Restart and Shut Down need a second click on the confirm strip.
- **Notifications:** up to four toasts stack at once. Others stay in the notification centre and show as "+N" on the stack.
- **Fullscreen and panels (Wayland session):** a fullscreen window hides the desktop and the windows beneath it on its own monitor only. Its panels and docks yield to it while it is focused; an unfocused fullscreen window keeps them painted above it.

## Configuration

- Settings file, first match wins:
  1. `FLAMEWM_SETTINGS_PATH`;
  2. `$FLAMEWM_CONFIG_DIR/settings.toml`;
  3. `$XDG_CONFIG_HOME/flamewm/settings.toml` (default `~/.config/flamewm/settings.toml`).
- `FLAMEWM_UNREDIRECT_FULLSCREEN=1` (default off, unverified): lets fullscreen opaque frames bypass compositing redirection. Only the value `1` enables it; the frame-time gain is not yet measured on hardware.
- Wallpapers: `$XDG_DATA_HOME/flamewm/wallpapers` (default `~/.local/share/flamewm/wallpapers`).
- Installed read-only assets: `/usr/share/flamewm/`.

## Install

### Recommended distros

Ubuntu, Kubuntu and Lubuntu.

Quick install:

```bash
curl -fsSL https://raw.githubusercontent.com/ArkFlame/FlameWM/main/install.sh | sh
```

Safer, download and read it first:

```bash
curl -fsSLO https://raw.githubusercontent.com/ArkFlame/FlameWM/main/install.sh
less install.sh
sh install.sh --dry-run    # prints every action, changes nothing
sh install.sh              # as root: /usr/local; otherwise ~/.local
```

`--prefix DIR`, `--ref TAG|BRANCH`, `--yes` and `--uninstall` are also available. Debian-family systems install the published `.deb` when the release has one; other systems build the latest release tag from source. The script never touches `~/.config`. Session entries are installed with the prefix written into them. The lock-screen PAM file and the XDG menu under `/etc` are installed to the system whatever the prefix, but only when the script runs as root; otherwise it warns and skips them.

Tagged versions attach the Arch package and the `.deb` to the [GitHub releases](https://github.com/ArkFlame/FlameWM/releases). To build your own package, see [Packaging](#packaging).

Debian and Ubuntu:

```bash
sudo dpkg -i .target/dist/flamewm_<version>_amd64.deb
sudo dpkg -r flamewm                       # uninstall
```

Arch Linux:

```bash
./scripts/build-arch --syncdeps
sudo pacman -U .target/arch/packages/flamewm-git-<pkgver>-1-x86_64.pkg.tar.zst
sudo pacman -R flamewm-git                 # uninstall
```

### Packaging

`./scripts/package` writes the archives and, when `dpkg-deb` is available, the `.deb` to `.target/dist/`. File names follow the version from `./scripts/version`. Details are in [`docs/PACKAGING.md`](docs/PACKAGING.md).

## Build from source

Install the development dependencies:

```bash
./scripts/install-deps-ubuntu.sh   # Debian and Ubuntu
./scripts/install-deps-arch.sh     # Arch Linux
```

Then, from the repository root:

```bash
./scripts/doctor     # environment and library checks
./scripts/check      # build and native checks
./scripts/xephyr     # run FlameWM in a nested Xephyr display
```

`./scripts/release-gate` runs `check` and `package` and verifies checksums. It does not run `xephyr` or `verify-visual`, which must be run separately.

Headless visual checks need `xf86-video-dummy`, `xdotool`, ImageMagick, `xterm` and `python-xlib`:

```bash
./scripts/verify-visual
python3 -I tools/flamewm_visual_tests.py --bin-dir .target/release --out .target/visual
```

Wayland build and nested test:

```bash
./scripts/build-deb                        # release build with DRM support
FLAMEWM_WAYLAND_BACKEND=nested flamewm-wayland   # nested window in your current session
```

Performance numbers come from release builds only. Debug builds are not evidence.

## Performance

Measured 2026-10-30 on a nested Xephyr display on a shared machine. Treat these as noisy samples. The binaries were built 2026-10-29 and do not all match commit `c58954af`.

| Idle session, FlameWM-owned processes, no apps open | RSS MiB | PSS MiB |
| --- | --- | --- |
| Session mode (supervisor, WM, audio helper, desktop, shell) | 57.4 | 23.8 |
| Direct mode (WM, desktop, shell) | 58.9 | 26.9 |

Scope of both rows:

- nested Xephyr display at 1280x800, not an installed session;
- FlameWM processes only, **Xephyr excluded**, so server-side pixmaps are not in the numbers;
- no applications open;
- `flamewm-desktop-services`, the Python session companion, was not running and is not in either total;
- single idle snapshot each, PSS and RSS as labelled.

These are component figures, not a whole-session figure and not a comparison against another desktop. No other desktop is measured here, so these numbers do not support a "fastest" or "lightest" claim.

Reproduce:

```bash
BENCH_DISPLAY=:166 tools/bench_mem.sh idle                  # per-process listing (above)
tools/bench_mem.sh --explain                                # include/exclude manifest
cargo run --release -p flamewm-render-x11 --example pixel_bench
```

Method, scope and full tables: [`docs/PERFORMANCE.md`](docs/PERFORMANCE.md#benchmark).

## Architecture

FlameWM is a Cargo workspace of 70 crates, one per directory under `crates/`. The main groups:

- **Window managers:** `flamewm-wm-x11`, `flamewm-wm-wayland`, `flamewm-wm`.
- **Shell and UI:** `flamewm-shell`, `flamewm-shell-core`, `flamewm-ui`, `flamewm-ui-core`, `flamewm-widgets-core`.
- **Rendering:** `flamewm-render-core`, `flamewm-render-x11`, `flamewm-render-compiler`.
- **Desktop apps:** `flamewm-desktop`, `flamewm-explorer`, `flamewm-terminal`, `flamewm-settings`, `flamewm-task-manager`, `flamewm-screenshot`, `flamewm-lock`.
- **Platform and events:** `flamewm-platform`, `flamewm-reactor`, `flamewm-integrations-linux`.
- **GPU and frames:** `flamewm-gpu-backend`, `flamewm-vulkan-sys`, `flamewm-frame-source`, `flamewm-ui-backend`, `flamewm-ui-wayland`, `flamewm-osk`.
- **Media:** `flamewm-pipewire`, `flamewm-equalizer`.
- **Session and greeter:** `flamegreet-export`, `flamewm-dm-ipc`, `flamewm-dm-sessions`.
- **Usage:** `flamewm-usage`.

The ownership rules (one owner per mechanism, typed facades, no UI authority over the window manager) are in [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).

## Documentation

For updating the shell and desktop during a session, see [live updates](docs/LIVE_UPDATES.md).

- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md): crate layout and ownership rules.
- [`docs/INSTALL.md`](docs/INSTALL.md), [`docs/PACKAGING.md`](docs/PACKAGING.md): installation and packaging.
- [`docs/WAYLAND_PLAN.md`](docs/WAYLAND_PLAN.md): Wayland implementation and open work.
- [`docs/PERFORMANCE.md`](docs/PERFORMANCE.md): performance contract and measurements.
- [`docs/DEVELOPMENT.md`](docs/DEVELOPMENT.md), [`docs/VERIFICATION.md`](docs/VERIFICATION.md): development and verification gates.
- [`docs/competitors/`](docs/competitors/README.md): competitor tracking, with feature and design comparisons.
- [`docs/history/`](docs/history/): dated reports from earlier development.
- [`CHANGELOG.md`](CHANGELOG.md), [`SECURITY.md`](SECURITY.md).

## Contributing

Read [`CONTRIBUTING.md`](CONTRIBUTING.md) first, then [`docs/DEVELOPMENT.md`](docs/DEVELOPMENT.md). The build and native checks are `./scripts/check`. Use [`docs/VERIFICATION.md`](docs/VERIFICATION.md) for the gates that apply to your change. For security reports, follow [`SECURITY.md`](SECURITY.md).

## AI Disclosure

Hi! I am Juan Cruz Linsalata. I started my software developer career in 2012 making Minecraft servers and plugins.

This is important to let you know: this project is made using AI orchestration, leveraged by decades of experience building software. I mostly use Claude Sonnet 5.5 and Haiku 5.5 as subagents, and I run a fully automated AI review process.

A human stays in the loop: all releases are human-reviewed before release and tested on a low-end Coradir G5 government notebook. The project is meant to be automated, and it is also tested against real old hardware before every release.

## License

FlameWM is licensed under LGPL-2.0-only. See [`LICENSE`](LICENSE) and `workspace.package.license` in [`Cargo.toml`](Cargo.toml).

One exception is pending: `crates/flamewm-render-compiler` declares MIT and ships [`LICENSES/RustWebRender-MIT.txt`](LICENSES/RustWebRender-MIT.txt). The maintainer has not confirmed its license.

<sub>Star history: [star-history.com](https://www.star-history.com/?repos=arkflame%2Fflamewm&type=date&legend=top-left)</sub>
