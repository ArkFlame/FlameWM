V21-OPEN
# L210-explorer-breadcrumb-overflow

## Ownership
May edit crates/flamewm-explorer/src/app/projection.rs breadcrumb code (re-read; recently changed). Re-read before each edit; use Edit only, never Write/delete an existing source file; never revert committed code. A new fn you call MUST exist: grep first.

## Mission
Breadcrumbs: when the path is wider than the bar, collapse leading segments into a ... chevron whose menu lists them; last segment always visible; cite file:line.

## Evidence

Source review: `crates/flamewm-explorer/src/main.rs:47-65` bounds the breadcrumb vector to six deepest components, and `crates/flamewm-explorer/src/app/projection.rs:499-515` projects only those segments. Existing dispatch in `crates/flamewm-explorer/src/app/input.rs:248-250` navigates a visible crumb by its slot. Thus the current behavior already guarantees the final component, but provides no overflow menu.

## Status
Status: partial — no useful production code landed. A functional overflow menu needs template IDs/action dispatch and changes beyond the sole owned source path; projection-only edits would be an orphan control. Leave `V21-OPEN`.

Files changed: none.

Blockers: no existing overflow control or menu action is present in the assigned path; required integration paths are outside unit ownership.

Next worst problems found: omitted ancestor segments from `main.rs:50-64` are inaccessible through the breadcrumb UI.

Future acceptance observations: long paths show a compact overflow chevron; activating it exposes omitted ancestor destinations; the final segment remains visible and navigable; hidden ancestors are not treated as drag/drop targets.
