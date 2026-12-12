V21-OPEN
# L114r2-taskbar-icon-retention

## Ownership (EXTENDED)
You may edit: crates/flamewm-shell/src/async_projection/{icon_cache,icon_binding,task_slots,panel}.rs, crates/flamewm-shell/src/icon_loader.rs, crates/flamewm-shell/src/projection/panel.rs (image_rgb8 call near line 877). Re-read each before editing. The old path taskbar/icons*.rs does not exist; the real owner is async_projection/icon_cache.rs.

## Mission
Trace what happens on taskbar hover: does any path call document.image_rgb8 / icon binding for an unchanged (app id, size)? Make the icon binding record the last written (icon key, size, generation) per slot and skip image_rgb8 when equal; make the cache evict only on theme/size change. Land the edit and list files.

## Evidence
