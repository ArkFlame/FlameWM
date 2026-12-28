# Night board

Status update: HEAD 1a64332d5 (pushed). Since b7cfe6846: 00c5c85d6 (D-Bus bus-disconnect recovery and control-snapshot throttle; covers old D-Bus reconnect and snapshot throttle items), 94fd04493 (drag cancel, smithay), 1a64332d5 (Cargo.lock deps), 28f51d1d8 (rustfmt), 86ca62a6c and 712b4b937 (test module moves). None built or run.

Branch night/self-improve. HEAD 5673c5495 at 2026-12-28 03:01Z when this board was written. Coders keep committing, so check `git log` before relying on it. This board replaces the one written at e10de6aa7.

## Done
- 215 non-merge commits since 4e6c97799, plus 1 merge. By type: 158 fix, 15 refactor, 13 perf, 11 feat, 8 docs, 6 style, 2 test, 1 release (0.2.85, 23a795592), 1 diag.
- Since bfb919037 (the previous snapshot): 2d8678c99 (re-arm folder watches, follow linked launchers), be7abbdbd (retry session activation once if logind refuses), f993850a7 (slow-keys state machine), ae52cf3a0 (reuse backdrop capture buffer, faster hash), 8cbb22309 (render-x11 app and damage-plan split), plus two format-only commits (ef29425c2, 5673c5495).
- On HEAD and in range: ad1837a43 and 86f4c1d3f (taskbar clickability, tasks from all screens), 6c4f04bf3 (switcher thumbnail refresh loop), 9f6fcd690 (dead keys on lock, scaled apps stay sharp), 7b8256322 (XWayland apps told the session is X11), 4df202058 (skip backdrop blur while a window moves), cb4648512, 19024cfbd, 23a795592, 3235e2551.
- Not on HEAD: a555acda8 (W5-03 lock-frame buffer pooling, branch w5-03-lock-pool).
- Nothing in this range has been built, compiled or tested by us. Grouped by area in MORNING.md.

## Uncommitted
- `git status --porcelain -uall`: 492 lines at 03:01Z. Partitioned into 26 commit groups in COMMIT-PLAN.md. Nothing is committed or staged by this run.
- Reasons recorded in the repo or on the old board:
  - Archiver: about 85-93% done on the old board. Two archiver commits landed in this range (9049ce033, a696d51cf); the rest is still uncommitted.
  - Overview (Present Windows): half-wired. overview.rs, render/overview_paint.rs and window-core overview_layout.rs are untracked, and HEAD's state/mod.rs has no Overview references.
  - XWayland start split: 3 files in third_party/smithay. Riskiest start-up path.
  - Start menu: app/start_view/ and async_projection/start_view/ are untracked. HEAD already declares `mod start_view` and uses the tracked files.
  - Calculator: crates/flamewm-calculator and flamewm-calculator-app are new and untracked, with ui/calculator/ and a desktop file.
  - Reasons for the other groups are not recorded. Read the diffs before deciding.

## Running (carried forward from the old board, not re-checked against this log)
- XWayland non-blocking start and blur trace: smithay xwm, wm-wayland xwayland.rs, model.rs.
- Blur follows the client (KWin): dock_backdrop.rs, render/mod.rs.
- Per-output frame pacing: resize_pacing.rs, redraw.rs, drm/events.rs, desktop rubber.rs.
- HiDPI popups, dialogs and scale: shell runtime/panels.rs, desktop menus.rs, output_scale.rs.
- Desktop exit flush: desktop main.rs, Cargo.toml.
- Splits: wm-wayland state/, render-x11 app/, settings app_impl, explorer jobs, shell projection/panel.
- Scouts: keyboard a11y, KDE features, CPU/memory.

## Held units (status, confidence = works, not compiles)
- Clipboard history: 10 index patches in /run/media/linsaftw/SDD/flamewm-targets/night-units/parked/clip-patches/. No confidence given.
- Explorer: no confidence given.
- Lock set: moderate.
- Idle dim: ~75%. Default on at 5 min needs user OK.
- Mic and Bluetooth: ~85%.
- Hidden SSID and captive portal: ~80% compile, ~60% behaviour. Never run.
- XEmbed tray: no confidence given.
- Scanout 1:1: no confidence given.
- Mic-mute key: no confidence given.

