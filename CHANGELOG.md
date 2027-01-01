## Unreleased

## 0.2.116

- Fixed: right-clicking a tray icon on X11 could loop between the taskbar and the tray helper.
- Fixed: GTK3 icons of the older tray type now appear, and their menus open beside the icon.

## 0.2.115

- Changed: the GPU is used by default (`renderBackend` unset or `auto`); without a usable GPU the CPU is used. A saved `cpu` choice is kept.
- Changed: blur behind the dock, popups and titlebars runs on the GPU (`FLAMEWM_CPU_BLUR=1` restores the CPU blur).
- Changed: apps launched from FlameWM use native Wayland where they can, which lowers browser CPU use (`FLAMEWM_X11_APPS=1` restores X11).
- Changed: panels and the desktop no longer composite on a second GPU and copy the frame back.
- Changed: on X11, fullscreen video and games, and the topmost window while nothing overlaps it, are shown without an extra copy by Xorg (`FLAMEWM_UNREDIRECT_FULLSCREEN=0` turns this off).
- Fixed: the maximize button and titlebar double-click of Firefox, which starts maximized, now toggle it.
- Changed: windows with their own titlebar, such as browsers, are treated as opaque except their corners, so nothing hidden behind them is redrawn.
- Fixed: the opt-in direct scanout (`FLAMEWM_DIRECT_SCANOUT=1`) could never use ordinary game buffers, and now falls back to compositing when the display refuses one.
- Removed: the Vulkan backend option.
- Fixed: a terminal row redrawn with the same content is no longer repainted.

## 0.2.114

- Fix the whole session ending (and open apps closing) after opening the lid or unplugging a
  monitor: a graphics buffer the compositor could not check at that moment was refused with a
  fatal error, which killed XWayland.

## 0.2.113

- Fixed: progressive and CMYK JPEGs, common for downloaded images, now open.
- Changed: Explorer Thumbnails view uses the icon theme folder in the accent colour, with previews inside it.
- Fixed: image and video previews are centred over their names.
- Fixed: blurred window backdrops no longer swap red and blue.
- Fixed: typing in the Start search no longer hands the keyboard to the last app.

## 0.2.112

- Fixed: a fullscreen game no longer minimizes when another window is activated; it stays behind it.

## 0.2.111

- Fixed: the Start menu and Meta+Space box resize only when the number of result rows changes.
- Fixed: popups draw their new size before showing it, so searching no longer flashes an empty panel over the taskbar.
- Fixed: clicking a window after switching workspace gives it the keyboard again.
- Fixed: the taskbar no longer takes clicks under a fullscreen window.

## 0.2.110

- Fixed: the scroll wheel works while the mouse is moving in Chromium-based browsers, qmmp and other X11 apps.

## 0.2.109

- Terminal: text no longer overlaps or runs ahead of the cursor at 125% scale. Cells are now a whole number of screen pixels.

## 0.2.108

- Changed: folder previews in the Thumbnails view show up to four pictures inside the folder; Details keeps the plain folder icon.
- Fixed: a row that only partly fits in the file list is drawn partly, with its pictures, instead of being hidden.
- Changed: the terminal cursor is a block by default.

## 0.2.107

- Fixed: folder thumbnails show a folder with its pictures, and video thumbnails have visible film strips.
- Fixed: the taskbar size slider can go down to 30 px (it stopped at 34).
- Known: the shade at the bottom of titlebars, listed as fixed in 0.2.106, is still there.

## 0.2.106

- Added: Explorer Thumbnails view with a View Mode menu (Details or Thumbnails, also Ctrl+wheel) and a search button that expands to the field.
- Added: the taskbar tooltip shows a picture of the window.
- Added: optional taskbar entries with icon and title (off by default), and a taskbar size slider.
- Fixed: apps and menus keep their colours over the blur, matching the taskbar.
- Fixed: blur is ready right after a desktop switch.
- Fixed: missing app icons, the titlebar bottom shade, the desktop menu checkbox and the hover tooltip at 125% scale.
- Fixed: Alt+Tab previews show the whole window, including XWayland apps.
- Removed: rename by double click.
- Fixed: dragging a window by its titlebar to a screen edge switches desktop again (0.2.105 turned the setting off by default).

- Added: the outputs dim to 30% of their brightness after `idleDimMinutes` (default 5, 0 is off) without input, on Wayland and X11. Input restores them. The dimmed level is never saved, and a brightness change ends the dim.
- Changed: the X11 and Wayland session entrypoints share one chain helper (`scripts/flamewm-session-chain.sh`, installed beside `flamewm-session-concurrency.sh`). Owned-process cleanup uses one TERM grace for both backends: `FLAMEWM_SESSION_CLEANUP_GRACE_S`, default 2 s (Wayland previously defaulted to 1 s, X11 was fixed at 2 s; values are clamped to 0-10 s). A missing chain helper is reported once and login still starts without owned-process cleanup or the crash-loop guard.

- Fixed: on the Wayland session, a browser, player or XWayland app that holds a session-bus screen-saver inhibition (`org.freedesktop.ScreenSaver`, `org.freedesktop.PowerManagement`) no longer gets locked or blanked mid-video. The inhibit service moved to the shared `flamewm-inhibit` crate, used by both sessions.

## 0.2.85

- Fixed: pressing Meta opens Start on the monitor under the pointer.
- Fixed: the wheel keeps scrolling while the pointer moves.
- Changed: blurred wallpaper is cached and shared between windows and workspaces.
- Changed: context menus use the Start menu selection style; Explorer menu items are left aligned.

## 0.2.84

- Fixed: the Wayland session froze on a black screen at login (0.2.83 regression). Setting the cursor theme for XWayland apps made the compositor wait on XWayland while XWayland waited on the compositor. The setting now goes over the connection the window manager already has, and the package build starts XWayland in a sandbox and fails if the compositor stalls.

## 0.2.83

- Added: an on-screen keyboard (FlameWM Keyboard), also on the lock and login screens.
- Fixed: the login arrow button submits, held Backspace repeats, and the password field shows a text cursor.
- Changed: client titlebar drags release the pointer from the app until the drag ends.

- Changed: when the OpenGL render backend is chosen on X11 but unusable (no GL, software renderer, or a driver failure), flamewm uses CPU and logs one line saying why.
- Fixed: opening an app from the desktop, Explorer or the Start menu shows the launch icon beside the pointer again in a Wayland session.

## 0.2.82

- Changed: pushing the pointer against a screen edge switches workspace only while a window is being dragged.
- Fixed: a window dragged across a screen edge arrives on the far monitor.
- Fixed: the desktop selection rectangle starts without rebuilding the whole screen.
- Fixed: the Start menu and desktop keep their priority when the machine is busy.

## 0.2.81

- Changed: the lock screen and login screen follow the SDDM Breeze layout.
- Changed: workspace switching does less work.
- Fixed: windows on a second monitor get their blurred backdrop at the right scale.
- Fixed: a new desktop selection rectangle shows as soon as the drag starts.

## 0.2.80

- Added: FlameDM, an optional login screen built on greetd that looks like the lock screen. It is off until you run `sudo flamedm-switch enable`. Wayland only; new, so keep your current login screen as the fallback.
- Changed: FlameWM Terminal uses less CPU for window titles and bursts of output, and keeps more scrollback geometry on wide windows.
- Changed: the package now depends on `greetd`.

## 0.2.79

- Fixed: the lock screen checks its login setup before it locks, so a session is never locked without a working way to unlock it.
- Fixed: dragging a window over a taskbar workspace button switches to that workspace.
- Fixed: taskbar popups flicker less, and they open on the monitor you clicked.
- Fixed: the Start menu has one selected-row style and full keyboard navigation.
- Added: "New workspace" in the taskbar background menu.
- Fixed: translucency and backdrop blur now appear on a second monitor.
- Added: moving the pointer to the desktop edge switches workspace.
- Fixed: a black strip no longer shows under the resize handles of some X11 apps.
- Fixed: the `+` key works in keyboard shortcuts.
- Changed: slow disk and bus work runs off the compositor loop, so the desktop stalls less.
- Changed: the terminal and several background helpers use less idle CPU and memory.
- Changed: the Explorer list scrolls more smoothly, and the app catalog refreshes without blocking the UI.

## 0.2.78

- Fixed: with sharp XWayland scaling (the default) above 100%, the taskbar and other popup surfaces were scaled twice and drawn too large.
- Fixed: returning to 100% scale no longer leaves apps at the larger text size.
- If the desktop looks blurry and apps stay small, remove `FLAMEWM_XWAYLAND_SHARP=0` from your environment.

## 0.2.77

- Fixed: apps that draw their own window frame (such as qmmp) get their close button and corners back; resize starts just outside the window, and size limits are respected.
- Sharper window titlebars at scales above 100%.
- Fixed: the Settings page was missing the battery percentage option and did not sync.

## 0.2.76

- Fixed: the session could crash to a black screen with only a pointer when an app server fell behind during fast pointer movement. If that server ever exits now, the session returns to the login screen.
- Fixed: moving an equalizer slider no longer interrupts playback; changes are heard while you drag.
- An enabled equalizer with a flat curve now leaves the volume unchanged.

## 0.2.75

- Fixed: scrolling while the pointer moves; a scroll no longer sends a separate pointer motion, matching KWin.

- Settings: redundant subtitles removed.
- Settings: animation styles use "None" in place of separate on/off switches.
- Settings: each shortcut row has direct None and Default actions.

- The battery taskbar icon hides when the battery is full or not charging (on by default; Settings, Taskbar).
- Fixed: the battery popup title uses the same margins as the other tray popups.
- Fixed: the desktop could freeze when starting a selection rectangle.
- Faster window backdrop blur.
- Less idle CPU use: removed timed throttles and idle wakeups, including in the audio helper.
- Fixed: wheel scrolling stopping while the pointer moves. A relative-motion batch and the absolute motion of the same input report now share one `wl_pointer` frame, as KWin sends them, so Xwayland no longer switches devices (and sends `DeviceChanged`) on every motion.

## 0.2.73

- Desktop equalizer in the volume popup: the qmmp presets (including earphones), ten sliders and custom presets.
- Explorer: holding Shift in the context menu turns "Move to Trash" into "Delete permanently".
- A newly shown window waits briefly (at most 100 ms) for its backdrop.
- Less taskbar work during fast pointer movement, smoother lock screen controls, display confirmation in its own window, and errors when a workspace removal cannot be saved.
- The opt-in input trace now also logs taskbar menu clicks.

## 0.2.72

- The battery percentage is hidden when the battery is full or not charging (on by default; Settings, Taskbar).
- Opt-in wheel trace (`FLAMEWM_INPUT_TRACE=1` or a `~/.config/flamewm/input-trace` file) to investigate scrolling lost while the pointer moves.

## 0.2.71

- Fixed: after activating, minimizing, maximizing or moving a window to another desktop, the screen could update up to 150 ms late.
- Fixed: dragging a window to the bottom of a shorter second monitor now switches to the desktop below.
- Fixed: the volume popup could appear after switching back from another TTY.

## 0.2.70

