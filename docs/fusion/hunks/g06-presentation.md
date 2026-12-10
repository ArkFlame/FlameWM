# G06 / G07 / G16 presentation mapping: caller migration hunks

Owner: `crates/flamewm-wm-wayland/src/presentation.rs` (new) and `fullscreen_stretch.rs` (policy and shims).
Status: UNVERIFIED. No cargo, fmt, clippy, test or build was run (lead owns Cargo). Reviewed by reading only.

## Already applied (owner)

- `crates/flamewm-wm-wayland/src/main.rs`: `mod presentation;` added after `mod fullscreen_stretch;`.
- `fullscreen_stretch.rs`: `stretch()` now computed through `fit(.., AspectPolicy::Stretch)`. Same contract
  (`None` for zero sizes or equal sizes). `to_client_space` and `to_output_space` keep their numeric
  behaviour, implemented over `Placement`. Their existing tests are unchanged.
- Added `fit`, `AspectPolicy { Stretch, Fit, Integer }`, `fullscreen_placement`.

## Spaces and API (presentation.rs)

- Point/Size/Rect are generic over the marker spaces `BufferPx`, `SurfaceLogical`, `ClientUnits`,
  `GlobalLogical`, `OutputLocal`, `OutputPhysical`. Mixing spaces does not compile.
- `SurfaceCommit` is plain state: `buffer_px`, `buffer_scale`, `buffer_transform`, `viewport_src`,
  `viewport_dst`, `client_scale`, `subsurface_offset`.
- `Placement::new(origin, stretch, bounds)` (origin = global position of client (0,0)).
  `Placement::origin_for_window(rect_loc, geometry_loc, stretch)` for window geometry.
- `OutputSpec { origin, mode_px, scale, transform }`. `origin` may be negative.
- `Presentation::build(&commit, &placement, &output, generation) -> Result<Presentation, &str>`.
  Fields: `forward` (surface to output device px), `inverse`, `buffer_forward`, `generation`.
  Methods: `to_output`, `to_surface`, `pick` (global point to surface point, `None` in letterbox bars),
  `is_identity`, `stretch`, `client_origin_physical`.
- Device rounding: only `to_device_px` and `to_device_rect`. Round half away from zero, checked into `i32`.
  Rects round each edge once, so neighbours tile.

## Smithay parity (what the renderer already applies)

Smithay `SurfaceView::from_states` (`third_party/smithay/src/backend/renderer/utils/wayland.rs`, line ~414):
- `src` = viewport source or the full surface; `dst` = viewport size or `round(surface / client_scale)`;
  `offset` = subsurface location.
- `rect_to_global`: `loc -= src.loc`, then scale by `dst / src.size`.
- Surface size: `buffer.to_logical(scale, transform)`, which is integer division by scale, then the
  swap for 90 and 270 cases. Points use `transform.invert()` in the buffer area, then divide by scale.

Our `commit_from_view` must therefore pass `Some(src)` and `Some(dst)` from the view, which holds the
values smithay has already computed. Then `forward` reproduces smithay's viewport exactly.

## Hunk 1: `crates/flamewm-wm-wayland/src/xwayland.rs` (impl State, near `window_stretch`, line ~1069)

Keep `window_stretch` for now (it has callers). Add next to it:

```rust
/// Canonical fullscreen placement for an X11 window (G06/G16). `None` for normal windows and for a
/// client that already fills the output, so the 1:1 path stays untouched.
pub fn window_placement(&self, id: WindowId) -> Option<crate::presentation::Placement> {
    use crate::presentation::{AspectPolicy, Placement, Point, Rect, Size, fit, fullscreen_placement};
    let managed = self.model.get(id)?;
    if managed.mode != crate::model::Mode::Fullscreen {
        return None;
    }
    let geometry = self.x11_window(id)?.geometry();
    let client = Size::new(f64::from(geometry.size.w), f64::from(geometry.size.h));
    let target = Rect {
        loc: Point::new(f64::from(managed.rect.x), f64::from(managed.rect.y)),
        size: Size::new(f64::from(managed.rect.w), f64::from(managed.rect.h)),
    };
    // Policy comes from settings (G16); Stretch preserves the current behaviour.
    let fitted = fit(client, target, AspectPolicy::Stretch).ok()?;
    if fitted.stretch == (1.0, 1.0) {
        return None;
    }
    fullscreen_placement(&fitted, client).ok()
}
```

