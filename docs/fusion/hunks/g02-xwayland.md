# G02/G03/G04/G35 XWayland fullscreen hunks (owner: xwayland.rs)

Owned by this slice: `crates/flamewm-wm-wayland/src/xwayland.rs` and the new
`crates/flamewm-wm-wayland/src/xwayland_fullscreen.rs` (pure intent rules, mounted from xwayland.rs with
`#[path]`, so no lib.rs/main.rs edit is needed). The hunks below are required for the build and the visible
result; apply them in the owners' files. Until they land, `xwayland.rs` calls
`State::output_rect_for_rect` and reads `Unmanaged::placed_geometry()` / `placed_stretch()`, so the crate
will not build without hunk 1 and the render/pointer hunks will leave override-redirect games drawn at
their X geometry.

## Root causes (evidence)

1. Override-redirect fullscreen games are never fullscreen. `map_window_request` only manages non-OR
   windows; `mapped_override_redirect_window` calls `map_unmanaged(window, Kind::Other)`, which places the
   entry at `surface.geometry().loc` with no output rect and no stretch (`render/mod.rs` Unmanaged branch,
   `input/pointer.rs::unmanaged_focus`). A 800x600 OR game therefore draws as a small rectangle at the
   top-left of the screen. This is the reported symptom.
2. Managed windows with `_NET_WM_STATE_FULLSCREEN` at map were marked fullscreen, but `manage_x11` never
   placed the X window on the output origin (`apply_geometry` was not called), so the X root position and
   any client math based on it stayed at the cascade position. Fixed in xwayland.rs.
3. No output-cover evidence: a window whose size equals its output (xwayland-satellite
   `create_role_window`, `.vendor/xwayland-satellite/src/server/mod.rs:1420-1430`, test
   `fullscreen_heuristic`) was never treated as fullscreen. Now `CoversOutput` in `xwayland_fullscreen.rs`.
4. Menus: `_NET_WM_WINDOW_TYPE_MENU/DROPDOWN/POPUP/TOOLTIP/COMBO/DND/NOTIFICATION` now veto fullscreen
   (`Props::menu_types`, read in the managed map batch and `fullscreen_evidence` for OR).

Upstream: smithay `.vendor/smithay-master/src/xwayland/xwm/mod.rs:2566-2571` (ClientMessage
`_NET_WM_STATE_FULLSCREEN` add/remove/toggle) and `:1806` (`configure` refuses override-redirect windows,
which is why an OR game must be placed by the compositor, not moved via X). WmWindowProperty has no
`_NET_WM_STATE` variant, so a live `XChangeProperty` without ClientMessage is not observed; EWMH clients send
ClientMessage, so this is documented, not patched.

## Hunk 1: `crates/flamewm-wm-wayland/src/state/mod.rs` (add after `output_rect_of`, ~line 1205)

```rust
    /// Output rect (global logical) that holds `rect`, the primary output when none does.
    /// Used for override-redirect windows, which have no model entry.
    pub fn output_rect_for_rect(&self, rect: Rect) -> Rect {
        let name = crate::output_layout::output_name_for_rect(
            &self.pointer_layout,
            &self.layout_outputs,
            rect,
            &self.primary_name,
        );
        self.output_rect_on(name)
    }
```

Optional cleanup in the same file: `output_rect_of` can call `self.output_rect_for_rect(rect)` after it reads
the model rect.

## Hunk 2: `crates/flamewm-wm-wayland/src/render/mod.rs`, Unmanaged branch (~line 1147-1160)

Replace

```rust
                        if let Some(surface) = entry.surface.wl_surface() {
                            let geometry = entry.surface.geometry();
                            let elements = surface_elements(
                                renderer,
                                &surface,
                                geometry.loc.x,
                                geometry.loc.y,
                                scale,
                            );
```

with

