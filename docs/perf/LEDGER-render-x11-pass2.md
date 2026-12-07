# render-x11 efficiency ledger, pass 2

Area: `crates/flamewm-render-x11/src/**` (excluding `surface_controller/backdrop_shape.rs`,
`app/render/shape.rs`, `app/window_backdrop.rs`, `app/surface_backdrop.rs`).
Behaviour and pixels are unchanged by every entry; the orchestrator compiles and tests after
the batch lands. Entries 1-20 of the first pass are in `LEDGER-render-x11.md` and are not
repeated here.

1. recreate-backbuffer-capacity-early-return | app/events/window.rs:165 | an `XGetGeometry` round trip on every resize step (and every geometry commit) even when the window already fits the retained backbuffer capacity | return before `root_extent()` when width/height fit `backbuffer_cap` | low: `grown_capacity` returns the current capacity in exactly that case
2. image-cache-gauge-single-sum | app/images.rs:368 | the whole image cache was summed twice per insert: once for the eviction budget, again for the gauge after the insert | reuse the running `cache_bytes` for the gauge | low: `cache_bytes` already tracks every surviving entry
3. redraw-dirty-dock-hoist | surface_controller/present.rs:91 | `dock_rect()`, a scan over every surface, ran once per surface inside the redraw batch | resolve it once before the loop | low: a redraw never resizes a surface, so the dock rect cannot change mid-batch
4. diff-strips-capacity | app/damage_plan.rs:440 | the strip `Vec` regrew from zero on every marquee-style diff | size it once from the command count | low: at most one strip per changed command
5. measure-cache-before-estimate | xft/backend_measure.rs:14 | `xft_measure_estimate` scanned the whole text on every measure, but a cache hit only uses its height | check the measure cache first and compute the estimate on a miss | low: the hit path returns the same height formula and empty text still returns the same estimate
6. named-fonts-borrowed-lookup | xft/backend_measure.rs:81 | `(family.to_string(), key)` allocated a `String` for every node-family font lookup, hit or miss | nested map looked up by the borrowed `&str` family | low: same keys, same faces, allocation only on a miss
7. overlay-mask-rows-scratch | overlay.rs:530 | a full-window `Vec<Option<..>>` allocated per animated lamp frame | reuse a `mask_rows` scratch owned by the overlay | low: the scratch is fully cleared and resized each call
8. button-release-repaint-guard | app/events/event_loop.rs:607 | every button release marked an input repaint even when it dispatched nothing, ended no press and left hover unchanged, rebuilding the whole scene for a frame the planner then skips | mark only when a dispatch fired, a press ended or hover changed | low: the removed frame was a planner `Skip`; damage and revision still repaint independently
9. xrender-corner-row-solid-hoist | xrender.rs:296 | the solid-fill picture was looked up in the colour cache once per corner row (two composites per row) | resolve it once and composite each row directly | low: same picture, same composite ops
10. paint-full-command-base-hoist | app/render/paint_full.rs:54 | `retained_command` re-opened the cached paint `Option` for every command of the full paint | take the command base pointer once | low: `paint` never replaces the cache
11. paint-region-command-base-hoist | app/render/paint_region.rs:98 | the same per-command cache lookup in the region paint loop | base pointer once | low: same invariant as the full path
12. mirror-extend-columns-precomputed | backdrop/extend.rs:101 | `mirror_index` (two 64-bit `rem_euclid`) ran per pixel although it depends only on the column | resolve the column indices once per call | low: identical indices, the row index was already hoisted
13. edge-extend-columns-precomputed | backdrop/extend.rs:40 | the per-pixel x clamp to the source edge depended only on the column | precompute each column's source byte offset | low: same clamp, same bytes
14. capture-channel-geometry-hoist | backdrop/capture.rs:137 | each channel's mask shift and width were re-derived for every captured pixel | derive the three channel geometries once per capture | low: same formula, masks are constant for the image
15. opaque-fallback-identity-scale | app/images.rs:563 | two `u64` divisions per pixel even when the image is uploaded at its own size | identity fast path when source and destination extents match | low: the scaled index is exactly x/y when the extents are equal
16. threshold-mask-identity-scale | app/images.rs:618 | the same per-pixel division pair in the threshold-mask build | identity fast path | low: same reasoning as entry 15
