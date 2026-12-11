# V19 Wayland scanout blockers (read-only investigation)

Scope: `crates/flamewm-wm-wayland/src/render/mod.rs` and `render/backdrop.rs`. Source-only reading, nothing built or run. Pinned smithay is 0.7.0 (`Cargo.lock`, registry copy under `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/smithay-0.7.0`).

## 1. Why the wrapper blocks scanout

`backdrop::TranslucentPopupElement::opaque_regions` returns `OpaqueRegions::default()` (backdrop.rs:114-119). smithay's `DrmCompositor` (smithay-0.7.0 `src/backend/drm/compositor/mod.rs`, ~1887-1894) computes `element_is_opaque` as "element geometry minus `opaque_regions()` is empty". With an empty region the element is never opaque, so:

- the primary-plane shortcut at ~2008 (`element_spans_complete_output && element_is_opaque`) is false;
- the early cull at ~1914 (`element_is_opaque && contains_rect(output)`) never fires;
- the only other primary path is `crtc_background_matches_clear_color`, which needs the clear colour to match the CRTC background.

So a wrapped element is never directly scanned out, whatever the client declares. The wrapper forwards `underlying_storage`, `kind`, `alpha` and `draw`, so the storage is visible but the opaque claim is hidden, and that claim is what the compositor needs.

Scanout only exists on the tty/DRM path (`flamewm-wm-wayland/src/drm/*` uses `DrmCompositor`). The nested winit path never scans out, so the wrapper costs nothing there.

## 2. Two wrapper sites, not one

- Managed windows, `managed_client_run_into` (mod.rs ~947-952). Applied only when `managed.client_side`. Fullscreen radii are zero (`client_corner_radii_for`, titlebar.rs:1100-1124, `mode.rounded_frame()` is floating-only), so no clip program is created. For a client-side fullscreen window the wrapper is the only thing preventing scanout.
- Unmanaged/override-redirect surfaces, `scene_elements_with` (mod.rs ~1658-1673). `popup = entry.strut.is_none() && !entry.below`. This wraps every override-redirect surface that is not a dock or a below-layer, including a fullscreen OR game. Wine and SDL games that present as OR (`placed_stretch()` is `Some`) are therefore blocked here even when they do not set `client_side`. This is likely the larger blocker for Wine/SDL games.

The predicate must be applied to both sites.

## 3. Pixel-safety: why the wrapper exists

The comment at backdrop.rs:67-70 and mod.rs:947-949 gives the reason: a client may declare a rectangle opaque while its corner pixels have alpha 0. smithay then skips redrawing beneath, and the stale framebuffer shows through. So skipping the wrapper is pixel-neutral only when no pixel of the surface can have alpha below 1.

smithay exposes what is needed:
- `renderer::buffer_has_alpha(&WlBuffer) -> Option<bool>` (smithay `src/backend/renderer/mod.rs:919`).
- `RendererSurfaceState::opaque_regions() -> Option<&[Rectangle<i32, Logical>]>` and `surface_size()` (`utils/wayland.rs:310, 329`). `drawn_surface_size` in mod.rs:581 already reads this state.

## 4. Proposed predicate (`skip_translucent_wrapper`)

Skip the wrapper for one element only when all of these hold:

1. `mode == Mode::Fullscreen` (managed) or `entry.placed_stretch().is_some()` / the entry covers its output (unmanaged). Radius must be 0 and no clip program may be active.
2. `element.alpha() == 1.0`.
3. The surface's current `WlBuffer` satisfies `buffer_has_alpha(buffer) == Some(false)`. Without this the change alters pixels. `None` (unknown) counts as not safe.
4. The element's own `opaque_regions()` cover its full `geometry()` (`subtract_rects` empty), and that geometry covers the output rect after the stretch. This is the smithay condition for scanout; it does not affect pixels.
5. `entry.strut.is_none() && !entry.below`, and nothing stacked above it. A cursor, dock, outline ring, marquee, switcher or lock element on top makes it non-last and blocks the primary plane.

Conditions 1-3 keep pixels unchanged. Conditions 4-5 are what let the DRM compositor pick the primary plane. Condition 3 is the important one: an XRGB Wine/SDL swapchain passes it, while an ARGB Vulkan swapchain (`Some(true)`) keeps the wrapper.

Whether the predicate also needs the whole surface tree (subsurfaces) to satisfy 1-4 must be decided before implementing. Each subsurface element is wrapped separately, so the check should be per element and must also require the root's region to cover the output.

## 5. Open items to verify before implementing

- Confirm `RendererSurfaceState` exposes the current `WlBuffer` for condition 3 (the search did not confirm the accessor name).
- Confirm the outline ring and the X11 frame decorations draw nothing over a fullscreen window (condition 5). `outline` is square for fullscreen per titlebar.rs:1126-1129, but the decoration path was not read in full.
- Measure with `scripts/shots` or a DRM run that a Wine/SDL fullscreen client actually lands on the primary plane (`DrmCompositor` plane assignment logging), since the source reading cannot prove scanout.
- Do not change `TranslucentPopupElement` itself. It protects every popup. Add the predicate at the two call sites only.

## 6. Edits review (uncommitted, mod.rs ~669-683 and ~1628-1637)

- `render_elements_from_surface_tree::<_, Elem>` matches smithay 0.7.0 `element/surface.rs:90-102`: `(renderer: &mut R, surface: &WlSurface, location: impl Into<Point<i32, Physical>>, scale: impl Into<Scale<f64>>, alpha: f32, kind: Kind) -> Vec<E>` with `E: From<WaylandSurfaceRenderElement<R>>`.
- `render_elements!` generates `impl From<WaylandSurfaceRenderElement<GlowRenderer>> for Elem` (smithay `element/mod.rs:1020-1032`) that yields `Elem::Surface(field)`. The `.map(Elem::Surface)` removed by the edit is the same conversion, so the element type and the Vec element type are unchanged.
- Generic inference: `R` is fixed by `renderer: &mut GlowRenderer`, and `GlowRenderer: Renderer + ImportAll`, which the call already needed.
- Sequence: the managed path emits `bars ++ tree` as before, and computes `bars` before `tree` as before. The empty-bars early return yields the same sequence. The stretched-OR path emits the tree in order. Both return `Vec<Elem>`, which matches `managed_client_elements` and the `None => surface_elements(...)` arm.
- Borrows: `letterbox_elements` returns an owned `Vec<Elem>` and its thread-local borrow ends inside the call. `renderer` is used once in the new code, so there is no conflicting reborrow. `&surface` in the OR path coerces `&&WlSurface` to `&WlSurface` as it did before.
- Not compiled. Per instructions, this is a read-based verdict only; the gate must run through the normal build.

## 7. Verdict

The edits are equivalent and type-correct on reading. The direct-scanout blocker is the always-empty opaque region on the wrapper, applied at two sites. A safe skip predicate exists: fullscreen, alpha 1, no-alpha buffer, full-output opaque region, nothing stacked above. It is pixel-neutral under those conditions.
