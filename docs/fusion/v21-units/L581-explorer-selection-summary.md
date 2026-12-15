V21-DONE
# L581 explorer status bar selection summary

You MAY and MUST edit the real production files named, even if shared; re-read before each edit; grep every fn you call and every caller. No builds/tests/git. Smallest coherent change only. Do NOT delete or reorder existing routing, caches, scratch buffers, scoring, fuzzy matching, or change tested constants, counts or orders; no new Cargo deps; no startup-time connections; no per-call allocation in hot lookup paths; do not change which item is shown first or hijack existing navigation keys; no bare printable-key bindings. Write exact file:line evidence of the gap into the unit file BEFORE editing. If after bounded reading (max 6 files) no gap exists, record what you read and leave V21-OPEN. Append Status, changed paths, next; V21-DONE only if code landed.

## Mission
crates/flamewm-explorer: the status line should show N items selected and total size when selection >1 (like Dolphin/Nautilus); find where model.status/footers project (projection.rs) and check; if only a count of entries shows, add selected count using existing selected_paths with a cache keyed on selection generation (no per-frame metadata stat).

## Evidence before implementation

- `src/app/projection.rs:176-189` caches only `(total, selected)` count text; `:688-694` projects that count and the unrelated free-space sample.
- `src/view.rs:238-247` emits the total entry count and selected count, but no selected-byte total.
- `src/lib.rs:83-95` already holds entry sizes and marks unknown sizes with `facts_pending`; `:266-288` has no selection generation, while selection is modified through the methods at `:403-499` and marquee methods at `:524-580`.
- `src/app/projection.rs:399-422` updates the count during marquee selection. Therefore the selection summary must also refresh on count-preserving marquee changes that alter the selected byte total.
- `.vendor` search found no Dolphin file-manager implementation source to mine; no upstream behavior is adopted.

## Status: landed

- `crates/flamewm-explorer/src/lib.rs` — Added a selection generation and advanced it across selection mutations, including marquee updates and refresh reconciliation.
- `crates/flamewm-explorer/src/app/projection.rs` — Cached selected regular-file bytes by tab identity, listing revision, and selection generation; projected the human-readable total for multi-selection and refreshed it during same-count marquee changes. No filesystem metadata calls were added to projection.
- `docs/fusion/v21-units/L581-explorer-selection-summary.md` — Recorded source evidence, implementation status, limitations, and future observations.
- Blockers: No implementation blocker. Compilation and tests were expressly prohibited.
- Next worst source-confirmed problem: selected-byte recomputation scans the listing once per changed selection generation; a large listing under continuous marquee movement may make this cache miss expensive.
- Future acceptance observations (not tests): multi-selection presents selected count and known regular-file byte total; switching tabs or changing listing/selection generations never shows another tab's cached total; pending file metadata does not appear as a false zero; marquee replacement updates the total even when selected count stays constant. Direct runtime and source-only build/test gates remain for a separately authorized phase.
- Semantics/risk: directory sizes are excluded because `Entry::size` is directory metadata size, not recursive content size; the displayed byte total is known regular-file data only.
- Skills loaded per route: `flamewm-source-first`, `flamewm-rust-systems`, `flamewm-reference-mining`, and `lean-code`; applicable handoff restrictions prohibited all builds/tests.
