V21-DONE
# L73-hover-diff-apply

## Ownership (the blocker L71 hit is REMOVED)
You are AUTHORIZED to edit, in crates/flamewm-render-x11/src/app/: mod.rs (the `CachedPaint` struct near :108-114 and its constructors), scroll.rs, render.rs, damage_plan.rs, render/**. You are the sole writer of this crate's app/**. Re-read before each edit.

## Context
Read L59, L69, L71 unit files (Evidence). The P0 taskbar hover cost: per hover change the full flattened paint-command list is rebuilt (scroll.rs build_scrolled_paint_cached, copy at :533) and diffed against the previous full list (damage_plan.rs diff_commands_at ~:1644-1675), O(all visible commands) for a two-node change. L71 found the node memo has no generation/span metadata and clip push/pop commands (build_clipped, scroll.rs:292-353) are emitted outside paint_memo, so spans must include the clip chain.

## Mission: land it. The simplest correct design (do this, no more stopping at notes)
1. Add to `CachedPaint` (app/mod.rs) `spans: Vec<Span>` where `Span { node: NodeKey, start: u32, end: u32, gen: u64 }`, covering the contiguous output range a visible node contributes INCLUDING its clip pushes/pops (record start before the clip push and end after the pop in build_clipped / build_scrolled_paint_cached).
2. Add a `gen: u64` bump to the node paint memo (scroll.rs) whenever a node's memo is regenerated; spans copy it.
3. In the interaction-only rebuild path (render.rs ~:341-428), when the new spans have identical node order/start/end shape as the previous ones, build the diff input from ONLY the spans whose gen differs: call the existing `diff_commands_at`-style comparison per changed span range (offset into the full lists) and merge into the same Skip/Regions/Full decision. Shape mismatch, scroll/viewport/clip/backdrop change, or any doubt => existing full diff, unchanged.
4. Keep the full vector authoritative: still produce the complete command vector (reuse the retained one; patch only changed equal-length spans in place, else rebuild), so paint_regions and every consumer is untouched.
5. Doc comment the invariant: equal gen + equal shape => identical commands.
6. Evidence: exact symbols changed. If after reading the code you find one of the steps genuinely impossible, implement the maximal subset (e.g. steps 1-2 plus the diff fast path without in-place patching) rather than nothing.

## Handoff sections
P0 acceptance, 5, 9

## Evidence

`app/mod.rs`: `CachedPaint.spans`; `app/scroll.rs`: `NodeEntry.generation`, precise
unclipped per-node `PaintSpan` emission (preserving `paint_memo` offsets), and clip-run span invalidation; `app/render.rs`:
interaction-only changed-span `diff_commands_at` aggregation with full-diff fallback
when spans are absent or their shape differs; span indices are checked for ordering
and command-list bounds before slicing. The complete `commands` vector remains the
source for rendering and damage consumers.

## Status report

Useful code landed: interaction span diff avoids whole-list comparison for
unclipped spans; clipped runs intentionally fall back because their shared clip
commands cannot be attributed to individual nodes. Nothing compiled or tested.

Blockers: verification was excluded by handoff. Next worst problem found:
clipped output currently receives no node spans, so clipped frames retain the
full-diff cost. Future acceptance: a scoped test must show an unclipped one-node
interaction diffs only that node's commands and clipped frames remain equivalent
through the full-diff fallback.

Checks: none, as required by the handoff.
