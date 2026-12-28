# FlameWM — Complete Product TODO

This is the canonical implementation backlog after 0.0.2. A checked item means active production source exists in this branch; it does not mean every runtime corner is verified in the artifact assembly environment.

Legend (re-checked against source 2026-12-27, workspace 0.2.85): `[x]` production source exists in this
branch and the item is complete as stated; `[~]` source exists but the item is partial or not proven on
target; `[ ]` missing or not started. Gaps found by a KDE-like comparison are queued in
`docs/goals/runs/night/queue.md` (see Phase 11).

## Phase 0 — independent branch foundation

- [x] Remove `/engine` and all active IceWM/IceWM-Rust runtime dependencies.
- [x] Keep historical projects under `.vendor/` only.
- [x] Enforce no active `.vendor` path/source dependency.
- [x] Correct workspace version/rust-version metadata.
- [x] Rust 1.89 / edition 2024 workspace contract (`rust-version = "1.89"` in the root `Cargo.toml`).
- [x] Independent `flamewm-wm` crate using `x11rb`.
- [x] Flame-owned product/platform/core crate workspace.
- [x] FlameWM Render 0.0.6 source promoted into active renderer crates.
- [x] V8 0.0.6 presentation/assets promoted as active visual baseline.
- [x] `doctor`, `check`, release `xephyr`, `verify-visual`, memory measurement (`scripts/bench-memory`; `scripts/memory-helper` is absent).
- [x] SourcePort post-mortem preserved and converted into `docs/PORTING_METHOD.md`.
- [ ] Target machine: `./scripts/check` compiler/test/release gate PASS.
- [ ] Target machine: `./scripts/xephyr` interactive PASS.
- [ ] Target machine: `./scripts/verify-visual` differential metrics recorded.

## Phase 1 — WebRender renderer

### Implemented

- [x] Build-time constrained HTML parser.
- [x] Build-time constrained CSS parser/cascade.
- [x] RWRB/2 encoded runtime document.
- [x] Runtime visibility/text/color/geometry mutation.
- [x] Runtime flex-direction/background/border mutation.
- [x] Flex/block/absolute layout required by V8 baseline.
- [x] Typed `data-action` hit testing.
- [x] Xlib/Xft native backend.
- [x] IBM Plex Sans preferred through Xft/Fontconfig.
- [x] Cached X11 colors/fonts/images.
- [x] Build-time raster asset embedding.
- [x] Magenta-key transparency -> cached 1-bit X11 masks.
- [x] Rounded fill and rounded stroke rendering.
- [x] Native pointer cursors.
- [x] Press/Motion/Release action phases.
- [x] Contiguous MotionNotify coalescing without crossing non-motion/release events.
- [x] GraphicsExpose suppression for cached image copies.
- [x] Release-optimized interactive path.

### Remaining renderer primitives

- [ ] Explicit dirty rectangles/damage union; stop full-surface redraw when a bounded control changes.
- [ ] Clip-stack support for overflow clipping.
- [ ] Native scroll container state.
- [ ] Keyboard focus traversal.
- [ ] UTF-8 text input path.
- [ ] Text selection/input caret where required.
- [ ] Generic pointer-capture abstraction reusable by shell/desktop/task reorder.
- [ ] Double-click semantic event.
- [ ] Wheel event semantic path.
- [ ] Runtime element-class/state mutation only where exact V8 semantics require it; avoid generic browser DOM recreation.
- [ ] Dynamic text measurement API for popup/search/result sizing.
- [ ] Optional ARGB/RGBA image format after profiling; retain current keyed-mask path until a real alpha requirement justifies it.
- [ ] Per-output scale-aware image/font cache keys.

## Phase 2 — independent FlameWM X11 WM

### Implemented foundation

