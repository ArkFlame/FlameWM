# Scaling goal, after 0.2.98

Setup: eDP-1 at 125%, HDMI-A-1 at 100%, XWayland at 1.25. Status is `open` until seen working or covered by a check.

| Item | Branch | Status |
| --- | --- | --- |
| Start menu floats above the panel | fix/menu-anchor | open |
| Taskbar context menu: backdrop larger than the menu (both outputs) | fix/menu-anchor | open |
| Cursor size changes between surfaces | fix/cursor-size | open |
| Clicks blocked after a screenshot | fix/shot-grab | open |
| Audit of the other desktop elements | read-only scout | open |

## Release verification (2026-12-28)
- `scripts/check-mixed-scale --scenario all`: 40 PASS, 0 FAIL, no panic.
- Not seen on screen: launch badge, tray menu rows, menu toggle, screenshot click-block, switcher/notifications/OSD.
- Plasma menu visual comparison not done: host X/GPU stack wedged (NVIDIA hang); needs a reboot.
- Unit facts: `OutputSnapshot.geometry` is logical; panel geometry is X px.

## Nested verification (2026-12-29, 125% primary)
- Start menu 319x328+5+688 and calendar 725x595+1195+423 end above the panel top (1025).
- After `flamewm-screenshot --region --copy --no-save` the process exits and the start button still opens.
  This is the nested X path; the bug was not reproduced on the live session.
