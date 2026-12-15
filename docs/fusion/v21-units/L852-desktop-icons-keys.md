V21-DONE
# L852 desktop icons keyboard

You MAY and MUST edit the real production files named; re-read before each edit; verify every symbol, import, trait bound and caller; guard arithmetic; do not duplicate checks that already exist upstream in the same call chain (read the whole function first). No builds/tests/git. Smallest coherent change (under ~30 changed lines, 2 files max). No signature changes, no rewording, no ui/*.html edits, no new fields needing cross-path sync, never touch flamewm-render-x11 or ui/shell/flamewm.css. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-desktop icon grid: arrow keys move selection in the grid and Enter opens; add only missing arrows via the existing dispatch, clamped.

## Evidence before edits
- `crates/flamewm-desktop/src/main.rs:497-503` routes typed key events to `handle_desktop_key`.
- `crates/flamewm-desktop/src/input.rs:32-92` handles typed desktop keys but has no arrows; current Escape clears selection and Delete follows.
- `crates/flamewm-desktop/src/output_layout.rs:135-141,252-304` owns output-specific, clamped/projected grid cells aligned with model iteration.
- `crates/flamewm-desktop/src/rubber.rs:339-366` owns selection visual synchronization; `events.rs:515-528` opens a model item by index.
- `crates/flamewm-desktop-core/src/layout.rs:66-99` supplies coordinate conversion and clamping; checked `Cell` and `GridConfig` field shapes at lines 102-113 and 8-19.
- `crates/flamewm-desktop/src/events.rs:102-128` routes text/action keyboard input only to editors/deletion; keyboard dispatch belongs in typed handler.
- `.vendor` search found no useful local precedent for desktop icon-grid keyboard navigation.

## Status
- Implemented clamped arrow navigation using existing typed key dispatch and existing projected grid cells; Enter opens the sole selected item.
- Changed paths: `crates/flamewm-desktop/src/input.rs`; this unit record.
- Reference: no useful relevant local precedent found in `.vendor`; no vendor revision/license used.
- Review refinement: navigation now chooses the nearest item along the same row or column, stops at grid edges, and avoids an unnecessary selection allocation and panic-prone `expect`.
- Checks: no builds, tests, runtime or git commands run, as prohibited by the handoff. UNVERIFIED.
- Blocker: live keyboard behavior and compilation remain unverified.
- Next: verify behavior in the permitted project-native test/runtime workflow.
- Next worst problems: selection movement across gaps/perpendicular rows remains intentionally constrained to the same row or column; verify expected UX in runtime.
- Future acceptance observations: arrows should stay within the selected item's output grid; horizontal movement picks nearest row match and vertical movement picks nearest column match; Enter opens only a single selection.