- [x] Root SubstructureRedirect ownership.
- [x] Existing-client scan.
- [x] New MapRequest management.
- [x] Frame creation/reparenting.
- [x] X11 SaveSet lifecycle.
- [x] Client/frame registry.
- [x] Basic frame drawing/title/buttons.
- [x] Focus/activation.
- [x] ICCCM close protocol fallback.
- [x] WM_STATE publication.
- [x] `_NET_SUPPORTED` / `_NET_SUPPORTING_WM_CHECK` / `_NET_WM_NAME`.
- [x] `_NET_CLIENT_LIST` / `_NET_CLIENT_LIST_STACKING` foundation.
- [x] `_NET_ACTIVE_WINDOW`.
- [x] `_NET_FRAME_EXTENTS`.
- [x] `_NET_WM_STATE` maximize/fullscreen/hidden foundation.
- [x] `_NET_WM_DESKTOP`, current desktop and desktop count.
- [x] desktop geometry/viewport/workarea/names publication.
- [x] interactive titlebar move.
- [x] interactive edge resize foundation.
- [x] minimize/restore foundation.
- [x] maximize/restore.
- [x] fullscreen.
- [x] half/quarter/top-maximize snap geometry.
- [x] negative-origin-safe pure geometry tests.

### Required WM completion

- [~] Full ICCCM WM_NORMAL_HINTS: min/max/base/increments/aspect/gravity. Parsed and enforced in `flamewm-wm-x11/src/size_hints.rs`; no fixture suite yet proves the full set.
- [~] WM_TRANSIENT_FOR ownership/stacking/placement. Centring over the parent (`wm/transient_placement.rs`) and grouping (`wm/transient_group.rs`) exist; stacking is not proven.
- [ ] WM_HINTS input/model/icon urgency semantics.
- [~] WM_TAKE_FOCUS (`wm/take_focus.rs`) and complete focus model; the full model is not proven.
- [ ] Focus stealing prevention/user-time policy.
- [ ] ConfigureRequest semantics for framed/unframed windows including stack/sibling.
- [ ] Synthetic ConfigureNotify exactness after every WM geometry mutation.
- [ ] Colormap windows/focus support where needed.
- [ ] Client leader/window groups.
- [~] Modal/sticky/above/below/attention/shaded states as product requires. Sticky, above and demands-attention are handled in `atoms.rs`, `wm/events.rs` and `wm/focus_guard.rs`; modal, below and shaded policy are not proven.
- [x] `_NET_WM_ALLOWED_ACTIONS` (`wm/client_state.rs`).
- [x] `_NET_MOVERESIZE_WINDOW` / `_NET_WM_MOVERESIZE` (`wm/configure_handlers.rs`, `wm/window_state.rs`).
- [x] `_NET_REQUEST_FRAME_EXTENTS` (`wm/client_state.rs`, `wm/events.rs`).
- [ ] `_NET_WM_FULLSCREEN_MONITORS`.
- [x] show-desktop semantics (`wm/show_desktop.rs`).
- [ ] exact stacking order authority instead of ID-sorted placeholder publication.
- [ ] raise/lower/restack policy.
- [x] titlebar double-click maximize (`title_double_click` setting, `frame/title_action`).
- [ ] drag-away restore with pointer-relative anchoring.
- [ ] live snap preview driven by WM drag state, not only showcase simulation.
- [ ] edge-dwell dragged-window workspace traversal.
- [ ] indexed workspace insertion/removal + deterministic window migration.
- [ ] keyboard workspace directional topology.
- [~] RandR output topology and hotplug. Watch and layout code exists (`flamewm-wm/src/bin/flamewm-session/display_watch.rs`, `flamewm-session-core/src/display_layout.rs`); per-output WM policy is not proven.
- [ ] per-output work areas and struts.
- [ ] correct behavior on negative/non-zero output origins.
- [ ] frame re-scaling/re-decoration when crossing outputs.
- [ ] XKB-aware modifier/key grabs and reload-safe shortcut ownership.
- [ ] session shutdown/unmanage restoration proof.
- [ ] crash/restart recovery for already-reparented clients.
- [ ] differential ICCCM/EWMH fixture suite against mature reference behavior where compatibility matters.

## Phase 3 — V8 shell parity

### Implemented in native WebRender controller

