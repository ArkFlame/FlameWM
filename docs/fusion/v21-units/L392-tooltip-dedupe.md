V21-OPEN
# L392 tooltip delay and dedupe

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages or fast paths, never change renderer damage semantics, never change constants or strings asserted by existing tests (rg tests first), never discard error text, update every struct literal when adding a field. Docs-only is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell taskbar/tray tooltips: show tooltip once per hovered slot after the existing delay; moving within the slot must not restart the timer or re-send the tooltip text; leaving cancels it. Find the tooltip arm path and fix.

## Evidence

- Route: FlameWM source-first + Rust systems; read V21-HANDOFF sections 3–12. Workspace version is 0.2.48 (`Cargo.toml`, 1.89 MSRV). `scripts/version` itself invokes Python, so it was not run under the source-only ban.
- `crates/flamewm-shell/src/event_router/route.rs::route_surface_event` (lines 76–93) exits early for task/tray `Hover` events; no tooltip scheduling or state update occurs there.
- `crates/flamewm-shell/src/tray_host.rs::TrayHost::handle_event` (lines 511–620) routes tray press/release only. `TrayHost::project` projects visible item slots; no tooltip UI/timer is wired there.
- `crates/flamewm-tray/src/watcher.rs::Refresh::{for_member,merge}` and `crates/flamewm-tray/src/item.rs::ItemProps::tooltip_title` retain StatusNotifier tooltip titles, but shell has no tooltip consumer. Searches of `crates/flamewm-shell/src` found no tooltip implementation or existing tooltip delay/arm path.
- No `.vendor` precedent was used; the active source contains no arm path to adapt. No production change was made because adding an entirely new delayed tooltip UI/lifecycle is not a deduplication fix and cannot be safely wired from the located path without inventing an owner/API.

## Completion

- Status: partial (blocked; no code landed).
- Files changed: this unit file — records source evidence and the blocker.
- Blockers: task/tray hover is intentionally returned early at `event_router/route.rs:81–93`; tray handling at `tray_host.rs:511–620` has no hover arm; tooltip data is stored but never consumed. The requested existing timer/text path does not exist in the inspected source.
- Next worst problems found: implement a typed tooltip owner and lifecycle, then wire task/tray hover identity, delayed arm, same-slot motion dedupe, leave cancellation, and tooltip projection through it.
- Future acceptance observations (not tests): hovering a task/tray slot shows one tooltip after the established delay; motion inside the same slot neither restarts the delay nor resends text; switching slots starts a new delay; leaving cancels pending display; stale slot/item identity cannot show a recycled item's tooltip.
- Verification: source inspection only. Nothing was compiled or tested.
