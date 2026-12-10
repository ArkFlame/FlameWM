# Stroke damage unification: hunks for other owners

One function computes every outline's damage: `snap_preview::stroke_damage(old, new)`, the exact
symmetric difference of two piece lists. Owned files (done, tested): `snap_preview.rs`,
`marquee.rs`, `input/move_feedback.rs`.

## What landed in owned files

- `snap_preview::ring_pieces(style, w, h, origin)`: the single pure geometry source for a ring
  (tiled corners and edges, or exact strips). `RingPaint::rects` now delegates to it.
- `SnapPreview::pieces()`: root-space pieces of the visible ring (empty while hidden).
- `SnapPreview::damage_since(&before)`: `stroke_damage(before, pieces())`. A hide is the whole old
  ring; a first show is the whole new ring.
- `move_feedback::ring_damage(style, &before, &after)`: `stroke_damage` of the two ring outlines.
  The live client rect is ignored, so a content-mode move with no snap zone damages nothing. No
  caller exists yet (it was not in the file before; see the pointer hunk below).
- `marquee::MarqueeLayer::stroke_damage_since` already routed through `stroke_damage`. Unchanged.

## Hunks needed outside owned files

1. `drm/events.rs` `snap_outputs` (drm owner). Today it wakes outputs overlapping the bounding
   `state.snap_preview.rect()`. Per-output wake should use the pieces instead, so a ring does not
   wake an output that only its bounding box touches. Replace the `frame` filter with:

   ```rust
   let pieces = state.snap_preview.pieces();
   if pieces.is_empty() {
       return Vec::new();
   }
   state.layout_outputs.iter()
       .filter(|name| {
           let out = state.output_rect_on(name.as_str());
           pieces.iter().any(|&(x, y, w, h)| rects_overlap(out, Rect { x, y, w, h }))
       })
       .cloned()
       .collect()
   ```

   Keep the empty-when-hidden behaviour: the drawn-outputs record (`SNAP_OUTPUTS`) still covers
   the hide repaint.

2. `drm/mod.rs` `marquee_outputs` (drm owner). It already reads `ring_rects`, whose type is the
   same `Piece` tuple, so no signature change. For "one function everywhere", extract a helper
   `outputs_touching(state, pieces: &[Piece]) -> Vec<String>` from hunk 1 and call it from both
   `snap_outputs` and `marquee_outputs`.

3. `drm/mod.rs` around line 1180-1230 (snap wake in the paint decision). No change needed for the
   shape: `snap_touches(now, drawn, name)` still takes output name lists. Only the `now` input
   changes via hunk 1.

4. `input/pointer.rs` lines 288-369 (input owner, the move-grab motion). Each motion captures the
   visible ring before the change and reports the damage after it:

   ```rust
   let before = self.snap_preview.pieces();
   // existing show()/hide() calls
   let damage = self.snap_preview.damage_since(&before);
   // wake every output that overlaps a piece of `damage`
   ```

   `move_feedback::ring_damage` is the pure equivalent for a cached `MoveFeedback` pair. Pick one
   at the call site; `damage_since` is preferred because the state owns the preview.

5. `state/redraw.rs`: no hunk required. `is_visible()` and `scrub_owed()` keep their meaning.

## Gates

No cargo, fmt, clippy, test or build was run (task rule). Self-reviewed twice against the
`outline.rs` layout threshold (tile 8px, a frame fits tiles at 16x16 or larger) and the existing
`snap_preview` tests. The pixel-exact symmetric-difference tests were added for snap-preview move,
resize, and move-feedback outline motion.