Notes: `Placement` import is unused in this snippet; drop it if clippy flags it. Read `managed.rect` fields
the same way `window_stretch` already does.

## Hunk 2: `crates/flamewm-wm-wayland/src/render/mod.rs`, `managed_client_elements` (line ~566)

Smithay's element applies the viewport crop and dst scale itself. So render must pass the placement
stretch times the output scale, and must not pass our full `forward` linear part, or the viewport
is applied twice.

Signature change: add `output: &crate::presentation::OutputSpec` to `managed_client_elements`, and
pass the window's output spec from its caller (Hunk 5 defines how to build it).

Replace the body after the `let Some((sx, sy)) = state.window_stretch(id) else {...};` line with:

```rust
let Some(presentation) = state.window_presentation(id, output) else {
    return surface_elements(renderer, surface, rect.x, rect.y, scale);
};
let (sx, sy) = presentation.stretch();
// Client (0,0) in device px. It equals smithay's element location, because smithay's viewport src.loc
// is the point that maps to client (0,0). Smithay applies the viewport itself, so only the stretch
// times the output scale goes in the element scale.
let origin = presentation.client_origin_physical();
let location = smithay::utils::Point::<f64, smithay::utils::Physical>::from((origin.x, origin.y));
render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<GlowRenderer>>(
    renderer,
    surface,
    location,
    smithay::utils::Scale::from((scale * sx, scale * sy)),
    1.0,
    Kind::Unspecified,
)
```

Caveat: `physical_point(rect.x, rect.y, scale)` is the old location. The presentation origin replaces it
and also accounts for the output transform and output origin. It must agree with `physical_point` for an
identity output, which is a check to run once Cargo is allowed.

## Hunk 3: `crates/flamewm-wm-wayland/src/input/pointer.rs`

Site A (line ~628-637), the lock cursor-hint path, currently:
```rust
let (x, y) = crate::fullscreen_stretch::to_client_space((location.x, location.y), origin, stretch);
Point::from((x, y))
```
Migrate to the typed pick. The function must return `None` when the point is in letterbox bars:
```rust
let presentation = self.window_presentation(id, output)?;   // None: no hint mapping
let local = presentation.pick(Point::new(location.x, location.y))?;
Point::from((origin.x + local.x, origin.y + local.y))   // keeps the legacy origin-offset convention
```
Callers of this function must accept `Option` (or treat `None` as "leave location unchanged"). Keep the
legacy `origin +` offset until the lock and warp callers stop using the origin-offset convention (G12).

Site B (line ~1012-1023), hit-testing a stretched client:
```rust
let focus = match self.window_stretch(id) {
    Some(stretch) => {
        let (x, y) = crate::fullscreen_stretch::to_client_space((location.x, location.y), (origin.x, origin.y), stretch);
        tree_focus_at(&surface, Point::from((x, y)), origin)?
    }
    None => tree_focus_at(&surface, location, origin)?,
};
```
Migrate to:
```rust
let focus = match self.window_presentation(id, output) {
    Some(presentation) => match presentation.pick(Point::new(location.x, location.y)) {
        Some(local) => tree_focus_at(&surface, Point::from((origin.x + local.x, origin.y + local.y)), origin)?,
        // Letterbox bar: the client does not get the pointer. Return no client focus.
        None => return None,
    },
    None => tree_focus_at(&surface, location, origin)?,
};
```
`return None` matches the enclosing `?` chain in the existing function. Check that it matches the
`PointerTarget` contract (G09) before merging: a bar should resolve to the desktop, not to the game.

## Hunk 4: `SurfaceCommit` from smithay (state or render helper)

Smithay keeps the buffer px size private (`buffer_dimensions` is `pub(crate)`, `wayland.rs` line 41).
Add one accessor to `third_party/smithay/src/backend/renderer/utils/wayland.rs` in `impl RendererSurfaceState`
(next to `buffer_size`, line ~290):

