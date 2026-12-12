V21-OPEN
# L12-network-bt-tray-entry

## Ownership
Tray/status entry points and routing for Connections: crates/flamewm-shell taskbar/status network + bluetooth entries, quick_controls routing, hotkey/menu links. Coordinate with L01 (UI) via its unit file; do not edit its popup component files.

## Mission
U05: network icon opens Connections on Wi-Fi tab, Bluetooth icon on Bluetooth tab, same surface, previous-tab memory for generic opens, existing shortcuts/menu links preserved, closing cancels UI-only waits, no second manager, no duplicate subscriptions. Also tray icon states derive from real backend state only.

## Handoff sections
4, 11 (U05)

## Evidence
