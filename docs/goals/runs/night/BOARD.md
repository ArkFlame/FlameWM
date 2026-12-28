# Night board

## Done
Landed since 4e6c97799: 95 commits on night/self-improve, through HEAD (dcc11cfab). Covers the 0.2.85 release commit and the eq-live merge. Nothing has been compiled or tested. Grouped by area in MORNING.md.

Main groups:
- Lock, greeter and session start-up: cancelled login attempts drop their result, a held session lock stays with its holder, shorter waits and clearer stall names.
- Wayland and X11 window manager: titlebar capture, flip timing, pointer clamp, focus reassert, popup and multi-monitor placement, blur paused while a window moves, DRM retry.
- Shell and desktop: tray, taskbar reserve, shortcut canonical spelling, confirms for Empty Trash and large batches, logout flush.
- Apps: explorer tabs and duplicate, remote file rename and copy, archiver extract scope, clipboard buffer clearing, assistant and task manager fixes, Bluetooth connect and disconnect, terminal attributes.
- Speed and memory: layout cache and line breaking, GIF frame bound, scrollback reuse, X11 blending and uploads, fewer repeated list builds.
- Docs, formatting and small refactors.

## Running (as recorded on the previous board, not re-checked against this log)
- XWayland non-blocking start + blur trace: smithay xwm, wm-wayland xwayland.rs, model.rs. Not in the 4e6c97799..HEAD log.
- Blur follows the client (KWin): dock_backdrop.rs, render/mod.rs
- Per-output frame pacing: resize_pacing.rs, redraw.rs, drm/events.rs, desktop rubber.rs
- HiDPI popups/dialogs/scale: shell runtime/panels.rs, desktop menus.rs, output_scale.rs
- Desktop exit flush: desktop main.rs, Cargo.toml
- Splits: wm-wayland state/, render-x11 app/; settings app_impl, explorer jobs, shell projection/panel
- Scouts: keyboard a11y, KDE features, CPU/memory

## Queued
- HiDPI fallback without fractional scale: ui-wayland window.rs around lines 555-650. Starts after its review ends.
- Window rules: wire rules.rs in, or merge the window rule formats into one.
- Popup blur: confirm on a live session.
- Splits of desktop rubber.rs (after pacing lands)
- XWayland startup check script run (needs a live session)

## Risks
- lock/greeter: changed login-attempt and lock-state handling, never run.
- XWayland start split (third_party smithay): riskiest part of the start-up path; not in this log range.
- Splits: moved code in wm-wayland, render-x11, settings, explorer and shell; compile errors likely.
- Cargo.lock: changed in 3 commits (3235e2551, 23a795592, 86bf943af), hand-edited per the brief. Check with cargo before trusting it.
- Text cache: bigger layout cache and new line breaking (2cfd2d45e, 2b835fbe3).
- Image deps: PNG decode now direct (86bf943af); PNG size limit may refuse large files.
