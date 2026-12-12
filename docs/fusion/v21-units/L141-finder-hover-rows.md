V21-OPEN
# L141-finder-hover-rows

## Ownership
May edit crates/flamewm-finder/src/paint.rs, input handling. Re-read before each edit; land code, wire callers, never stop for permission. NEVER revert code committed by others. If nothing needs changing, cite file:line and take the next worst item.

## Mission
Finder pointer hover: move one hover fill between rows; do not rebuild the list or text on pointer motion.

## Evidence
- Source inspection: `crates/flamewm-ui-x11/src/lib.rs:158-175` exposes actions and keys only; no pointer-motion event or row coordinates reach finder input.
- Existing row rendering has selection in its row key (`crates/flamewm-finder/src/paint.rs:95-106`) but no independent hover node/state. Implementing hover therefore requires extending controller event delivery and the UI document contract, both outside this unit's ownership. No production code landed.
- Vendor inspection: no relevant Finder/hover precedent was established. `.vendor/` contents were inspected, but a specific source path, revision, and license could not be verified within this source-only scope.
- Status: BLOCKED; task cannot be completed within owned paths without a broader pointer-event/UI contract change.
- Files: this unit file only.
- Blockers: pointer motion is not delivered to the finder, and the owned paths exclude the required event source and UI markup/style.
- Next issues: define a typed pointer-motion event and coordinates at the UI boundary, then add a dedicated hover-fill node/state and incremental paint handling.
- Future acceptance: pointer movement between populated rows changes only the old and new hover fills; movement outside rows clears hover; list/text nodes are untouched; selection and click behavior remain unchanged.
- Checks: none; source-only constraint forbids build, test, run, and git commands. Nothing compiled or tested.
