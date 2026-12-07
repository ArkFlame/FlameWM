# Wayland render efficiency ledger

Fixes applied to `crates/flamewm-wm-wayland/src/render/**` in this pass.
No build or test was run (the shared checkout forbids `cargo`/`rustc` here); each entry was
checked by reading the exact lines and the surrounding type/borrow definitions, and every
edited file was parsed with `rustfmt --emit stdout` (exit 0).

Format: `N. kebab-technique-name | file:line | what was wasted | fix | risk`

1. titlebar-crop-chunked-write | crates/flamewm-wm-wayland/src/render/titlebar.rs:322 | per-pixel `extend_from_slice(&[..])` with a capacity check for every pixel of every bar crop | preallocate the exact `cw * ch * 4` bytes and write whole pixels through `as_chunks_mut` | low; identical bytes.
2. titlebar-hoist-pixel-invariants | crates/flamewm-wm-wayland/src/render/titlebar.rs:237 | an atomic material load plus `w as i32` conversions and loop-bound clamps repeated for every painted pixel | hoist the material, width and clamped `first..last` range out of the row loop | low; pure loop-invariant hoisting.
3. titlebar-opaque-blend-fast-path | crates/flamewm-wm-wayland/src/render/titlebar.rs:795 | the full integer alpha blend ran even for alpha 255, the default opaque fill | copy the colour and 255 alpha directly for opaque paint | low; at `a = 255` the blend formula is exactly that copy.
4. titlebar-update-bar-in-place | crates/flamewm-wm-wayland/src/render/titlebar.rs:471 | `parts.remove` + `insert` (two hashes) and a fresh title `String` on every bar rebuild | update the existing `ChromeBuffer` through `get_mut`, reusing its title capacity and desktop upload | low.
5. titlebar-skip-desktop-walk | crates/flamewm-wm-wayland/src/render/titlebar.rs:416 | every idle frame walked all bars setting `desktop = None` and cleared an already empty map | take the capture once, clear bars only when one existed, skip an empty surface map | low; a bar upload only exists while the capture does.
6. titlebar-desktop-before-program | crates/flamewm-wm-wayland/src/render/titlebar.rs:530 | the clip program was compiled/cloned per bar per frame even when no desktop capture existed | return early when there is no capture, before touching the program | low.
7. titlebar-outline-append-into | crates/flamewm-wm-wayland/src/render/titlebar.rs:739 | a `Vec<Elem>` allocated, filled and moved per outlined window per frame | append the ring strips directly into the frame's element buffer | low.
8. backdrop-move-commit-fingerprint | crates/flamewm-wm-wayland/src/render/backdrop.rs:888 | the whole commit `Vec` was cloned into the capture | `mem::take` it; the next cache check clears and refills the thread-local anyway | low.
9. backdrop-crop-sampled-columns | crates/flamewm-wm-wayland/src/render/backdrop.rs:280 | every stored column of every row was blended even when a bar samples a few | blend only the monotonic column span the output reads, and index it relative to that base | medium; same fixed-point values, covered by the per-pixel reference test.
10. backdrop-reuse-downscale-sums | crates/flamewm-wm-wayland/src/render/backdrop.rs:654 | a `sw * 4` accumulator `Vec` allocated per readback strip | keep it in a render-thread thread-local and take/restore it | low.
11. dock-resolve-radii-once | crates/flamewm-wm-wayland/src/render/dock_backdrop.rs:501 | `client_corner_radii` ran five times per window: four in a `.max` chain and once again in `site_parameters` | compute once, carry `[u8; 4]` on `DockSite`, reuse it for the key and the parameters | low.
12. dock-reuse-occluder-buffer | crates/flamewm-wm-wayland/src/render/dock_backdrop.rs:491 | `Vec::with_capacity(MAX_OCCLUDERS)` allocated per translucent window per frame | one buffer outside the loop, cleared per window | low.
13. dock-index-scene-once | crates/flamewm-wm-wayland/src/render/dock_backdrop.rs:432 | `scene_order.iter().position` scanned the whole scene once per site and once per translucent window | lazily build unmanaged/managed position maps on first use | low.
14. dock-transient-key-no-scene-clone | crates/flamewm-wm-wayland/src/render/dock_backdrop.rs:553 | the cached scene `Vec` was cloned into a key that only the reuse checks read | leave the transient key's scene empty; those checks never read it | low.
15. dock-recolour-blur-in-place | crates/flamewm-wm-wayland/src/render/dock_backdrop.rs:351 | a second reduced-size buffer plus a full copy to swap RGBA to BGRA | recolour the blur output in place | low; the blur output is already exactly the reduced image.
16. render-reuse-frame-rect | crates/flamewm-wm-wayland/src/render/mod.rs:746 | `frame_reaches_output` re-projected the frame that was projected one line above | test `frame_rect.overlaps(visible)` directly | low.
17. render-callback-visibility-set | crates/flamewm-wm-wayland/src/render/mod.rs:1286 | every toplevel and X11 window re-ran `frame_reaches_output` although `order` already held exactly the on-output set | build a `HashSet` from `order` and test membership | low.

## Skipped (checked, not changed)

- Empty opaque-region fast path in `RoundedSurfaceElement::opaque_regions` (`clip.rs`): same technique as existing entry 7 in `TECHNIQUES-wayland-render.md`, so not redone.
- `Geometry::uniforms*` `Vec` per rounded draw: Smithay's `override_default_tex_program` takes `Vec<Uniform<'static>>`, so the allocation is at the API boundary (already listed as skipped in `TECHNIQUES-wayland-render.md`).
- `GlesTexProgram::clone` per draw: it is an `Arc` clone.
- `opaque_argb_bytes`: only used by the popup `surface_backdrop` path, which is out of scope.
- Splitting `paint_background` into corner/non-corner row loops: pixel-identity risk for a small branch win.
- `docks.retain(|site| live.contains(site))` and `solid`/`covered` lookups: the maps hold one or two entries, so a `HashSet` would cost more than the scan.
- `crop_capture`'s per-column table `Vec`: small, and the larger per-row blend buffer is already fixed by entry 9.
