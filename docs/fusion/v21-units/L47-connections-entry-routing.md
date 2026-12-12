V21-OPEN
# L47-connections-entry-routing

## Ownership
You are authorized to edit all files named in L12-network-bt-tray-entry.hub.md (quick_controls/protocol.rs, host/{surfaces,projection}.rs, popup.rs, popup_role.rs, app/quick_popups.rs, app/popups.rs, event_router/dismiss.rs, taskbar/status/*, ui templates for the popup tab state). Re-read each before editing; other workers (L23, L35, L22) edit nearby files.

## Mission
APPLY the request in L12-network-bt-tray-entry.hub.md and L23-connections-popup-r2.hub.md yourself, end to end: keep QuickControlKind::Network + wire spelling, add an explicit initial tab (wifi|bluetooth) to the OPEN request defaulting to Wi-Fi, host remembers last tab for generic opens, add Bluetooth tray opener action routed to the same PopupKind::Network lease with retained anchor tray-bluetooth and the shared "network" dismissal group, and a Bluetooth tray status entry only from SystemSnapshot.bluetooth authoritative state (hidden when unknown/unavailable). Update every exhaustive match you touch. Then do two more SCAN->LAND cycles on the Connections popup tab switching (arrow keys, stable content region).

## Handoff sections
4, 11 (U05)

## Evidence
