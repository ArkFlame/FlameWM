V21-OPEN
# L47-connections-entry-routing

## Ownership
You are authorized to edit all files named in L12-network-bt-tray-entry.hub.md (quick_controls/protocol.rs, host/{surfaces,projection}.rs, popup.rs, popup_role.rs, app/quick_popups.rs, app/popups.rs, event_router/dismiss.rs, taskbar/status/*, ui templates for the popup tab state). Re-read each before editing; other workers (L23, L35, L22) edit nearby files.

## Mission
APPLY the request in L12-network-bt-tray-entry.hub.md and L23-connections-popup-r2.hub.md yourself, end to end: keep QuickControlKind::Network + wire spelling, add an explicit initial tab (wifi|bluetooth) to the OPEN request defaulting to Wi-Fi, host remembers last tab for generic opens, add Bluetooth tray opener action routed to the same PopupKind::Network lease with retained anchor tray-bluetooth and the shared "network" dismissal group, and a Bluetooth tray status entry only from SystemSnapshot.bluetooth authoritative state (hidden when unknown/unavailable). Update every exhaustive match you touch. Then do two more SCAN->LAND cycles on the Connections popup tab switching (arrow keys, stable content region).

## Handoff sections
4, 11 (U05)

## Evidence

- Loaded routes: `flamewm-source-first`, `flamewm-rust-systems`,
  `flamewm-reference-mining`, `lean-code`, `no-adhoc-scripts`; read workspace
  governance, V21 handoff sections 3–12, architecture, and both shared hub specs.
- `.vendor/**`: no local reference checkout; no revision/license evidence
  available. No external reference fetched.
- The protocol/surface/routing change is partial and has not been source-reviewed.
- Blocker: explicit tab encoding and host retention are incomplete; tray status,
  dismissal, tab UI/keyboard/content region, and scan->land cycles are not done.
- Next-worst: complete compatibility-preserving protocol frame parsing and tab
  host behavior, then wire both panel variants and authoritative Bluetooth
  availability projection before UI keyboard/content work.
- Future acceptance: legacy OPEN decodes as Wi-Fi, explicit origins override,
  generic open retains tab, both entry points share the Network popup lease and
  network dismissal latch, unknown/unavailable Bluetooth remains hidden; verify
  arrow switching and stable content geometry in the authorized verification
  phase.
