# V19 render-core per-paint allocation audit (hover / animation frame)

Source-only audit. Nothing was built or run. Types were proven by reading the cited code.

## Already optimized (no action)

- `crates/flamewm-render-core/src/text_layout.rs:276-299, 372-399`: layout cache hit returns
  `Rc<TextLayout>` by refcount; lines are `Arc<str>`. No text reshaping for unchanged strings.
  Bounded at 256 entries per thread (`:216`).
- `crates/flamewm-render-core/src/paint.rs:237, 249, 258, 270`: text lines are reused via
  `Arc::clone`. The `family.clone()` is `FamilyId(Arc<str>)`, a refcount bump.
- `crates/flamewm-render-core/src/model/document.rs:728-750`: `image_for_node` returns borrowed
  slices (`NodeImage<'_>`). Pixel buffers (`Arc<Vec<u8>>`, `:164`) are never deep-copied per paint.
- `crates/flamewm-render-core/src/model/style/runtime.rs:478-480`: the common case returns
  `Cow::Borrowed`. `Style` (`model/style/mod.rs:199-200`) has no heap fields, so the
  `Cow::Owned` clone at `:481` is a memcpy, not an allocation.
- `crates/flamewm-render-core/src/glyphs.rs:763, 806, 854, 2079`: `RunKey` holds `px: u32` and
  `Option<Arc<str>>`. The key clone is a refcount bump.
- `crates/flamewm-render-x11/src/xft/fonts.rs:82-95`: layout measures are cached per backend
  epoch (`measure_epoch`), so layout does not round-trip to the server each frame.
- `crates/flamewm-render-x11/src/app/render/text_shadow.rs:128-157`: finished shadow images are
  cached by `ShadowRef` (borrowed key). Hits allocate nothing. Misses reuse thread-local scratch.
- `crates/flamewm-render-x11/src/app/render/text_shadow.rs:163-229`: `prefetch` allocates `runs` and
  `specs` only when a mask is missing. A fully cached frame allocates nothing.
- `crates/flamewm-render-x11/src/app/render/paint.rs:394-421`: `set_preferred_family` returns early on
  an unchanged family (`xft/backend.rs:155-158`), so the per-run call is a string compare.
- `crates/flamewm-render-x11/src/app/render/paint.rs:286`: scrollbar track is a no-op.

## Fixed in this change

- `crates/flamewm-render-x11/src/app/render/paint_region.rs:46-50` (`region_ops`): the success plan
  is now allocated with its exact size, `5 * regions.len() + 5`, instead of `vec![..]` followed by
  growing `extend`s. The ops are unchanged, so the output is identical. The plan runs on every
  region repaint (the hover path, `paint_regions` at `:133`).

## Found, not changed (ownership or not provably output-identical)

1. `crates/flamewm-render-x11/src/app/render/paint_region.rs:133`: `region_ops` still allocates the
   plan `Vec` per region repaint. Removing it needs a reusable `Vec<RegionOp>` field on `X11App`
   (`app/mod.rs`, not owned here). Cost is one small allocation per repaint.
2. `crates/flamewm-render-x11/src/app/surface_backdrop.rs:638`: `capture.pixels.clone()` deep-copies
   a full `Vec<u8>` of the captured backdrop on every node-backdrop cache miss (`capture.rs:23`).
   The original is then moved into `store` at `:648`. Fix: have `node_backdrop_words` take a
   borrowed slice, or reuse the capture buffer. Both need edits outside this owner's files. This is
   the largest per-frame copy found, and it occurs only when the captured pixels beneath a
   translucent node change.
3. `crates/flamewm-render-x11/src/app/render/gpu.rs:230-235`: each text source allocates
   `let mut alpha = Vec::new()`, and `text_alpha_mask` copies the cached mask into it
   (`xft/backend.rs:267-290`, `text_masks.get_into`). This is one allocation and one copy per text
   run per frame on the GPU frame path. The buffer moves into `FrameSource::Mask.alpha`, so a reuse
   needs a `FrameSource` change in `lower.rs` or a pool that returns buffers after the frame.
4. `crates/flamewm-render-x11/src/xft/backend.rs:229-258` (`draw_glyphs`): `face_runs(...)` returns a
   `Vec` per drawn text command. Not owned (xft module). Fix: a reusable run buffer on the backend.
5. `crates/flamewm-render-x11/src/xft/backend.rs:155-158` is fine, but `xft/backend.rs:275-276`
   (`text_alpha_mask`) also calls `TextMaskRef::new(&self.preferred_family, ...)`, which borrows. No
   allocation on a hit. Recorded for completeness.
6. `crates/flamewm-render-core/src/text_layout.rs:91-99` and `:266-334`: each layout hit hashes the full
   text with SipHash (`hash_key`, `:258-263`). This is CPU, not allocation. A cheaper hasher is
   output-identical (the hash only buckets), but it is a measurable change that needs its own timing.
7. `crates/flamewm-render-core/src/text_layout.rs:301-333`: `evict_oldest` scans all 256 entries per
   insert once full. This runs on misses only, so it does not affect hover frames that hit the cache.
8. `crates/flamewm-render-x11/src/app/render/text_shadow.rs:105`: `let mut argb = Vec::new()` on a
   shadow cache miss. `premultiply_masked_into` (`native/image.rs:58-59`) reserves exactly once. The
   result is stored in the cache, so it cannot come from scratch. The `ShadowScratch.argb` field
   (`:11`) is not used on this path. Miss only.
9. `crates/flamewm-render-x11/src/app/render/paint.rs:434-443`: the non-Xft fallback builds a `String`
   with `collect` when `text` is non-ASCII. Runs only when Xft is absent.
10. `crates/flamewm-render-core/src/lower.rs:425-429`: `snap_commands` copies the command list. No
    production caller remains: `crates/flamewm-lock/src/present.rs:262` uses
    `snap_commands_in_place`. The copy form is used only by tests and `flamewm-ui-x11/src/test_support.rs`.
    Not on the hot path.
11. `crates/flamewm-render-core/src/glyphs.rs:560, 625, 654`: `format!` for fontconfig patterns and
    notices. These run on font-load and fallback misses, not per frame.
12. `crates/flamewm-render-x11/src/app/render/gpu.rs:8-17`: `log_gpu_fallback` formats only on the
    first sighting of each reason. Correct as written.

## Measurement still needed

No timing was taken (source-only task). Items 1 and 2 are the candidates for a scoped measurement
of one hover frame. Item 2 needs the largest saving when a translucent node sits over changing pixels.
