# G08 / G22 / G30 render hunks (owner: render/mod.rs, render/*.rs except switcher_thumbs.rs, dock_backdrop.rs, titlebar.rs; scene.rs)

Gate status: UNVERIFIED. No cargo, fmt, clippy, test or build was run (lead owns Cargo). No frame was captured.

## Applied in owned files

- G08 double scale (`render/mod.rs`): `managed_client_elements` now stretches a fullscreen X11 client from the size smithay
  draws (`drawn_surface_size`: `RendererSurfaceState::surface_size()`, i.e. the `wp_viewport` destination, else buffer size),
  not from the X11 geometry. Smithay's element geometry is `view.dst * scale` (`element/surface.rs` `size()`), so a viewport that
  already maps the client to the output size was stretched a second time. Stretch math stays `fullscreen_stretch::stretch`.
- G22 per-output stacking (`scene.rs`): `covering_fullscreen(state, output)` returns the topmost visible Fullscreen window whose
  rect equals `state.output_rect_on(output.name())`. Panels (Top layers) and docks are suppressed only on that output. The old
  check looked at the topmost window of the whole model, so a game on one connector hid panels on every output.
- G22 hidden stack (`scene.rs`): when the covering window is emitted, the walk returns. Everything below it on that output
  (lower managed windows and popups, Bottom/Background layers, below unmanaged items, translucent popup tiles) is not built,
  painted or hit-tested. Overlay layers and unmanaged menus above it still come first. This is the FULLSCREEN-HIDDEN item.
  Test: `scene.rs` `cover_tests::only_the_covering_fullscreen_window_hides_the_stack_beneath_it`.
- Popups of the covering window are emitted before it (unchanged), so they stay above it.

## Hunk for a file this unit does not own: `crates/flamewm-wm-wayland/src/xwayland.rs`

Input must use the same stretch as render, or pointer mapping disagrees with the drawn frame. Replace the body of
`State::window_stretch` with:

```rust
pub fn window_stretch(&self, id: WindowId) -> Option<(f64, f64)> {
    let managed = self.model.get(id)?;
    if managed.mode != crate::model::Mode::Fullscreen {
        return None;
    }
    let surface = self.window_wl_surface(id)?;
    let drawn = crate::render::drawn_surface_size(&surface)?;
    crate::fullscreen_stretch::stretch(drawn, (managed.rect.w, managed.rect.h))
}
```

Until this is applied, render uses the viewport-based stretch and input still uses the X11 geometry. Those agree only when
the viewport is absent. Owner of `xwayland.rs` applies it.

## Presentation adapter (G06 swap)

`presentation.rs` (canonical, agent G06) is not in `flamewm-wm-wayland/src/` yet. The seam is
`render/mod.rs::client_stretch(state, id, surface, rect)`, which calls `drawn_surface_size`. When the canonical module lands,
replace the body of `client_stretch` with the canonical per-(surface, output) forward map (`presentation::stretch_for`)
and delete `drawn_surface_size` once `xwayland.rs` uses the same function. No other render call site changes.

## Not done (recorded for the next unit)

- G08 letterbox/aspect: the stretch is always per-axis fill. Aspect `fit`/`integer` (G16) would need bars drawn with the
  content inset. Not started: it changes the input inverse too.
- G30 cursor-only paint: `render/mod.rs` `render_into` still repeats the render with age 0 when the damage tracker reports no
  damage on a cursor-only frame (around the `cursor_only && damage.is_none()` branch). That is a full-output draw. It is
  needed for swapchain correctness and was left as is; measure before changing.
- G30 unchanged fullscreen geometry: `scene_dirty` is still set by any geometry change; no separate path for a fullscreen
  window whose rect did not change. Not started.
- G30 buffer age on enter/exit: smithay's `OutputDamageTracker` damages the whole output on a geometry, transform or clear
  colour change, and damages removed elements' old rects through its element history, so enter/exit is covered by the tracker
  as far as read. A scale-only change relies on the element geometry compare. Not verified on a frame.
- Frame evidence: none captured. Required next: a fullscreen X11 client with a viewport and one without, captured on one and two
  outputs, plus a switcher overlay over it.
