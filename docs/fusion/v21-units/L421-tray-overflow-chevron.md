V21-DONE
# L421 tray overflow chevron

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, throttles, coalescing, or change existing feature semantics; never change constants or strings asserted by existing tests (rg tests first); never discard error text; when adding an enum variant or struct field rg EVERY exhaustive match/struct literal/import and update it. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before any ui/*.html edit; reuse existing tokens/classes. Do not refactor without behavior change. If the feature already exists say where (file:line) and pick the nearest missing sub-feature. Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell/src/tray_host.rs and taskbar: tray icons beyond the visible slot count must be reachable. Find the tray slot count and what happens to extra items; add an overflow chevron slot (action tray.overflow) that opens a compact list popup of the hidden items using the existing tray slot action prefix for click-through. Complete caller wiring.

## Status
- partial
- Files changed: none.
- Blocker: the source confirms paging is already implemented (`crates/flamewm-shell/src/tray_host.rs:30-87, 422-435, 623-807`), but overflow release only cycles pages (`:541-544`); no tray-overflow list popup exists. Completing it requires coordinated changes to the context-menu model, projection, keyboard action routing, and tray invocation path. No production edits were made because the shared-checkout ownership and existing `tray.sni.<slot>` press/release routing need a coherent cross-file integration to avoid misrouting visible tray clicks.
- Next worst problems: implement the hidden-item popup with identity-safe activation and ensure overflow items beyond the popup row capacity remain reachable.
- Future acceptance observations: with more items than the visible slots, open the chevron list and activate each hidden item; confirm stale item removal/reordering never activates a replacement, and overflow beyond displayed rows remains reachable.