```rust
                        if let Some(surface) = entry.surface.wl_surface() {
                            // A fullscreen override-redirect game is placed on its output and
                            // stretched once (same rule as `managed_client_elements`).
                            let geometry = entry.placed_geometry();
                            let elements = match entry.placed_stretch() {
                                Some((sx, sy)) => render_elements_from_surface_tree::<
                                    _,
                                    WaylandSurfaceRenderElement<GlowRenderer>,
                                >(
                                    renderer,
                                    &surface,
                                    physical_point(geometry.loc.x, geometry.loc.y, scale),
                                    smithay::utils::Scale::from((scale * sx, scale * sy)),
                                    1.0,
                                    Kind::Unspecified,
                                )
                                .into_iter()
                                .map(Elem::Surface)
                                .collect(),
                                None => surface_elements(
                                    renderer,
                                    &surface,
                                    geometry.loc.x,
                                    geometry.loc.y,
                                    scale,
                                ),
                            };
```

## Hunk 3: `crates/flamewm-wm-wayland/src/input/pointer.rs`, `unmanaged_focus` (line 170)

Replace the body from `let geometry = entry.surface.geometry();` through the final `tree_focus_at` call with:

```rust
    let geometry = entry.placed_geometry();
    let origin = geometry.loc.to_f64();
    let inside = location.x >= origin.x
        && location.y >= origin.y
        && location.x < origin.x + f64::from(geometry.size.w)
        && location.y < origin.y + f64::from(geometry.size.h);
    if !inside {
        return None;
    }
    let surface = entry.surface.wl_surface()?;
    // Inverse of the render stretch: a placed, stretched client is hit-tested in its own coordinates
    // (same mapping as `State::pointer_client_location` for managed windows).
    let location = match entry.placed_stretch() {
        Some(stretch) => {
            let (x, y) = crate::fullscreen_stretch::to_client_space(
                (location.x, location.y),
                (origin.x, origin.y),
                stretch,
            );
            Point::from((x, y))
        }
        None => location,
    };
    tree_focus_at(&surface, location, origin)
```

## Hunk 4: `crates/flamewm-wm-wayland/src/render/multi_gpu.rs`, Unmanaged arm (~line 630-640)

Replace `entry.surface.geometry().loc,` with `entry.placed_geometry().loc,` so the multi-GPU path places the
window where the render path does. The stretch must match hunk 2: when `entry.placed_stretch()` is `Some`,
call the same stretched `render_elements_from_surface_tree` with `Scale::from((scale*sx, scale*sy))` that
`managed_client_elements` uses (the owner of multi_gpu.rs should reuse that code path, not duplicate it).

## Hunk 5: `crates/flamewm-wm-wayland/src/drm/events.rs` (~line 745-749) and `state/mod.rs`

The frame-callback and scanout-eligibility loops over `state.unmanaged` use the X geometry for
coverage. A placed OR window covers its output, so coverage checks should use `entry.visible_rect()` (already
returns the placed rect). No edit is needed if they call `visible_rect`; if they read `surface.geometry()`
directly, change it to `entry.visible_rect()`.

## Not changed (checked)

- `handlers.rs`: `fullscreen_request` / `set_fullscreen_id` for managed windows already correct; no edit.
- `fullscreen_stretch.rs`: pure math unchanged; `stretch`, `to_client_space`, `to_output_space` are used as is.
- `configure_request` already keeps the client's asked size for managed fullscreen windows (G04 emulated mode
  honoured once: the X window keeps 800x600, `window_stretch` / `placed_stretch` stretch it once to the output).

## Verification status

Not run: workers do not run cargo (lead owns the build). Tests added in `xwayland_fullscreen.rs` cover
the pure classifier: explicit state, emulated-mode OR without state (stays windowed), exact cover, OR origin
rule, menu veto, near-miss sizes, zero sizes, menu type matching, intent predicate.

Next units: G15 (managed fullscreen restore uses output rect), G04 live check of an 800x600 OR game with
explicit `_NET_WM_STATE_FULLSCREEN` on a 1920x1080 output (expected: one stretch, click at output centre
maps to the game centre), G35 grid client screenshot.
