V21-OPEN
# L82-tray-status-revision

## Ownership
Sole writer: crates/flamewm-shell/src/tray_host.rs and crates/flamewm-shell/src/taskbar/status/{battery,power,media}*.rs (not network/audio/bluetooth/mod.rs). Re-read before each edit; minimal coherent change; land code and wire every caller (no notes-only return; no stopping for API discovery, read the callers).

## Mission
Tray and status icons: derive a semantic revision per status source and skip projection when equal; no timers without a visible consumer; drop re-projection on identical snapshots.

## Handoff sections
9 (G01)

## Evidence
