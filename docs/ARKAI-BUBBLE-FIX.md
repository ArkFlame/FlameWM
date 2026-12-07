# ARK AI user bubble wraps its last glyph

## Root cause

`.bubble` sets `overflow-wrap:anywhere`, so every bubble run goes through
`push_chunks` in `crates/flamewm-render-core/src/text_layout.rs`. That function
decided where to split with `glyphs::caret_positions`, which always shapes with
render-core's fontdue model, while the line widths (and on X11 the paint) come
from the installed Xft measure. Xft rounds each whole-string advance to whole
pixels, so it can be a fraction of a pixel narrower than the caret model.

A shrink-wrapped bubble is measured at width `W`, then re-laid at exactly `W`
(after the padding round trip). When the caret model claims the last glyph does
not fit, it splits the line; the bubble then shrinks to the widest *split* line,
which re-splits further. Short user messages ("Hola", "nada, puto") hit this.
Assistant bubbles are capped at `max-width: 340px`, so their wrap width stays
314 px and the split does not move.

## Fix

`push_chunks` now uses the installed measure for fit decisions when one is
installed (the exact candidate string it is about to emit). Without a backend
measure the caret walk is kept, since it is the same shaping as the line
measure and is O(n).

## Tests

- `text_layout::tests::break_anywhere_fits_candidates_with_the_installed_measure`
- `layout::tests::shrink_wrapped_bubble_splits_with_the_paint_measure` (a
  `"Hola"` bubble with `overflow-wrap:anywhere` and an Xft-like rounded
  measure must stay one line tall)
