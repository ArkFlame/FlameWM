V21-DONE
# L754 control-dbus signal coalescing

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~40 changed lines). Do NOT change signatures/return types of shared fns, tested comparators/ordering, routing/caches, constants, key semantics; no new Cargo deps; no startup-time connections; no cross-cutting counters; never touch flamewm-render-x11 or damage logic; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-control-dbus: find repeated identical property-change signals emitted without a changed-value compare; add compare-before-emit for one property using an existing cached last value or a small local field.

## Evidence
- `crates/flamewm-wm-wayland/src/control/switcher.rs:654-668` emits `WindowSwitcherChanged` as current state on every publication.
- `crates/flamewm-control-dbus/src/lib.rs:566-639` caches state signals but has no switcher entry; `publish_with` at 674-685 gates only tracked repeats.
- `crates/flamewm-control-wire/src/signal.rs:53-60` defines `WindowSwitcherChanged` with structural `PartialEq` state.
- No relevant local `.vendor` implementation was available.

## Status
- Landed: identical `WindowSwitcherChanged` payloads are now rejected by the existing compare-before-send gate; cache advances only after successful send and is reset on bus owner changes.
- Files changed:
  - `crates/flamewm-control-dbus/src/lib.rs`: added per-connection switcher state comparison and persistence in `PublishedState`.
- Blockers: none; source-only restriction prohibits compilation and tests.
- Next worst problem found: no other specific repeated property-change defect confirmed within this scoped investigation.
- Future acceptance observations: identical switcher updates produce no additional D-Bus signal; changed selection, thumbnail, order, or open/close state is sent; after owner change the next state is delivered.