```rust
/// Pixel size of the current attached buffer, before buffer scale and transform.
pub fn buffer_dimensions_px(&self) -> Option<Size<i32, BufferCoord>> {
    self.buffer_dimensions
}
```

Then in the flamewm crate:

```rust
fn commit_from_renderer_state(
    state: &smithay::backend::renderer::utils::RendererSurfaceState,
) -> Option<crate::presentation::SurfaceCommit> {
    use crate::presentation::{ClientUnits, Point, Rect, SurfaceCommit, SurfaceLogical, Size};
    let px = state.buffer_dimensions_px()?;
    let view = state.view()?;
    let src = view.src;
    Some(SurfaceCommit {
        buffer_px: (px.w, px.h),
        buffer_scale: state.buffer_scale(),
        buffer_transform: state.buffer_transform(),
        viewport_src: Some(Rect {
            loc: Point::<SurfaceLogical>::new(src.loc.x, src.loc.y),
            size: Size::<SurfaceLogical>::new(src.size.w, src.size.h),
        }),
        viewport_dst: Some(Size::<ClientUnits>::new(f64::from(view.dst.w), f64::from(view.dst.h))),
        client_scale: 1.0,
        subsurface_offset: Point::<ClientUnits>::new(f64::from(view.offset.x), f64::from(view.offset.y)),
    })
}
```

Note: `buffer_transform()` is private in smithay (`pub(crate) buffer_transform` field, but a getter at line ~302
is `pub fn buffer_transform`). Confirm before merging. `client_scale` is 1.0 for X11. For Wayland clients
that use `client_scale`, use `view.dst` (already scaled), which is what smithay draws.

## Hunk 5: `window_presentation` (state, `OutputSpec` from the output layout)

```rust
pub fn window_presentation(
    &self,
    id: WindowId,
    output: &crate::presentation::OutputSpec,
) -> Option<crate::presentation::Presentation> {
    let placement = self.window_placement(id)?;   // None for 1:1 windows, see Hunk 1
    let surface = self.window_wl_surface(id)?;
    let commit = /* commit_from_renderer_state(surface's RendererSurfaceState) */?;
    crate::presentation::Presentation::build(&commit, &placement, output, self.presentation_generation)
        .ok()
}
```

Normal windows (no `window_placement`) get no `Presentation` here. They keep the existing path, which is
the identity fast path in effect. Once all callers use `Presentation`, build it for normal windows too, so
the identity case is exercised by the same code.

`OutputSpec` for the window's output comes from the output layout entry: `origin` = the output's global
logical position, `mode_px` = the current mode size, `scale` = the output scale, `transform` = the output
transform. `generation` should be a counter bumped on any output, configure or commit change.

## Hunk 6 (not in the task list, noted): `crates/flamewm-wm-wayland/src/input/capture.rs` line ~83

`hint_output_point` calls `fullscreen_stretch::to_output_space(hint, origin, scale)`. The shim keeps it compiling.
Migrate to `placement.to_global(Point::<ClientUnits>::new(hint.0, hint.1))` when the placement is at hand.

## Tests to run once Cargo is allowed

- `cargo test -p flamewm-wm-wayland presentation` (the Affine, transform, viewport, fit, rounding and spec-example
  tests in `presentation.rs`). The smithay-parity test compares all eight transforms against
  `smithay::utils::Transform::transform_point_in`.
- `cargo test -p flamewm-wm-wayland fullscreen_stretch` (the old shim tests, unchanged, must still pass).

## Open questions for the lead

1. Output transform convention: `OutputSpec.transform` is applied with the buffer-transform convention
   (panel = T(desktop), area = desktop). Confirm against the DRM plane transform code before trusting
   rotated outputs.
2. Letterbox bars in `pointer.rs` Site B: should the pointer resolve to the desktop, or stay on the old
   focus? This needs the G09 picking contract.
3. The G16 aspect setting is wired to `AspectPolicy::Stretch` only. The settings plumbing is not done.
