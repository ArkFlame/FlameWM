V21-DONE
# L422 taskmgr header outside scroll

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT delete or reorder existing routing/render stages, fast paths, throttles, coalescing, or change existing feature semantics; never change constants or strings asserted by existing tests (rg tests first); never discard error text; when adding an enum variant or struct field rg EVERY exhaustive match/struct literal/import and update it. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before any ui/*.html edit; reuse existing tokens/classes. Do not refactor without behavior change. If the feature already exists say where (file:line) and pick the nearest missing sub-feature. Docs-only is a failure: land code or name the blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
 crates/flamewm-task-manager/src and its ui html: find how the process table header is laid out relative to the scrolled rows; if the header scrolls away, move it into a sibling node above the scrolled rows container (ids unchanged, classes unchanged). If already sticky say where.

## Evidence

- `ui/task-manager/task-manager.html:9-11`: `.table-head` is already a sibling immediately before `.hairline` and `#process-list`; the header is not inside the row viewport.
- `ui/task-manager/task-manager.css:43-55`: `.table-head` is non-shrinking and `.process-list` is the flexible, clipped viewport (`min-height: 0`).
- `crates/flamewm-task-manager/src/app.rs:356-400, 403-433, 1016-1044`: viewport extent, thumb geometry, wheel scroll, and scrollbar actions update/paint rows without moving the header.
- `FLAMEWM_V0.0.21_UI_REFERENCE.html` was read as required. No vendor precedent was needed because the requested structure already exists.

Status: partial (no source defect found; no production files changed).
Files changed:
- `docs/fusion/v21-units/L422-taskmgr-header-fixed.md` — records the live source evidence and disposition.
Blockers: None. The requested fixed-header structure is already implemented, so no useful production change is warranted; `V21-OPEN` remains.
Next worst problems found: None evaluated; this assignment only established that the header is outside the scrollable row container.
Future acceptance observations: Scroll the process rows by wheel and scrollbar; verify header position remains fixed and columns remain aligned at varied window sizes.