## Unit files (night-units folder)
- 45 numbered unit headings, from the old board's count (not re-counted). Unit files carry no status lines, so "landed" is read from git log only.
- High priority, not yet started on this branch:
  - packaging U1-U3: `.deb` install fails on an alternative Depends; source install skips runtime deps the `.deb` declares; install.sh source build is not the build-deb recipe and skips the DRM gate. No Depends lines changed in the working tree.
  - w11-new U1-U4: toasts show during screen share and fullscreen; no `org.freedesktop.portal.Inhibit`; keyboard-layout indicator (cb4648512 has landed label logic, so check the unit against it first); 3- and 4-finger swipes bound to nothing. swipe_actions.rs is untracked.
  - archiver U1 (HIGH): edit add/remove feeds its own in-progress partial back into the archive. Medium: U2 zip ignores declared size, U3 add silently removes entries, U4 conversions lack per-job cancel.
- Archiver unit files cite the eq-live worktree path. Re-verify line numbers in the night worktree before fixing.

## Queued
- HiDPI fallback without fractional scale: ui-wayland window.rs around lines 555-650. Starts after its review ends.
- Window rules: wire rules.rs in, or merge the window rule formats into one.
- Popup blur: confirm on a live session.
- Splits of desktop rubber.rs (after pacing lands).
- XWayland startup check script run (needs a live session). scripts/check-xwayland-startup-logs is untracked.
- XDND bridge between X11 and Wayland apps (not implemented; third_party smithay xwm).
- Auto-mount failures are stderr only; surface them as a shell notification.
- Frozen taskbar: lost D-Bus connection. Fix landed in 00c5c85d6. Not run yet; needs a live check.
- Quick popups blocked by a gpu-helper hung in the NVIDIA driver. Not on this branch yet.

## Risks
- lock/greeter: changed login-attempt and lock-state handling, never run (group 13).
- XWayland start split (third_party smithay, group 05): riskiest part of the start-up path. Uncommitted.
- Splits: moved code in wm-wayland, render-x11, settings, explorer and shell. Untracked split files sit beside modified files. Compile errors likely.
- Overview: HEAD has no state field or hooks. Working tree state must be checked before any build.
- Commit ordering: several uncommitted modified files depend on untracked files, so each group must be committed with its untracked files. Commit in COMMIT-PLAN order.
- Cargo.lock: 23 uncommitted insertions on top of earlier hand-edits (3235e2551, 23a795592, 86bf943af). Run `cargo check --locked` before trusting it.
- Text cache: bigger layout cache and new line breaking (2cfd2d45e, 2b835fbe3).
- Image deps: PNG decode is a direct dependency (86bf943af); the PNG size limit may refuse large files.

## User-reported bugs (status)
- 125% scale blur: not fixed in verified code. The code default is sharp (crates/flamewm-wm-wayland/src/state/outputs.rs:740: sharp unless FLAMEWM_XWAYLAND_SHARP is exactly `0`). On this machine `/etc/environment` sets `FLAMEWM_XWAYLAND_SHARP=0` (line 6), so the sharp path is off here. Also 9f6fcd690 and 7b8256322 landed; neither is verified on a live frame.
- Unclickable taskbar: ad1837a43 and 86f4c1d3f are on HEAD. UNPROVEN: not built, not run. Needs a live check.
- Switcher spin: 6c4f04bf3 is on HEAD. The installed build lacks it.
- Frozen taskbar: lost D-Bus connection. Fix in 00c5c85d6 (see Queued). UNPROVEN: not built, not run.
- Quick popups: blocked by a hung gpu-helper in the NVIDIA driver (see Queued).
- Start menu blur, Alt+Tab, tray, titlebar folder: see MORNING.md for the frames to read.

## Pending (orchestrator)
- a555acda8 (W5-03 lock-frame buffer pooling, branch w5-03-lock-pool): not on HEAD. Cherry-pick into night once render/mod.rs is committed.
- Overview (Present Windows): needs hooks in state/mod.rs, render/mod.rs, input/{keyboard,pointer,shortcuts}.rs. Not on HEAD. Whether the working tree has the state field was not checked; the old board says the build breaks without it.
- XDND bridge: start after xwayland.rs is committed.
