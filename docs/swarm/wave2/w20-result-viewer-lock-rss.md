# w20 — flamewm-imageviewer / flamewm-lock decode-path RSS audit

STATUS: PARTIAL

Scope: the decode paths of `flamewm-imageviewer` and `flamewm-lock`, including the
`flamewm-image-core` facade they call. Static inspection only — no git, cargo,
python, build, test run or RSS sample. Byte figures are code-budget estimates
(inherited from p83/p84 where cited), not measurements. Every production change
below is **UNBUILT** pending the orchestrator's build and scoped tests.

Reference-first check: `.vendor/xfdesktop-master/settings/xfdesktop-background-settings.c`
uses `gdk_pixbuf_new_from_file_at_scale` to decode at a bounded target;
`.vendor/cosmic-epoch/cosmic-viewer/viewer-core/src/loader.rs:241-347` reads
dimensions first and decodes at a reduced size, and
`.vendor/cosmic-epoch/cosmic-files/src/large_image.rs` bounds work to `max_size`.
The semantic point is that upstream avoids ever materialising a full-resolution
raster for a downscaled view. FlameWM keeps only bounded output-sized rasters,
but its image-core facade still allocates a natural-size raster transiently.
`.vendor/kwin-master` and `.vendor/sddm-develop` have no wallpaper decode-cache
precedent for these paths (per p83). Nothing from `.vendor/**` was copied,
included or made a dependency.

## Verification of p83 / p84

- `crates/flamewm-imageviewer/src/decode.rs:17-37,141-177` — p84 is present:
  `MAX_SOURCE_BYTES` (512 MiB) before `fs::read`, `imagesize::blob_size` and
  `declared_pixels` header probes against `MAX_PIXELS`, `MAX_DECODE_EDGE = 4096`,
  `decode_bytes_at` on a reduced target, and a post-decode guard. No new
  unbounded allocation on the load path.
- `crates/flamewm-imageviewer/src/decode.rs:25,244-271,300-312,344-369` — retained
  rasters are bounded: `CACHE_SLOTS = 3`, `activate` drops the previous image's
  cache and reduced copy on navigation, and the zoom-out copy is replaced per
  display size. No change needed.
- `crates/flamewm-lock/src/document/wallpaper.rs:125-190` — p83 is present:
  `OutputRasterKey` (source identity + output size) and an 8-entry LRU of
  output-sized `RuntimeImage`s; `release_wallpaper_caches` clears it.
  `crates/flamewm-lock/src/main.rs:137-183` holds one output-sized blurred raster
  and releases it on unlock. No change needed.

## Ranked findings

| rank | site | estimate / kind | finding | disposition |
| --- | --- | --- | --- | --- |
| 1 | `crates/flamewm-lock/src/document/wallpaper.rs:17-24,232` (was 17-25) | ~17 MiB permanent (p83's built-in WebP natural-size figure) | `builtin_background_rgba` kept a `static OnceLock<Option<RgbaImage>>` holding the natural-size decoded built-in wallpaper for the whole process; the default path cloned it into `cached_cover`. p83's "no retained natural-size OnceLock" claim did not cover this path. | CUT 1 — decode on demand; no permanent decoded raster. UNBUILT |
| 2 | `crates/flamewm-image-core/src/lib.rs:269-295` | ~400 MiB **transient** for a 100 MP source, not retained | `decode_bytes_at` decodes at natural size for `Png`/`Webp`/`Jpeg`/`Gif`/`Ppm`, then scales. A source exactly at `MAX_PIXELS` (e.g. 10000x10000) passes the `> MAX_PIXELS` gates and only then materialises the full RGBA, so p84's reduced target avoids retention but not peak RSS. | OPEN — no current decoder exposes native scaled decode (`png` uses `tiny_skia::Pixmap::decode_png`, `webp` uses `image_webp::WebPDecoder::read_image`, both natural-size). A cross-crate fix would risk pixel identity and exceeds this unit's edit budget. No change. |
| 3 | `crates/flamewm-imageviewer/src/decode.rs:25,244-271` | up to 3 x 4096-edge RGBA (~200 MiB) | Worst-case retained working set of the 3-slot cache is large but strictly bounded; no growth across navigation. | CLOSED — already bounded; a byte cap would change eviction only, not peak decode. No change. |
| 4 | `crates/flamewm-lock/src/document/wallpaper.rs:125-190` | 8 x output-sized rasters | p83's LRU is bounded and cleared on unlock; `decode_file_cached` returns an owned raster and does not populate image-core's `MEMORY` map. | CLOSED — verified, no change. |
| 5 | `crates/flamewm-imageviewer/src/decode.rs:381-410` | one raster | A prefetch already in flight when a load arrives can insert after `activate` clears the cache; it is still capped by `CACHE_SLOTS`. | CLOSED — bounded, displayed pixels unaffected. No change. |

## Cut 1 (production edit, UNBUILT)

`crates/flamewm-lock/src/document/wallpaper.rs:17-24` — `builtin_background_rgba`
now decodes `BUILTIN_BACKGROUND` on demand and returns an owned `Option<RgbaImage>`;
the `include_bytes!` blob stays cold until the first default-background request.
`:232` passes the function directly as `cached_cover`'s decode closure, so the
natural-size raster is owned by `cached_cover` and dropped after `cover_rgba`,
leaving only the bounded output-sized raster. Pixels are unchanged: same
`decode_bytes(BUILTIN_BACKGROUND, Webp)` and same `cover_rgba` composition, with
blur/dim applied afterwards by `background_image` as before. Risk: the built-in
WebP is re-decoded on each cache miss (unlock or a new output size), trading a
small CPU cost for ~17 MiB of permanently resident pixels.

Unit test beside the code: `builtin_background_decode_is_pixel_identical_without_retention`
at `crates/flamewm-lock/src/document/wallpaper.rs:327` replaces the old
pointer-identity cache assertion with a pixel-equality assertion against a
direct decode. UNBUILT and unrun.

## Limits

No build, test, git, python, sleep loop or new dependency was used. Compilation,
the lock and imageviewer scoped tests, pixel identity and any RSS measurement
remain for the orchestrator. Row 2 is the outstanding decode-path peak-RSS item
and is deliberately left for a separate, scoped change with real decoder support.

PARTIAL — p83/p84 were verified in the current source and the one safely fixable
remainder (the lock's permanently retained natural-size built-in wallpaper) was
cut with a pixel-identical, bounded-cache-preserving edit. The imageviewer's
retained rasters are already bounded, but its near-budget large-image path can
still allocate a full-resolution raster transiently inside `decode_bytes_at`, so
peak RSS for that case is unchanged. Every production edit and test is UNBUILT
and unrun because this unit forbids builds; the orchestrator must compile and
run the scoped tests before treating the slice as verified.
