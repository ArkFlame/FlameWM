V21-OPEN
# L04-taskbar-hover

## Ownership
Taskbar/tray/status hover and shell projection (crates/flamewm-shell taskbar/**, event_router, app/panels.rs, runtime/panels.rs, drag_hover.rs excluded: keep 1000ms DnD dwell).

## Mission
P0: trace enter/motion/leave -> HoverKey -> projection -> layout/paint. Same-target hover zero work; old/new padded rect repaint only; no layout/backdrop rebuild/IPC/scan on hover; stationary re-hit; trailing final state; tooltip timer separate. Start menu ghost: single hover fill, separate keyboard focus-visible, persistent selection. Hand renderer-side needs to L05 via docs/fusion/v21-units/L04-to-L05.md.

## Handoff sections
8, 11 (H01-H03, H08-H10)

## Evidence