- [x] V8 wallpaper/watermark visual baseline.
- [x] V8 desktop icon geometry baseline.
- [x] Start menu open/close.
- [x] Start category/submenu presentation.
- [x] Start application launch actions for core demo paths.
- [x] mutually-exclusive Start/context/tray popovers.
- [x] Settings window and seven V8 pages.
- [x] Settings minimize/maximize/restore/close simulation.
- [x] Terminal showcase window.
- [x] Native movable showcase windows.
- [x] snap preview + half/quarter/maximize showcase behavior.
- [x] drag-away floating restore in showcase.
- [x] desktop rectangle selection.
- [x] draggable desktop entries + V8 grid snapping.
- [x] New Folder showcase entry/context action.
- [x] semantic live accent variables.
- [x] media/audio/Wi-Fi/calendar popovers.
- [x] media play/pause/prev/next state.
- [x] volume/mute state.
- [x] selectable Wi-Fi demo state.
- [x] About Donate/Source/Website actions.
- [x] exact 44px bottom taskbar V8 baseline.
- [x] corrected V8/Breeze asset mappings from 0.0.6.

### Required shell integration

- [x] Replace showcase window registry with real WM window snapshots for task/chrome surfaces. No showcase module is left in `flamewm-shell/src`; task snapshot types are used in `runtime.rs` and `runtime/state.rs`.
- [x] Real task entries from managed windows.
- [ ] one task entry per open window; grouping disabled by Flame default.
- [ ] persistent pin identity separate from live window identity.
- [ ] inactive pinned launchers.
- [ ] V8 insertion-based task reorder before/between/after.
- [ ] click-vs-drag threshold.
- [ ] orientation-aware task reorder axis.
- [ ] persist pin/order model.
- [ ] task context menu exact V8 state matrix.
- [x] Start application model from `.desktop` files (`flamewm-applications/src/desktop_entry.rs`).
- [x] Start search text input/filtering (`flamewm-shell/src/launcher.rs`).
- [x] categories sourced from Freedesktop metadata (`flamewm-applications/src/desktop_entry.rs`).
- [~] exact application icons through icon-theme lookup/fallback policy (resolver in `flamewm-integrations-linux/src/icon_service/resolver.rs`; exactness not proven).
- [~] power/session actions wired to session service (`flamewm-platform/src/services/session.rs`; end-to-end path not proven).
- [x] real taskbar workspace pager from WM snapshot.
- [x] two-row topology and up/down/left/right navigation.
- [ ] selected workspace context add/remove.
- [ ] taskbar Bottom/Top/Left/Right renderer and strut integration.
- [ ] direct blank-surface drag docking with preview.
- [ ] semantic Compact/Default/Large taskbar metrics.
- [ ] taskbar per-output instances.
- [ ] active-output Start routing.
- [x] clock/date from real local time (`chrono::Local` in `flamewm-shell/src/quick_controls/host/run.rs`).
- [ ] calendar generated from real current month/date.
- [~] battery when present (`flamewm-integrations-linux/src/device_watch.rs`; the dock reads it, not proven on hardware).
- [~] StatusNotifier tray host (`flamewm-tray`, `flamewm-shell/src/tray_host.rs`) is in place; the XEmbed item below stays open.
- [ ] system tray/XEmbed host: pure core `crates/flamewm-xembed-tray` (dock-request decoding, `IconPixmap` ARGB conversion, click-to-button mapping) is in place with unit tests. Still open: own `_NET_SYSTEM_TRAY_S0` on X and XWayland, XComposite redirect and XDamage capture, StatusNotifierItem export and click forwarding, start from both sessions, and `engine.xembed-tray` in `capabilities.rs` once it runs (the capability stays unadvertised until then).

## Phase 4 — desktop filesystem

- [ ] XDG Desktop directory discovery.
- [x] inotify event-driven watcher for the desktop folder (`flamewm-desktop/src/desktop_watch.rs`); other folders are not covered.
- [ ] stable desktop entry identity.
- [ ] icon-theme resolution for files/folders/apps.
- [ ] persisted V8 grid positions.
- [ ] conflict-free deterministic placement.
- [ ] selection rectangle from real desktop entries.
- [ ] Ctrl/Shift multi-selection semantics.
- [ ] group drag preserving relative positions.
- [ ] rename/create/delete/move reconciliation.
- [ ] double-click open.
- [ ] context file/folder actions.
- [x] Freedesktop Trash implementation (`flamewm-explorer/src/trash.rs`: list `info/*.trashinfo`, restore, empty).
- [ ] drag-to-Trash.
- [ ] Trash empty/full icon state.
- [ ] sticky-note persistence if retained by current product contract.

## Phase 5 — settings

