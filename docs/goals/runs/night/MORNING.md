# Morning notes: night/self-improve

## Update (HEAD 1a64332d5, pushed)

**Reminder:** `/etc/environment` line 6, `FLAMEWM_XWAYLAND_SHARP=0`, causes the 125% blur on this machine. The code default is sharp. Remove the line to test the sharp path.

**Landed since b7cfe6846** (6 commits; nothing built or run by us):
- 00c5c85d6 fix(dbus): survive bus disconnects, throttle control snapshots (16 files). Covers old items 1 (D-Bus reconnect) and 2 (snapshot throttle). The throttle is the snapshot gate in flamewm-api, not explorer `progress.rs`.
- 94fd04493 fix(wayland): cancel a drag instead of dropping it when its grab is removed (third_party/smithay, 2 files).
- 1a64332d5 fix(build): record two missing Cargo.lock dependencies.
- 28f51d1d8 style: rustfmt the lock surface scale helper.
- 86ca62a6c and 712b4b937: refactor, test modules moved into their own files.

**Held units and confidence** (confidence that it works, not that it compiles):
- Clipboard history: 10 index patches, copied to `/run/media/linsaftw/SDD/flamewm-targets/night-units/parked/clip-patches/` (01 to 10). Check with `git apply --cached --check` before use. No confidence given.
- Explorer: no confidence given.
- Lock set: moderate.
- Idle dim: about 75%. Default on at 5 min needs your OK.
- Mic and Bluetooth: about 85%.
- Hidden SSID and captive portal: about 80% compile, 60% behaviour. Never run. (Replaces the earlier 90%.)
- XEmbed tray: no confidence given.
- Scanout 1:1: no confidence given.
- Mic-mute key: no confidence given.

**First build commands** (in the night worktree, one at a time, record each exit code):
1. `cargo metadata --locked >/dev/null`
2. `cargo check -p smithay` (drag fix 94fd04493)
3. `cargo check --locked --workspace`
4. `cargo test -p flamewm-control-dbus -p flamewm-api -p flamewm-reactor -p flamewm-tray`
5. `cargo test -p flamewm-dbus-reactor` (`real_bus` may need a live session bus)

