V21-DONE
# L232-hunt-desktop-slots

## Ownership
May edit crates/flamewm-desktop/src/slots.rs and projection.rs. Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first. Do not weaken documented structural comparisons.

## Mission
Defect hunt in desktop slots.rs/projection.rs (slot reuse, icon load, bounds, stale cache). Read the whole file first. Find THREE concrete defects (wrong edge case, redundant per-frame work, stale state, unchecked index, missing error path), fix each with an Edit, and cite file:line plus the failing input. Keep reading until you have three.

## Evidence
Status: landed.

Findings and repairs:
- `crates/flamewm-desktop/src/projection.rs:303` (`project_row`): index `128` or higher
  indexed `slot_ids` beyond the 128-slot table and panicked; now returns a descriptive error.
- `crates/flamewm-desktop/src/projection.rs:366` (`apply_if_current`): a matching completion
  delivered for index `128` or higher reached `apply_raster` and panicked; now errors before access.
- `crates/flamewm-desktop/src/projection.rs:458` (`clear_item`): clearing index `128` or higher
  indexed the slot table and panicked; now returns a descriptive error.

Files changed:
- `crates/flamewm-desktop/src/projection.rs` — validate all public slot-index projection paths
  before table access.
- `docs/fusion/v21-units/L232-hunt-desktop-slots.md` — record findings and source-only status.

Blockers: no compilation or tests permitted by the source-only brief; the delegated coder lacked
edit tools, so the parent applied the bounded source change. `.vendor/**` contained no local files
to consult; no upstream precedent is claimed.

Next worst problems found: `item_slot_id` and the private `slot_ids` helper retain unchecked
indexes, but current source routes that accessor through the guarded `clear_item` path; no other
production caller was found.

Future acceptance observations (not tests): invalid slot indexes should return errors without
panicking or mutating the document; valid indexes `0..128` should preserve existing projection
behavior and stale icon-generation rejection.
