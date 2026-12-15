V21-OPEN
# L331 explorer scroll incremental

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Additive, locally verifiable changes only; never reorder existing stages, never change renderer damage semantics (no full-dirty on scroll), never rewrite existing tests. A docs-only result is a failure: land code or name the exact blocker with file:line. Append Status, changed paths, next to this file; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer/src/**: wheel scroll in the file list must not rebuild all rows; only rows entering the visible window are projected, existing rows are retargeted by index. Find the first full rebuild on scroll in app/scroll.rs and projection.rs and narrow it, keeping icons/thumbnails cached across scroll.

## Status

Blocked: the requested entering-row-only projection requires a shared visual-slot remapping across projection and every row event consumer; this pass did not land a safe production implementation.

## Evidence and source trace

- `crates/flamewm-explorer/src/main.rs::run` (lines 577-615 and 669-681) applies the input, calls `sync_scroll`, and projects the document; scroll during a running glide is deferred until a tick, while the wake path uses rows-only `project_rows(false)` during a glide.
- `crates/flamewm-explorer/src/app/input.rs::event` (lines 77-99 and 172-179) treats wheel and scrollbar actions as rows-only and mutates the tab scroll offset; other actions advance `STATE_EPOCH`.
- `crates/flamewm-explorer/src/app/scroll.rs::sync_scroll` (lines 81-91) marks the list dirty only when origin changes; `step_scroll` (108-112) schedules the terminal projection after glide.
- `crates/flamewm-explorer/src/app/projection.rs::project_rows` (857-993) already avoids chrome projection on this path, directly slices unfiltered entries or uses the cached filtered match slice, retains thumbnail work via `thumb_pass_changed` / `start_pass_keeping`, and reuses a slot only if its `ROW_WRITTEN` index still matches. A changed origin changes the item index for every fixed visual slot, so this fixed-slot document path retargets each row's text/background/icon choice. `project_rows_positions` (995-1013) is only correct when contents remain in those slots.
- `crates/flamewm-explorer/src/lib.rs::Tab::visible_slice` (581-599) confirms filtered scrolling reads the cached match index; ordinary scrolling slices the entries directly.

## Blocker

`crates/flamewm-explorer/src/app/navigation.rs::row_entry` (286-290) maps action slots directly to `row_slot_index(origin, slot)`, while `input.rs::marquee_selected_slots` and `projection.rs::project_rubber_step` use that same mapping. The scroll design therefore cannot just rotate row contents in `project_rows`: it must use one shared slot mapping for drawing, selection snapshots, row press/release, drag targets and action callbacks. Changing only projection to skip overlapping items would associate clicks and selection with the wrong entry. Existing icon and thumbnail caches already persist by entry/key across scroll. No `.vendor` precedent was used.

## Changed paths

- `docs/fusion/v21-units/L331-explorer-scroll-incremental.md`: recorded source evidence, current behavior, and the slot-identity blocker.

## Next / future acceptance

Next introduce one shared visual-slot-to-entry mapping and thread it consistently through `project_rows`, `row_entry`, `marquee_selected_slots`, `project_rubber_step`, and every row event path in `input.rs`; preserve fixed DOM action identifiers and visible cadence. Then add a regression fixture. Later verify wheel/track/thumb scrolling in filtered and unfiltered lists, boundaries, selection, drag, thumbnail completion, and resize. No regression tests were authored or run here.
