V21-OPEN
# L407 taskbar tray overflow

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, throttles or coalescing; never change constants or strings asserted by existing tests (rg tests first); never discard error text; update every struct literal when adding a field. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before any ui/*.html edit and reuse existing tokens/classes only. If the feature already exists, say exactly where (file:line) and pick the nearest missing sub-feature instead. Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-shell tray host: when icons exceed the tray width, the extra icons collapse into an overflow chevron popup with the same icon-button tokens; find current overflow handling and complete it.

Status: partial — no production change landed. Current handling is a paging chevron, not the requested popup: `crates/flamewm-shell/src/tray_host.rs:65-87` computes pages, `:541-544` cycles them, and `:802-806` projects the chevron. The template has a `tray-sni-overflow` button using `tray-button tray-sni` and `tray.sni.overflow`.
Files changed:
- `docs/fusion/v21-units/L407-tray-overflow.md` — recorded source findings and remaining gap.
Blockers: popup selection needs an item-list popup/action route, while current overflow routes only to `cycle_page`; no safe, complete production implementation was established within this pass. The requested popup remains unimplemented.
Next worst problems found: overflow currently requires repeated chevron clicks to discover later items; it has no direct item selection popup.
Future acceptance observations (not tests): with more tray items than slots, overflow opens a popup listing each hidden item with the existing tray icon-button styling; selecting one activates that exact item, and changing registry contents cannot retarget a stale selection.
