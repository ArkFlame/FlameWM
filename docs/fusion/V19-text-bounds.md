# V19 text damage bounds: can painted ink escape `command_bounds_at`?

Source-only read. No build, test or run was executed. Line numbers are at the current tree.

## Verdict

**Yes, a gap exists, but only above the baseline.** Plain `PaintCommand::Text` ink can rise
above the damage top edge when a glyph's ink is taller than 1.0 em. Nothing else (horizontal
overhang, descenders, text shadows, multi-line, scale) escapes the bound.

Two premises in the review need correcting:

- The horizontal extent does **not** use measured or estimated text width. `damage_plan.rs:252-263`
  never reads a width: the rect runs from `x - size` to the right edge of the viewport
  (`width = viewport.0 + size`, then clipped by `pixel_region`).
- `y` is the **baseline**, not the top. `flamewm-render-core/src/paint.rs:235`:
  `y = rect.y + line_height * line_index + style.font_size`. So the bound top is
  `baseline - 1em` = the node's layout top on line 0.

## Bound as written (damage_plan.rs:252-263, scale 1.0 unless noted)

| Edge | Bound | Relative to baseline `b`, em `s` |
| --- | --- | --- |
| top | `floor(b - s)` | 1.0 em above |
| bottom | `b - s + 3s` | 2.0 em below |
| left | `x - s` | 1.0 em left of origin |
| right | `x + viewport_w` (clamped) | whole row to the viewport edge |

The v0.2.47 tag has the identical formula (`git show v0.2.47:.../damage_plan.rs` lines 192-201).
The only change since is the `scale` multiplication, which is opt-in (`FLAMEWM_RENDER_REGION_SCALED=1`).
So this is not a regression from v0.2.47; the gap has always been there.

## What is actually painted

Region repaint (`app/render/paint_region.rs:254-258`) skips any command whose bound misses the
region, and `paint.rs:404-416` then draws it with `xft.draw_text(...)` / `draw_text_in(...)`.
Those call `draw_glyphs` (`xft/backend.rs:226-260`):

- pen x = `round(x)`, baseline = `round(y)`, no padding, no mask;
- glyph bitmaps come from Xft directly, so ink is only cut by the region clip set by the caller.

Glyph em in pixels is `fallback::font_key` / `font_for` (`xft/fallback.rs:178`,
`xft/backend_measure.rs:53`): `pixels = round(size).clamp(6, 96)`. Fallback faces use the same
pixel size (`xft/fallback.rs:89`).

Ink top above the baseline is `A * em`, where `A` is the tallest glyph `yMax` in the primary or
fallback face (per em). Damage covers it iff `A * em <= size` (plus rounding, see below).

### Where the 1.0 em comes from

`damage_plan.rs:255-260`: `y - size` is the top, which is exactly 1 em above the baseline. No
ascent, no font metric, no pad. The comment says "Glyph ink lies between the ascent (about `size`
above the baseline) and the descent", which assumes ascent = 1.0 em. That is an assumption, not
a measurement.

## Worst case, with numbers

Let `s` = `size * scale` (device px), `em = round(s).clamp(6,96)`, `b = y * scale`.
Damage top row = `floor(b - s)`. Ink top row = `round(b) - ceil(A*em)` (roughly).

Gap above the damage edge, in device px:

    gap = max(0, A*em - s) + (round(b) - b) + fractional floor, i.e. up to +1 px from rounding

Concrete cases:

| Case | em | s | Ink above baseline | Gap |
| --- | --- | --- | --- | --- |
| A = 1.00 (Latin, no stacked marks) | 14 | 14 | 14 px | 0 (plus rounding up to 1 px) |
| A = 1.07 (glyph reaching a 1.069-em ascender) | 14 | 14 | 15 px | 1 px |
| A = 1.16 (1.16-em ascender, e.g. CJK metrics) | 14 | 14 | 16.2 px | 2 to 3 px |
| `size = 13.5`: `em` rounds to 14 | 14 | 13.5 | 14 px at A=1 | 0.5 px even at A=1 |
| `size = 4` (below clamp): `em = 6` | 6 | 4 | 6 px at A=1 | 2 px even at A=1 |

