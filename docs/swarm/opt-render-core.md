# opt render-core

1. crates/flamewm-render-core/src/text_layout.rs:729 - collapse_whitespace: leading/trailing are O(1) checks and one byte pass covers doubled and non-space whitespace instead of up to three full scans - cpu
2. crates/flamewm-render-core/src/text_layout.rs:694 - push_chunks: dropped the per-token `cuts` Vec, carrying byte offsets in the walk and hoisting `char_width` - cpu/ram
3. crates/flamewm-render-core/src/text_layout.rs:521 - layout_styled_uncached: CRLF and lone CR normalize in one pass into one buffer instead of two chained `replace` allocations - cpu/ram
4. crates/flamewm-render-core/src/text_layout.rs:666 - push_measured takes `&str`, so a line builds one `Arc<str>` directly instead of a `String` that `Arc::from` copies again - ram/cpu
5. crates/flamewm-render-core/src/text_layout.rs:573 - wrapped-line flush clears the paragraph buffer instead of `mem::take`, so its capacity survives for the next line - cpu/ram
6. crates/flamewm-render-core/src/layout/engine.rs:123 - measure_node_uncached: image asset resolved once with `map_or` instead of two `map` lookups - cpu
7. crates/flamewm-render-core/src/layout/engine.rs:143 - measure_node_uncached: skips `flow_extent` when width and height are both explicit because neither content extent is read - cpu
8. crates/flamewm-render-core/src/layout/engine.rs:272 - layout_node_styled: padding horizontal/vertical summed once and reused four times - cpu
9. crates/flamewm-render-core/src/layout/engine.rs:428 - layout_flex: one scan accumulates margins, content and shrinkable sums instead of three, preserving each sum's f32 order - cpu
10. crates/flamewm-render-core/src/layout.rs:132 - hit_test_action: bounds-checked node lookup, so a stale z-order from another document cannot panic - bug
11. crates/flamewm-render-core/src/codec.rs:24 - encode_version: reserves a documented lower bound (header + table minima + 164/node) so asset pixels are not copied through repeated reallocations - cpu/ram
12. crates/flamewm-render-core/src/codec.rs:179 - legacy RGB8 upconvert fills one exact allocation per pixel instead of a capacity-checked four-byte extend - cpu
13. crates/flamewm-render-core/src/soft.rs:123 - hole_row_span: i64 difference so `y - rect.y` cannot overflow i32 - bug
14. crates/flamewm-render-core/src/soft.rs:218 - fill_rounded_rect_cpu: i64 row edges clamped to the frame, so extreme origins or widths cannot overflow or index outside the row - bug/risk
15. crates/flamewm-render-core/src/pixels.rs:94 - RoundedRect::inset: `thickness as i32` replaced by a saturating conversion so a huge stroke cannot move the edge outward - risk
16. crates/flamewm-render-core/src/pixels.rs:452 - composite_cpu: i64 column and row math removes the i32 negation and cast overflow at the extremes - bug/risk
17. crates/flamewm-render-core/src/pixels.rs:932 - apply_ops_copied: reserves the copied region once instead of growing the scratch geometrically - cpu
18. crates/flamewm-render-core/src/outline.rs:36 - on_rect_border: shared border test using saturating subtraction instead of `x + thickness`, used by ring_coverage and ring_coverage_sdf - bug/risk
19. crates/flamewm-render-core/src/outline.rs:410 - strip_rgba: colour bytes split once outside the pixel loop - cpu
20. crates/flamewm-render-core/src/model/style/runtime.rs:196 - set_text_family: compares the trimmed request before allocating the stored name - cpu/ram
21. crates/flamewm-render-core/src/model/style/runtime.rs:372 - group_opacity_factor: stops walking ancestors once the product is zero - cpu
22. crates/flamewm-render-core/src/model/style/runtime.rs:582 - text_for: skips hashing the override table when it is empty - cpu
23. crates/flamewm-render-core/src/model/style/runtime.rs:122 - progress_fill: empty-table early return - cpu
24. crates/flamewm-render-core/src/model/style/runtime.rs:131 - node_backdrop_blur: empty-table early return - cpu
25. crates/flamewm-render-core/src/model/document.rs:957 - set_text: moves the caller's String into the override instead of allocating a second copy; target/text/touch helpers shared with set_text_ref - ram
26. crates/flamewm-render-core/src/model/document.rs:686 - continue_counters_from: wrapping_add like every other counter bump instead of `+ 1` - risk
27. crates/flamewm-render-core/src/model/document.rs:1392 - is_visible: an empty hidden set returns true without hashing the index - cpu
28. crates/flamewm-render-core/src/model/interaction.rs:225 - advance_scroll: the scroll offset update is shared by apply_scroll_delta and apply_scroll_delta_in_viewport - code/risk
29. crates/flamewm-render-core/src/model/interaction.rs:327 - restyle_moves_layout: hover, focus and active layout queries share one implementation - code/risk
30. crates/flamewm-render-core/src/model/damage.rs:265 - choose_damage_strategy: overlap and total fractions computed once instead of up to four times - cpu
31. crates/flamewm-render-core/src/model/damage.rs:604 - coalesce_bands: pre-sized filter target instead of geometric regrowth - cpu/ram
32. crates/flamewm-render-core/src/glyphs.rs:525 - fc_match_output: reaps the child when the stdout pipe is missing and kills/waits on a try_wait error - bug
33. crates/flamewm-render-core/src/glyphs.rs:765 - find_font: existing roots chained into the walk instead of collected into a temporary Vec - ram
