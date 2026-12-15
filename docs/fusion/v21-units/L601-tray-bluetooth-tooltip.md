V21-DONE
# L601 tray bluetooth tooltip

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths; no cross-cutting counters across many mutators; do not change which item is shown first or hijack existing navigation keys; no bare printable-key bindings; do not use Alt+digit or other WM-level shortcuts. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-shell/src/startup.rs: like the volume tooltip (e9b655527) and bell tooltip, the tray-bluetooth (rg id in ui/shell/panel.html) title should show 'Bluetooth: on/off, N connected' updated on change with a tracked last-projected value. Mirror the volume pattern; skip if the id is absent.

## Evidence
- `ui/shell/panel.html:69` defines `tray-bluetooth`, but does not provide a `title`.
- `crates/flamewm-shell/src/startup.rs:735-736` tracks notification and volume tooltip projections only.
- `crates/flamewm-shell/src/startup.rs:790-815` projects volume tooltip changes from the current system snapshot to all panel documents.
- `crates/flamewm-api/src/system.rs:440-446` exposes authoritative Bluetooth `powered` and device `connected` state.

## Route and reference evidence
- Loaded `flamewm-source-first` and `flamewm-rust-systems` per `.opencode/ROUTES.md`; `.agents` contracts were read.
- `.vendor` search found only unrelated SDDM theme tooltip examples, so no applicable vendor precedent was used.

## Status: landed
- `crates/flamewm-shell/src/startup.rs`: project Bluetooth powered state and connected-device count as a tooltip only when the tracked value changes; retry projection after document errors.
- `docs/fusion/v21-units/L601-tray-bluetooth-tooltip.md`: evidence, route, status, and acceptance notes.
- Blockers: none for source change. Compilation and tests were prohibited and not run.
- Next worst source-confirmed problem found: Bluetooth tray markup has no static title before the first runtime projection; initial projection is performed by the shell tick.
- Future acceptance observations: confirm on/off and connected count update on Bluetooth state changes; confirm stable state causes no repeated attribute projection, multiple panel surfaces converge, and missing tray nodes do not break the tick.
