# Cursor path wiring (owner: render/mod.rs, render/gl_probe.rs, chrome_buttons.rs)

## Done in owned files

- `render/gl_probe.rs`: `cursor_path(scene_dirty, hardware_cursor, direct_scanout)` returns
  `Hardware | OverlayDamage | Unchanged`. Unit tests cover the table and the hardware-wins rule.
- `render/mod.rs` `render_frame` (nested winit path): `cursor_path` replaces the inline
  `cursor_only_inputs` expression. Scene-forcing inputs (scene dirty, dump, session lock, colour or
  magnifier composite) feed `scene_dirty`; the nested backend passes `hardware_cursor = false` and
  `damage_swap` as the direct-scanout proof. `cursor_only = path == OverlayDamage` and
  `frame_age(cursor_only, damage_swap, fallback)` keep the old age-1 result exactly.
- `render/mod.rs` `prewarm_chrome_glyphs()`: called once per frame at the top of the paint path, runs
  `chrome_buttons::prewarm_glyphs(glyph_edge())` only when (edge, titlebar material) changes.
- `chrome_buttons.rs`: `prewarm_glyphs` lost its `#[allow(dead_code)]`; new test
  `prewarm_fills_every_role_and_ink_colour_pair`.

## Hook for drm/mod.rs (not edited here)

Lines to add in `draw_pass` (`drm/mod.rs` near `let cursor_path = state.cursors.path();`, ~line 1884):

```rust
let pointer = crate::render::cursor_path(
    scene_dirty,                                   // full scene rebuild requested
    state.cursors.path() == crate::cursor::CursorPath::Hardware,
    scanout,                                       // primary is direct-scanout
);
// Hardware: plane scans the pointer, nothing composed (fullscreen game path).
// OverlayDamage: damage only old+new cursor rects (software pointer, scanout primary).
// Unchanged: existing path.
```

`crate::cursor::CursorPath` (Hardware/Software) stays the per-output decision; `render::CursorPath`
is the per-frame classification. `frame_flags` keeps its current signature; pass `pointer` only if
the drm owner adds an `OverlayDamage` branch there.

Caveat: `render::cursor_path` is `pub(crate)` and re-exported through `pub use gl_probe::*` in
`render/mod.rs`, so it is reachable as `crate::render::cursor_path` without touching `render/`.
