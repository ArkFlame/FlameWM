# Night queue: KDE-like feature gaps

Source: gap scan of the night worktree on 2026-12-27 (HEAD `6527eed67` at scan time), after the
`4e6c97799..HEAD` night commits. Each unit is one outcome with the files it owns. Paths are new files
unless marked "edit". Shared files (root `Cargo.toml` members, `protocols/mod.rs`, the settings page
registry) take small targeted edits only, re-read just before the edit.

Status: every unit is `ready` unless it says `decision` (an owner choice is needed first; do not force it).
Size: S = under half a day, M = about a day, L = several days, XL = a milestone.

Rules for every unit (from AGENTS.md): no cargo or build by workers, no git writes, no python, no sleep.
Debian dependency gate applies to any new runtime or build dependency (query apt-intel and the native
solver first). Reference code lives in `.vendor/` when present; otherwise cite the upstream spec named.

## Verified and dropped (already present, do not file)

- Pointer acceleration and touchpad settings: `flamewm-api/src/pointer_controls.rs`, `flamewm-settings/src/consts.rs`.
- Text-input-v3 on the compositor: `flamewm-wm-wayland/src/handlers.rs:53,2338`. Only the IME side is open (NU-07, NU-08).
- Downloads `user-dirs.dirs` parsing: `flamewm-downloads-core/src/lib.rs:180`. Reused by NU-31.
- Window-rule engine: `flamewm-window-core/src/rules.rs`. Only the settings UI is open (NU-26).
- StatusNotifier tray and the XEmbed core: another worker owns the XEmbed line; not filed here.

## Accessibility

### NU-01 AT-SPI accessibility tree model (pure, no D-Bus)  [L, ready]
- Gap: no `AT-SPI`/`org.a11y` reference in `crates` (0 hits).
- Owns: `crates/flamewm-a11y-core/` (new: `Cargo.toml`, `src/lib.rs`, `src/tree.rs`, `src/role.rs`).
- Outcome: pure model of an accessibility node (role, name, bounds, states, children) and a diff between two snapshots. No D-Bus.
- Acceptance: unit tests for role mapping, tree diff and bounds clamping; no `unsafe`.
- Reference: AT-SPI2 interface spec (`org.a11y.atspi.Accessible`).

### NU-02 AT-SPI bus registration and tree export  [L, ready, after NU-01]
- Owns: `crates/flamewm-a11y-bus/` (new).
- Outcome: connect to the accessibility bus (`org.a11y.Bus.GetAddress`), register the root, and answer `GetChildren`/`GetRole`/`GetName` from NU-01 snapshots. Uses `flamewm-dbus-reactor`; no new polling.
- Acceptance: a bounded test client lists the root and its children; no busy loop when idle.

### NU-03 Screen reader speech output  [M, decision: runtime dependency on speech-dispatcher]
- Owns: `crates/flamewm-screenreader/` (new).
- Outcome: subscribe to focus events from NU-02 and speak the name and role through speech-dispatcher.
- Acceptance: focus change produces one speech request; the speech channel is optional and absent-safe.

### NU-04 Sticky keys and slow keys state machine  [M, ready]
- Gap: the settings exist (`flamewm-platform/src/settings/stable.rs:112-113`, `product.rs:249`) but no key engine acts on them.
- Owns: `crates/flamewm-api/src/sticky_keys.rs` (new, pure).
- Outcome: pure state machine for sticky modifiers (latch, lock on double tap) and slow-key acceptance delay.
- Acceptance: table tests for latch, unlatch on non-modifier key, double-tap lock, and slow-key timing.

### NU-05 Sticky/slow keys on X11  [M, ready, after NU-04]
- Owns: `crates/flamewm-wm-x11/src/wm/sticky_keys.rs` (new); edit `crates/flamewm-wm-x11/src/wm/raw_keys.rs` (small hook).
- Outcome: route raw key events through NU-04 when the setting is on; the setting off path is byte-identical in behaviour.
- Acceptance: tests with synthetic key events; off-path tests unchanged.

### NU-06 Sticky/slow keys on Wayland  [M, ready, after NU-04]
- Owns: `crates/flamewm-wm-wayland/src/drm/sticky_keys.rs` (new); edit `crates/flamewm-wm-wayland/src/drm/input.rs` (small hook).
- Outcome: same as NU-05 for the libinput path.