- [ ] One effective `SettingsSnapshot` authority.
- [ ] Atomic persistence under XDG config.
- [ ] schema version and migrations.
- [ ] immediate safe apply for appearance/accent/wallpaper/taskbar/font settings.
- [ ] rollback on native apply/persistence failure.
- [ ] semantic Settings icon resolver with Breeze + packaged fallback.
- [ ] dark/light appearance variants.
- [ ] custom accent picker.
- [ ] wallpaper picker/recent list/fit modes.
- [ ] overlay selection opacity.
- [ ] snap-preview opacity.
- [ ] taskbar edge/size persistence.
- [ ] font family/size/global bold persistence.
- [ ] curated hotkey registry.
- [ ] hotkey capture.
- [ ] Escape -> Not assigned.
- [ ] per-row restore default.
- [ ] conflict detection before native key-grab commit.
- [ ] About version/build/source/site/donation actions.

## Phase 6 — displays and scale

- [ ] RandR output model with connector + EDID-stable identity.
- [ ] selected-output-first Settings UX.
- [ ] mode enumeration.
- [ ] resolution apply transaction.
- [ ] Keep/Revert countdown owned outside the Settings process.
- [ ] crash/timeout rollback.
- [ ] output enable/disable/position/rotation when approved.
- [ ] per-output Flame shell scale 100/125/150/175/200.
- [ ] scale-keyed font/image/metric caches.
- [ ] live frame/shell migration across different-scale outputs.
- [ ] hotplug cleanup/reassignment for panel/popovers/Start.

## Phase 7 — system integrations

### D-Bus

- [x] one bounded event-loop reactor (`flamewm-reactor`, `flamewm-dbus-reactor`).
- [~] owner/reconnect handling (`NameOwnerChanged` handled in about fifteen integration files; reconnect behaviour not proven).
- [x] typed service snapshots (`flamewm-api/src/system.rs`).

### NetworkManager

- [~] real network state (`flamewm-integrations-linux/src/network_manager/`).
- [~] device/AP subscription (module present; not proven against a live NetworkManager).
- [~] Wi-Fi list on demand (scan and access-point replies in `network_manager/actions.rs`, `reply.rs`).
- [~] connect/disconnect actions (`network_manager/actions.rs`).
- [~] secret-agent-compatible credential path (secret-handling code in `network_manager/actions.rs`; not proven).
- [x] no periodic `nmcli` polling (no `nmcli` reference in the tree).

### Audio

- [~] asynchronous PulseAudio-compatible API (`flamewm-integrations-linux/src/pulse.rs`; not proven on a live server).
- [~] default sink/state subscription (`subscribe` in `pulse.rs`).
- [~] volume/mute controls (`AudioVolumeAction` and `AudioMuteAction` in `flamewm-api/src/system.rs`).
- [x] no periodic `wpctl` polling (no `wpctl` reference in the tree).

### MPRIS

- [~] player discovery/owner tracking (`NameOwnerChanged` in `flamewm-integrations-linux/src/mpris.rs`).
- [ ] active-player policy.
- [ ] metadata/title/artist.
- [~] capability-aware prev/play/next (`CanGoNext` and `CanGoPrevious` checked in `mpris.rs`).
- [x] no periodic `playerctl` polling (no `playerctl` reference in the tree).

### Bluetooth

- [~] device connect/disconnect (`flamewm-integrations-linux/src/bluetooth.rs`) and a pairing agent (`bluetooth_agent.rs`); not proven on hardware.

## Phase 8 — session/product integration

- [x] FlameWM session desktop file: `/usr/share/xsessions/flamewm.desktop` (`FlameWM (X11)`) and `/usr/share/wayland-sessions/flamewm-wayland.desktop` (`FlameWM (Wayland)`).
- [ ] startup/shutdown lifecycle.
- [~] external notification-daemon policy (`flamewm-integrations-linux/src/notifications.rs`; the policy itself is not written down).
- [~] Polkit agent policy (the agent starts before autostart, commit `3a489ba99`; policy not written down).
- [x] screen-lock command/integration (`flamewm-lock`; `session_lock.rs` for Wayland).
- [~] power/logout/reboot/shutdown implementation (`flamewm-platform/src/services/session.rs`; not proven end to end).
- [ ] XDG environment setup.
- [ ] toolkit appearance variables/defaults.
- [~] recovery if optional integrations are absent (`flamewm-integrations-linux/src/absent_service.rs`).