- The taskbar volume icon follows the level: muted, low, medium and high.
- Right-clicking a taskbar icon a second time closes its menu.
- Monitor position changes are kept without a confirmation timeout (#625).
- Night Light: corrected colour transformation and a colour temperature control in Kelvin.
- Fixed: removing a workspace did not reach the taskbar.
- The desktop asks for a higher scheduling priority under load. The opt-in real-time mode (`FLAMEWM_RTTIME_WATCHDOG=1`) now works.
- Opt-in timing of slow render stages (`FLAMEWM_DRM_RENDER_TIMING=1`) to investigate pointer lag (#631).
- Terminal and Files window titles show the current folder (and command), like Konsole and Dolphin.
- The launch icon beside the pointer was remade after KDE: it bounces and is drawn with real transparency (Wayland).

## 0.2.69

- Placing one monitor higher or lower than the other no longer shifts the picture on the main screen; it only changes where the pointer crosses between them.
- The brightness overlay now shows on screens dimmed in software.
- Dragging a window to another workspace now moves it when you release the button, not while you are still dragging.
- Fixed: the taskbar date could stay blank until midnight after a screen was slept or reconnected.
- Automatic weather location can fall back to IP2Location.io when the first two lookup services fail (#620).
- Screensaver settings: an "Enable screen saver" switch (on by default) and a new default mode, "Screen off". Only the options the chosen mode uses are shown.

## 0.2.68

### Displays
- Any screen can be the primary, and layouts can be placed freely; overlapping or disconnected arrangements are refused with a reason.
- Resolution and Refresh rate controls on the Displays page, with the usual keep-or-revert confirmation.
- Per-monitor brightness, with a software dim for screens without a backlight; the volume and brightness overlay follows the pointer's screen (#612).
- Each screen gets its own blur background, and blur is sampled correctly when the primary screen is not on the left.
- Fixed: at scales above 100%, the blur behind translucent windows and the Dock was enlarged out of place and cut off.

### Windows, input and desktop
- Every scroll wheel report reaches the application as it arrives.
- A window's frame and content change size in the same frame.
- Fixed workspace moves and switches that could be lost or applied out of order.
- SD/MMC cards are listed and mounted in Explorer.
- Logging out no longer freezes while applications close, and the screen colour is restored.

### Known issues
- With the default sharp XWayland scaling at 125%, the Start menu can float above the taskbar, may not open on a second screen, and some X11 windows are larger than their frame. Setting `FLAMEWM_XWAYLAND_SHARP=0` avoids this, at the cost of softer X11 text.
- Screen recording through the ScreenCast portal (OBS) is not available yet.
- Turning a single screen on or off from Settings is not available yet.

## 0.2.67

- Fixed: with the blue light filter on, the Wayland session retried a failing colour-table write on every frame, causing flicker, freezes and a lagging mouse (Intel 262145-entry tables).
- Hardware cursor plane moves are opt-in again (`FLAMEWM_CURSOR_PLANE_MOVE=1`).

- Fixed: the Wayland session aborted when a log line could not be written, for example on a full disk (#568).
- Fixed: the X11 session failed to start when the X server was slow to answer.
- Fixed: the Wayland virtual pointer ignored scroll requests.
- Hardened D-Bus, tray, finder, settings, explorer and PipeWire handling of bad data and timeouts.
- Repeated DRM commit errors are no longer logged on every frame.

## 0.2.66

- Drag a window to a screen edge, or press Ctrl+Super+Arrow while dragging, to carry it to the next virtual desktop (#543).
- Pick the default microphone in the Audio Volume popup (#557).
- Clicks on the edges of a maximized window reach the application (#547).
- The click-to-focus grab no longer holds back wheel events (#538, defensive).
- Optional tearing for fullscreen games with `FLAMEWM_TEARING=hinted`; off by default (#556).
- Screenshots on Wayland include the pointer only with `--cursor`.
- New lock-screen ribbons visuals and faster rendering (#566).

## 0.2.65

- Scaling: XWayland apps render at the output scale; integer fullscreen scaling stays whole in physical pixels at 125% (#554); direct scanout works at fractional scale when pixels map 1:1 (#555).
- Taskbar geometry is correct when the UI scale and the X11 desktop scale differ (#563).
- Steam and other XWayland apps can minimize (#551).
- A game can only hide or lock the mouse while it has keyboard focus (#553).
- Notification centre, per-app mute and content-sized popups (#542).
- One title header for all taskbar popups; Bluetooth lists connected, known, then new devices, without the duplicate "Connected" row (#558, #559).
- Battery percentage and Wi-Fi / airplane mode actions on the taskbar (#544, #545).
- Explorer selection rectangle repaints once per frame, like the desktop's (#562).
- One wheel notch scrolls three lines in FlameWM apps (#548).
- Ctrl+Alt+T focuses the new terminal on X11 (#560). Clicking the Explorer path bar no longer closes the window (#549).
- Maximized windows keep the configured margin (#552). Window resize bands no longer cover the close button (#523).
- Settings: a slow drag write no longer blocks the window.
- Pointer defaults are now neutral speed with adaptive acceleration (#518); saved settings are kept.
- Experimental: libinput on its own thread with `FLAMEWM_INPUT_THREAD=1` (off by default).
- Wayland DRM: pointer motion on hardware cursor planes moves the plane without a scene repaint by default. `FLAMEWM_CURSOR_PLANE_MOVE=0` turns it off; a failed plane commit falls back to the render path for that output.
- Explorer: clicking the path bar no longer closes the window. The path bar and search field text targets now carry the zero-width text node the UI requires, and the build checks it (#549).

## 0.2.64 — issues #500, #502–#508

- Saved logins: every launched app gets the same KWallet identity Plasma gives it; browser-specific workarounds removed (#508).
- Screenshot shows the desktop instead of a black screen on Wayland (#504).
- Mouse & Touchpad settings page with Plasma-matching defaults (speed -20, flat) and sliders (#506).
- Display scale moves in 5% steps; Settings fits narrow windows; redundant captions removed (#500).
- Explorer lists drives only, without per-drive Trash rows (#503).
- `xclip` is a dependency so CLI tools can read pasted screenshots (#505).
- The GPU helper is packaged; the per-frame log flood is gone (#507, partial).
- Wayland: clicks inside the Start menu no longer count as outside clicks, so applications launch from it (#502).

## 0.2.63 — issues #489–#499

- ARK AI has a ChatGPT-style conversation and composer layout; long replies scroll and wrap at words (#499).
- New AI Usage switch turns the feature off completely (#497); the usage popup resizes after content refreshes (#493).
- Weather popup fits its content, uses coloured icons and shows attribution in Settings (#496).
- Bluetooth popup matches the Wi-Fi list and shows device icons (#494); the Wi-Fi popup drops its empty bottom space (#492).
- Liberation Sans is the default interface font (#495).
- X11: fresh calendar backdrop, maximised windows stay maximised when dropped at the top, Start menu outline at 125% (#489–#491).
- Refresh icon for the Installed Fonts rescan (#498).

## 0.2.62 — issues #469–#488

- Wayland: pointer reaches secondary monitors, screencopy is no longer mirrored, minimize repaints at once (#471, #472, #488).
- Wayland: accent colour and live cursor theme changes apply; taskbar icons resolve for mixed-case app IDs (#470, #475, #476).
- Logout requests are delivered before the session exits (#473, #474).
- Settings launches even without its desktop entry (#469).

## 0.2.61 — issues #447–#468

- Dock: window state pills, hover previews, one icon per app (#451–#453).
- Alt+Tab keeps cycling and shows on every monitor (#449, #450).
- Overlay scrollbars respond to clicks and drags; Task Manager fills on open (#447, #448).
- Window shadows can be enabled again; off by default (#454).
- Sharper icons (#455).
- Rounded-square taskbar hover and lighter virtual desktop cells on hover (#456, #462).
- Brave uses the Plasma wallet and is never blocked from launching (#458, #460).
- X11 screenshot shortcuts open region selection again (#463).
- Wi-Fi password dialog follows the shell style (#464).
- Clearer audio device selector and names (#465).

## 0.2.60 — issues #425–#443

- Print opens a fullscreen region selector on X11 and Wayland; Shift+Print captures the full screen (#425).
- Titlebar minimize, maximize and close act on release over the pressed control (#426).
- Brave keeps the profile's existing encryption backend when launched from FlameWM (#427).
- Wi-Fi: simpler network list and a separate password dialog (#428).
- Explorer: context-menu targeting and a clearer Properties dialog (#429).
- Notifications use the shell surface colour and stay clear of the taskbar (#434).
- X11: geometry-only configure requests no longer raise docks over fullscreen windows (#437).
- Wayland: output settings follow the connector across hotplug (#438).
- Taskbar entries share an inset, translucent rounded hover highlight (#441).
- Titlebars show the grabbing cursor only while dragging (#442); button hover no longer changes the window outline (#443).
- The keyring guard now also covers Chrome, Chromium, Edge, Vivaldi and Opera (#427).

## 0.2.59 — issue and pull request sweep

- Many fixes from the open issues and pull requests across the window manager, compositor, shell, Explorer, terminal, network and tray.
- Clipboard: fall back to the abstract X11 socket and accept `text/plain` targets (#424).
- Lint: clippy clean with all features, including the Wayland crate.

## 0.2.58 — robustness and quality sweep

- Taskbar indicator: the bar under running apps now uses the CSS sizes (3 px idle, 4 px focused) with fully rounded ends; checked in a live capture (previously 2/3 px bars looked square).
- Start menu: row text and icons are rewritten whenever the visible window scrolls, selection changes only move the highlight, and several race windows around icon loading and projection were closed. The "blank rows after arrow keys" report could not be reproduced in a live capture afterwards; please re-test.
- Firefox/GTK client-side decorations: an all-zero `_GTK_FRAME_EXTENTS` is treated as client-side (maximize via titlebar double-click). Not verified against a live Firefox.
- Launch-feedback badge: SVG icons are rasterised with the colour scheme instead of a flat colour (not verified live).
- X11 window manager: destroyed-window races are ignored in many request paths, the event pump no longer drops lookahead at the batch limit, `WM_STATE` handling has a larger atom cap, show-desktop is race-safe.
- Wayland: logind/DRM resume rebuild, popup/dialog placement and output layout arithmetic use saturating math, dmabuf stride validation.
- Explorer: undo/redo keyed by file identity, non-UTF-8 file names preserved in extract-here, trash restore, drag-out and refresh; trash restore rejects `..` paths.
- Security hardening: atomic config writes keep mode (private state is always 0600), no symlink following for history/config, bounded reads, loopback-only checks reject `user@host` bypasses, curl/tar supervision kills process groups.
- Fixes found while testing this release: `stat` on remote hosts, finder scope filter case, debug-log cap marker, render-x11 damage extent axis swap, tray/notification/bluetooth pending-state expiry.
- Large cleanup: clippy pedantic fixes across the workspace, items-after-test-module moves, smaller allocations in hot paths (image decode cache keys, finder palette, imageviewer prefetch queue capped).
- Verification: fmt clean, workspace `cargo test --all-targets` 9857 passed / 0 failed, clippy clean on default features (drm/multi-gpu features could not be built here: missing libseat headers), package matrix OK on 9 releases.

## 0.2.57 — taskbar, explorer input, terminal repaint, audio, network

- Taskbar: the "+N" overflow cell appears only when the next entry does not fit (24 task slots instead of 8). The running/focused indicator is a rounded pill.
- Startup: the Start logo no longer paints across the whole taskbar before the first projection.
- Launch feedback badge reads the shared icon cache (real colours, no private copy).
- Start menu closes when clicking another window or the desktop (Wayland compositor signal; X11 unchanged).
- Explorer text fields: real sub-range selection, Shift/Ctrl+arrows, Ctrl+C/X/V with the system clipboard, mouse caret/drag/double-click, right-click Cut/Copy/Paste/Select All menu.
- Render: hiding/showing runs, text colour, border radius, group opacity and font weight record node-scoped damage instead of repainting the whole surface (terminal animations repaint only the affected rows); terminal colour-only changes no longer rewrite text.
- Audio: "Raise maximum volume" off caps volume at 100% on every path (mic included); the row icon toggles mute with a red strike; moving the slider unmutes; the + and mute buttons are gone.
- Network list hides the connected network and the redundant Connected/Networks titles.
- Notification bell: right click opens a "Disable icon" menu, left click opens the panel.
- Bluetooth: an explicit off choice persists across reboots (restored once at startup).
- Partial optimization sweep across several crates (compile-checked and unit-tested, not profiled).

## 0.2.56 — Start menu: flyout after keyboard use, new apps

- The category flyout no longer stays empty after navigating with the arrow keys: a rail hover is
  skipped only when the flyout is really showing that category for the current model, and Left/Right
  forget the last projected hover.
- Start rescans the application directories (stat-gated) when a session opens, so freshly installed
  apps appear without restarting the shell; the FlameWM Settings row is kept on every refresh.

## 0.2.55 — volume OSD only for real changes

A volume or mute request that asks for the value the endpoint already holds (before == after) is
now dropped in `SystemService::perform_action`, so periodic same-value writes no longer reach
PulseAudio, no longer trigger a refresh, and never show the volume OSD. A fresh pending media-key
target disables the shortcut because the published level is stale while a write is in flight.
The OSD already ignores equal readings; this stops the request loop at its source.

## 0.2.54 — native DRM first-frame startup (HP Pavilion dv6000 report)

Report: `flamewm-wayland` exited with `no_first_queue` (queued=0 presented=0 crtc=none) after ~9 s while
the presentation counters showed 1055 composited frames and no render or queue error.

- Fix (suspected cause, hardware-unverified): every output now calls `reset_state()` right after its
  `DrmCompositor` is built, so the first paint is never judged empty against the CRTC state a previous
  DRM master left behind. Smithay forces non-empty frames from `reset_state` until the first `queue_frame`.
  Before this, an empty first result kept the output dirty and repainting without ever queueing.
- Diagnostics: the `stage=firstframe` failure detail now carries `empty_frames=` and `deferred_frames=`,
  so the next failure names whether renders were empty, deferred by a fence, or never attempted.
- Not changed: the first-presentation gate, its deadline, fence handling and scanout policy.
- Unverified: no access to the affected laptop or its logs. Acceptance needs a native DRM cold start with
  `stage=presented status=ok code=8`; if it still fails, the new counters in
  `wayland-session-last-failure.log` identify the branch.

## 0.2.53 — terminal keystrokes no longer click, stale window icons

- Terminal: typed keys are no longer reported to mouse-aware programs as a left click at the pointer position.
- Taskbar and window chrome: a late app id / WM_CLASS or a reused window id now refreshes the icon at once instead of keeping the previous app icon until the window moved.

## 0.2.52 — Enter opens the selected desktop items

With the desktop focused, Enter opens every selected icon, file, folder or launcher exactly like a double-click.

## 0.2.51 — idle-CPU reduction

Background CPU reduction across shell, compositor, render, services and session startup:
event-driven wakeups, coarser timers, dirty-flag redraws and cached reads, with the
same behaviour. Idle CPU was not measured for this build.

## 0.2.50 — V30: independent network menus, real audio app identity, indicator disable

Public release. Six user-reported desktop defects fixed end to end, plus the
regression tests that keep them fixed. Hardware-only acceptance items that could
not be executed are listed as such and are not claimed as verified.

- Wi-Fi and Bluetooth are independent popups opened by their own tray icons:
  no tabs and no combined switch. The Wi-Fi card keeps one list with saved
  networks inline (the dedicated Saved section is gone), an icon-only power
  toggle, the airplane icon to the left of its toggle, no Filter label, a
  "Search" placeholder and a refresh icon instead of the Scan text. The
  Bluetooth card has its own power, status and paired-device rows. Service
  states, pending/error handling and real adapter identity are preserved.
- Playback rows resolve real application identity (desktop-entry name, then
  application name, then executable basename, then node description) with a
  themed icon, and keep the media title as a subtitle so two streams of one app
  stay distinguishable. The PulseAudio placeholder "playback stream" is never
  shown; unidentified clients fall back honestly. Volume/mute keep the stream id
  as the control target and the authoritative acknowledgement.
- The battery popup no longer carries a microphone control or a CPU-usage item,
  with their battery-only projection, keyboard stops and styles removed.
  Brightness, charge state, percentage and time estimate remain.
- Right-clicking a supported status indicator offers "Disable icon" and a
  confirmation with Cancel and Ok. Cancel writes nothing; Ok persists exactly
  that indicator through the stable `taskbarShow*` settings, hides it at once,
  survives a restart, and the Settings taskbar toggles re-enable it immediately.
- The Start menu Power/Session flyout no longer renders empty on a hover that
  comes from another category: the row pitch was measured before the block's
  visibility was applied, so the window collapsed to its padding until a click
  reprojected it. The block is now projected before measuring.
- Resizing Explorer relayouts completely in both directions: the row count is
  clamped to the painted slot count (slot 0 is the glide buffer), so the last
  viewport row is no longer blank, unreachable by hit-test, or missing from the
  scroll range.

Verification on the tagged source: `scripts/lint` (architecture guard, fmt,
workspace check, clippy `-D warnings`, all-feature/all-target tests),
`scripts/check`, `cargo audit` against the committed lock, and the source
archive manifest check. Packaging uses the jammy/glibc 2.35 baseline; the 0.2.48
package remains valid as a rollback.

## 0.2.49 — V29 stabilization: first full compile, test, lint and packaging gate pass

Private candidate from a frozen source SHA. Software gates executed; hardware
acceptance remains UNVERIFIED until measured on the target machines.

- Compilation: the integrated tree compiles for the first time since the
  source-only phase. `cargo check --locked --workspace --all-targets` exits 0,
  and the DRM/multi-GPU configurations compile under `--all-features`.
- Compile repairs at their owners: API/DTO drift (network access-point
  `interface`, Bluetooth adapter fields, power time estimates), control-wire
  encode/decode arms, reactor weak loop handle, render-core layout lifetimes and
  legacy v6 blur decoding, render-x11 damage-plan/scroll/surface borrowing,
  ui-document compiled-document replacement, session-core probe lifetimes,
  remote-fs cancellation path, archiver cancel-before-publish, finder/watch
  signatures.
- Tests: `cargo test --workspace --all-targets --all-features` passes
  (10,148 passed / 0 failed at the pre-lint checkpoint; the final gate reran it
  after the lint wave). Deferred fixture debt from `202fe8677` (12 items / 30
  sites) is reconciled.
- Lint: `scripts/lint` (architecture guard, fmt, check, clippy `-D warnings`,
  all-features tests) exits 0; `scripts/check` (guards, tests, release build,
  compiled-shell RWR inspection) exits 0.
- UI: Explorer/Shell/Task Manager templates were brought inside the render
  compiler's supported CSS subset (`outline`, `letter-spacing`,
  `text-transform`, `font-variant-numeric`, `text-align`, `flex-shrink`,
  multi-value `flex`). Focus rings use borders or projected focus-ring nodes.
- Known open: no hardware validation of hover latency, gaming cadence/CPU,
  GameMode restoration, audio final-ack, session/lock or capture privacy;
  performance claims from before V29 remain unmeasured.

## 0.2.48 — V20 adaptive resource scheduler (source slices 9-18)

Compiled and gated only at release build time; runtime behaviour UNVERIFIED on hardware.

- Native resource scheduler: classes, generation-keyed updates, launcher `systemd-run --user --scope` wrapper (`adaptive_priority`, default off), CPUWeight leases with write-ahead journal, crash recovery sweep (also while disabled), opt-in CPUQuota (default off) cleared through a restore-only gate.
- Game mode reads the scheduler verdict via `ResourceScheduler.StatusChanged`, falling back to the window scan.
- Known open: exclusions are read at startup only; systemd quota version threshold unverified; no end-to-end priority change observed.

## 0.2.35 — security, lock-session and robustness milestone

Unit and gate scope only. Runtime proof is UNVERIFIED for every item; no cargo or git run in this writer pass.

- Security: polkit, BlueZ and NetworkManager agents accept calls only from the service owner; polkit pending requests are capped; the history file is 0600 (`bbfee90f9`).
- Security: DnD rename uses NOREPLACE and never replaces a symlink or racing file; compress goes through the guarded args; recording only removes a file it created (`3dfc170f0`).
- Security: lock wipes its password copies; the failure log is per-uid and opened O_NOFOLLOW (`8231a7fec`).
- Installer: root PAM, no root source build, checksum verification fails closed (opt-out with `--allow-unverified`), `.service` prefix rewrite, startx wrapper lookup, polkit live rule removal, bounded uninstall manifest (`8231a7fec`).
- Robustness: child reaps on the shell loop and supervisor startup are bounded; device-watch stop pipe is CLOEXEC (`c03b173c1`).
- Security: control signals are matched by sender; settings writes are bounded to what the reader accepts; app discovery skips symlinked dirs (`a81856f94`).
- Security: X11 desktop client property reads are capped at 1024/4096 words and over-cap reads report `truncated_text`; keyboard grab is recorded before the pointer warp (`33ab44cc9`).
- Security: terminal OSC total is capped at 4096 bytes and titles at 256; assistant model download has `--max-filesize`, `--max-time` and a stall guard (`38a50ec1f`).
- Security: Wayland activation tokens are pruned after 30 s and capped at 256; idle inhibitors hold weak surface references and prune on surface death (`34c9a9b88`).
- Robustness: tray items are capped per sender (4, `RegistryError::SenderFull`), dbusmenu layout walks have a 4096-node budget, and path-like tray `IconName` values are dropped (`631503283`); unit scope only, runtime UNVERIFIED.
- Known open (medium): xdg-activation serial is not validated (no issued-serial ring); wlr-screencopy is exposed to all clients without consent. Known open (low-medium): ext-foreign-toplevel-list is unlocked for all clients. Test gap: e2e tests pass when a dependency is missing (`FLAMEWM_REQUIRE_E2E` pending). Scan gaps: shm truncated-pool SIGBUS, viewporter, cursor-shape, xdg-decoration, assistant hermes/openai, remote-fs decoder, conversion-core write path; shell crate spot-checked only.
- Verification: unit and gate scope only for the items above; runtime proof is UNVERIFIED for every item. No cargo or git run in this writer pass.
- Known open (low): `_NET_WM_STATE` and title reads are capped; `claim_compositor` leaks on the error path; unbounded reads of `.desktop`, mimeapps and frecency files; same-uid trust boundaries (hotkey capture, power actions, logout descendants). See `docs/ENGINEERING_LEDGER.md` section D4.
- Security: the ARK AI assistant is off by default (`product.rs` `assistant_enabled` = false), matching the README (`f5c3c1805`).
- Security: debug and profile logs are 0600 and no `.debug` directory is created while disabled (`f5c3c1805`).
- Security: notification images are decoded only after admission and opened with O_NONBLOCK and O_NOFOLLOW, so FIFOs and symlinks cannot block or redirect the read (`1d12e0179`).
- Robustness: notification action keys are capped at 64 and labels at 256 (`1d12e0179`).
- Robustness: MPRIS tracks at most 32 players with strings capped at 256 characters; the Bluetooth name cache holds 64 entries and PIN text is capped at 32 (`1d12e0179`).
- Known open: compiled-in shared ARK AI key (`assistant-core/src/ark.rs:8`, medium; rotation is user-owned); notification sender ownership and plaintext OTP history retention (low-medium); removable mount keying (low-medium). See ledger section D4.
- Verification: unit scope only; runtime UNVERIFIED for every item above. No cargo or git run in this writer pass.

## 0.2.35-unreleased — post-tag corrections

- Cursor: local smithay patch `DrmCompositor::move_cursor_plane` (opt-in via `FLAMEWM_CURSOR_PLANE_MOVE=1`, default off) writes only the cursor plane position for a hardware `PlaneMove`, skipping the scene repaint. Wired in `drm/mod.rs` cursor-only plan site; `Ok(false)`/`Err` fall back to the render path. UNBUILT, not runtime-verified. Risks: cursor damage clips are not re-sent, element states re-diff on the next render, and the commit uses ALLOW_MODESET.

- Correction to 0.2.34: the polkit cancel-after-submit reap was UI-path only until `3dc4bef13`; the bus-dismiss path now reaps too (unit tests only).
- Commits after the `v0.2.34` tag (`50f46ee21`) and absent from its deb: `ecb6a661f` (manifest/changelog repair), `3dc4bef13` (DRM stall token, `ActivateSession` re-arm, retry flag, `dispatch_scene` label, mutation worker reconnect), `19e3b635f` (matched-latency validity gates). The stall-token and dispatch-label lines of 0.2.34 describe this post-tag work.
- Lock: single-holder enforced through a smithay patch (`70a66e43b`).
- Shell control signal source self-removes and backs off (`14357ce42`); a `Box::leak` fd residual remains OPEN.
- DRM: unplug timer is cancelled and refresh tokens carry a generation check (`e5feb828a`); hardware unverified.
- XWM clears a stale selection; layer-surface popups rescale (`45d958c22`).
- xdg popup grab (`020eda360`). Its lock regression is fixed in `471aca4bd`: lock dismisses the popup grab, clears clipboard history, cancels the switcher, and redacts titles and app ids on the bus and foreign-toplevel while locked.
- Panels redact task app ids on the bus while locked (`a1e859e19`).
- Layer-shell `keyboard_interactivity` (exclusive/on_demand) is honoured; focus is restored on destroy and never changed during lock (`17cf38c25`).
- Session bridge starts after the DISPLAY export so autostart runs, with bounded loginctl/systemctl probes (`ecad18a7b`, `899def69e`).
- Private ready-marker directory replaces the predictable `/tmp` path; dex and x11-utils become Recommends (`899def69e`).
- Behaviour change: portal Screenshot in non-interactive mode is now refused without consent. Trade-off: non-interactive callers that relied on silent capture now fail.
- flamewm-lock: the SlotRing release test was feature-gated and never ran by default; it now runs, and the `wl_buffer` non-exhaustive event is handled so `--all-features` tests compile (`7708bc5e9`).
- Exclusive layer-shell surfaces hold focus only while mapped; popup dismissal and grab no longer steal exclusive-layer focus; a subsurface press focuses the layer root (`7f6cf1414`).
- A stale swallowed shortcut key is cleared on release during lock and on logind pause (`443aae6cd`).
- Drag-and-drop icon is drawn at the pointer (`7e0726544`); its attach offset is still 0,0 pending the commit hook (OPEN).
- Matched-latency harness: XTEST injects into the correct display, winit motion is counted, stale helper binaries are rejected; fixture 17/17 (`a1fae7c41`). No valid pair yet: staged 0.2.33/0.2.34 binaries lack the winit counter.
- Reflow clamps the pointer to the output layout rather than the primary output, for multi-monitor setups (`553f8ca49`).
- Session registry entries carry process start time; dead sessions are pruned before capture so crashed values are never restored (`93025ddd8`).
- Verification: code and unit scope only, recorded per item in `docs/ENGINEERING_LEDGER.md` section D4. Runtime proof is UNVERIFIED for every item above. No cargo or git run in this writer pass.
- Limits: `cargo clippy --workspace --all-targets --all-features -- -D warnings` fails with 11+ pre-existing `flamewm-api` lints (toolchain drift, unchanged since `50f46ee21`, not churned). The v0.2.34 DRM+multi-GPU count of 7645 was not reproduced.
- No version bump. Hardware and live-session proof remains user-owned.

## 0.2.34 — rescan correctness and phase coverage

- Brightness direct writes fence older pending fallbacks; one sysfs read per key and a reused signal worker reduce input-path work.
- DRM error epochs reset on each new device loss, preventing permanent quiescence; stale watchdog fires no longer clear a live stall token.
- Polkit cancel-after-submit kills and reaps the helper and settles once on the UI path (bus-dismiss reap: see 0.2.35-unreleased); stroke damage emits merged row-run bands instead of per-pixel rects.
- Pointer and nested-submit phase probes cover the actual marquee path; `matched-latency` validity gate is clock-domain independent.
- Verification: default 182 suites / 7553 tests and DRM+multi-GPU 7645 tests pass.

## 0.2.33 — responsiveness and recovery milestone

- Shell no longer blocks on D-Bus when opening quick controls, retrying stale weather picks, or recovering the control bus; brightness keys use nonblocking logind writes with absolute deadlines and accumulate rapid presses.
- DRM recovery: vblank/frame_submitted gating with generation fences, generation-tagged removable timers, device-loss epoch quiescence, and per-output retry escalation with last-good-mode rollback.
- Lock screen survives WM crash via parent-death signal; portal ScreenCast advertisement removed so frontends can fall back; empty KDE_* identity no longer poisons coexisting sessions; polkit helpers reaped on every terminal path.
- Desktop selection now damages exact stroke-coverage symmetric difference (AA/scale/clip aware) instead of conservative rect rings; independent analytic oracle tests added.
- Profiler exposes p99 and gated phase-latency rings; `scripts/perf/matched-latency` measures paired ABBA input/dispatch/scene/flip latency, absolute CPU/wakeups/PSS with validity gates. Latency/PSS/visual proof pending execution.
- Verification: default 182 suites / 7549 tests and DRM+multi-GPU 7640 tests pass; seven non-Cargo gates pass. Hardware/live proof remains user-owned.

## 0.2.32 — X11 lock-state channel

- A single-instance X11 lock supervisor publishes `_FLAMEWM_SESSION_LOCKED` on the root window before spawning a lock child, keeps it set across respawn and the Loginctl path, and clears it only on confirmed unlock.
- Live-backdrop glass and wm-x11 switcher thumbnails read the property with bounded TTL, PropertyNotify invalidation and capture-time rechecks; cached pre-lock pixels are dropped synchronously and captures queue for after unlock.
- The channel is defense-in-depth only — X root properties are spoofable by any display-access client; this limitation is recorded with the runtime-evidence gaps.
- Verification: default 182 suites / 7518 tests and feature-enabled 7607 tests pass. Hardware and live-session limitations unchanged.

## 0.2.31 — lock-screen capture hardening

- Switcher thumbnails are gated on live lock state and cached pre-lock thumbnails are cleared on lock; dock backdrop refresh now skips locked sessions.
- Screencopy, rendering, input and PPM dump lock gates re-audited; X11-side glass and thumbnail capture deferred with a concrete root-property lock-channel design.
- An attempted arbitrary-client session-action gate was reverted because it would break legitimate logout until a lock-agent credential channel exists.
- Verification: default 182 suites / 7505 tests and feature-enabled 7594 tests pass. Hardware and live-session limitations unchanged.

## 0.2.30 — control error-path consistency

- Shortcut commits are deferred until persistence succeeds, so a failed save cannot leave live bindings diverged from disk.
- A failed lock-supervisor spawn now kills and reaps the just-spawned child; failed wallpaper-mean worker results clear publish flags so the next frame retries.
- D-Bus published/seen caches roll back on send failure, so an identical later state is delivered instead of being filtered as stale.
- Verification: default 182 suites / 7501 tests and feature-enabled 7590 tests pass. Hardware and live-session limitations unchanged.

## 0.2.29 — popup bounds, lock grabs and settings freshness

- Popup tracking is capped at 64 per surface, bounding per-commit popup scans against a hostile client.
- Keyboard move/resize grabs are cleared on lock; `CopyWithDamage` now gets a full-frame damage event and dead queued screencopy frames are skipped.
- Derived-only settings changes (wallpaper mean color) now update shell/notification glass caches even when the revision is unchanged; stale snapshots are still rejected.
- Verification: default 182 suites / 7496 tests and feature-enabled 7585 tests pass. Hardware and live-session limitations unchanged.

## 0.2.28 — locked-screen capture and hostile-client hardening

- Screencopy frames now use a one-shot failure flag; region and locked frames cannot be failed twice, and `lock()` drains pending copies. A frame created before locking is rechecked at `Copy` time, closing a TOCTOU path that could serve locked-screen pixels.
- Transient toplevel teardown is iterative (adjacency map + explicit stack), removing an O(N^2) scan and a stack-overflow DoS on deeply nested parent chains; close order and cycle handling are unchanged.
- Verification: default 182 suites / 7491 tests and feature-enabled 7580 tests pass. Hardware and live-session limitations unchanged.

## 0.2.27 — bounded queues and child reaping

- Pending DMABUF imports, screencopy copies and child-process registrations are now bounded; excess notifiers/copies are failed cleanly.
- DMABUF imports queued while the DRM session is paused/inactive are failed and cleared at the paint gate; child processes are reaped at spawn and in the pidfd watch error branch, bounding fd/zombie growth.
- A read-only review confirmed no double/never-fail path and that live children are not reaped.
- Verification: default 182 suites / 7481 tests and feature-enabled 7570 tests pass. Hardware and live-session limitations unchanged.

## 0.2.26 — in-place damage coalescing and runtime evidence

- `coalesce_bands` now compacts in place with an unstable sort and `coalesced_bound` detects the single-band case without allocating; coverage equivalence and cost-model decisions are unchanged.
- Added nested-winit and live terminal-client runtime evidence under the existing private-Xvfb harness; hardware presentation gates remain blocked by safety.
- Verification: default 182 suites / 7480 tests and feature-enabled 7568 tests pass. Hardware and live-session limitations unchanged.

## 0.2.25 — discovery wave and benchmark evidence

- DRM `frame_flags` drops `ALLOW_OVERLAY_PLANE_SCANOUT` on FlameWM's fullscreen-only scanout path (COSMIC precedent), saving an atomic TEST_ONLY per frame.
- Replaced the source-text sync test with a behavior seam and added a negative sweep-gating test; fixed a SIGCHLD race that ended the marquee bracket before the workload finished.
- Scroll/axis events coalesce into one `AxisFrame` per loop turn (Jay precedent); banded damage-region merging reduces the merged damage rect count with proven coverage equivalence. An unsafe axis focus cache was reverted after review found stale-focus risk on popup/layer map.
- Added a paired ABBA matched-marquee harness and evidence: six pairs show no statistically defensible composition-share gain (CI includes zero); documented read-only DRM preflight and evidence-based rejection of opaque damage culling.
- Verification: default and DRM+multi-GPU cargo checks clean; default 182 suites / 7479 tests and feature-enabled 7567 tests pass. Hardware and live-session limitations unchanged.

## 0.2.24 — test-only helper and popup buffer cleanup

- The owned `front_to_back_on` Vec builder is now test-only after the multi-GPU visitor migration; translucent popup tiles use a pooled thread-local buffer like the occluder list.
- Verification: default and DRM+multi-GPU cargo checks clean; 182 suites / 7473 tests pass. Hardware and live-session limitations unchanged.

## 0.2.23 — final hot-path allocations

- Multi-GPU offload feeds the scene visitor directly instead of collecting a `Vec<SceneItem>` per DRM paint; occluder and subsurface-children lists use pooled thread-local buffers; invalidation records are moved instead of cloned; lock-screen text coverage is reclaimed on every lowering exit.
- Verification: default and DRM+multi-GPU cargo checks clean; 182 suites / 7472 tests pass. Hardware and live-session limitations unchanged.

## 0.2.22 — last residual allocations and DRM output fix

- Fixed the output-index offset introduced in 0.2.21: DRM rows include the primary in both names and handles (offset 0), while debug/virtual rows include it only in names (offset 1); secondary monitors now resolve to their own output.
- Text mask coverage buffers are pooled and reclaimed after paint, removing a Vec allocation per lock-screen text run; nested dead-surface pruning now runs only on full scene rebuilds; syncobj drain no longer clones a WlSurface on the success path.
- Verification: default and DRM+multi-GPU cargo checks clean; 182 suites / 7467 tests pass. Hardware and live-session limitations unchanged.

## 0.2.21 — convergence allocation and correctness fixes

- Output lookup: `cached_output_index` now accounts for a prepended primary row, and frame callbacks resolve outputs by cached layout name rather than assuming DRM-aligned indices; fixes wrong-monitor routing in debug and virtual-output modes.
- Allocations: application catalog cache-hit returns an `Arc` instead of deep-cloning every entry; DRM cursor-output computes one name per paint and borrows the previous value; live-backdrop caches frame/stack slices as `Rc<[Window]>`; nested callback scratch buffers are reused.
- Ledger reconciled to one canonical feature status with symbol-first call sites.
- Verification: default and DRM+multi-GPU cargo checks clean; 182 suites / 7463 tests pass. Hardware and live-session limitations unchanged.

## 0.2.20 — two-rescan convergence pass

- DRM syncobj: removed write-only per-output acquire bookkeeping (Smithay blockers remain the sole gate), and `drain_pending_sources` now returns immediately for an empty pending list instead of walking the scene every frame.
- DRM frame callbacks use the same monotonic clock as the nested path; secondary-output lookup caches names, avoiding a String allocation per scanned output on commit.
- Nested frame callbacks reuse scratch buffers, cloning output names only on layout changes; grouping/order and the final cursor callback are unchanged.
- Ledger reconciled: one canonical status per feature ID, with wired/gate columns citing current call sites.
- Verification: default and DRM+multi-GPU cargo checks clean; 182 suites / 7456 tests pass. Hardware and live-session limitations unchanged.

## 0.2.19 — final residual cleanups

- Painted frames now feed the scene visitor directly instead of allocating a `Vec<SceneItem>` with cloned surface handles each frame; the capture path keeps its original helper.
- DRM syncobj drains resolve the per-output top surface once per pending batch instead of per source; dead test-only helpers in output/lock-cover modules are gated or removed.
- Verification: default and DRM+multi-GPU cargo checks clean; 182 suites / 7454 tests pass. Hardware and live-session limitations unchanged.

## 0.2.18 — final convergence candidate

- DRM syncobj: `fullscreen_top_on` now walks the scene front-to-back with early exit instead of collecting a `Vec<SceneItem>` per pending source/output on the paint hot path; an equivalence test compares it with the old Vec fold across layered, occluded and fullscreen scenes.
- Verification: default and DRM+multi-GPU cargo checks clean; 182 suites / 7454 tests pass. Hardware and live-session limitations are unchanged from 0.2.17.

## 0.2.17 — convergence rescout fixes

- DRM syncobj: a failed event-source registration now explicitly releases the client blocker and degrades to implicit sync, instead of leaving a transaction pending and freezing the surface.
- Hot commits: hidden-surface checks use a bounded 256-entry surface→window cache instead of scanning all toplevels and X11 windows on every commit.
- Cleanup: unreachable offscreen-delay machinery, its dead visibility field, and the unused cumulative DMA-BUF stats helper were removed; occlusion recomputation now runs only on scene rebuilds.
- Verification: default and DRM+multi-GPU cargo checks clean; 182 suites / 7453 tests pass. Hardware and live-desktop limitations are unchanged from 0.2.16.

## 0.2.16 — post-release rescout fixes

- DRM sync wait: a failed or timed-out fence wait can no longer be treated as `Wait` and queue an unpainted buffer; errors degrade to implicit sync, timeouts defer/fail, and only a signalled fence queues the frame.
- Frame scheduling: `frame_target` is updated only on `Draw` decisions and retry delays use the earliest owed output, so idle outputs no longer burn retries on a stale past target.
- Hot commits: pixel invalidations no longer perform window lookup, top-stack collection or O(n²) occlusion work; visibility is computed only for delay-eligible structural kinds.
- Bounded state: per-output scanout debounce accumulators are capped at 8 with stale-identity cleanup; the dead `PrimaryOutputs::clear()` helper was removed.
- Verification: default and DRM+multi-GPU cargo checks clean; 182 suites / 7451 tests pass. Hardware and live desktop checks remain unchanged from 0.2.15.

## 0.2.15 — deeper upstream porting pass

- KWin present-time guards: a present-not-before target prevents late reschedules from pushing a frame later; per-output render-time journals now bound sync-wait decisions instead of a fixed budget. Guarded frame targets are consumed by DRM scheduling and retries.
- wlroots/Sway primary-output attribution: surfaces are grouped by largest overlap and frame callbacks dispatch once per surface on their home output, with a bounded 256-entry cache invalidated by geometry/layout changes.
- wlroots scanout-feedback debounce: per-output 30-frame debounce with a bounded 8-entry pending-feedback LRU; the preferred buffer transform follows the installed hint. Interleaved compositing of one output no longer resets another output's debounce. Stale hints clear on geometry/transform/renderer changes.
- KWin delayed offscreen repaint: structural invalidations for fully occluded/offscreen items are deferred once by 33 ms; visible items, lock, screencopy and final state are never delayed.
- Verification: default and DRM+multi-GPU cargo checks clean; 182 suites / 7449 tests pass. Hardware VRR/scanout/multi-GPU, Firefox/Steam/logout and live-desktop CPU remain unverified; matched 1s marquee comparison found no statistically defensible gain (overlapping IQRs).
- Sway tearing test-then-fallback and a Vulkan backend remain rejected with pinned Smithay API evidence; Xorg/XWayland internals are incompatible with FlameWM's X11-client ownership.

## 0.2.14 — performance campaign: wired efficiency paths, no measured CPU gain yet

- Damage and invalidation: XWayland marquee strips are batched and a six-way damage cost model helper is called from the X11 strip path; render-core gained transform/scale/smear damage mapping with unit tests. The commit lane added a nine-kind `Invalidation`, so unified invalidation is implemented and wired.
- Buffers and GPU: DMA-BUF now has a bounded cache and snapshot with handler feedback; scanout feedback is installed after rung selection in `drm/outputs.rs`, refreshed in `drm/resume.rs`, and `take_import_cache_stats` is emitted by `profile.rs`. `GpuRuntime`/`GpuPool` are built in `drm/init.rs`, stored in `Drm` and used in paint via `multi_gpu::refresh`/`OutputRenderer` with a Glow fallback, invalidated on hotplug/resume. Direct-scanout eligibility and counters, overlay scanout flags and plane counters, VRR capability/transition gates and fullscreen restored composition are implemented. `wp_linux_drm_syncobj_v1` is created via `State::ensure_drm_syncobj` with `DrmSyncobjHandler`/delegate, blockers and implicit `EGLFence` fallback, still without hardware proof.
- Event-driven paths: the lock screen recycles render buffers/ribbons/wallpaper and uses event-driven input/tick; screenshot paths (clipboard, notification, portal, recording, UI, Wayland) were made event-driven. Applications catalog, terminal, settings persistence, desktop layout persistence, imageviewer header parsing and remote-FS transport gained caches, dedup/coalescing and bounded wake/buffer behaviour.
- Harness: the scoped screenshot-marquee benchmark now drives real 1s XTest input with tick-aligned PID capture and reports scoped composition shares (render 16.1% / wait 83.5%) on staged 0.2.13 binaries. That is not a patched-binary comparison, so no CPU gain is claimed; rebuild-and-compare is pending. See docs/perf-loop/CPU-CAMPAIGN-2026-12-07.md.
- Hardware-unverified: no runtime proof here for VRR, direct scanout, multi-GPU, overlay planes, hardware cursor, Firefox, Steam or logout; these stay blocked/unverified in docs/perf-loop/LIVE-MATRIX.md.
- Rejected with recorded evidence: a Vulkan backend (the pinned Smithay renderer is concretely GLES/EGL with no Vulkan renderer trait, plus a licence conflict), a full copy-free multi-GPU path (no renderer abstraction in Smithay 0.7; narrow DMA-BUF feedback moved to the DMA-BUF lane), and VRR hardware proof (no mode/VRR API in the pinned backend and no VRR monitor here). See docs/perf-loop/FEATURE-MATRIX.md.
- Verification: targeted `assistant+lock+applications` tests passed 314/314 after repairs. The compile gate and DRM/multi-GPU check found `paint_region`/`terminal` regressions that were repaired but have not been rerun; integration suites have no fresh run in this wave.

## 0.2.13 — SDDM-style logout ownership and stable Start flyout

- Logout: the session process no longer calls `loginctl terminate-session` itself. SDDM's helper reaps the session process and exits with its status, so terminating the logind session from inside made the helper die before reaping our exit 0 and produced the failure screen/cursor. Ownership now follows the local references: `.vendor/sddm-develop/src/helper/{HelperApp,UserSession}.cpp`, `.vendor/plasma-workspace/ksmserver/logout.cpp`, `startkde/startplasma.cpp`, `.vendor/lightdm-main/src/session.c` and `.vendor/cosmic-epoch/cosmic-session`. The wrapper cleans its own descendants, records `session_release owner=display_manager`, suppresses failure reports for a requested logout and always exits 0. The X11 wrapper follows the same rule.
- Start menu: a category hover was marked satisfied even when its flyout projection failed or was still pending, so fast sweeps across categories dropped the final hover and the second column never opened. Hover requests now carry generations; only a successful projection satisfies a note, and stale flyout rewrites no longer unmap/remap the surface.
- Verification: `scripts/tests/session-handoff.sh` 56/56, `wayland-session-matrix.sh` 150/150, `session-recovery.sh` 14/14, `x11-session-watchdog.sh` 12/12, 182 Cargo suites; real-binary nested logout with a failing activation-env restore exits 0.

## 0.2.12 — clean logout despite activation-environment restore failure

- On logout, logind tears down the shared systemd user manager while the wrapper restores the activation environment; `busctl UnsetAndSetEnvironment` can fail. The wrapper used to turn the compositor's clean exit 0 into exit 1 and print a `reason=activation_environment_restore_failed` session-failure screen. With a deliberate-logout marker present, that bookkeeping failure is now nonfatal; without a marker it still fails the session.
- Reproduced with the real compositor and a failing `busctl` stub: before `WRAPPER_RC=1` plus a failure report, after `WRAPPER_RC=0`, `stage=exit status=ok code=0`, no failure report. Regression R12 fails on the old logic.
- See docs/SESSION-LOGOUT.md.

## 0.2.11 — claim the XWayland compositor selection on every start

- `Props::claim_compositor` no longer gives up when `_NET_WM_CM_S0` has an owner. A stale selection from an earlier compositor could survive into the new session ("XWayland compositor selection already owned") and suppress the backdrop/ARGB handshake. The claim is now unconditional like wlroots, then verified. A real-binary nested logout now logs `XWayland ARGB compositor selection active`, consumes the marker and exits 0.
- `(EE) failed to read Wayland events: Connection reset by peer` is XWayland observing the compositor socket close during logout, not a session failure; it is reproduced in the nested test.
- See docs/SESSION-LOGOUT.md.

## 0.2.10 — logout returns to SDDM from nested fallback

- Wayland logout: a session that fell back from DRM to the nested/winit backend no longer skips `loginctl terminate-session`. The compositor could exit 0 and consume the deliberate-logout marker while logind and SDDM kept waiting, so the greeter never came back. Only genuinely non-graphical runs are left alone.
- Regression: `scripts/tests/session-handoff.sh` R11 reproduces a graphical nested fallback with a stub compositor and asserts `terminate-session` is called; it fails on the old logic and passes on the fix. Full handoff suite: 47/47 checks pass.
- See docs/SESSION-LOGOUT.md.

## 0.2.9 — polished polkit prompt with real account names

- Authentication prompt: identity rows are real, selectable buttons instead of a label-only `<select>`. Polkit's uid is resolved through `/etc/passwd`, so the prompt shows `linsaftw` / `enana` rather than `uid 1000`; the numeric uid is only a fallback when no account exists. Selection actions carry the index in the action name, so choosing another offered account works.
- Look: the card now uses the shared `glass-card` surface, tokens and accent components like the rest of the desktop, with proper rim, rounded chip identities and a primary Authenticate button. Surface colour, opacity and blur still come from the shared popup glass path.
- Prompt text explains that only the accounts offered by the system can authorise the request; "Error executing command as another user: Not authorized" comes from `pkexec` when a different account's password is used, not from the FlameWM agent. Precedent: `.vendor/polkit-kde-agent-1/IdentitiesModel.cpp` resolves uid to login name, `.vendor/polkit/src/programs/pkexec.c` for the error text.
- Verified: full Cargo check and 182 test suites pass, including the updated layout golden and new identity tests. Live graphical prompt and Steam authentication still require an authorised FlameWM graphical session.

## 0.2.8 — installable on current Ubuntu releases

- Packaging: `policykit-1` is no longer a hard dependency. It was only a transitional package, removed from Ubuntu 25.04 onward, which made the 0.2.7 .deb uninstallable on Ubuntu 26.10 and 26.04. The deb now Recommends `polkitd | policykit-1`: polkitd is present on Ubuntu 22.04 through 26.10 and is the actual authorization backend; the old name remains an alternative for older repositories. Without it the session still starts and only privileged prompts degrade.
- Font enumeration (`fontconfig`) and the xprop autostart gate (`x11-utils`) are also soft: both are optional tools with graceful fallbacks, not linked libraries.
- Dependency table, Arch PKGBUILD/.SRCINFO and the Ubuntu baseline are reconciled; the package-dependency contract test passes again.
- Verified: apt simulation on Ubuntu 26.10, package dependency contract, full Cargo check/test and a fresh baseline-container .deb build.

## 0.2.7 — real popup glass, Firefox corners, Steam/polkit, screenshots, explorer progress

- Popup glass: compositor-backed X11 popups no longer blur their own empty transparent buffer into an opaque black tile over the compositor's backdrop. Start menu, weather, Ark AI, usage, volume mixer, Wi-Fi, notifications, battery and calendar now show the configured surface colour, opacity and blur like the titlebar. The exact rounded silhouette is still published to the compositor, so corners stay clean.
- Firefox: CSD windows with a larger corner radius than the compositor no longer report a full opaque region; the transparent arc between the two radii shows the window behind instead of black pixels.
- Steam/polkit: the authentication agent registers its object path as a string (polkit's D-Bus signature), so registration succeeds, Steam's authorisation prompt works and the "no session for cookie" helper warning is gone. The deb depends on policykit-1 and recommends dbus-user-session and xdg-desktop-portal; polkit agent autostart and per-user directories are handled.
- Screenshot: captures use the compositor's screencopy instead of the XWayland root, so native Wayland windows are no longer black. The rectangle selector keeps its selection un-dimmed and labelled during the drag, with Esc/right-click cancel; window and recording paths prefer screencopy when the window can be mapped to an output.
- Explorer: folders, mounted places (including removable drives) and breadcrumbs accept file drops, with spring-loaded hover-to-open (700 ms). Transfer progress fills element backgrounds during a job and is published to the shell taskbar through KIO JobView.
- Permissions: unsearchable folders no longer abort a directory listing; entries stay visible and locked. Root-owned entries under FlameWM XDG directories are detected at startup with the chown fix, and the installer refuses to place a sudo prefix inside a home directory.
- Not verified live on hardware: popup blur, Firefox corners, Steam authentication, the selector overlay and drag interactions (nested/stand-in evidence only where noted).

## 0.2.6 — logout, session icons, glass, start menu search

- Logout: leaving the session from the Start menu returns to SDDM without the "could not start desktop session" recovery dialog (a deliberate logout is no longer treated as a crashed chain), and the recovery dialog's return-to-login action terminates the session instead of hanging. See docs/SESSION-LOGOUT.md.
- Session power: Sleep uses a moon icon, Hibernate is added with its own icon and only shows when the system can hibernate.
- Wallpaper: no white/pastel flash while the wallpaper loads; the background is black until it is ready.
- Start menu: the flyout is shown only once its rows and geometry are computed; empty categories are hidden (the rail is built from the installed apps); while searching, the results replace the category rail as a scrollable list and no flyout opens.
- Surfaces: one shared glass helper applies the configured surface colour, opacity and blur to every popup, the Start menu rail and flyout included (the Start menu was solid, the volume mixer had no blur).
- Not verified live: logout against a real SDDM session, hibernate on hardware, the Start search list and glass visuals (no input injection in the nested session).

## 0.2.5 — KDE-style start menu, Ark AI bubble wrap fix

- Start menu: one category column plus a flyout column that opens on hover, sized to its content (capped to the work area), Plasma-style rows and search field. New settings: `showAllProgramsButton` (off), `startInAllPrograms` (off), `showSearchBox` (off; the field appears when you type and hides again when emptied). Same compositor-owned translucent popup path as the other menus.
- Ark AI: short user bubbles no longer push their last glyph onto a second line; break-anywhere text now fits with the installed (paint) measure.
- Windows: the frame-body fill under decorated windows was a full rectangle, painting black triangles outside the rounded bottom corners; it is now cut out of the corner squares so the windows and desktop behind show through. Seen fixed in a nested capture (xterm over Ark AI).
- Media and AI usage popovers now get the same translucent fill and compositor blur as Start and the context menus (they were fully transparent).
- Start menu: the category rail and the flyout are now two separate glass popup surfaces (KDE Application Menu style) instead of one merged element; flyout aligned to the hovered row.
- Notification centre popup gets the same surface fill and blur as the network popup.
- Perf: XWayland marquee drag and titlebar button hover only damage the changed edge strips or button rects (precise damage, stable backdrop stamps). See docs/PERF_TECHNIQUES_2026-12-06.md.
- Not verified live (no input injection in the nested session): the Start flyout placement and glass, notification popup glass, CPU reductions on hardware, popup corners, Firefox CSD corners.

## 0.2.4 — popup translucency path, efficiency pass (~300 redundant updates removed)

- Popups: every translucent popup (taskbar and desktop context menus, volume mixer, start menu, quick controls) goes through one compositor-owned path: transparent buffer, exact rounded X shape (no black corners) and a non-zero corner radius so the compositor always draws the blurred tile. Not verified live on hardware.
- Efficiency: second and third read-only audit passes over wayland (state, input, drm, xwayland, protocols, render), render-core, render-x11, shell, desktop, wm-x11, ui runtime and libraries. About 300 ledger entries in docs/perf/LEDGER-*.md; technique names in docs/PERF_TECHNIQUES_2026-12-06.md. Not measured on hardware.
- Fixed in review: a binary-search row span that broke on oversized corner radii (reverted), an audio wheel guard for unavailable audio, a cursor lookup borrow.
- Not yet fixed or verified: Ark AI blur, Firefox CSD corner transparency, titlebar pass-through.

## 0.2.3 — desktop popups, drop dialog, taskbar menu, fullscreen pointer, terminal fallback, idle CPU

- Desktop: while a marquee drag is live the downloads organizer and widget refresh wait, so the pointer path gets the cycles; they resume on release.
- Rubber-band drag repaints only the four edge strips of the moved or resized marquee, flushed once per frame, and no longer rebuilds the desktop shape mask each frame. Xvfb drag, 5 s ticks: 251 before, 28 after (X server 226 to 14).
- Wayland: windows that draw their own titlebar (Firefox) no longer reserve the titlebar band on maximize, snap or drag, and ignore their declared opaque region so rounded transparent corners blend instead of painting black. Translucent popups no longer bake a wallpaper-only backdrop, so their corners show the windows behind. Menus repaint only the changed region. Scene repaints are capped at the output refresh (at most 60/s) and move/resize grabs repaint only when the rect changed. Not yet measured on hardware.
- Desktop: Move/Copy/Cancel dialog on file drop (popup window, off-thread, atomic move with no duplicate on refusal); clicking empty wallpaper deselects; entry menu, sticky menu, widget menu and convert wheel are popup windows above applications; stray overlays at startup hidden.
- Popups: first paint no longer waits for a pointer move (event queue drained after map).
- Taskbar: drag-hover over an entry activates it after 1 s (X11 verified on Xvfb); context menu has no Activate row, pin/unpin use pin icons above Close.
- Explorer: editable path bar, lock badge, permission popup, atomic move.
- Fullscreen games: pointer lock hint warp, relative-motion routing, click mapping through fullscreen stretch; hardware cursor preferred on DRM with software fallback (`FLAMEWM_CURSOR`), motion paced per frame.
- Terminal: per-character Xft fallback, braille and Powerline glyphs, drop paste.
- AI usage widget hidden when no login is configured; white ChatGPT logo.
- Weather: the taskbar icon refreshes on its own every 5 minutes (setting `weatherRefreshMinutes`, 1 to 60).
- Idle CPU: occlusion and damage work, composition measurements in docs/perf.
- Not verified live: Wayland drag over the dock strip, pointer lock in a real game, hardware cursor on the Coradir machine, Firefox download/weather popups, Firefox snap titlebar, Bay Trail battery, DRM exit 134 root cause (panic forensics exist; no capture), widget gallery and config panel remain in the desktop document (not yet popups), architecture guard not run from the agent session.
- Decision: no systemd user unit shipped (docs/PACKAGING-PRIORITY-DECISION.md).

## 0.2.2 — titlebar buttons, popup corners, widget menu, Firefox, terminal

- Terminal: text no longer carries the default drop shadow (`--text-shadow:none` in the terminal document); test asserts no shadow in the paint tree.
- Startup: the add-widget menu, gallery and config panels are hidden at launch (they painted at the left edge as transparent surfaces) and open only on demand.
- Widget gallery: entries sit in a clipped scroll list with a scrollbar and clamped wheel scrolling instead of overflowing the panel.
- Titlebar: no circle behind close/minimize/maximize at rest, only the icon; the hover circle is antialiased (4x4 supersampling) and concentric with the icon, with the missing left/top rim fixed and whole-pixel glyph origin on X11. Wayland control glyph is now 16 px (was 13), matching X11.
- Popups: transparent rounded corners of context menus, volume, wifi, start menu and other popups reveal the windows behind (Wayland: popup backdrop tile masked by the published corner radius; X11: live-first backdrop like the dock).
- Firefox and other CSD clients: Wayland xdg-decoration now honours a client-side request (it always answered server-side), so no FlameWM titlebar; X11 policy unchanged (Motif hints, GTK frame extents) and documented/tested.
- Not verified on hardware or in a live session: any of the visual items above, Firefox runtime behaviour, and the 0.2.1 D-Bus fix on the affected laptop.

## 0.2.1 — fix compositor abort (exit 134) on login; reliability safeguards

- Fix: the logind system bus used `Channel::watch()` without enabling watch tracking, so native Wayland aborted with SIGABRT right after output init on real logins. `SystemBus` now enables and verifies the watch descriptor; a connection without one is a startup error. Regression test talks to an isolated `dbus-daemon`. `BusPump` verifies the descriptor too; applications/polkit connections moved onto it; a lint forbids new raw D-Bus channels outside `flamewm-dbus-reactor`. A bounded-turn backlog stall in the pump is fixed.
- Wayland safeguards: steady-state pageflip watchdog (1 s stall log, bounded recovery); legacy-KMS retry when every format rung is rejected; linear scanout rung; primary GPU removal/re-add hotplug; bounded wait for an inactive own session; devices released on failed open; typed logind bus failure (watch dropped, no spin); PrepareForSleep recorded; udev GPU-list and bad-keymap/seat-input degrades; session lock global created on demand.
- Settings: sidebar search keywords, Enter opens first match; surface padding and widget opacity painted; font preview in the chosen family.
- Docs: `RELIABILITY-PARITY.md`, `RELIABILITY-AUDIT-WAYLAND.md`, `RELIABILITY-AUDIT-DBUS.md`.
- Not done / unverified: robust EGL context and reset-status check, dumb-buffer rung, VM quirk degrade (detection only), PrepareForSleep quiesce, XWayland `xwm_state` expect. Nothing here is verified on the affected laptop's hardware.

## 0.2.0 — Wayland startup that cannot hang, iNiR styling, font picker

- Wayland startup: DRM EBUSY/EACCES retried every 100 ms for up to 5 s; logind session resolved by PID (fixes the "not an active user session" misparse); CRTC assignment by bounded backtracking; per-format DRM compositor ladder; headless only with `FLAMEWM_WAYLAND_HEADLESS=1`; exit line `FLAMEWM-WAYLAND-EXIT`.
- Session chain: drm, nested (verified parent only), then the plain-text recovery screen. No X11, Xvfb or safe-mode stage in the Wayland chain; owned-process cleanup by session token; bounded watchdog; env sync only after the first presented frame.
- Hardening: shared bounded-subprocess helpers, bounded reaps, last-gasp panic log, dependency inventory (`flamewm-session --check` reports each missing program with install hints), no `unreachable!` on the supervisor path.
- Design: iNiR-style glass cards, chips, pill search and circular buttons shared through `ui/base/components.css`; new Settings option `appearanceStyle` (default | inir) and `cornerRadiusPx` (0-32); thin slider rail; restyled launcher and widgets. The taskbar is unchanged.
- Fonts: searchable, grouped (system, `~/.fonts`, `~/.local/share/fonts`) font picker; Wayland glyph font name is now escaped for `fc-match`; blank `fontFamily` falls back to the default.
- Packaging: `xvfb` no longer declared; `fontconfig` and `hicolor-icon-theme` installed by `install.sh`.
- Known limits: font preview is not drawn in the chosen family; not yet verified on the affected laptop's hardware or a real display manager. See `docs/SESSION-RECOVERY.md`.

- Feature: Settings > Fonts > Font family steps through every installed family (`‹` previous, `›` / the name next, wrapping) instead of three built-in names. The list comes from `fc-list` (3 s bound), so `/usr/share/fonts`, `/usr/local/share/fonts`, `~/.local/share/fonts` (honours `XDG_DATA_HOME`), `~/.fonts` and fontconfig-configured directories all count; without fontconfig the font directories are scanned by file name. The current family and the three defaults are always listed. A `fontFamily` written through the control path is accepted as typed.
- Fix (X11): family names containing `-`, `:`, `,`, `=` or `\` were cut short in the Xft pattern and silently resolved to another font; they are now escaped.
- Fix (Wayland software glyph path): the chosen family now reaches the renderer (resolved with `fc-match`, accepted only when fontconfig really has that family); before, the fixed IBM Plex / Noto / DejaVu candidate list was always used. The Wayland titlebar font (`flamewm-wm-wayland/src/font.rs`) still uses its fixed candidates.
- Tests: `installed_fonts` (parser, de-duplication, wrap-around, `~/.fonts` and `~/.local/share/fonts` scan), Xft pattern escaping, `fc-match` answer parsing.

## 0.1.9 — Bounded startup failure and recovery

- Session: a failed session now ends at a plain-text recovery screen (`flamewm-session-recovery`, no compositor or X needed): reason, log paths, "Press Enter to return to the login screen". Enter, EOF, hang-up, TERM or the timeout (`FLAMEWM_RECOVERY_TIMEOUT_S`, default 90) return to the display manager. Safe mode no longer starts an invisible Xvfb or an interactive shell unless `FLAMEWM_SAFE_ALLOW_XVFB=1` / `FLAMEWM_SAFE_SHELL=1`.
- Wayland: `stage=ready` only after a presented frame with a reachable socket (env sync is its own `stage=envsync`); the duplicated `--backend=drm` is gone; the failure report keeps the compositor's raw last output; fatal signals (SIGABRT/SEGV/BUS/FPE/ILL) write a raw backtrace to the session log and keep the exit status (exit 134 is now diagnosable).
- X11: a session that never writes its ready marker is stopped after `FLAMEWM_X11_READY_TIMEOUT_S` (default 90, 0 disables): TERM, grace, KILL on that pid and its children, exit 124, then safe mode and the recovery screen. Keyring, systemctl, busctl, dbus-update-activation-environment and xrandr calls before the window manager are limited to 5 s.
- Packaging: `xvfb` and `xterm | x-terminal-emulator` are Suggests (opt-in safe mode); `x11-utils` moved to Recommends; Arch optdepends match; the wrapper derives the session binary path from its install prefix.
- Tests: `session-recovery.sh`, `x11-session-watchdog.sh`, `fatal-signal.sh`, abort-before-frame matrix case. See `docs/SESSION-RECOVERY.md` (includes the target-machine acceptance procedure). Not hardware-verified: the causes of the Kubuntu 26.04 SIGABRT and X11 black screen are still undiagnosed.

## 0.1.8 — Install and startup reliability (Ubuntu, Lubuntu, Kubuntu, antiX, MX)

- Packaging: new `postinst`/`prerm`/`postrm` (x-session-manager alternative, cache refresh, clean purge); `Installed-Size` and `md5sums`; normalised file modes; glibc floor 2.35 (Ubuntu 22.04 builder) so 22.04 installs; `libpam-modules`, `xkb-data` in Depends; elogind/xinit/xorg/seat fallbacks and fonts/polkit/`dbus-daemon` in Recommends; mimeapps shipped via alternatives; arch-aware package scripts; portal backend fallbacks.
- Session: both session wrappers re-exec under bash from dash, create a private `XDG_RUNTIME_DIR` without logind, survive empty or read-only HOME, skip the DRM stage without a logind seat or when another compositor holds DRM master, skip nested without a parent display, attach only to own-uid live X sockets, chain from x-session-manager/startx (`flamewm-startx`).
- Startup: integrations (D-Bus, Pulse), application catalog and bad bundled fonts degrade instead of aborting; corrupt settings are quarantined on X11 and Wayland; staged failure records for the reactor, icons, wake fds and Wayland core stages.
- Tools: `flamewm-doctor` diagnoses missing libraries, session files, portals and PAM with apt fix lines; `docs/INSTALL.md` troubleshooting; goal and ledger in `docs/goals/`.


## Unreleased — Wayland session stops poisoning shared KDE/keyring environment

- Fix: the Wayland wrapper pushed `KDE_FULL_SESSION=`, `KDE_SESSION_VERSION=` and `KDE_SESSION_UID=` (empty) into the shared D-Bus and systemd user environment, and on exit "restored" absent keys as empty. Present-but-empty KDE variables break presence checks (Chromium/Electron secret-storage selection, yt-dlp, KWallet/ksecretd discovery) in every other session sharing that manager. The wrapper now only drops them from its own environment and never writes them, or any empty value, to the shared managers, so an existing Plasma/ksecretd session keeps its own values. Reference: freedesktop `dbus-update-activation-environment` cannot unset, so the only safe write is a known value.
- Scope: FlameWM only reads wallet state (`isOpen`); it never starts, resets or writes a wallet.

## Unreleased — Wayland session fails loudly without Xwayland

- Fix: the native Wayland session used to continue as an empty black compositor when Xwayland was missing or failed to start, because the shell and desktop are X11 clients that only launch once XWayland is serving. The wrapper now stops the compositor, prints the missing package (Debian `xwayland`, Arch `xorg-xwayland`, Fedora `xorg-x11-server-Xwayland`) on the VT and in the durable failure report, and exits 3 (`reason=xwayland_unavailable`). Nested backends are unchanged.
- Packaging: Debian `Depends` adds `libsystemd0` (linked by the compositor), `libegl-mesa0` and `libgl1-mesa-dri` (EGL/GBM driver stack; `libegl1` alone is only the GLVND dispatcher and fails on minimal installs).
- Tests: `xwayland-unavailable` case in `scripts/tests/wayland-session-matrix.sh`.

## Unreleased — Start menu All Programs view

- Feature: Start has an All Programs toggle above search. It switches the category rail to one alphabetical list with letter headers (Esc or Backspace on an empty query returns to Categories).
- Setting: `showAllProgramsByDefault` (default off) opens Start in All Programs. It is in the Taskbar settings page.
- Limits: the renderer accepts no at-rules, so the view change has no slide animation and no reduced-motion query. The list scrollbar stays hidden; a projected 3px scroll thumb on the right edge shows position instead.
- Style: letter headers in All Programs use a smaller, bold accent letter (projected per slot; no class or hover-free state is available, so the hover fill comes from the shared highlight pass).
- Scope: switching the desktop session (Xfce, KDE) is out of scope. FlameWM is a desktop environment; the display manager picks the session. See `docs/SESSION_SCOPE.md`.

## Unreleased — Tab reaches terminal TUI apps (guard)

- Tests: a Wayland model test pins that bare Tab, Shift+Tab and Ctrl+Tab are not bound, so they are forwarded to focused clients such as Claude Code and opencode. Only Alt+Tab and Alt+Shift+Tab are compositor chords. Static review found no swallowing path. A live repro was not possible in this environment (no key-injection tool scoped to a nested session), so no behaviour change is claimed.
## Unreleased — browser-copied text pastes into Alacritty and other terminals

- Fix: text copied in a browser that offers only `text/plain` was kept by the compositor and re-published under that one mime, so a terminal asking for `text/plain;charset=utf-8` (Alacritty) saw "no text selection offered" after the browser closed. Valid UTF-8 text is now re-published with every text target (`text/plain;charset=utf-8`, `UTF8_STRING`, `text/plain`) and served for each. Non-UTF-8 text is still offered only under its own mime. Precedent: `.vendor/cosmic-epoch/cosmic-files/src/clipboard.rs` (offers `text/plain` and `text/plain;charset=utf-8`; skips non-UTF-8).
- Repro evidence: `.agents/runtime/paste/` (owner offers `text/plain`, exits; reader requests UTF-8: before `run1` reader exit 1, after `fixed-textplain` exit 0).
## Unreleased — window outline rounds like surfaces

- Fix: Wayland window outline strips are placed at `physical_point` (rounded physical pixels, the surface rule) instead of unrounded `f64` scaling, so the 1px ring no longer lands off-by-one at fractional scales. Guard test: `render::mod::physical_point_guard`. The "dark border along the bottom" report is not yet reproduced: nested winit capture did not paint the compositor window, so the client-buffer-shorter-than-frame hypothesis remains unverified.

## Unreleased — Wayland session no longer labelled experimental

- Docs: the README badge, Features and Sessions tables, the Status section and the Wayland known limitations no longer call the Wayland session experimental or in development. The Wayland session is owner-reported working on a real laptop. CI has not re-verified it, and the X11 session stays the default.
- Docs: `docs/WAYLAND_PLAN.md`, `docs/INSTALL.md` and `docs/PACKAGING.md` replace "no Wayland login on record" with the owner report and mark which validation items are owner-reported.
- Tests: Wayland model tests cover right, bottom, bottom-right and top-left `Grab::Resize` edges with minimum clamping. A shell event-router test covers the taskbar middle-click drop.

## Unreleased — widgets draw no surface by default

- Change: desktop widgets (clock, weather, system and the others) draw their text and graphics directly on the wallpaper. No fill, blur or backdrop is requested unless the card's `surface` option is on. Absent key = off; saved `surface=1` keeps its value.
- Settings: each widget's settings menu has a `Surface` toggle (off by default). Custom surface, colour and opacity rows appear only while it is on, and then use the shared surface settings as before.

## Unreleased — configurable titlebar double-click

- Feature: `FLAMEWM_DRAG_MODIFIER=alt` moves windows with Alt+drag and resizes with Ctrl+Alt+right-drag; default `super` is unchanged. Settings: `docs/WM_POINTER_SETTINGS.md`.
- Feature: `FLAMEWM_TITLE_DOUBLE_CLICK=off` makes a titlebar double-click do nothing. The default `maximize` keeps the existing behaviour. Settings: `docs/WM_POINTER_SETTINGS.md`.

## Unreleased — session keyring for Chromium-family browsers

- Fix: browsers lost cookies and logins when switching between Plasma and FlameWM, because Chromium chose a different password store (basic-text under `XDG_CURRENT_DESKTOP=FlameWM`, KWallet under Plasma). Root cause and design in `docs/SESSION_KEYRING.md`.
- The session overlay now gives Brave, Chromium, Chrome, Vivaldi, Edge and Opera launchers the KWallet identity; `ksecretd` counts as KWallet 6; gnome-keyring is started when no KWallet exists; a missing keyring is logged once.
- Known: Electron apps and hand-started browsers still need `--password-store=kwallet6`.

## Unreleased — translucent black by default

- Defaults: `reduceTransparency` now defaults off. Every surface (taskbar, Start, popups and menus, window titlebars and chrome, app windows, OSD, desktop widgets) is translucent black at 75% (`surfaceOpacity` 75, `surfaceColor` `#000000`, `glassOpacityPercent` 75). Blur keeps its existing default (70%). One owner: `flamewm-api` `settings_groups` (`DEFAULT_SURFACE_COLOR`, `DEFAULT_SURFACE_OPACITY`, `DEFAULT_GLASS_OPACITY`), read by `flamewm-platform` `ProductSettings::default`, the glass and surface groups, and the shared consumers.
- Tint: the regular glass tint follows `surfaceColor` only when the Surfaces custom switch is on; otherwise it is neutral black with zero chroma. Light text stays on black glass.
- Glass opacity range widened to `glassOpacityPercent` 4..=100 (was 4..=42) so the default 75% reaches the regular glass and the taskbar.
- `reduceTransparency=true` remains the flat toggle: opaque, no blur. Saved user values are kept.
- Liquid Glass presets are unchanged and still write their own tint and opacity.
- Tests: default expectations moved to 75% black; flat paths opt in explicitly with `reduceTransparency=true`.

## 2026-11-05 — Version 0.1.7: volume ack, finder/imageviewer, test repairs

- Audio: one volume-cap owner; audio helper bounds writes and PulseAudio acknowledges success; desktop dedupes output-layout refresh.
- Light theme: Wayland ink, nav hover/pressed fills, `--text-secondary`/`--rim` projected per appearance.
- Finder: placeholder tick moved onto the reactor deadline (idle wakes 0.40 to 0.20/s). Imageviewer: prefetch on its own thread, open latency during prefetch 1.1 s to 0.5 s.
- Tests: wm-x11, shell, desktop and tools expectations follow the theme-follow surface default and shared accent constant.
- Wayland titlebar follows `appearance`: Light paints the Light panel material with contrast-picked ink (code and unit tests; no Light runtime screenshot yet).
- Known: Task Manager muted columns low-contrast in Light over dark wallpaper (Light glass is 5% opacity, so no dark ink reaches 4.5:1 there; needs a glass/backdrop decision).

## 2026-11-05 — Version 0.1.6: deferral, wake and light-theme pass

- Settings progressive disclosure: 13 "Custom ..." switches hide grouped options; off uses defaults; accent default #3DAEE9.
- Startup: terminal first paint no longer waits on GetSettings (2.3 s to 0.25 s mapped); late backdrop install; explorer streams large directories (first rows in ~1.4 ms); thumbnail queue prioritises visible rows; archiver lists off the UI thread.
- Wakes/CPU: task-manager wake storm fixed (470 to 28/s), sampler 2.5x cheaper; desktop skips no-op wallpaper repaints; debounced settings persistence; shell shortcut creation off the event loop.
- UI: keyboard focus ring (archiver, Settings) with text-field/recorder capture; Light theme ink for Settings, Explorer, titlebar; contrast-picked on-accent labels; Light taskbar legibility.
- Fixes: volume/brightness keys no longer report an unavailable device as success (issue #18 OSD path); render-x11 test fixes.
- Known: Wayland titlebar still paints Dark ink in Light; three flamewm-wm-x11 tests fail on main (chrome surface colour, accent default).

## 2026-11-03 — Debian 12 / antiX runtime baseline

- The released `flamewm_0.1.4_amd64.deb` could not install on Debian 12 "bookworm" or antiX 23: its payload binaries required `GLIBC_2.43` (and `flamewm-session`/`flamewm-screenshot` `GLIBC_2.39`) because they were compiled on a newer host, while the control file advertised `libc6 (>= 2.36)`.
- `packaging/target-baseline.toml` is now the single place that names the oldest supported runtime (Debian 12 "bookworm", glibc 2.36, image `debian:12`). The packaging scripts and the CI deb lane read it; no glibc or image version is repeated elsewhere.
- New fail-closed gate `tools/flamewm_glibc_baseline.py` reads each ELF's required symbol versions (`readelf --version-info`, `objdump -T` fallback), compares them as integer tuples (so `GLIBC_2.2.5` correctly ranks below `2.36`) and exits 1 naming every offender. `scripts/package` runs it on every `.deb` it builds, so a newer-glibc payload can no longer be published quietly.
- `scripts/build-deb` detects the host glibc and re-executes itself inside the pinned baseline container (docker, then podman) when the host is newer; `--native` is the documented escape hatch and fails the gate. `scripts/dev-deb` keeps the local fast lane usable and prints a NOT FOR PRODUCTION notice.
- The Debian `libc6` dependency is rendered from the baseline file (`libc6 (>= @GLIBC@)` in `control.in`), and the CI deb lane runs `./scripts/build-deb` instead of a native Ubuntu build. Version 0.1.5.

## 2026-11-03 — Honest whole-session memory benchmark

- `tools/bench_mem.sh --session` measures a complete session: every FlameWM process, the Python `flamewm-desktop-services` companion, and the X server that owns the display, with PSS and RSS per process plus core/application/FlameWM/server/session totals. It declares a resolution (default 1920x1080) and an application count (default 3, optionally launched), and prints a `measured=`/`excluded=` manifest naming every process it left out and why.
- `flamewm-desktop-services` can no longer be silently missing: the output prints `desktop_services=present pid=N` or `ABSENT`, and marks the total `PARTIAL` when it is absent.
- An XFCE or IceWM baseline is measured the same way when its binaries exist and a baseline display is supplied; otherwise the script prints `SKIPPED` with the missing dependency and never fabricates a comparison.
- The per-process listing keeps its output, but no longer loses long process names: names are resolved through `/proc/<pid>/exe`, so `flamewm-settings`, `flamewm-explorer`, `flamewm-xsettings`, `flamewm-desktop-services` and the other names longer than 15 characters are found. `pgrep -x` alone returned zero matches for those and for the bridge.
- `docs/PERFORMANCE.md` and `README.md` now state the scope of each memory figure (nested Xephyr, 1280x800, no apps, X server excluded, PSS versus RSS) and record that no XFCE/IceWM comparison has been measured, so no superlative claim is supported.

## 2026-11-03 — Wayland workspaces, rounded corners, Night Shift, guard

- Wayland workspace clicks work. The compositor now publishes `WorkspacesSnapshotChanged`/`WorkspacesChanged` like the X11 runtime, so the pager and task strip learn the active workspace; the persisted `workspaces.count` is adopted instead of a compiled-in 4, and the snapshot revision advances on every switch.
- Window corner rounding reaches all four corners on X11. The client mask is sampled from the frame's own span rows (it used to derive its arc from the client height, one row above the frame's), and a titlebar-less frame rounds the client's top corners too.
- The render backend variables are honest: `FLAMEWM_RENDER_PROVIDER` is now a real alias for `FLAMEWM_X11_RENDER_PROVIDER`/`FLAMEWM_WAYLAND_RENDER_PROVIDER` instead of appearing only inside log lines, and a rejected request names the variable that was read. One parse decides both the ARGB visual and the provider.
- Selection-drag latency: the desktop surface uses the incremental region painter by default, so dragging the marquee across empty desktop repaints the moved rectangle instead of the whole wallpaper. Other windows keep the opt-in (`FLAMEWM_RENDER_REGION`), so the terminal regression that made it opt-in stays protected.
- New Night Shift / blue-light filter on the Displays page: a warmth slider, a Night Shift switch, and an optional schedule with start and end times (windows may wrap past midnight). X11 uploads a real RandR gamma ramp per CRTC; the Wayland compositor paints an amber veil instead, because Smithay exposes no DRM gamma, and says so.
- `flamewm-remote-fs` finally lists and stats trees under an extended ACL: `ls` appends `+`/`.`/`@`/`*` after the mode bits, which the strict ten-character parser rejected, so every entry in such a directory failed.
- `tools/architecture_guard.py` is now enforced: `scripts/check` and CI run it, coverage is derived from every manifest under `crates/` (52 crates, not 26), and a `remove_by` that is malformed or already expired is a hard error. The 72 current breaches are ratified as exact-path ratchets with deadlines at 0.2.0/0.3.0.

## 2026-10-31 — Shadows removed

- Window shadows are gone: the frame shadow and the Liquid Glass surface drop shadow no longer paint or cost CPU. The `windowShadows` and `surfaceShadowPercent` settings are removed from Settings and the control wire. Existing config files still load; these keys are ignored and kept in the file.
- Cursor shadow and text shadows are unchanged.

## 2026-10-29 — Widget grid

- The widget grid covers the whole primary work area: columns and rows are computed from the usable area, and cells stretch so the grid fills it edge to edge inside a 16px margin (8px gutters). Cells are close to square (target about 104px at 100%). The grid recomputes on resolution, scale, taskbar size or position, and output changes; widgets reflow proportionally.
- Drag and resize snap to any cell. Dropping a widget on a same-size widget swaps them; otherwise the dropped widget takes the nearest free cell. Lock Position is respected.
- While a widget is dragged or resized, every grid cell shows a faint outline. The outlines are removed on release and cost nothing while idle.
- The drag ghost is accent-tinted on a valid cell (including the nearest free cell after a collision) and error-tinted when nothing fits.
- Custom widgets can be 1x1, 2x1, 2x2, 3x2 or 4x2 cells. Other kinds keep their own allowed sizes; a size they do not allow snaps to the nearest one.
- Widgets resize only from their borders and corners. Dragging the left or top edge moves the anchor cell; the opposite edge stays fixed. Sizes snap to the nearest allowed span for the kind and are clamped inside the grid. The circular resize handle and the right-click "Size" rows are removed.
- Widget settings start at the system defaults. "Custom accent" and "Custom surface" are off by default; turning one on reveals its colour rows. Clock date size, corner radius and per-card backdrop blur are no longer options: cards use the global blur and a fixed radius. Existing settings migrate: an explicit accent turns Custom accent on, and `inheritSurface=0` turns Custom surface on.
- Known limit: the widget layout is kept for the primary output only. Widgets are not stored per output, and the grid is not laid out on secondary outputs.

## 2026-10-29 — Glass settings polish

- The taskbar material now inherits the shared surface glass by default (fill, opacity and blur match windows, widgets and menus). `taskbarMaterialMode=blur-only` and `custom-tint` still work when chosen explicitly; existing settings files keep their stored values.
- The "Glassify contrast zones" option is removed. Contrast zones are always glassified; `glassifyContrastZones` in an old settings file is ignored.
- Settings group zones use a 20% black overlay on glass. With Reduce Transparency they become a solid, darker shade of the window colour.

## 2026-10-29 — File wheel audio and video conversion

- The file wheel now offers audio (MP3, M4A, WAV, FLAC, OGG, Opus, AIFF, WMA) and video (MP4, MOV, MKV, WebM, AVI, WMV, GIF, MP3 export) conversions. They run through ffmpeg, which is detected at runtime; without it these entries are not offered. Outputs are saved beside the original under a free name, and the original is never replaced.
- Media conversion checks the ffmpeg encoders before offering a target, and the media time limit is now 30 minutes.
- The file wheel has three modes: Convert, Tools and Actions. Hold Shift, Ctrl or Alt while hovering to pick a mode, or click the hub to cycle. Tools offers image (resize, JPEG, strip metadata, rotate, grayscale via ImageMagick), audio and video presets (ffmpeg), ZIP and SHA-256. Actions offers Open, Reveal, Rename, Create Shortcut, Trash.
- Subtitle files (SRT and VTT) convert between each other.
- Tools also offers tar.gz archives, and Extract for ZIP and tar.gz files (into a new folder beside the archive; existing files are never replaced).
- Keyboard: with the wheel open, Tab cycles the mode and digits 1 to 8 pick a segment. Escape stops running conversions and tools.
- Wheel look: rounded wedge corners, a centre hub that shows the mode name, and an accent-colored glow around the highlighted segment.
- `appearance=light` in settings now selects the Light glass preset for menus and the wheel when no explicit glass values are set.
- Not yet included: drag and drop onto the wheel, a progress readout for media jobs, per-segment icons, sound on hover, and arrow-key selection (arrow keys are not delivered to the desktop as text).

## 2026-10-28 — File finder

- Add `flamewm-finder`, a glass file search window over a bounded filename index. Open it with Super+F or Ctrl+Alt+F; a second press or Escape closes it.
- The finder searches file names and paths, with filters `type:`, `in:` and `~`. Results show as a list, or as a grid of tiles with Left, Right, Up and Down; Ctrl+G switches a result list to tiles. The home view shows recent files as tiles.
- Type `>` or `/` for commands (keyboard help, duplicate files, index setup, home folder), and `@` for folder scopes.
- Super+F now opens the finder. WindowFullscreen's default moves to Super+Shift+F. Saved shortcut settings are kept as they are, so a saved fullscreen binding on Super+F keeps it and the finder then uses Ctrl+Alt+F only.

## 2026-10-28 — Desktop widgets, window margin, GPU rendering and one dist directory

- Add desktop widgets: time and date, CPU and memory ring gauges, a media player and a custom text widget. Add them from **Add Widgets** in the desktop menu (a gallery with a preview of each), drag to move, drag the corner grip to resize, and right-click to configure, lock or remove. Every widget has its own settings (elements on/off, sizes, colors, alignment, background, radius) and they are saved in `~/.local/state/desktop-widgets.state`.
- The custom widget takes `%username%`, `%hostname%`, `%time%`, `%date%`, `%weekday%`, `%cpu%`, `%memory%` and `%uptime%`, and MiniMessage-style tags such as `<white>`, `<red_background>`, `<#8cc8ff>`, `<bold>` and `<reset>`.
- Add the `windowMargin` setting (default 2 px, 0 to 32): snapped and maximized windows keep that gap from each other, the screen edges and the taskbar, and the snap preview shows the same rectangle.
- Add the `renderAcceleration` setting (CPU or GPU, under Appearance). CPU and GPU implement one pixel backend; GPU runs backdrop and menu blurs through OpenGL ES on an offscreen EGL context, switches live, and falls back to CPU when no GPU context can be made. A 1920x1080 blur takes 12 ms instead of 49 to 117 ms on an RTX 3050.
- Every packaging lane now publishes into `.target/dist`: `build-deb` (`.deb` and archives), `build-arch` (the pacman package) and the new `build-cpak` (cpak OCI image, plus a digest-pinned `cpak.json` with `--push`). `build-dist` runs the lanes that can run here, and `.github/workflows/dist.yml` builds all three and uploads them as one artifact.
- The cpak image is now compiled from source inside `archlinux:base-devel`, so it no longer depends on the host's glibc.

## 2026-10-28 — Idle Desktop memory and live backdrops on move

- Idle Desktop drops to 25.8 MiB PSS. Xft and its font libraries load on the first text draw, icon theme directories and index files are scanned on the first themed lookup, and identical node styles in compiled documents are shared.
- A moved window's translucent backdrop now updates as soon as it lands instead of on the next mouse move: the render loop no longer blocks while damage is latched.
- `tools/flamewm_visual_tests.py idle-memory` reports idle CPU, can open the apps (`--suite`), list each process's largest mappings (`--detail`) and run the binaries laid out like the package (`--packaged`).

## 2026-10-28 — Lower idle memory and a new Task Manager

- Cut idle session memory from 51.3 MiB to 39.2 MiB PSS with the default wallpaper, and to 31.1 MiB with a black solid one: the desktop no longer keeps a second copy of the wallpaper, release builds use fat LTO, the icon index stores its names in one buffer, and the WM, desktop and shell hand freed heap back once startup settles.
- Redesign the Task Manager as one page: htop-style processor meters and CPU, memory and network graphs on top, a Windows 11 style process table below, and the shared FlameWM context menu for End task and priority.
- Add `idle-memory` and `--solid-wallpaper` to `tools/flamewm_visual_tests.py`.
- Drop the minimize and two-screens screenshots from the README.

## 2026-10-28 — Two screens, visual checks and release packages

- Fix the release build, Clippy and three stale tests left by the light-outline pass.
- Count an output that scans out from a CRTC as a display even when its driver reports it disconnected. The second screen used to get no wallpaper, panel or work area.
- Lay out panel, popup and app-window backdrops per output from the new `_FLAMEWM_WALLPAPER_OUTPUTS` root property, so they match the desktop on every screen.
- Open the terminal's pty slave with `O_NOCTTY`; a terminal started as a session leader no longer dies with SIGHUP before its window appears.
- Crop window backdrops separably and recompute only the strips a move exposes. Terminal CPU while dragging with live contents drops from 53.9% to about 24% of a core.
- Add `tools/flamewm_visual_tests.py`: headless checks on one and two screens, run by the Arch CI job, plus a CPU and memory bench. Measured figures are in `docs/PERFORMANCE.md`.
- Add `.github/workflows/release.yml`: a `v<version>` tag builds the Arch package and the `.deb`, attaches them to a GitHub release and, with `AUR_SSH_PRIVATE_KEY` set, updates the `flamewm-git` AUR package.
- Move dated pass reports and handoff notes to `docs/history/`, drop the root links to `scripts/`, and remove the stale `MANIFEST.sha256`.
- Add README screenshots, issue and pull request templates, and starter tasks in `CONTRIBUTING.md`. The Wayland session is described by what was tested instead of being labelled preliminary.
## 2026-10-27 — Pass 17: Separated taskbar, workspace capsules, lower window contour, terminal TUI

- Hide the *root border* along with the root fill in `taskbarSeparate` mode; keep the root contour in unified mode and preserve the live `surfaceBorderColor`/`surfaceBorderOpacity` shared contract for individual capsules.
- Give `workspace-pager` the same 1px border geometry, surface fill, blur, and 8px radius as Start, task slots, tray and clock when separated; retain its individual square workspace buttons and active workspace highlighting. Clear the pager capsule in unified mode.
- Draw the missing bottom-left/bottom-right floating window contour with a compact bottom-only RGBA strip using the same `flamewm-ui-core::surface::inner_contour_coverage` and native renderer used by the titlebar. Alpha-composite only where coverage is nonzero; do not allocate full-frame buffers or introduce a new X11 window.
- Expand the terminal's build-time bounded run pool from 64 to 128 per row. The original 64-node limit was known to merge multi-colour block glyphs into a text run when overflowed; this specifically impacted dense OpenCode/htop TUI art. The tradeoff is approximately 6,144 additional precompiled hidden run nodes at the 96-row maximum, and potentially higher terminal memory. No new background threads or work per unchanged row.
- Add Rust regression tests for separated/unified border projection, bottom contour geometry and dense terminal runs. Static/integer-geometry checks are not a substitute for native Rust compilation, a terminal screenshot or live visual verification.

## 2026-10-27 — Pass 15: Round-glass contours, corner-shadow masking, Task Manager build merge

- Integrate the separate Command Code session's verified source edits for Task Manager: eliminate duplicate `priority` fields/initializer, dereference the borrowed resize height, and remove two unused imports. Update the outdated source-contract assertion that expected the non-compiling un-dereferenced resize call.
- Keep one Surfaces contour owner: share the configured `surfaceBorderColor`/`surfaceBorderOpacity` from `flamewm-ui-core` and `flamewm-ui-x11` with the panel root and all four separate-mode capsules; define their physical 1px CSS border widths so live color projection actually paints.
- Draw the X11 titlebar's curved upper outline with a reusable supersampled 1px inner-contour coverage function; preserve opaque titlebar pixels, configured border alpha, and frame clipping. Preserve partial rounded-ring coverage in the shared XRender stroke path when a clip cuts a surface.
- Anti-alias native minimize/maximize/close circle backplates using 4x4 sample coverage, with the SVG glyph still composited in front. No new renderer, compositor process or polling loop.
- Make X11 floating-frame shadow clipping follow the same frame radius as the window shape. Shade and retain only the right/bottom strips extended into exposed corner notches; invalidate the shadow shape on radius/style changes. Preserve the earlier square/zero-radius behavior and compact-shadow interfaces for callers/tests.
- Added focused Rust regression tests and 5 source/geometry preflight tests. 19 targeted Python checks passed; an unrelated historical visual-source suite has 3 pre-existing failures also reproduced on untouched Pass 14. Cargo and graphical X11 visual checks could not be run in this environment.
- See `docs/history/FLAMEWM_PASS15_ROUNDED_GLASS_AND_BUILD_MERGE_2026-10-27.md`.

## 2026-10-27 — Pass 14: Reference-backed CSS/scroll optimization and GPU architecture audit

- Audited the supplied COSMIC Epoch, CreamUI and Coconut source snapshots against the current FlameWM Rust render architecture; findings and GPU readiness gates are documented in `docs/history/FLAMEWM_REFERENCE_UI_GPU_RESEARCH_PASS14_2026-10-27.md`.
- Expand the build-time FlameWM CSS compiler with uniform `border: none`, `border: 0` and `border: 0px` resets; keep existing solid-border handling, strict rejection of unsupported complex borders and zero runtime dependencies. Align Task Manager preflight checks.
- Skip document layout/damage invalidation and offset-map insertion for clamped wheel input that does not change a scroll position. Preserve movement and clamp-on-content-shrink semantics.
- Wayland already uses Smithay OpenGL ES; X11 already uses server-side XRender where available. Do not add a redundant Vulkan/wgpu renderer or a misleading software toggle until equivalent backends and measured benefit exist.
- Source/package checks and targeted Python tests passed. New Rust tests are included but could not be executed without Cargo; native GPU, CPU/PSS and visual parity are **not** verified here.

## 2026-10-27 — Pass 13: Fix missing direct dependency in X11 surface adapter

- Add `flamewm-api` as a direct dependency of `flamewm-ui-x11`, matching `surface_style.rs` imports of `flamewm_api::settings::SettingsSnapshot` and its Rust unit-test import of `SettingValue`.
- Synchronize the `flamewm-ui-x11` entry in `Cargo.lock` so `--locked` builds accept the manifest update.
- Add a dependency regression preflight before the Xephyr release build, verifying both manifests and avoiding another expensive build ending at `E0433`.
- The four reported `unused_parens` warnings are already corrected in the supplied Pass 12 source; no renderer arithmetic or sort logic was changed. Shadow reference helpers remain unchanged to preserve differential regression coverage.
- Native Rust compilation and visual testing remain pending until a Rust/X11 workstation runs the build.

## 2026-10-27 — Pass 12: Fix Task Manager CSS border reset build failure

- Replace the unsupported `border:0` shorthand in `ui/task-manager/task-manager.css` with `border-width:0`. The FlameWM Render compiler accepts zero border width and preserves the button appearance, but requires three tokens for the `border` shorthand.
- Extend the existing Xephyr Task Manager CSS preflight to reject unsupported border shorthand values before the Cargo release build. Add regression cases for `border:0`, `border:none`, `border-width:none`, and valid equivalents.
- No compositor, process actions, renderer, or task-manager layout mechanics were changed. Native Cargo compilation still requires a Rust-enabled host.

## 2026-10-27 — Pass 11: Xephyr build/cache and Task Manager CSS repair

- Fix the native Task Manager stylesheet to use only CSS properties supported by the strict FlameWM Render compiler. Replace unsupported per-edge borders with existing border rendering and auto margins with flex layout; keep action IDs and process controls unchanged.
- Protect shared-surface crate builds against restored archive timestamps via content-hash-driven, package-scoped release cache invalidation for `flamewm-skin`, `flamewm-ui-core`, `flamewm-ui-x11` and `flamewm-task-manager`. This addresses old rlibs missing the source-present `surface`/`surface_style` modules and `ChromeTokens` fields.
- Run the CSS preflight and cache validation before the Xephyr release build. Add regression tests using fake Cargo metadata/clean without affecting user build artifacts.
- The earlier redundant-parentheses warnings were already resolved in Pass 10 and remain untouched. Native Rust compilation and graphical behavior still require workstation verification.

## 2026-10-27 — Native Task Manager / build consistency

- Added `flamewm-task-manager`, a native single-window htop-style process monitor with a fixed per-core CPU, memory, swap, load, threads and uptime header above a scrollable process table. Uses the same 1px glass surface contour and FlameWM accent as the other applications. No sidebar or permanent system-monitor daemon.
- Process sampling uses a 1-second off-UI-thread procfs worker with a bounded one-entry delivery channel and cached immutable command lines; PID/start-time identity is rechecked before explicit renice or SIGTERM actions. Right click offers fixed nice values, F7/F8 increment/decrement nice, and F9 requires termination confirmation. No `sudo` or command-shell interpretation.
- Integrated the task manager into the existing multi-call binary, source/installed package manifests, `.desktop` launchers, Xephyr nested session and Cargo.lock. Existing package regression fixtures now include the new desktop entry.
- Pass 9 already resolves `surface_stroke` compatibility re-export and `ChromeTokens.surface_border_rgb`/`surface_border_alpha` definitions from the previously reported Pass 8 failures; removed five related redundant-parenthesis compiler warnings.
- Live native build and visual verification are required on Linux: Rust toolchain and graphics display are unavailable in the packaging environment.

## Unreleased — shared surface materials and X Shape clipping, performance pass 9 (2026-10-27)

- Move the surface fill, 1px contour and RGB alpha-blend rules into the renderer-neutral `flamewm-ui-core::surface` owner. Retain re-exports from `context_menu` so existing consumers remain source-compatible.
- Add the single X11 `surface_style` adapter for RGBA conversion and border projection. Share it across Shell, Explorer, Terminal and Settings, and use the same blend in WM frame borders and native titlebar pixels. Preserve Explorer's development-only opacity override and Terminal's independent theme fill.
- Stream X Shape clipping directly into the rectangle merger instead of allocating an intermediate clipped span vector on every animated/clipped popup mask update; preserve the owned test helper.
- Focused Python suites: 181 passed. Three older `surface_icon_slide` assertions fail identically on the untouched Pass 8 archive. Independent 50,000 RGB blend and 1,200 clipped-mask pipeline comparisons pass. Rust compilation and native graphical profiling were unavailable.
- See `docs/history/PERFORMANCE_SHARED_SURFACES_PASS9_2026-10-27.md` for source ownership, impact, and verification limits.

## Unreleased — shared glass surfaces, Explorer edge and scroll allocation, pass 8 (2026-10-27)

- Add one configurable 1px inner Surfaces contour (`surfaceBorderColor`, `surfaceBorderOpacity`; default white/25%) shared by panel, popup roots, Explorer, Terminal, Settings, and native window chrome.
- Replace the hardcoded near-black X11 frame border with a contour-derived pixel and repaint existing frames when settings change. Source-level cause of Explorer right-edge seam identified, subject to live visual confirmation.
- Avoid a temporary heap vector on every Explorer row-scroll projection using a fixed-size stack window. Add Rust contour conformance checks. Python suite: 89 passed, 3 baseline-existing failures; Rust/native graphics not available. See `docs/history/FLAMEWM_PASS8_GLASS_CONTOUR_EXPLORER_SCROLL_2026-10-27.md`.

## Unreleased — X11 shadow row streaming, performance pass 7 (2026-10-27)

- Stream X Shape/shadow-shading row spans directly instead of allocating and clipping two full-height vectors per affected operation; preserve the existing owned span APIs for compatibility and differential tests.
- Keep mask geometry, rounded/tapered edges, frame clipping, RGBA/BGRX pixel arithmetic, focus behavior and X11 upload paths unchanged.
- Add Rust equivalence tests for degenerate/negative-coordinate geometries, packed masks and exact shaded bytes. Independent 6,000-layout / 2,577,763-row geometry check and 36 selected Python regressions pass. Rust compilation and live graphical CPU/PSS verification are pending. See `docs/history/PERFORMANCE_X11_SHADOW_ROW_STREAMING_PASS7_2026-10-27.md`.

## Unreleased — X11 selection-shadow allocation and GC optimization, pass 6 (2026-10-27)

- Reuse one temporary BGRX compositing buffer across all damaged shadow regions per desktop-selection update; release it at the end of the event.
- Create one X11 graphics context lazily per update instead of per affected window, with cleanup attempted even on upload errors.
- Resolve the visible compact shadow strip once per region instead of checking both strips per pixel, preserving the original lookup for nonstandard regions.
- Add Rust pixel-equivalence regression coverage and verify 1,018,240 random strip offsets and 36 Python tests. Rust compilation and graphical tests remain pending. See `docs/history/PERFORMANCE_X11_SELECTION_SHADOW_PASS6_2026-10-27.md`.

## Unreleased — X11 shadow shape-mask protocol optimization, pass 5 (2026-10-27)

- Merge vertically adjacent, identical X Shape rows into one rectangle while preserving the pixel-exact mask (including taper, rounded corner and frame interior exclusion). For a 1280×720 frame, 729 nonempty row rectangles become 32.
- Skip rebuilding/resending the X Shape mask when an existing shadow is reshaded without resizing; changes in focus, backdrop or window position do not change the window-local silhouette. New windows and width/height changes still update the mask.
- Add Rust shape-coverage and invalidation tests, plus independent geometry checks. Selected Python regressions pass; Rust compilation and live X11 results remain pending. See `docs/history/PERFORMANCE_X11_SHAPE_MASK_PASS5_2026-10-27.md`.

## Unreleased — X11 shadow CPU/allocation optimization, pass 4 (2026-10-27)

- Reuse wanted-frame, membership, geometry, output-layout and dragging buffers across X11 WM shadow reconciliation turns. Preserve sorting, hash contents and generation transitions while eliminating warm-state `Vec` allocator churn.
- Precompute the existing shadow opacity falloff at its 17 possible visible distances, replacing repeated floating-point work inside selection-shadow recomposition and initial visible-window shadow shading with integer lookups; retain the previous functions as visual-parity references.
- Add hash/gesture generation and per-pixel attenuation equivalence unit tests. Python regression suites and an independent float32 surrogate pass; Rust and graphical release verification remain pending. See `docs/history/PERFORMANCE_X11_SHADOW_CPU_PASS4_2026-10-27.md`.

## Unreleased — X11 desktop selection shadow-damage optimization, pass 3 (2026-10-27)

- Avoid recompositing unchanged selection-fill pixels under X11 floating-window shadows: when a rubber rectangle changes size without moving its top-left origin or colours, invalidate only the right/bottom edge bands, clipped to the visible shadow strips. Other movement and style changes retain the conservative path.
- Reuse one X11 graphics context for the affected regions of each shadow during selection updates, with cleanup attempted even when a region upload fails.
- Add Rust pixel-coverage and fallback-path regressions. An independent 2,400-case geometry differential passed. See `docs/history/PERFORMANCE_X11_SELECTION_DAMAGE_PASS3_2026-10-27.md`; Rust compilation and live visual proof remain pending.

## Unreleased — X11 interaction hot-path optimization, pass 2 (2026-10-27)

- Cache X11 ARGB visual discovery per display rather than repeating it during text-shadow and image uploads.
- Memoize fixed dock/ring XShape geometry with exact dimensions/parameters and invalidation after clipping/errors; leave dynamic coverage shapes unchanged.
- Avoid shadow generation/hashing when no floating/retained shadows exist, and reuse one successful X11 root-stacking lookup per batch of shadow refreshes.
- Add targeted Rust tests and document source-grounded savings, exclusions, and outstanding live validation in `docs/history/PERFORMANCE_X11_HOTPATH_PASS2_2026-10-27.md`.

## Unreleased — X11 shadow working-set optimization (2026-10-27)

- Retain only the right/bottom BGRX strips visible through the frame shadow's X Shape mask, instead of a full unshaded per-window snapshot. The full temporary readback is released after the initial upload; no additional persistent cache is introduced.
- Restrict live desktop-selection shadow recomposition and X11 image transfers to those visible bands rather than the old/new bounding region across the hidden frame interior. Pixel blending/shading logic remains shared with the original reference path.
- Shade only shaped, visible pixels when creating/refocusing window shadows. Keep the X11 pixmap, window shape, event/drag ordering, and Wayland paths unchanged.
- Add strip coverage, compact/full compositing equivalence, shading equivalence and memory-ratio unit tests. See `docs/history/PERFORMANCE_SHADOW_STRIPS_2026-10-27.md` for calculated gains and missing runtime verification.

## Unreleased — Wayland cursor, CPU and memory pass

Measured with `tools/bench-flamewm-session.py` (nested Wayland session, shell and desktop on
XWayland, terminal/explorer/settings opened, fixed 10 s XTEST workload; four runs each):
whole-session CPU median 8.2% -> 4.1%, allocated memory (heap + anonymous) 174 MB -> 134 MB.

### Wayland (preliminary)
- The pointer shows the cursor clients ask for: the surface set with `wl_pointer.set_cursor`
  (XWayland forwards every X11 cursor that way) or a named xcursor cursor, instead of a white
  square. Elements are `Kind::Cursor`, so the DRM compositor uses the hardware cursor plane. The
  theme is resolved like the X11 session (`flamewm-session-core::cursor_environment` and the saved
  `cursorTheme`) and exported before XWayland starts.
- Titlebar buttons are drawn above the titlebar (they were hidden under it).
- Titlebar fills keep stable element ids, so a pointer move no longer repaints every titlebar.
- `FLAMEWM_WAYLAND_DUMP_POINTER=<x>,<y>` places the pointer before a frame dump.

### Performance
- Translucent window backdrops are a 1/4-scale blurred canvas (about 0.5 MB at 1080p) instead of
  the decoded wallpaper (17 MB) or a full-size blurred root (8 MB); the wallpaper canvas is cached
  under `$XDG_CACHE_HOME/flamewm/backdrops` so later windows skip the decode. Terminal 38 -> 17 MB
  PSS and 5.1% -> 0.75% CPU under the workload; explorer 25 -> 10 MB PSS.
- A restack no longer re-crops, re-uploads and repaints identical backdrops.
- The X11 WM masks drag snapshots from its kept wallpaper canvas and no longer keeps a second,
  decoded copy of the wallpaper (17 MB for the default) after the first drag.
- The WM, desktop, shell, settings, explorer and terminal ship as one multi-call executable
  (`flamewm-apps`) with hard links, so their processes share the common code pages: those five
  session apps 98.9 -> 92.5 MB PSS, package executables about 47 -> 26 MB.

### Tools
- `tools/bench-flamewm-session.py`: ten-second CPU and memory benchmark of a whole desktop.
- Hardened benchmark output: only fresh private directories under the system temp or working directory; never recursively delete user-selected output. The benchmark now uses a private home/data/config/cache environment, filters child environment variables, rejects XTEST on the host DISPLAY or without a compositor-owned Xwayland child, and cleans up only its own process groups and temporary home. New security regression tests cover these cases.
- The terminal writes FlameWM profiler reports like the other apps.
## 0.1.2 — Separate-taskbar capsule alpha fix

- Separate-mode taskbar capsules now alpha-blend the blurred backdrop with the already-painted wallpaper instead of replacing it with opaque blurred pixels whenever opacity is nonzero. This fixes the apparent solid background at 1–5% and preserves the expected transparent 0% and opaque 100% endpoints.
- Premultiplied ARGB is used for the blurred pixmap and its cache key now includes opacity, so live settings changes invalidate the correct resource without stale backgrounds.
- Unified taskbar compositing, blur settings, capsule shapes and hover behaviors are unchanged.
- Source-level regression tests cover zero, low and full alpha and cache invalidation. Native Xephyr visual tests must still run on a graphical Linux host.

## Unreleased — Wayland tty session, terminal CPU/RAM, snap drag-out, translucency order

### Wayland (preliminary)
- Only `PauseDevice` for the scanout card quiesces the tty backend. logind answers every `ReleaseDevice` (including the input nodes libinput opens and closes while probing the seat) with `PauseDevice gone`; treating those as a session pause blanked the panel after the first frame and suspended input for good, which is the black screen with dead Caps Lock and no Ctrl+Alt+Fn seen under LightDM. libinput starts at init and keyboard LEDs follow the xkb state. Still unverified on hardware.

### Performance
- Text, visibility and font-weight writes on an absolutely positioned box that holds only text patch the retained layout in place instead of recomputing all of it. The terminal (a pool of ~6k such run boxes) drops from ~19% to ~3.4% of one core with a full-screen `top -d 0.1` (median of 3 runs, release builds, same workload).
- The per-node paint memo keeps no entry for hidden nodes and boxes the rest, and hidden subtrees skip style resolution when clip chains are built: terminal PSS 19.2 MB -> 15.3 MB.

### Terminal
- The PTY master is opened close-on-exec. Every child inherited it, so a closed or killed terminal never hung up its shell and programs such as `htop` kept running (and using CPU) as orphans.

### Window management
- Dragging a snapped or maximized window out under the outline (the default) restores its floating size at once, so the frame no longer keeps the snapped width while its chrome and state use the restored one (the "half cut" window).
- Pixmaps may exceed one root edge as long as their area stays within four root screens, and a requested app window starts at most screen-sized.

### Translucency
- A translucent window reads the windows stacked above it while they cover it (after a 250 ms quiet period, VisibilityNotify/Expose driven) into its cached root, so raising it shows those windows beneath it instead of the stale desktop. Only covered root pixels are read; the window is never hidden.

### Build
- Rust toolchain pin 1.85.1 -> 1.88.0 (`rust-toolchain.toml`, workspace `rust-version`, CI). The tree already uses let chains and its lockfile already needed 1.88, so the old pin could not build it.

## 0.1.1 — Preliminary Wayland session

### Wayland (preliminary)
- New `crates/flamewm-wm-wayland` (`flamewm-wayland`, smithay 0.7): native DRM/KMS backend behind the crate feature `drm`, plus a nested winit developer backend (`--backend=nested`) for running inside an existing session.
- Seat access is implemented directly against systemd-logind over D-Bus: `TakeControl`/`TakeDevice`, one `PauseDeviceComplete` per paused device only after the compositor quiesces, and `ResumeDevice` descriptor handling with a rebuild path. No libseat and no seatd.
- DRM/KMS through smithay `DrmCompositor` (GBM + EGL/GLES), libinput, Ctrl+Alt+F1..F12 VT switch and resume, and XWayland for the existing shell, desktop and launcher clients.
- Dirty-driven frame scheduling: a redraw request is drawn or deferred to the queued frame, never painted by an idle timer.
- Session wrapper `scripts/flamewm-wayland-session` resolves the backend explicitly (`--backend`, then `FLAMEWM_WAYLAND_BACKEND`, then `drm`), gates the native path on `--capabilities` reporting `drm_compiled=true`, logs to `~/.cache/flamewm/wayland-session.log` (0600, one `.1` rotation) and forwards signals without process-group kills.

### Packaging
- The `.deb` installs two session entries: `/usr/share/xsessions/flamewm.desktop`, whose name is now `FlameWM (X11)`, and `/usr/share/wayland-sessions/flamewm-wayland.desktop` (`FlameWM (Wayland)`, `Exec=/usr/libexec/flamewm/flamewm-wayland-session --backend=drm`).
- `Depends` adds the Wayland runtime set on top of the X11 stack: `libgbm1, libdrm2, libinput10, libudev1, libegl1, libgles2, xwayland`. No seat-library runtime package.
- `scripts/build-deb` builds with `--features flamewm-wm-wayland/drm`, preflights the libinput/gbm/libdrm/libudev development files plus `Xwayland`, and fails instead of packaging unless `flamewm-wayland --capabilities` prints `drm_compiled=true`.

### Diagnostics
- `flamewm-wayland --capabilities`: compile-time build facts only, no bus, no seat access.
- `flamewm-wayland --probe`: read-only advisory report; never gates startup or changes the exit code.
- Structured `FLAMEWM-WAYLAND-STARTUP stage=... status=... code=...` lines from the wrapper and the compositor.

### Documentation
- `README.md` gained a Wayland section with the two-session table, install/selection steps, diagnostics commands, limitations and the X11 recovery step; the X11 session is documented as the supported default.
- `docs/WAYLAND_PLAN.md` is linked from the README and is the implementation and status record. `docs/INSTALL.md`, `docs/PACKAGING.md`, `docs/ARCHITECTURE.md`, `docs/DEVELOPMENT.md`, `docs/VERIFICATION.md`, `docs/SCREENSHOT.md` and `docs/TODO.md` were updated; the statements that the package ships no Wayland session, that no Wayland backend exists, and that the `.deb` is X11-only were removed. `docs/WAYLAND_BACKEND_FEASIBILITY.md` is marked as the superseded pre-implementation analysis.

### Known unverified
- No successful native DRM/LightDM login has been validated on real hardware. A LightDM login reportedly reached a text cursor and returned to the greeter; that is under investigation and is not fixed. The Wayland session ships as preliminary and experimental.
- Unvalidated: VT switch and pause/resume on real hardware, session lock, screenshot/portal integration, native Wayland shell clients, output layout and per-output scale.
- Recovery path documented and expected: choose `FlameWM` (X11) at the login screen. The Wayland wrapper does not fall back by itself.

## Pass 26 — Test compilation, rounded taskbar paint, desktop text shadows
- Fix the exact E0425/E0433 errors: import `desktop_takes_focus_on_press` and `X11WindowRole` into the X11 event-loop test module.
- Synchronize floating taskbar rounded paint with the native XShape radius (correct physical/logical scaling); classic taskbar remains square. Avoid invalidating unchanged border radii.
- Add typed CSS `text-shadow` support, Xft-rendered shadow paint for desktop labels, and compiled RWR format v6 with backwards decoding of v2–v5.
- Correct `flamewm-render-inspect` to report the file version instead of hard-coded RWRB/2.
- Add focused Rust regressions and offline source-contract tests. Native Rust/Xephyr build not run in this environment.

## Pass 25 — Desktop Convert Cargo cache recovery
- Fail-closed release build invalidates stale desktop core/UI artifacts, and new `scripts/check-cargo` does the same for dev checks.
- Expanded conversion API guard and fresh-mtime overlay archive to prevent returning E0432/E0599/E0061 after an import.

# Changelog

## Pass 23 — Installed-system production defects (2026-10-19)

- Repair installed titlebar-control SVG resolution through the canonical package root and add a visible native fallback.
- Reproject weather to every taskbar, not only the primary panel.
- Preserve physical RandR primary output across monitor enumeration changes (with deterministic fallback).
- Display desktop launcher Name metadata, including locale values, independently from launchability.
- Register Super+E / Ctrl+Alt+E and Super+T / Ctrl+Alt+T through canonical X11 shortcut grabs.
- Add a read-only installed-system diagnostic for KDE Wallet service visibility, MIME defaults, and monitor topology.
- Full draggable monitor arrangement, live drag-ghost visibility, and KDE Wallet/MIME provider integration still require native work. See docs/history/FLAMEWM_PASS23_INSTALLED_PRODUCTION_STABILITY.md.

## Pass 22 — Debian release recovery (2026-10-19)

- One-command `./scripts/build-deb` now prevents stale `Architecture: any` .deb installation and verifies checksums and SDDM session.
- Source archive validated before Debian staging; incomplete package outputs cleaned on failure.
- Added regression coverage for successful native-metadata fixture builds and failed Cargo builds with stale artifacts.

## 0.1.0 — Pass 18 (source iteration, native verification pending)

- Desktop drag hides the stationary originals and shows a 50% opacity retained ghost until release.
- Desktop receives focused Delete key events; selected entries use Move to Trash confirmation.
- Convert wheel uses live Surfaces color/opacity/blur and a hover-only accent sector mask, no petal art.
- Ten external browser-only design concepts; Quiet radial (#04) integrated into native UI.

## 0.1.0

### Product and versioning

- Product renamed to FlameWM; the Rust WebRender branch name is no longer used for the product.

### Fixes

- NetworkManager SaveSecrets/DeleteSecrets and unknown SecretAgent members are answered instead of failing; empty secret hints are never sent.
- Keep the NetworkManager batch going when a single event fails.

### Refactors and performance

- Shared helpers (D-Bus message items, reconnect backoff, rounded corner geometry, X11 helper bodies, surface fill) replace duplicated code.
- Micro-optimizations: reused slot id buffers in shell projection, reused blur and backdrop scratch buffers, and fewer per-line allocations in render paths.

## 0.0.9 — 2026-09-24

### Platform and desktop integration

- Added typed settings/control transactions across platform services, D-Bus transport, and the Settings application.
- Added desktop wallpaper loading and portal-backed file selection for desktop and Settings workflows.
- Connected workspace synchronization and reactor presentation scenarios to event-driven desktop updates and verification.
- Improved snap-preview lifecycle and settings/shell projection behavior.

### Documentation

- Rewrote `README.md` for the 0.0.9 X11-only product: current crate layout (`crates/flamewm-wm` ships the `flamewm` binary on top of `crates/flamewm-wm-x11`), verified scripts, default shortcuts, configuration locations, and install/upgrade/uninstall steps (not tested).
- Benchmarks are pending measured runs via `tools/flamewm_perf_compare.py`; no benchmark figures are published.
- Recorded the license metadata mismatch (`LGPL-2.0-only` workspace versus `MIT` for `crates/flamewm-render-compiler`) as pending maintainer confirmation.

## 0.0.8 — 2026-09-09

### Interaction and performance convergence

- Desktop drag ghost follows pointer; canonical entries stay put until release commits existing grid/group semantics.
- Context menus use borderless rows with 16px Breeze icons; pointer menus flip upward and scroll when oversized.
- Rename is Linux no-clobber (`renameat2` NOREPLACE); grid position migrates; collisions fail without data loss.
- Start uses one canonical indexed StartModel; Power/session isolation explicit; stale icons never persist; submenu sizes from content.
- Status popups anchor from source node with End alignment and intrinsic sizing; network shows real AP rows; calendar dims adjacent days via foreground override.
- Sticky notes scoped per workspace (signal-driven), edit/move/resize/color/bold/delete, v1 loads / v2 writes.
- Startup/performance: scoped profiler phases with shared interval helper; packaged-first icon resolve (desktop icon ~4s -> ~0.3ms); shell startup self-wall isolated from blocking Control round-trips.
- Window chrome converges on panel material #1b1e20 with 38x31 controls, centered 16px glyphs, 20px app icon, measured title.

## 0.0.4 — 2026-09-05

### Product identity

- Promoted FlameWM Rust WebRender workspace identity to 0.0.4.
- Added canonical `FLAMEWM_VERSION` and pinned workspace `calloop` to 0.14.4.

## 0.0.2 — 2026-09-05

### Architecture

- Removed the external `/engine` design completely.
- Removed `icewm-rust` as an active dependency/runtime base.
- Established `crates/flamewm-wm` as FlameWM's independent Rust/X11 WM.
- Made `.vendor/` strictly reference-only; active source/path dependency checks reject vendor/engine reach-through.

### Build fixes

- Fixed the 0.0.1 invalid Cargo metadata (`rust-version = "0.0.1"`).
- FlameWM-owned product crates use Rust 1.85 / edition 2024. Promoted renderer/shell crates preserve edition 2021 during parity convergence instead of mixing an edition migration into the port.
- Fixed false `libfontconfig.so.1` doctor failures by using loader-backed library discovery.
- Removed the dead-code-failing IceWM Rust build path instead of suppressing its warnings.

### FlameWM Render 0.0.6 convergence

- Source-promoted the 0.0.6 renderer implementation into active FlameWM WebRender crates.
- Added ordered pointer-motion coalescing without crossing release/event boundaries.
- Added release-optimized interactive build contract (`opt-level=3`, Thin LTO, one codegen unit).
- Disabled unused X11 graphics-exposure traffic on cached image copy operations.
- Added cached transparency masks and rounded border strokes.
- Added press/motion/release interaction phases required by real drag/selection semantics.
- Promoted the 0.0.6 V8 HTML/CSS/assets/controller behavior as the visual baseline.
- Added `./verify-visual` against the approved 1350x641 Xephyr reference.

### Methodology

- Integrated the SourcePort post-mortem as a permanent parity-development rule.
- For visual/prototype parity: exact source owner -> mechanical translation/copy -> wire -> compile -> differential -> refactor.
- IceWM remains useful engineering reference material, but no longer defines FlameWM's runtime architecture or source ownership.

### FlameWM fullscreen, shortcut and startup-overlay fixes (2026-10-26)

- Require the live X server modifier mask to contain exactly Super+D or Ctrl+Alt+D for raw XInput show-desktop commands; ignore stale modifier cache and pointer button bits. X11 `Meta` bindings now alias Super, not Alt.
- Shape the X11 launch-feedback overlay from actual per-pixel icon alpha, preserving the image while removing opaque black padding on non-ARGB X11 windows; keep the indicator animation if a valid icon silhouette is unavailable.
- Track the original RandR root framebuffer dimensions as well as CRTC modes during fullscreen. Restore both safely after the game leaves fullscreen; grow before repositioning CRTCs and shrink afterward to support mixed-dimension changes.
- Refit fullscreen and maximized window geometry after host output changes (including windows on inactive Wayland workspaces), without adopting temporary fullscreen display geometry as the taskbar layout.
- Added focused unit tests for raw show-desktop modifiers, icon alpha shape, fullscreen geometry and resolution-tracker transitions.