### NU-07 zwp_input_method_v2 server in the compositor  [L, ready]
- Gap: text-input-v3 exists; the input-method side does not (no `input_method` global).
- Owns: `crates/flamewm-wm-wayland/src/protocols/input_method.rs` (new); edit `protocols/mod.rs` (register the global).
- Outcome: advertise the input-method manager, forward preedit and commit to the focused text-input client.
- Acceptance: a test client receives commit text; the global is absent while the session is locked.

### NU-08 IME client bridge (IBus or fcitx5)  [L, decision: which framework first]
- Owns: `crates/flamewm-input-method/` (new).
- Outcome: connect the IME daemon to NU-07 on Wayland; XIM is out of scope here.

## Printing

### NU-09 CUPS IPP printer discovery core  [L, ready]
- Gap: no `CUPS`/`IPP` code (0 hits).
- Owns: `crates/flamewm-printing-core/` (new: `Cargo.toml`, `src/lib.rs`, `src/ipp.rs`, `src/discovery.rs`).
- Outcome: build and parse IPP `Get-Printers` requests over the CUPS Unix socket; return printer name, state and accepted formats.
- Acceptance: encode/decode round-trip tests on captured byte fixtures; no network I/O in tests.

### NU-10 Print job model and monitor  [M, ready, after NU-09]
- Owns: `crates/flamewm-printing-core/src/jobs.rs` (new).
- Outcome: `Get-Jobs` parsing and a job state model (pending, printing, done, aborted).
- Acceptance: state transition table tests.

### NU-11 Print dialog app  [M, ready, after NU-09]
- Owns: `crates/flamewm-print-dialog/` (new).
- Outcome: a dialog that lists printers, copies and page range, and submits a job through NU-09.
- Acceptance: the dialog's submit path is covered by a fake-socket test.

### NU-12 Printers settings page  [S, ready, after NU-09]
- Owns: `crates/flamewm-settings/src/printers_page.rs` (new); edit the settings page registry (small).
- Outcome: list printers and set the default; read-only in this unit if NU-09 has no write path.

## Applications

### NU-13 Text editor buffer model  [M, ready]
- Gap: no editor app (`text.?editor` 0 hits).
- Owns: `crates/flamewm-editor-core/` (new).
- Outcome: piece-table or gap buffer with undo/redo grouping and atomic save (write temp, fsync, rename). Check `flamewm-settings-core` for an existing atomic writer and reuse it instead of copying.
- Acceptance: undo/redo and save-failure tests; a file that fails to save keeps the buffer dirty.

### NU-14 Text editor window  [L, ready, after NU-13]
- Owns: `crates/flamewm-editor/` (new).
- Outcome: window with open, save, find, and line numbers, built on the existing UI document runtime (`flamewm-ui-document`).
- Acceptance: UI contract test; a screenshot of an open file is read and checked by a reviewer.

### NU-15 Document core: PDF page count and raster  [L, decision: poppler vs pdfium vs a pure parser]
- Gap: no PDF support (`pdf` matches only conversion-core).
- Owns: `crates/flamewm-document-core/` (new).
- Outcome: open a PDF, report the page count, and rasterise one page to an RGBA buffer at a given scale.
- Acceptance: a fixture PDF gives the expected page count and one known pixel.

### NU-16 PDF viewer window  [M, ready, after NU-15]
- Owns: `crates/flamewm-pdf-viewer/` (new).
- Outcome: page navigation and zoom over NU-15.

### NU-17 Character map  [S, ready]
- Gap: no character map (0 hits).
- Owns: `crates/flamewm-charmap/` (new).
- Outcome: browse Unicode blocks and copy a character. Block table generated at build time from the Unicode data file; no runtime fetch.
- Acceptance: block lookup test for a known code point.

### NU-18 Screen colour picker  [S, ready]
- Gap: the settings colour picker is for theme colours only.
- Owns: `crates/flamewm-colour-picker/` (new).
- Outcome: sample the pixel under the pointer through the existing screenshot capture path and copy `#rrggbb`.
- Acceptance: pure conversion tests; the capture call is behind a trait so the test uses a fixed frame.

### NU-19 Emoji picker  [M, ready]
- Gap: no emoji picker (0 hits); emoji only appear as glyphs in the terminal and text layout.
- Owns: `crates/flamewm-emoji-picker/` (new).
- Outcome: search and insert emoji from a table generated from the Unicode emoji test data at build time.
- Acceptance: search test for a known name returns the expected code point.