## Phase 9 — performance and release

- [ ] benchmark PSS for every owned resident process.
- [ ] enforce <= 40 MiB target or record exact justified exception.
- [ ] idle CPU/wakeup measurement.
- [ ] interaction latency measurement for drag/selection/task reorder.
- [ ] prove no stale motion replay after release.
- [ ] startup latency measurement.
- [ ] file-descriptor/thread counts.
- [ ] no recurring subprocess polling.
- [ ] ASan/Valgrind equivalents where applicable to FFI renderer boundary.
- [ ] complete license/provenance audit.
- [ ] release archive reproducibility/manifest verification.
- [ ] target-machine `./scripts/check` green.
- [ ] `./scripts/xephyr` real interactive smoke green.
- [ ] `./scripts/verify-visual` reviewed against approved reference.

## Phase 10 — Wayland session

The session ships; the X11 session remains the supported default. Implementation record:
`docs/WAYLAND_PLAN.md`.

### Implemented foundation

- [x] `crates/flamewm-wm-wayland` compositor crate (Smithay 0.7), binary `flamewm-wayland`.
- [x] Nested winit developer backend (`--backend=nested`).
- [x] Native DRM/KMS backend behind the crate feature `drm` (GBM + EGL/GLES, `DrmCompositor`).
- [x] systemd-logind seat session over D-Bus (`TakeControl`/`TakeDevice`, `PauseDeviceComplete` after quiescing, `ResumeDevice` fd handling), with a libseat/seatd fallback when login1 is unavailable (`logind/seatd.rs`).
- [x] libinput input, Ctrl+Alt+Fn VT switch/resume, XWayland spawn and X11 WM integration.
- [x] Dirty-driven frame scheduling with no idle paint timer.
- [x] Session wrapper, `FlameWM (Wayland)` session entry, packaging runtime set and build gates.
- [x] `--capabilities` (compile-time) and `--probe` (read-only advisory) diagnostics.

### Required before the session can be called supported

- [ ] Diagnose and fix the reported LightDM login that shows a text cursor and returns to the greeter.
- [ ] Successful native DRM login on real hardware, including first frame, panel, terminal and input.
- [ ] VT switch, pause/resume and a second login after returning to the VT.
- [ ] Native Wayland shell/desktop clients instead of X11 clients on XWayland.
- [~] Session lock: `ext-session-lock-v1` in `flamewm-wm-wayland/src/session_lock.rs`, client in `flamewm-lock/src/wayland.rs`; not proven on hardware.
- [~] Screenshot and portal integration: the screenshot app and its portal exist, and wlr-screencopy serves whole outputs into shm buffers (`flamewm-wm-wayland/src/screencopy.rs`). The ScreenCast portal refuses every stream until a PipeWire producer is wired (`flamewm-pipewire` has no dependent crate yet).
- [~] Output layout, gamma LUT, DPMS and hardware cursor plane: code exists (`output_layout.rs`, `drm/gamma.rs`, `output_power.rs`, `drm/cursor_plane.rs`); per-output scale and on-hardware proof are not shown.
- [ ] Terminal transparency over a composited backdrop (black at the default 80% opacity).
- [ ] Launcher settings parity and resize/taskbar middle-click coverage.

## Phase 11 — KDE-like gaps

Not started. Each gap is a ready unit in `docs/goals/runs/night/queue.md`; this list points at that queue and is not a second backlog.

- [ ] Printing (CUPS-style queue, printer discovery, print dialog).
- [ ] Text editor and PDF/document viewer.
- [ ] Character map, screen colour picker, emoji picker.
- [ ] Activities (named activities with per-activity windows and wallpapers).
- [ ] AT-SPI accessibility bridge and screen reader.
- [ ] Secret store (Secret Service API) for credentials.
- [ ] Input-method (IME) path: `zwp_input_method_v2` server and an IBus/fcitx bridge. Text-input-v3 is already in the compositor (`flamewm-wm-wayland/src/handlers.rs`).
- [ ] Sticky keys and slow keys: the settings exist, no key engine acts on them.
- [ ] Fingerprint unlock on the lock screen.
- [ ] Session restore (reopen windows at login).
- [ ] Disk usage analyser; wallpaper slideshow.
- [ ] Settings pages for date and time, language and region, users, and window rules.
