V21-DONE
# L602 tray network tooltip

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths; no cross-cutting counters across many mutators; do not change which item is shown first or hijack existing navigation keys; no bare printable-key bindings; do not use Alt+digit or other WM-level shortcuts. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell/src/startup.rs: same for the tray network/wifi icon: title shows 'Wi-Fi: <ssid>' / 'Ethernet' / 'Not connected' from the system snapshot network fields; mirror the volume tooltip pattern exactly; skip if already projected.

## Evidence before implementation
- `crates/flamewm-shell/src/startup.rs:735-737` tracks projected notification, volume, and Bluetooth tooltip state, but no network tooltip state.
- `crates/flamewm-shell/src/startup.rs:791-818` projects the volume tooltip per panel only when its state changes.
- `crates/flamewm-shell/src/startup.rs:819-851` similarly projects Bluetooth tooltip state; there is no network title projection in this tick path.
- `crates/flamewm-api/src/system.rs:27-35,86-103` defines `NetworkKind`, display `label`, and `NetworkSnapshot` fields needed to form the requested network title.

## Completion
- Status: landed, source-only and unverified.
- Files changed:
  - `crates/flamewm-shell/src/startup.rs` — project tray-network title from network kind and wireless label, only when semantic state changes; retry projection after panel/document errors.
  - `docs/fusion/v21-units/L602-tray-network-tooltip.md` — recorded source evidence, implementation outcome, and deferred acceptance observations.
- Blockers: compilation and runtime verification are forbidden by this task.
- Next worst problems found: none within the bounded network-tooltip path inspected.
- Future acceptance observations (not tests): confirm Wi-Fi SSID, wired Ethernet, and disconnected/unavailable states show the requested title; confirm unchanged network state does not mutate the document and a later tick retries after any panel projection error.