### NU-20 Disk usage core  [M, ready]
- Gap: no disk usage analyser (0 hits).
- Owns: `crates/flamewm-disk-usage-core/` (new).
- Outcome: bounded tree scan (no symlink follow, one filesystem by default) returning size per directory.
- Acceptance: fixture tree test; the scan stops at a configured entry cap.

### NU-21 Disk usage window  [M, ready, after NU-20]
- Owns: `crates/flamewm-disk-usage/` (new).
- Outcome: treemap or sorted list over NU-20.

### NU-22 Software catalog reader (AppStream, read-only)  [M, ready]
- Gap: `appstream|flatpak` matches only 7 files, none a catalog reader.
- Owns: `crates/flamewm-appstream-core/` (new).
- Outcome: read `metainfo` XML from the standard data dirs and list applications with name, summary and icon name. No install action.
- Acceptance: fixture XML parse test.

## Desktop and shell

### NU-23 Wallpaper slideshow model  [S, ready]
- Gap: no slideshow (0 hits).
- Owns: `crates/flamewm-desktop-core/src/slideshow.rs` (new).
- Outcome: ordered image list, interval, and next-image selection, with no timer in the model.
- Acceptance: selection test across wrap-around.

### NU-24 Activities model  [M, ready]
- Gap: no activities (0 hits for the activity id).
- Owns: `crates/flamewm-activities-core/` (new).
- Outcome: named activities, window-to-activity assignment, and the current activity. Pure model.
- Acceptance: assign, switch and remove tests; removing an activity moves its windows to the default.

### NU-25 Activities shell strip  [L, ready, after NU-24]
- Owns: `crates/flamewm-shell/src/activities.rs` (new); edit the shell runtime registration (small).
- Outcome: a strip to switch activities that shows the current one, using the shell's existing popover pattern.

### NU-26 Window rules settings page  [M, ready]
- Gap: rules exist in `flamewm-window-core/src/rules.rs` but no settings page edits them.
- Owns: `crates/flamewm-settings/src/window_rules_page.rs` (new); edit the page registry (small).
- Outcome: list, add, edit and delete rules through the existing rules model. Read the rule model; do not change its matching.
- Acceptance: a round-trip test of add, edit and delete.

### NU-27 Date and time settings page  [M, ready]
- Gap: no `timedated` client (0 hits); the clock shows the local zone only.
- Owns: `crates/flamewm-settings/src/datetime_page.rs` (new), `crates/flamewm-settings-core/src/timedate.rs` (new).
- Outcome: show and set the time zone and NTP state through `org.freedesktop.timedate1`. Setting requires polkit; the page reports denial.
- Acceptance: parse test for a fixture zone list; denial path shows the message.

### NU-28 Language and region settings page  [M, ready]
- Gap: no `localed` client (0 hits).
- Owns: `crates/flamewm-settings/src/region_page.rs` (new), `crates/flamewm-settings-core/src/locale.rs` (new).
- Outcome: read and set `LANG` and formats through `org.freedesktop.locale1`.
- Acceptance: parse test for the locale list; the page marks changes as needing a new session.

### NU-29 Users settings page (read-only)  [S, ready]
- Gap: no AccountsService client (0 hits).
- Owns: `crates/flamewm-settings/src/users_page.rs` (new), `crates/flamewm-settings-core/src/accounts.rs` (new).
- Outcome: list local users with name and icon from `org.freedesktop.Accounts`. Read-only.
- Acceptance: parse test for a fixture user list.

### NU-30 Session restore model  [L, decision: which windows to restore and what is private]
- Gap: no restore (`session_env.rs` only).
- Owns: `crates/flamewm-session-core/src/restore.rs` (new).
- Outcome: record the launch command, workspace and geometry of each managed window at logout, and replay them at login. Skip windows with no launch command.
- Acceptance: record and replay round-trip on fixtures; a missing command is skipped without error.

### NU-31 Desktop folder: XDG Desktop path  [S, ready]
- Gap: the desktop folder path is not read from `user-dirs.dirs` (only the Downloads path is).
- Owns: `crates/flamewm-desktop/src/xdg_dirs.rs` (new).
- Outcome: resolve `XDG_DESKTOP_DIR` with the same parser as `flamewm-downloads-core/src/lib.rs:183`. Reuse it; if it is private, expose it in one place instead of copying.
- Acceptance: test with a `user-dirs.dirs` fixture that moves the Desktop folder; fallback to `~/Desktop`.

