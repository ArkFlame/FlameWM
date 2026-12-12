V21-OPEN
# L209-tray-overflow-keys

## Ownership
May edit crates/flamewm-shell/src/event_router/overflow_keys.rs and tray_host.rs (re-read; recently changed). Edit only; never delete a file.

## Mission
Tray overflow popup: arrow keys move focus between icons, Enter activates, Esc closes and returns focus; verify each branch has a handler; cite file:line.

## Evidence

- Current source inspection: `tray_host.rs:490-518` handles mouse releases only; overflow action
  cycles pages. `startup.rs:740-754` dispatches tray events before normal routing.
- `event_router/overflow_keys.rs:83-124` and `route.rs:250-272` implement keyboard navigation for
  context-menu rows, not tray icon overflow. `route.rs:223,265-266` sends Escape through generic
  transient closing, without tray focus restoration.
- `.vendor` lookup for `TaskList.qml`: no matching local file found; no precedent relied upon.
- Workspace version: `Cargo.toml:5-8` reports `0.2.48`, Rust 2024, MSRV 1.89. `scripts/version`
  was read but not run because it invokes forbidden Python.

## Status: partial

- Files changed:
  - `docs/fusion/v21-units/L209-tray-overflow-keys.hub.md` — records source evidence and the
    precise dispatch/focus integration required from the parent-owned event hub.
  - `docs/fusion/v21-units/L209-tray-overflow-keys.md` — records findings, blocker, and acceptance
    observations.
- Blocker: the required keyboard dispatch lives in parent-owned `startup.rs`; focus restoration
  and visible selection projection require shared runtime/UI contracts outside the permitted paths.
  Adding methods only to this unit's paths would be orphaned and would not satisfy the requested
  behavior.
- Next worst problems found: tray overflow has no keyboard focus state or visible selected item;
  Esc has no tray-specific close-and-restore path.
- Future acceptance observations (not tests): with overflow active, arrows visibly move focus among
  displayed icons; Enter activates the selected current item; Esc closes overflow and restores
  prior focus; paging and pointer activation remain unchanged; item removal/page changes cannot
  leave stale selection.

V21-OPEN remains because no useful production code could be landed within this unit's ownership.