**Runtime checks for the D-Bus fixes** (not run yet):
- Break the bus in a live session (restart the user bus or drop the taskbar's connection). Confirm the taskbar and tray recover without a session restart. Read the frame.
- Make a burst of window and tray changes. Count control snapshots over one second; they should not go out on every event.

COMMIT-PLAN.md is from e8b80c165 and is stale for 00c5c85d6. Re-plan before committing those groups.

## Older notes (written at e8b80c165; HEAD has moved since)

## Held below 95%, build these first
Group IDs are COMMIT-PLAN.md `G##` (refreshed at HEAD `e8b80c165`, 636 dirty entries). Re-run `git status` before staging. Commit each item alone with its untracked files, then run its test package. No cargo, git write or OpenCode was run in this refresh.

1. **D-Bus reconnect**: the only dirty file is `crates/flamewm-control-dbus/src/lib.rs` (G18). `src/mutation_queue.rs` and `flamewm-wm-wayland/src/logind.rs` are tracked and clean, so the old file list is stale. Owner not pinned. Test: `cargo test -p flamewm-control-dbus`.
2. **Snapshot throttle**: `crates/flamewm-explorer/src/progress.rs` is tracked and clean, so there is no uncommitted throttle there. Drop it unless a diff shows one.
3. **Popup stale-lease fix**: `crates/flamewm-shell/src/app/popups.rs` (dirty, G38). Lease release is in 87d4fd5b7. Test: `cargo test -p flamewm-shell`.
4. **removable_mounts.rs data-loss fix** (90%): `crates/flamewm-integrations-linux/src/removable_mounts.rs` (G23). It calls the new `mount_notice.rs`, so it stays in G23. `collect()` still joins drain threads with no deadline (A15 #14); confirm before committing. Test: `cargo test -p flamewm-integrations-linux removable_mounts`.
5. **Screenshot set** (G16): `crates/flamewm-screenshot/**`, `packaging/xdg-desktop-portal/*`, `docs/SCREENSHOT.md`. Needs only G12 (dbus-reactor). Test: `cargo test -p flamewm-screenshot`.
6. **Settings set** (G39): `crates/flamewm-settings/**`, `ui/settings.html`. Needs G12, G17, G23, G26, G30. Test: `cargo test -p flamewm-settings`.
7. **Archiver** (G05, then G32): `crates/flamewm-archiver/**`, then `crates/flamewm-archiver-app/**`. Test: `cargo test -p flamewm-archiver -p flamewm-archiver-app`.
8. **wm-wayland** (G41): `crates/flamewm-wm-wayland/**`, one commit. Needs G08, G09, G11, G14, G17, G18, G22, G25. Test: `cargo test -p flamewm-wm-wayland`.
9. **dm-ipc and lock** (G06, G27): `crates/flamewm-dm-ipc/**`, then `crates/flamewm-lock/**`. Test: `cargo test -p flamewm-dm-ipc -p flamewm-lock`.
10. **Explorer** (G31): `crates/flamewm-explorer/**`, `tools/test_flamewm_explorer_source_contract.py`. Needs G05, G11, G15, G17, G23, G25, G26, G30. Test: `cargo test -p flamewm-explorer`. The Python contract test is not run here (no-python rule).
11. **Window home-output memory**: `crates/flamewm-wm-wayland/src/input/pointer.rs` (`home_output_changed`). Dirty, but inside G41, so it has no separate commit.

Unverified: this list came from an older summary. Item 2 has no uncommitted change. Items 3 and 4 have commit or log evidence. No log entry exists for a fix to item 2.

Branch night/self-improve (worktree flamewm-webrender-wt/night). HEAD e8b80c165. Nothing was built, compiled, tested or benchmarked in this refresh, and no cargo, git write or OpenCode command was run. Read the frames yourself before trusting any of it.

## Check first
1. **Sharp scaling is off on this machine.** `/etc/environment` line 6 sets `FLAMEWM_XWAYLAND_SHARP=0`. The code default is sharp (outputs.rs:740 turns it off only for the exact value `0`). Remove the line to test the sharp 125% path. Line 7 sets `FLAMEWM_WATCHDOG_MS=45000`.
2. **Rebuild and install before testing.** The installed build lacks the switcher spin fix 6c4f04bf3. Nothing installed reflects HEAD.
3. **Commit by group, not by file.** COMMIT-PLAN.md has 49 groups in order (G00 to G48). Uncommitted modified files depend on untracked files, so commit each group with its untracked files.
4. **Cargo.lock** has 14 hunks in 11 groups (G00, G06, G07, G13, G14, G16, G37, G40, G41, G42, G44; hunk 783 is split between G07 and G37). Never commit the whole file. Run `cargo metadata --locked` after G00 and `cargo check --locked --workspace` at each boundary gate.
5. **Frozen taskbar and quick popups** are not on this branch yet (see BOARD.md Queued).

## Build and test order (first pass, one commit at a time)
Each command is a gate. Record the real exit code and the first error. Do not call a group done until its own tests pass.
1. G00: `cargo metadata --locked >/dev/null` (lock consistency only).
2. G01: `cargo check -p smithay` (the XWayland start split, the riskiest change).
3. Each later group: commit it, then run the crate tests named for it in COMMIT-PLAN.md.
4. Boundary gates: `cargo check --locked --workspace` after G02, G12, G23, G37, G41, G44 and G48.
5. G43, G45 and G48: shell tests in `scripts/tests/` only. Python tool tests (G31, G46) are not run by agents.

## Known compile doubts
- **Overview (Present Windows):** HEAD's state/mod.rs has no Overview references. overview.rs, render/overview_paint.rs and window-core overview_layout.rs are untracked. The old board says the build breaks without the state field and hooks. Not checked here.
- **Splits:** wm-wayland state/, render-x11 app/ (about 27 untracked files), settings app_impl_1/, explorer jobs/, shell start_view/ and taskbar tasks/. Moved code, so duplicate or missing items are likely.
- **Untracked test modules** in several crates. HEAD does not declare them, so HEAD compiles without them. The working tree depends on them.
- **Cargo.lock** hand-edited in several commits; PNG decode is a direct dependency and its size limit may refuse large files.
- **lock and greeter** (group 13): changed login-attempt and lock-state handling. Never run.

## What landed (by area, from git log 4e6c97799..5673c5495)
- **Session and XWayland:** XWayland-started apps told the session is X11 (7b8256322); session activation retried once if logind refuses (be7abbdbd); polkit agent started before autostart (3a489ba99).
- **Compositor and blur:** thumbnail refresh loop fixed (6c4f04bf3, the switcher spin); backdrop blur skipped while a window moves (4df202058); scaled app windows stay sharp, dead keys compose on the lock (9f6fcd690); titlebars kept out of the capture they sample (47cf5a2d6).
- **Taskbar and shell:** unclickable panel when fullscreen has no surface (ad1837a43); taskbar tasks from all screens (86f4c1d3f); popups dismissed and focus layers set on touch press (e1367a392); keyboard-layout label logic (cb4648512); dock split into modules (19024cfbd); popup lease released when its helper exits (87d4fd5b7); timed-out popup opens (c9252288a).
- **Tray:** full refresh kept on partial replies (ebced3d99), expiry filter corrected (3328650bc), tray reserve sized from what is shown (4645ac83f), shorter logind reads and tray walk cache (61d89cde0).
- **Titles and Explorer:** title follows the current folder and keeps the path end when cut (850450f5a), long paths cut with dots the fallback font can draw (a22cc8759), terminal reflows on resize and shows live folder title (7ba680552), Explorer keyboard focus ring (a8e4efc30).
- **Desktop and apps:** icon themes and wallpaper re-checked on workspace switch (f256e211e); folder watches re-armed, linked launchers followed (2d8678c99); trash move and empty serialized (5d736159d); remote rename (1f4b918d2); image viewer live backdrop (b43d2f037); task manager units and stable network rate (a7eb83da6); equalizer values rejected out of range (133fcd91e).
- **Lock, audio and network:** cancellable slow lock checks (f4e06479d); refused audio subscriptions recovered (5b8366623); pasted secrets bounded and activation classified (804937147); clipboard does not restore text copied before a lock (13b81b8ff).
- **Screenshot:** refuses unsized outputs (882c05bdb); annotations scaled in the export (779d5b1a3); setup roundtrips bounded (a3231452b).
- **Speed:** layout cache and line breaking, scrollback reuse, GIF frame bound (86bf943af), backdrop capture buffer reuse (ae52cf3a0), slow keys state machine (f993850a7).

## What is risky
- **lock and greeter:** never run.
- **XWayland start split** (third_party smithay, 3 files, uncommitted): not in this commit range, but on the same start-up path.
- **Splits:** moved code in wm-wayland, render-x11, settings, explorer and shell. Compile errors likely.
- **Overview:** half-wired; see Known compile doubts.
- **Working tree:** 492 status lines at 03:01Z, moving while coders work. Much of it has never been reviewed or built.
- **Blur and scale:** 125% blur is not fixed in verified code. Sharp is the default; `/etc/environment` turns it off on this machine.
- **Taskbar clicks:** ad1837a43 and 86f4c1d3f are on HEAD. Not proven: not built, not run.

## Screenshots to take (after the build, in a live session with sharp scaling on)
Read each PNG yourself. Record the file path and one sentence of what you see.
1. **125% XWayland blur.** Unset `FLAMEWM_XWAYLAND_SHARP` and log out or restart the session. Open an XWayland app at 125% scale and capture a zoomed crop of a text edge. Pass: glyph edges are sharp, with no visible upscaling blur. Fail: soft or doubled edges. Relevant commits: 7b8256322, 9f6fcd690.
2. **Start menu blur.** Open the Start menu over a window and capture the backdrop. Pass: the blur matches the other shell surfaces and does not stall the frame. The Start view code is uncommitted (group 15), so check the working-tree build, not HEAD.
3. **Alt+Tab.** Hold Alt+Tab across several windows and release. Pass: the switcher does not spin; thumbnails show the right windows. Relevant commit: 6c4f04bf3. The switcher settings and tests are uncommitted (groups 04 and 15).
4. **Tray.** Start an app with a tray icon, then capture the taskbar. Pass: the icon shows, updates, and the tray reserve matches what is shown. Relevant commits: ebced3d99, 3328650bc, 4645ac83f. xembed-tray is untracked (group 03).
5. **Titlebar folder.** Open Explorer, navigate to a deep path, and capture the titlebar. Pass: the title follows the current folder and a long path is cut with dots, not clipped to a box. Relevant commits: 850450f5a, a22cc8759, 7ba680552.
6. **XWayland draw scale (parked, unverified).** Decides between the committed model (element scale = scale / client_scale, commit 336f2646b) and the parked model (element scale = scale). Patch and both models: /run/media/linsaftw/SDD/flamewm-targets/night-units/parked/xwayland-draw-scale.patch. Run `scripts/wayland-scale-shot <bin-dir> 125 <out.png>` under `flock /run/media/linsaftw/SDD/work/capture.lock` for a build with each model. Read the PNG: measure the taskbar (override-redirect) and one managed X11 window edge in device px. Expect 1920 px for a 1920 X window at 125% under the parked model, 1536 px (0.8x) under the committed one. Also run a 125% primary with a 100% second output and measure the X client there (logical 1536 under the parked model, 1229 under the committed one). Apply whichever matches the frame; if neither does, the XWayland viewport path (fractional scale, client_scale divided again in smithay) is the next suspect. Relevant commit: 336f2646b.

## Unit files
The night-units folder holds 45 numbered unit headings (old count, not re-counted). The high-priority ones not started yet: packaging U1-U3, w11-new U1-U4, and archiver U1 (edit feeds its partial back into the archive). The archiver unit files cite another worktree's paths, so re-check their line numbers here first.