### NU-32 Drag to Trash on the desktop  [M, ready]
- Gap: the desktop has Trash actions (`entry.empty-trash`, `confirm.trash`) but no drop target for a dragged entry.
- Owns: `crates/flamewm-desktop/src/drop_trash.rs` (new); edit `crates/flamewm-desktop/src/drag.rs` (small hook).
- Outcome: dropping an entry on the Trash slot moves it to Trash through `flamewm-explorer/src/trash.rs`.
- Acceptance: drop test moves one file; a dropped directory moves as one unit.

### NU-33 Trash full and empty icon state  [S, ready]
- Owns: `crates/flamewm-desktop/src/trash_icon.rs` (new); a pure count function in `flamewm-explorer/src/trash.rs` (small).
- Outcome: the Trash icon shows full or empty from the count of `info/*.trashinfo` files.
- Acceptance: count test with 0 and 2 entries.

## Platform and secrets

### NU-34 Secret Service data model and encrypted store  [L, decision: key source and cipher]
- Gap: keyring environment is passed through (`session_env.rs`) but no Secret Service provider exists.
- Owns: `crates/flamewm-secrets-core/` (new).
- Outcome: collections, items, attributes and an encrypted-at-rest store. Key handling is an owner decision; this unit ships the model and the store interface only.
- Acceptance: create, lookup by attribute, and delete tests; a wrong key fails closed.

### NU-35 Secret Service D-Bus provider  [L, decision, after NU-34]
- Owns: `crates/flamewm-secrets-service/` (new).
- Outcome: serve `org.freedesktop.secrets` through `flamewm-dbus-reactor`, with prompts routed to the shell.

### NU-36 Fingerprint unlock on the lock screen  [M, ready after a presence check]
- Gap: no `fprint` reference (0 hits). Step 0: check that `fprintd` is present on the target and that PAM is the unlock path (`flamewm-lock/src/pam.rs`).
- Owns: `crates/flamewm-lock/src/fprint.rs` (new).
- Outcome: start a verify over `net.reactivated.Fprint` and feed the result into the lock state. Password remains the fallback.
- Acceptance: a verify timeout returns to the password field; a rejected finger does not unlock.

## X11 window manager

### NU-37 `_NET_WM_FULLSCREEN_MONITORS`  [S, ready]
- Gap: no reference in the WM crates (only `flamewm-api/src/capabilities.rs`).
- Owns: `crates/flamewm-wm-x11/src/wm/fullscreen_monitors.rs` (new).
- Outcome: honour the four monitor indices when a client requests fullscreen across monitors.
- Acceptance: pure selection test for a two-monitor layout with a negative origin.

### NU-38 `WM_CLIENT_LEADER` window groups  [M, ready]
- Gap: no `WM_CLIENT_LEADER` in the WM crates (0 hits).
- Owns: `crates/flamewm-wm-x11/src/wm/client_leader.rs` (new).
- Outcome: group windows by leader for stacking, minimise and focus, using the transient-group path already in `wm/transient_group.rs`.
- Acceptance: leader group minimise test.

## Media

### NU-39 PipeWire ScreenCast producer  [XL, ready]
- Gap: `flamewm-screenshot/src/screencast/stream.rs` refuses every stream; `flamewm-pipewire` has no dependent crate.
- Owns: `crates/flamewm-pipewire/src/producer.rs` (new); edit `crates/flamewm-screenshot/src/screencast/stream.rs` (the refusal).
- Outcome: publish a video stream from the `flamewm-frame-source` frames over the existing native-protocol codec (no libpipewire link).
- Acceptance: codec round-trip test; a stream opens and yields one frame in a live session. A reviewer reads the frame.

## Parked (owner decision before any work)

### NU-40 Phone link (KDE Connect-like)  [XL, decision: scope and pairing protocol]
- Gap: no phone link (0 hits).
- Owns: `crates/flamewm-phone-link/` (new). Do not start until scope is decided.

## Suggested order

1. Small and independent first: NU-17, NU-18, NU-23, NU-31, NU-33, NU-37, NU-27, NU-28, NU-29.
2. Then the core models: NU-04, NU-09, NU-13, NU-15, NU-20, NU-24, NU-01.
3. Then the UI on top of those models, then the decision units once an owner answers.
