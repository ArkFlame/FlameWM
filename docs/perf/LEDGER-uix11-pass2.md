# ui runtime pass 2 efficiency ledger

Area: `crates/flamewm-ui-document/src/**`, `crates/flamewm-ui-core/src/**`,
`crates/flamewm-profiler/src/**`, `crates/flamewm-skin/src/**`, plus
`crates/flamewm-ui-x11/src/surface_runtime.rs`.

These entries are new relative to `LEDGER-libs.md` and `LEDGER-render-x11.md`
(neither ledger covers the profiler, ui-core or the surface runtime).
Behaviour is unchanged by every entry; this pass was code reading only, and the
orchestrator compiles and tests after the batch lands. Each entry is a real edit.

1. span-label-thread-cache | flamewm-profiler/src/span.rs:92 | every span start scanned up to 128 registry slots under per-slot `RwLock` reads just to resolve a static label | cache label -> slot per thread and compare one pointer on later starts | low: labels are static, and a cache miss still uses the registry's string equality
2. span-pop-attribute-fused | flamewm-profiler/src/span.rs:353 | completing a span borrowed the thread-local stack twice: once to pop, once to attribute child time to the parent | pop and attribute the parent in the same borrow (`pop_and_attribute`) | low: same frame arithmetic, same saturating adds
3. span-max-load-before-rmw | flamewm-profiler/src/span.rs:152 | a locked `fetch_max` per span for the wall and CPU maxima even when the maximum did not move | relaxed load first, `fetch_max` only when the value can raise it | low: a maximum only grows, and a racing max is still atomic
4. counter-label-thread-cache | flamewm-profiler/src/point.rs:162 | rebinding a counter rescanned all 128 counter slots with locks | thread-local label -> slot cache | low: a miss registers exactly as before
5. gauge-label-thread-cache | flamewm-profiler/src/memory.rs:43 | allocation-heavy callers rebound memory gauges and rescanned all 32 gauge slots with locks each time | thread-local label -> slot cache | low: a miss registers exactly as before
6. gauge-peak-load-before-rmw | flamewm-profiler/src/memory.rs:96 | a locked `fetch_max` per gauge update even when the peak did not move | load the peak and `fetch_max` only when the bytes can raise it | low: peak is monotonic
7. move-resize-equal-guard | flamewm-ui-x11/src/surface_runtime.rs:338 | repeated move/resize requests with identical geometry re-ran the native move, `XFlush` and trace stages | remember the last forwarded geometry per surface and return early for an untraced repeat | medium: a native-side move between two identical requests would not be re-asserted
8. untraced-move-skips-ui-request-emit | flamewm-ui-x11/src/surface_runtime.rs:355 | an untraced move still emitted a `ui-request` geometry stage (global trace mutex plus environment lookup) under a synthetic txn nobody could correlate | emit the stage only when the caller supplied a trace | low: debug trace log only; the native stages are unchanged
9. scroll-offset-single-hash | flamewm-ui-x11/src/surface_runtime.rs:597,635 | each scroll update hashed the `(surface, node)` key twice: `get`, then `insert` | one `entry` lookup updates an occupied offset in place; a vacant default stays unallocated | low: identical map contents
10. destroy-prunes-runtime-mirrors | flamewm-ui-x11/src/surface_runtime.rs:406 | destroyed surfaces left their scroll offsets and requested geometry in the runtime maps forever | retain/prune both mirrors after a successful destroy | low: the id is never queried again
11. surface-high-contrast-first | flamewm-ui-core/src/surface.rs:29 | high contrast still built the full glass appearance (tint, blur, taskbar, backdrop) before overriding it with the palette surface | check high contrast first and return the palette fill directly, like `dock_fill` | low: same rgb, alpha and width as the existing branch
12. corner-tile-thread-cache | flamewm-ui-core/src/surface.rs:587 | every contour pixel locked the global corner-tile map to read one radius | one-entry thread-local tile cache in front of the map | low: pure function of the radius
13. popover-reuse-preferred-origin | flamewm-ui-core/src/popover.rs:68 | the no-fit fallback recomputed the origin for the preferred edge that was already the first loop candidate | remember the first candidate's origin | low: same origin
14. glass-scale-100-shortcut | flamewm-ui-core/src/glass.rs:556 | multiply/divide for the blur scale even at the default 100% output scale | return the logical blur directly at 100% (the rounding term never carries) | low: proven identity for every `u16`
15. window-backdrop-reduce-shortcut | flamewm-ui-core/src/glass.rs:352 | built a full `Appearance` (all glass keys) just to read the reduce-transparency flag | read the flag from its own resolver | low: exactly the value `Appearance` stored
16. ink-cache-miss-skips-scrim-solves | flamewm-ui-core/src/glass.rs:338 | an ink cache miss ran `glass_ink`'s two scrim binary searches and then kept only the palette | build the palette from the effective backdrop directly | low: `glass_ink` returns `ink_palette_on(effective)` for the palette
17. hover-disk-hoist-invariants | flamewm-skin/src/recipes/window_control.rs:41 | radius squared, the row term and the 4x4 sample offsets were recomputed inside the per-pixel/per-sample loop | hoist the radius square and sample table, and compute the row term once per row | low: every hoisted f32 expression has the same operands in the same order
18. on-accent-thread-cache | flamewm-skin/src/palette.rs:323 | every accent-ink lookup took the shared mutex even for the accent just resolved | one-entry thread-local cache in front of the map | low: pure function of the accent
