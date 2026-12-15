V21-OPEN
# L141-finder-hover-rows

## Ownership
May edit crates/flamewm-finder/src/paint.rs, input handling. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Finder pointer hover: move one hover fill between rows; do not rebuild the list or text on pointer motion.

## Evidence
- Current-source trace: `crates/flamewm-ui-x11/src/lib.rs:72-82,110-116,323-338` forwards action phase, `inside`, and logical `x/y`; `crates/flamewm-finder/src/lib.rs:581-605` routes action events to `Finder::action`; `crates/flamewm-finder/src/input.rs:126-165` currently returns before handling every non-Press phase. The row and tile action IDs are in `ui/finder/finder.html:10-22`.
- Row paint already has a selection-only fast path (`crates/flamewm-finder/src/paint.rs:95-135,375-397,837-850`), but no separate hover state or hover paint. Correct old/new row clearing needs persistent interaction state in `Finder`, whose struct is in `crates/flamewm-finder/src/lib.rs`; the template/style and state owner are outside this unit's assigned paths. Exact parent change is in the companion `.hub.md`.
- Source-backed next issue: scope rows are rebuilt by `palette::scope_choices` in `paint.rs:304-318`; `state.rs:256,286` also rebuild them for count/item lookup. The helper checks seven home subdirectories on each call (`palette.rs:119-143`). A revision-keyed shared scope snapshot is likely the owner-level repair, but palette/state are not assigned here.
- Vendor inspection: `.vendor/` did not establish a relevant Finder hover precedent; no specific path, revision, and license were verified. No vendor mechanism was used.
- Status: partial; investigation and a parent handoff landed, but no useful production code could be landed within the assigned paths.
- Files changed: this unit file (source evidence, blockers, next issue, and acceptance observations); companion `.hub.md` (exact out-of-scope implementation request).
- Blockers: persistent hover identity belongs in the unassigned `Finder` struct and the visible hover styling contract is in unassigned `ui/finder/finder.css`; `paint.rs` and `input.rs` alone cannot reliably repaint both old and new hover rows or clear state on leave/reprojection.
- Next worst problem found: repeated scope-choice construction and filesystem checks across paint/count/item lookup; assign `palette.rs` and `state.rs` ownership before changing it.
- Future acceptance observations: moving across populated list rows or grid tiles changes only old/new hover fills; leaving all rows clears the transient fill; same-target motion leaves state unchanged; query/list/view changes and empty slots cannot retain stale hover; selection, keyboard navigation, and click/double-click behavior remain unchanged.
- Checks: source inspection only; no build, test, run, or git commands. Nothing compiled or tested.
