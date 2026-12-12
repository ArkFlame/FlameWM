V21-OPEN
# L72-bt-tray-panel

## Ownership
You may edit crates/flamewm-shell/src/projection/panel.rs, taskbar/status/{mod.rs,bluetooth.rs}, taskbar/intent.rs, app/control.rs, runtime/dispatch.rs (the files L47 was not authorized to touch). Other workers edit quick_controls/** and app/popups.rs: re-read before each edit, minimal changes.

## Mission
Read docs/fusion/v21-units/L47-connections-entry-routing.md and L47-connections-entry-routing.hub.md. L47 already landed in the working tree: OPEN request carries wifi|bluetooth|last, shared Network popup lease, "network" dismissal group, `taskbar/status/bluetooth.rs` status from SystemSnapshot.bluetooth. APPLY the hub's remaining parent contract: tray Bluetooth node visibility + action (`bluetooth.open`) + retained anchor `tray-bluetooth` in projection/panel.rs, routed in intent.rs/dispatch.rs/control.rs so a Bluetooth tray click opens the shared Connections popup on the Bluetooth tab, hidden when the adapter is unknown/unavailable. Finish every caller; no hub-only output.

## Handoff sections
4, 11 (N05)

## Evidence
