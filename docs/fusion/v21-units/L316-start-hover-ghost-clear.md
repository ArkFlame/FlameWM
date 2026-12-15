V21-DONE
# L316 start menu hover ghost

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call. Read ./FLAMEWM_V0.0.21_UI_REFERENCE.html before UI edits. No builds/tests/git. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed. Do not move or reorder existing routing stages; make additive, locally verifiable changes.

## Mission
crates/flamewm-shell/src/** start menu: one semantic hover fill per row, clear previous row bounds on enter/leave/query/category/scroll; keyboard focus separate from hover. Find where previous hover bounds are retained after scroll or query change and clear them, with caller wiring.

## Status
Implemented. The scroll caller now resets the transient selection before rebinding visible row slots, including search-mode full reprojection. This prevents the previous row's fill from following a recycled slot after the scroll.

Changed paths:
- `crates/flamewm-shell/src/app/start_view.rs` — clear selection before any changed scroll window is projected.

Evidence: `scroll_start_list` previously called `project_start_window` before resetting selection in the flyout-only branch; in search mode the full projection returned before the later reset and stale highlight state could be presented on the rebound rail slots. The existing highlight projection in `project_start_selection` clears its recorded old slot, so reset-before-projection keeps that clear pass associated with the preceding surface/state and prevents carrying hover/focus onto a new row.

Reference inspected: `FLAMEWM_V0.0.21_UI_REFERENCE.html` row interaction uses one row hover fill and separate selected/focus treatment; no native behavior copied.

Next: authorized build/runtime acceptance must verify query/category transitions and row hover across scroll on X11 and Wayland.
Verification: static source review only; no code was compiled or tested, as required.
