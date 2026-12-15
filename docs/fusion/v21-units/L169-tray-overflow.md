V21-DONE
# L169-tray-overflow

## Ownership
May edit crates/flamewm-shell/src/tray_host.rs, taskbar tray code. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Tray: overflow popup lists hidden icons, updates only changed icon cells, menu requests debounced.

## Evidence

Current-source review:
- `crates/flamewm-shell/src/tray_host.rs:68-86` pages all items with one chevron slot;
  `:678-796` writes only changed slot and chevron state per panel.
- `crates/flamewm-shell/src/app/tray.rs:9-32` opens resolved menus and projects dirty tray
  updates. `crates/flamewm-tray/src/watcher.rs:220-242` confirms a new `GetLayout` replaces the
  prior pending reply and provides explicit cancellation.
- Reference search found dbusmenu `GetLayout` implementations in `.vendor/LingmoOS-main`, but no
  vendor behavior was used to design this change; no revision/license precedent is claimed.

## Status: landed (source-only; unverified)

- Files changed:
  - `crates/flamewm-shell/src/tray_host.rs`: suppress duplicate `GetLayout` requests for the
    same item/menu while pending; cancel the previous tracked request before replacing it with a
    different target, preventing stale pending replies.
  - `docs/fusion/v21-units/L169-tray-overflow.md`: record evidence, status, and acceptance.
- Blockers: no runtime or verification commands permitted by the task.
- Next worst problems found: none source-confirmed in the bounded tray-host review.
- Future acceptance observations (not tests): overflow entries remain reachable across pages;
  unchanged tray cells do not reproject; repeated same-target menu requests leave one request and
  retain its original deadline; replacing a pending target discards its late reply; timeout or
  fallback leaves no stuck pending menu.
