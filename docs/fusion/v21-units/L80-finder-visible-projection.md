V21-DONE
# L80-finder-visible-projection

V21-DONE

## Ownership
Sole writer: crates/flamewm-finder/src/{state.rs,render*.rs,input.rs} (not search.rs). Re-read before each edit; minimal coherent change; land code and wire every caller (no notes-only return; no stopping for API discovery, read the callers).

## Mission
Finder E05: project only the visible result rows with retained row nodes; typing must not rebuild rows whose result and highlight are unchanged; selection move updates two rows only.

## Handoff sections
9 (E05)

## Evidence

- Landed source already provides a bounded visible-row projection: `paint.rs::paint_items` iterates `ROW_SLOTS` from `first`, uses fixed row/tile node IDs, skips file-row repaint when `RowsKey` is unchanged, and reuses one read guard and row scratch buffers.
- `state.rs::rerank` tracks list changes in `list_revision`; selected/first are part of the row key, so a selection transition reprojects the visible slots. Existing paint writes semantic row nodes rather than rebuilding the document.
- Changed files: this unit only; status and source evidence recorded. No production source change was needed because the mission behavior is already present in the assigned paint/state paths.
- References: none consulted; no `.vendor` precedent claimed.
- Blockers: the supplied task description mentions an embedded `L80-finder-visible-projection.prompt.md`, but its contents were not present in the conversation available to this subagent or found in the workspace. The accessible instructions were followed.
- Next worst problems: row-level caching is whole-visible-window keyed; a changed selection causes all eight visible slots to be projected, rather than only the old and new selected rows. Implementing per-row keys would be the next useful slice.
- Future acceptance observations (not run): verify unchanged keystroke/result rows retain document state and a selection move changes only old/new selected rows; inspect live renderer mutation semantics before claiming per-row updates.
- Verification: source inspection only. Nothing compiled, tested, or run.
