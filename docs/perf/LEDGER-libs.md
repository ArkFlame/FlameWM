# libs efficiency ledger

Area: `crates/flamewm-image-core/src/**`, `crates/flamewm-skin/src/**`,
`crates/flamewm-ui-document/src/**`, `crates/flamewm-ui-core/src/**`,
`crates/flamewm-api/src/**`, `crates/flamewm-profiler/src/**`.
Behaviour and pixels are unchanged by every entry; the orchestrator compiles and tests after
the batch lands. Each entry is a real edit.

1. frosted-row-clamp-hoist | blur.rs:209 | the source row was clamp-resolved and the pixel offset multiplied for every padded pixel | resolve the row once per row, keep only the column clamp per pixel, and write the no-blur path row slice by row slice | low: same clamped samples, same pixels
2. box-horizontal-sliding-index | blur/kernel.rs:225 | `x * 4`, `(x + 2r + 1) * 4` and `x * 4` were recomputed for every output pixel | advance `out`/`add` by one pixel per iteration | low: identical reads and operation order
3. box-vertical-fused-slide | blur/kernel.rs:269 | each row was walked twice: `scale_row` then `slide_row` (two passes over row and accumulator) | split the output row from the untouched rows and fuse scale + slide in one pass | low: per element exactly the same two expressions in the same order
4. bilinear-tap-span | blur/kernel.rs:353 | the vertical lerp covered the whole source row even though the taps read only a window of it | track the min/max tap span and lerp only that range | low: unused columns were never read by the column pass
5. box-downsample-block-walk | blur/kernel.rs:305 | the per-pixel source slice and `dx * factor` multiplication ran for every source pixel | walk `as_chunks` blocks with a running source index | low: same block-major add order
6. box-downsample-shared-reciprocal | blur/kernel.rs:320 | an `f32` division per destination cell even when every cell had the same `rows * cols` | solve the `factor`-wide reciprocal once per row and reuse it | low: same integer product, same division result
7. emit-row-slices | blur/kernel.rs:104 | `si`/`di` were multiplied per pixel and each pixel did two slice bounds checks | slice one source row and one destination row, then zip RGBA chunks | low: same indices, same conversion
8. unpremultiply-opaque-fast-path | lib.rs:311 | three integer divisions per pixel even at alpha 255, where premultiplied equals straight | skip the division when `a == 255` (the formula already returns `c`) | low: proven equal for every byte at full alpha
9. tap-table-ratio-hoist | scale.rs:153 | `src_len as f64 / dst_len as f64` was divided again for every destination index | solve the ratio once per axis and pass it to the tap builder | low: same f64 value every time
10. scale-area-column-taps | scale.rs:179 | every output pixel re-sliced its column tap, and source indices were multiplied per tap | resolve the column taps once per row loop and walk the source index by row/pixel steps | low: same taps, same accumulation order
11. wallpaper-tiled-incremental-wrap | wallpaper.rs:226 | two `u64` modulo divisions per tiled pixel | wrap the row once and advance/wrap the column counter | low: same source index sequence
12. wallpaper-scaled-column-taps | wallpaper.rs:251 | the column tap was looked up again for every row of the region | resolve the region's column taps once and reuse them per row | low: pure function of x
13. area-pixel-index-walk | wallpaper.rs:378 | the source byte index was multiplied for every tap | keep a row base and advance it by one row and one pixel step | low: same indices, same weights
14. compose-region-no-zero-fill | wallpaper.rs:144 | a full raster was zero-filled and then completely overwritten by the emit callback | grow an exact-capacity `Vec` from the emitted pixels | low: every pixel is emitted exactly once
15. decode-cache-header-split-read | decode_cache.rs:187 | the whole cache file was read, then every raster byte was shifted down by the 16-byte header with `drain` | read the header into a stack array, then read the raster into its final allocation, rejecting trailing bytes | low: same accepted entries, same rejection of corrupt lengths
16. xpm-byte-keys | xpm.rs:63 | a `String` key per colour and UTF-8 validation per pixel | key the palette by the raw `&[u8]` key slice | low: valid rows produce the same pixels; invalid chunks still error
17. svg-supersample-index-walk | svg.rs:133 | the 2x downsample multiplied four indices and the row stride per pixel | hoist both strides and advance the destination/source offsets by fixed steps | low: same 2x2 average, same rounding
18. scrim-ink-luminance-reuse | skin/palette.rs:435 | `scrim_alpha_floor` solved the ink luminance, then the helper solved it again | solve once, choose the scrim from it, and pass it to the shared search | low: pure function, same value
19. ico-dib-index-walk | ico.rs:220 | `palette.len().saturating_sub(4)` and the target multiply ran per pixel, including the mask pass | hoist the palette bound and advance both target indices by one pixel | low: same palette slice, same writes
20. gif-frame-row-walk | gif_frame.rs:25 | both row starts were multiplied per row from scratch | precompute strides and advance the source/target starts | low: same copied spans

Reference precedent for the blur entries: `.vendor/kwin-master/src/plugins/blur/blur.cpp`
(KWin's blur plugin downsamples before blurring and reuses its offscreen textures across
frames, `renderInfo.textures`, instead of reallocating per frame).
