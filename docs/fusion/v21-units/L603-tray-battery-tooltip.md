V21-DONE
# L603 tray battery tooltip

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths; no cross-cutting counters across many mutators; do not change which item is shown first or hijack existing navigation keys; no bare printable-key bindings; do not use Alt+digit or other WM-level shortcuts. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell/src/startup.rs: same for a tray battery icon if one exists in panel.html and the snapshot has battery fields (percent, charging); skip if none.

## Pre-edit source evidence
- `ui/shell/panel.html:71` defines `#tray-battery`.
- `crates/flamewm-shell/src/projection/panel.rs:1401-1418` reads `PowerSnapshot.percent` and derives charging from `PowerSnapshot.state`; `1425` projects the battery tray button.
- `crates/flamewm-shell/src/startup.rs:736-738` declares cached tooltip projections for volume, Bluetooth, and network, but none for battery; `792-894` projects those tooltips from snapshot state.
- No relevant battery tray source appeared in the bounded `.vendor` filename search; implementation follows the existing FlameWM tooltip projection pattern rather than copying a reference.

## Completion
- Status: landed (source-only; unverified).
- Files changed:
  - `crates/flamewm-shell/src/startup.rs`: cache and project battery percentage/charging tooltip from the current power snapshot.
  - `docs/fusion/v21-units/L603-tray-battery-tooltip.md`: record source evidence and completion.
- Blockers: none for the assigned source change. No compilation or tests were permitted.
- Next worst source-confirmed problems found: none investigated beyond this bounded unit.
- Future acceptance observations: with battery present, tray hover reports clamped percentage and charging state; percentage/state changes update the title, unchanged snapshots do not reproject, and an absent battery keeps the tray entry hidden as before.
