V21-DONE
# L355 terminal resize reflow bounds

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; do NOT reorder existing routing/render stages, never change renderer damage semantics, never rewrite existing tests, never add unbounded caches. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-terminal/src/**: on resize to 0 or 1 columns/rows the grid code must clamp to a minimum of 1x1 without index underflow, in grid resize, cursor clamp and scrollback reflow. Find unchecked subtractions and clamp them.

Status: Source fix landed; not compiled or tested by instruction.
Changed paths:
- `crates/flamewm-terminal/src/session.rs` — normalize grid dimensions to 1..=u16::MAX before applying them to the screen and PTY, preventing zero-sized grid/PTTY divergence.
Next source-confirmed issue: none found in the inspected grid resize path; `Screen::resize` clamps both dimensions before its row/column index subtractions.
Future acceptance observation: exercise zero, one, and over-u16 dimensions and confirm screen cursor/scroll bounds and PTY-reported size agree.
Blockers: no implementation blocker; builds and tests were explicitly prohibited and therefore not run.
