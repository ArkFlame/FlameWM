# Night board

## Done
Wave 1 (about 45 units, all crates) landed, reviewed once, 0.2.85 merged in. Not compiled.

## Running
- XWayland non-blocking start + blur trace: smithay xwm, wm-wayland xwayland.rs, model.rs
- Blur follows the client (KWin): dock_backdrop.rs, render/mod.rs
- Per-output frame pacing: resize_pacing.rs, redraw.rs, drm/events.rs, desktop rubber.rs
- HiDPI popups/dialogs/scale: shell runtime/panels.rs, desktop menus.rs, output_scale.rs
- Desktop exit flush: desktop main.rs, Cargo.toml
- Splits: wm-wayland state/, render-x11 app/; settings app_impl, explorer jobs, shell projection/panel
- Scouts: keyboard a11y, KDE features, CPU/memory

## Queued
- Splits of desktop rubber.rs (after pacing lands)
- XWayland startup check script run (needs a live session)