The ascender values above are typical published hhea ascenders for Noto Sans (1.069), Noto Sans
CJK (1.16) and IBM Plex Sans (1.025). **I did not measure real glyph `yMax` values from installed
font files**: that needs running code, which this task forbids. Treat the table as the structural
bound, not as observed ink.

Bottom edge: ink below baseline is bounded by descent (typically under 0.5 em). Bound is 2.0 em,
so no gap. Left: ink left of origin is at most the negative side-bearing (typically under 0.3 em).
Bound is 1.0 em, so no gap. Right: unbounded to the viewport, so no gap. Horizontal overhang,
letter-spacing, italic or rotation cannot reach beyond that either.

## What cannot escape (checked)

- **Font-family runs** (`draw_text_in`) use the same bound. A custom family with tall ink has
  the same top gap; the bound does not know the family's metrics.
- **Text shadows** (`PaintCommand::TextShadow`, `damage_plan.rs:278-297`): bound top is
  `b - s - pad` with `pad = ceil(3r) + 8` (r clamped to 8 device px). Painted mask
  (`render/text_shadow.rs:22-25, 137, 203`) uses `pad_paint = ceil(3r) + 4`, and the mask
  itself is clipped to `ceil(s) + pad_paint` above the baseline. The damage top is therefore at
  least `4 px` beyond the mask top for any `s >= 0`. Covered.
- **Shadow offset**: `x`/`y` in the command already include the offset (`paint.rs:243-244`), so
  the bound follows it. Covered.
- **Italic, letter-spacing, stroke, rotation**: `PaintCommand::Text` has no such fields
  (`paint.rs:252-270` builds only `x, y, color, size, weight, text, family`). Not an ink source.
  Synthetic bold from fontconfig, if any, adds about `em/24` in total; well inside the 1 em
  horizontal margin and the 2 em bottom margin.
- **GPU/mask path** (`render/gpu.rs:216-250`, `xft/backend_mask.rs:137-138`): glyph ink is
  rendered into a band `[round(b) - ceil(s), round(b) + ceil(s))` and clipped to it. Ink above
  `ceil(s)` is dropped, not painted outside the bound. So this path cannot ghost; it can only
  clip ink above 1 em (a Full-vs-GPU visual difference). Not a stale-pixel risk.

## Minimal safe fix (text-only, no code applied)

Extend only the top edge of the `PaintCommand::Text` arm (`damage_plan.rs:252-263`). The bottom
and horizontal bounds are already sound.

```rust
// Ink can rise above 1 em (stacked accents, tall fallback glyphs); round the baseline and
// the em size up by one device pixel each.
let em = size.clamp(6.0, 96.0).round();
let top_pad = (0.25 * em).ceil() + 1.0; // covers A <= 1.25 em plus rounding
let rect = Rect {
    x: x - size,
    y: y - size - top_pad,
    width: viewport.0 as f32 + size,
    height: 3.0 * size + top_pad,
};
```

Cost: at 14 px this adds 5 device rows above each text command's region. Negligible next to the
glyph run itself.

If the team prefers an exact bound: take `font->ascent` (px) from the primary and fallback Xft
faces for the run, and use `top_pad = max(0, ceil(max_ascent) - size) + 1`, with the 0.25 em
floor above as a minimum. That removes the guess about A but adds a per-run metric lookup.

The fix is only needed for the region path. The full path already paints everything; the GPU
path clips and cannot ghost.

## Not done

- No glyph-level measurement of real fonts (would require running code). The worst-case figures
  above are structural, from the bound and the rasterizer's pixel-size and baseline math.
- No test added or changed. This document is the only file written.
