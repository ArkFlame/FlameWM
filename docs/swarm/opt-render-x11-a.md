# opt render-x11-a

1. crates/flamewm-render-x11/src/accel/classifier.rs:26 - is_software_renderer matches its driver markers with byte windows and ASCII case folding instead of allocating a lowercased copy of the renderer name - cpu/ram
2. crates/flamewm-render-x11/src/accel/gles/paint.rs:97 - BlendMask expands coverage into a pre-reserved Vec; `flat_map(..).collect()` reports no upper size hint and kept regrowing the buffer for large glyph masks - cpu/ram
3. crates/flamewm-render-x11/src/app/backbuffer_pool.rs:13 - fit_axis uses a saturating headroom add so a window at the coordinate limit cannot wrap to a tiny capacity - bug
4. crates/flamewm-render-x11/src/app/backbuffer_pool.rs:39 - settled_capacity uses the same saturating headroom add for its shrink target - bug
5. crates/flamewm-render-x11/src/app/color.rs:63 - new ChannelMask resolves a channel mask's shift and normalized maximum once; the per-pixel upload loops reuse it instead of redoing trailing_zeros and the shift on every pixel - cpu
6. crates/flamewm-render-x11/src/app/damage_plan.rs:918 - CoverageBuffer caches the region's exclusive right/bottom edges instead of recomputing two saturating adds for every blended pixel - cpu
7. crates/flamewm-render-x11/src/app/damage_plan.rs:1038 - fill coverage row loop hoists the device y and the clip row test out of the column loop (the test is constant per row) - cpu
8. crates/flamewm-render-x11/src/app/damage_plan.rs:1085 - stroke coverage row loop takes the same row-invariant hoist - cpu
9. crates/flamewm-render-x11/src/app/images.rs:236 - core opaque upload loop precomputes the three channel masks and walks rows, removing a div/rem and three mask-geometry derivations per pixel - cpu
10. crates/flamewm-render-x11/src/app/images.rs:560 - the image fallback upload loop shares those precomputed channel masks instead of deriving them per pixel - cpu
11. crates/flamewm-render-x11/src/app/live_backdrop.rs:1040 - frames_behind finds the cached top-level ancestor with one stack scan instead of contains followed by position - cpu
12. crates/flamewm-render-x11/src/app/live_backdrop.rs:1085 - compose_frame resolves the named-frame picture once; the create branch inserts instead of re-looking-up the entry it just built - cpu
13. crates/flamewm-render-x11/src/app/mod.rs:562 - the window title CString is validated before any X resource exists, so its error path cannot leak a colormap and window - bug
14. crates/flamewm-render-x11/src/app/mod.rs:1680 - X11App::drop frees the colormap the ARGB32 composited path created (tracked as owns_colormap), which nothing else released - bug
15. crates/flamewm-render-x11/src/app/paranoid_damage.rs:82 - first_difference uses saturating loop ends so a rect at the coordinate limit cannot wrap and re-enter the frame - bug
16. crates/flamewm-render-x11/src/app/paranoid_damage.rs:175 - backbuffer readback decodes each row straight into words (no full-frame byte copy held at peak) and rejects a null/short XImage stride before any row slice - ram/cpu/risk
17. crates/flamewm-render-x11/src/app/window_properties.rs:83 - pager cells are written from the [[u64; 4]] slice directly; the flattened Vec copied the same words for nothing - cpu/ram
18. crates/flamewm-render-x11/src/app/xdnd.rs:186 - first_long reads the XdndAware version in place; the old path collected the whole property into a Vec<u64> to take one word, per candidate window per motion - cpu/ram
19. crates/flamewm-render-x11/src/backdrop/blur.rs:168 - bilinear output capacity multiplies in usize, so a large width/height cannot wrap the u32 product - bug
20. crates/flamewm-render-x11/src/backdrop/canvas.rs:77 - from_scaled validates the stored small image length with usize math instead of a wrapping u32 product - bug
21. crates/flamewm-render-x11/src/backdrop/capture.rs:145 - XImage stride and data length are validated (positive stride, checked multiply) before from_raw_parts, so a malformed server image cannot describe a slice larger than its allocation - risk
22. crates/flamewm-render-x11/src/backdrop/capture.rs:171 - the decoded output allocation uses checked multiplication instead of a possibly overflowing usize product - risk
23. crates/flamewm-render-x11/src/backdrop/desktop.rs:207 - property data is freed when XGetWindowProperty reports failure, matching the success path instead of leaking the buffer - bug
24. crates/flamewm-render-x11/src/app/render.rs:161 - apply_clip_stack folds the clip stack through the shared stack_bounds instead of a second hand-rolled intersection - code/cpu
