V21-OPEN
# L71-hover-command-diff

## Why this exists
L59 and L69 both returned investigation-only on the P0 taskbar hover. Their joint finding (read both files' Evidence): per hover change the X11 renderer rebuilds the full flattened paint-command vector (`app/scroll.rs:512-605`, copy at :533) and then diffs old vs new full lists (`app/damage_plan.rs:581`, `app/render.rs:341-429`), both O(visible commands), even though only two button nodes changed. A third no-code return is not acceptable: LAND the following, keeping every damage safety gate exactly as is.

## Sole writer
crates/flamewm-render-x11/src/app/{scroll.rs,render.rs,damage_plan.rs,render/**}. Re-read before each edit.

## Steps (do them in order, edit as you go)
1. In `build_scrolled_paint_cached` (scroll.rs ~512-605) record, alongside the flattened vector, a per-node span table: `(node_key, start..end, memo_generation)` for each visible node, retained in the same cache struct that holds the previous output.
2. In the diff step (damage_plan.rs ~545-650 and render.rs ~341-429), add a fast path: when old and new span tables have identical node order and identical lengths, compare only the spans whose `memo_generation` changed (equal generation => commands identical by construction of the memo). Produce the same `Skip/Regions/Full` outcome the full diff would. Any mismatch in table shape falls back to the existing full diff unchanged.
3. Avoid the full copy: if scroll offset, clip and viewport are unchanged and only some node memos changed, patch the retained vector in place for equal-length spans, else rebuild as today.
4. Document each invariant in a doc comment (memo generation equality => identical commands; shape equality required).
5. Update Evidence with exact symbols/lines changed. If you find the memo generation is not available per node, ADD it to the memo struct (smallest change) rather than stopping.

## Handoff sections
P0 acceptance, 5, 9

## Evidence
