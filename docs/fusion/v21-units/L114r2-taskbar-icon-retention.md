V21-DONE
# L114r2-taskbar-icon-retention

## Ownership (EXTENDED)
You may edit: crates/flamewm-shell/src/async_projection/{icon_cache,icon_binding,task_slots,panel}.rs, crates/flamewm-shell/src/icon_loader.rs, crates/flamewm-shell/src/projection/panel.rs (image_rgb8 call near line 877). Re-read each before editing. The old path taskbar/icons*.rs does not exist; the real owner is async_projection/icon_cache.rs.

## Mission
Trace what happens on taskbar hover: does any path call document.image_rgb8 / icon binding for an unchanged (app id, size)? Make the icon binding record the last written (icon key, size, generation) per slot and skip image_rgb8 when equal; make the cache evict only on theme/size change. Land the edit and list files.

## Evidence

- Live path: `async_projection::project_task_slots_async` compares retained task content/layout and exits before slot work when unchanged; changed task projections only request/apply icons when slot key/size/generation changes. `schedule_visible_reporting_cache` is used by Start rows and previously painted a cache hit unconditionally. It now consults the slot binding and avoids the raster write when the same key and loader generation are already bound. Worker completion remains gated by binding generation and view epoch.
- Cache policy: `icon_cache.rs` already uses bounded entry/byte LRU eviction, and exposes explicit invalidation. Theme changes invalidate through `app/settings.rs` and `app/icons.rs`; size variants are separate keys, not broad invalidation. No cache policy change was needed.
- Reference: `.vendor` was inspected for `MouseHandler.qml` and `Task.qml`; neither was present. No vendor source/revision/license or transferable precedent was available; no external code used.
- Changed files: `crates/flamewm-shell/src/async_projection/icon_binding.rs`, this unit ledger.
- Blockers: no source compilation or tests permitted. Static review only.
- Next problems: inspect real shell event/render chain to determine whether other hover sources still trigger icon projection; ensure retained node state invalidates on any document replacement not represented by the binding.
- Future acceptance: rapid taskbar icon hover on X11 and Wayland; verify unchanged icon binding causes no image node writes, theme/scale changes still update pixels, and no stale raster appears after document replacement. Nothing compiled or tested.
