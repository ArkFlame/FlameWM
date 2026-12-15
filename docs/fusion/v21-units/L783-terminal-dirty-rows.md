V21-OPEN
# L783 terminal dirty row paint

You MAY and MUST edit the real production files named; re-read before each edit; grep every fn you call and every caller; verify every referenced symbol exists. No builds/tests/git. Smallest coherent change only (under ~40 changed lines). Do NOT change signatures/return types of shared fns, tested comparators, caches, constants, existing key semantics; no per-item scans in hot paths; no new Cargo deps; never touch flamewm-render-x11, damage logic, or ui/shell/flamewm.css; no whitespace-only edits or rewording. Write file:line evidence BEFORE editing. If no safe gap after max 8 files, record and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal: confirm paint only rewrites rows marked dirty (rg dirty); if one path repaints all rows after a cursor-only move, narrow it to the old and new cursor rows using fields that already exist.

## Evidence

- `crates/flamewm-terminal/src/view.rs:274-286,379-415`: `RunCache::update` consumes dirty rows and, when the cursor changes, marks only the old and new live cursor rows stale.
- `crates/flamewm-terminal/src/view.rs:457-465`: `mark_live` maps a live-grid row to its visible slot and ignores rows outside the view.
- `crates/flamewm-terminal/src/app/grid.rs:281-299`: each pane passes current cursor visibility, selection, view offset, and cursor shape into its persistent `RunCache`.
- `crates/flamewm-terminal/src/ui.rs:117-147,215-258`: projection compares rows and writes only selected dirty row indices; full projection is gated by layout/pool/font invalidation.
- `crates/flamewm-terminal/src/screen.rs:190-233`: cell writes mark individual rows; `take_dirty_into` drains row marks independently of cursor movement.
- `.vendor/cosmic-epoch`: searched for terminal rendering precedent; no applicable source was identified. No vendor implementation or provenance was used.

## Result

Status: partial (no production code landed; the suspected defect was not present).

Files changed:
- `docs/fusion/v21-units/L783-terminal-dirty-rows.md` — records source evidence, disposition, and future acceptance observations.

Blockers: none. No safe source defect matching this assignment was found.

Next worst source-confirmed problem: `ui.rs:121-137` scans every pooled row to detect changed row allocations/content during projection. This is an O(rows) comparison pass even when only a cursor row changes; establish whether it is material before changing the mechanism.

Future acceptance observations (not tests): cursor-only moves rebuild/project only the previous and current visible cursor rows; cursor moves into/out of view and hidden cursor cases leave all unrelated row allocations and rendered content unchanged. Ordinary cell writes still update their marked rows, while layout/palette/resize invalidation still refreshes all required rows.
