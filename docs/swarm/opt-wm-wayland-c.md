# opt wm-wayland-c

Owned scope: `crates/flamewm-wm-wayland/src` top-level `s-z` entries, `state/**`, `lib.rs`, `main.rs`.

1. crates/flamewm-wm-wayland/src/session_lock.rs:150 - `resize_lock_surfaces` walks `locked_outputs` in place instead of collecting cloned `LockSurface` handles first - cpu: no scratch Vec and no per-output surface clone on every mode/scale change while locked
2. crates/flamewm-wm-wayland/src/snap_preview.rs:50 - `subtract_into` rejects a degenerate rect before computing its far edge - bug/risk: no i32 overflow panic in debug builds on extreme pieces
3. crates/flamewm-wm-wayland/src/screencopy.rs:555 - `serve` reads one capture timestamp for the whole readback instead of one per queued frame - cpu: one clock read per capture; the timestamp now names the shared capture instant
4. crates/flamewm-wm-wayland/src/state/spring.rs:64 - `Spring::position_at_with` takes the derived `beta`/`omega0`; `settle_time` derives them once for its 14401-sample scan - cpu: two square roots per scan instead of per sample
5. crates/flamewm-wm-wayland/src/state/focus.rs:91 - `layer_is_mapped` returns before the output lookup and layer-map scan when the surface has no buffer - cpu: skips a map lock and handle clone for detached layers
6. crates/flamewm-wm-wayland/src/state/focus.rs:112 - `exclusive_layer_surface` tests `grabs_keyboard` before `layer_is_mapped` - cpu: only layers that could pin pay the layer-map scan
7. crates/flamewm-wm-wayland/src/state/frame_pacing.rs:272 - `RenderTimeJournal::estimate` uses `saturating_sub` for the low-power cap instead of a guarded `unwrap` - risk: no unwrap, same value for every cap
8. crates/flamewm-wm-wayland/src/state/frame_pacing.rs:574 - `FlipFifo::pop_oldest` shifts only the live slots - cpu: no copy of the dead tail on every vblank
9. crates/flamewm-wm-wayland/src/state/redraw.rs:1104 - `wake_overlaps` sums with `saturating_add` like `rects_overlap` - bug/risk: no overflow panic on extreme rects
10. crates/flamewm-wm-wayland/src/state/redraw.rs:1130 - `overflow_wake_bounds` grows the margin with saturating arithmetic - bug/risk: no wrap near the coordinate limit
11. crates/flamewm-wm-wayland/src/state/redraw.rs:1160 - `scoped_window_rect` sums the far edge in f64 and saturates the margin - bug/risk: no i32 overflow before the cast; identical values otherwise
12. crates/flamewm-wm-wayland/src/state/mod.rs:1179 - `rename_primary_output` compares the cached `primary_name` instead of `Output::name()` - cpu: no Output lock and String clone on the no-op check
13. crates/flamewm-wm-wayland/src/state/mod.rs:1253 - `State::toplevel` binary-searches the id-ordered toplevel row - cpu: O(log n) instead of O(n) per commit and per scene walk
14. crates/flamewm-wm-wayland/src/state/mod.rs:1932 - `apply_geometry_with` copies the used `Managed` fields instead of cloning the whole window - cpu/ram: no `Managed` clone (and no owned output-name clone) per configure
15. crates/flamewm-wm-wayland/src/scene.rs:107 - `PrimaryOutputs` LRU eviction drops the `expect` (skips if no minimum exists) - risk: no panic path
16. crates/flamewm-wm-wayland/src/scene.rs:261 - `fullscreen_cover_on` resolves the output rect by handle, not `Output::name()` - cpu: no String clone per output per walk
17. crates/flamewm-wm-wayland/src/scene.rs:495 - `front_to_back` reserves the expected owner count - cpu: fewer growth reallocations per paint
18. crates/flamewm-wm-wayland/src/scene.rs:573 - `fullscreen_top_on` resolves the output rect by handle - cpu: no String clone on the DRM scanout hot path
19. crates/flamewm-wm-wayland/src/xwayland.rs:662 - `gtk_frame_extents_nonzero` scans the property reply instead of collecting it - cpu: no Vec per uncached read
20. crates/flamewm-wm-wayland/src/xwayland.rs:721 - `map_properties` tests `_NET_WM_STATE` and the GTK extents straight from the pipelined replies (via the new borrowed `reply_u32_iter`) - cpu: two fewer Vecs per managed X11 map
21. crates/flamewm-wm-wayland/src/xwayland.rs:777 - `dock_properties` takes an id iterator and builds its request batch with `flat_map` - cpu: no intermediate id Vec per dock refresh
22. crates/flamewm-wm-wayland/src/xwayland.rs:834 - `reply_u32_iter` borrows a property reply and `reply_u32s` collects on top of it - cpu: one definition; allocation only where an owned list is needed
23. crates/flamewm-wm-wayland/src/xwayland.rs:1222 - `x11_window` binary-searches the id-ordered x11 row - cpu: O(log n) instead of O(n) per commit
24. crates/flamewm-wm-wayland/src/xwayland.rs:2080 - `stacking_order` resolves visible ids by binary search - cpu: removes one O(n) scan per window per restack
25. crates/flamewm-wm-wayland/src/xwayland.rs:2127 - `sync_xwayland_stacking` sizes its surface map exactly - cpu: no rehash while the per-restack map is built
26. crates/flamewm-wm-wayland/src/xwayland_occlusion.rs:41 - `covered` returns early for a single output after the containment check - cpu: no split Vecs when one output cannot cover
27. crates/flamewm-wm-wayland/src/xwayland_occlusion.rs:45 - the split reuses two buffers by swapping them - ram/cpu: one allocation instead of one per output
28. crates/flamewm-wm-wayland/src/xwayland_occlusion.rs:158 - desktop selection uses the pushed index instead of `last_mut().unwrap()` - risk: no unwrap
29. crates/flamewm-wm-wayland/src/virtual_output.rs:135 - `sync_layout` takes the added `(Output, GlobalId)` rows directly - cpu: no `Vec<Output>` clone per install
30. crates/flamewm-wm-wayland/src/transient.rs:55 - close-order traversal increments the stack top with `if let` - risk: no unwrap
31. crates/flamewm-wm-wayland/src/main.rs:313 - `parse_script_spec` is shared by both script timers - ram/cpu: no per-spec Vec and no duplicated parse; the same specs are accepted
32. crates/flamewm-wm-wayland/src/watchdog.rs:480 - `format_futex_group` writes the waiter list in place - cpu: no `Vec<String>` plus `join` on an abort dump
33. crates/flamewm-wm-wayland/src/watchdog.rs:590 - `current_tid` parses the `/proc/thread-self` link name without an intermediate `String` - cpu: one allocation less at watchdog start

Cross-check: 33 areas. No public signatures changed; no tests, dependencies, manifests or architecture-exception files touched. The only behavioral nuance is item 3: the screencopy `ready` timestamp is now the one capture instant shared by every frame of a readback instead of being re-read per frame (the frames show the same pixels, so this is the more accurate value).
