## Unreleased

## 0.2.70

- The taskbar volume icon follows the level: muted, low, medium and high.
- Right-clicking a taskbar icon a second time closes its menu.
- Monitor position changes are kept without a confirmation timeout (#625).
- Night Light: corrected colour transformation and a colour temperature control in Kelvin.
- Fixed: removing a workspace did not reach the taskbar.
- The desktop asks for a higher scheduling priority under load. The opt-in real-time mode (`FLAMEWM_RTTIME_WATCHDOG=1`) now works.
- Opt-in timing of slow render stages (`FLAMEWM_DRM_RENDER_TIMING=1`) to investigate pointer lag (#631).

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

