# Hunk: icon and image cache (owner: icon_service, flamewm-image-core, flamewm-imageviewer)

Source: `crates/flamewm-integrations-linux/src/icon_service/{cache,resolver}.rs`, `icon_service.rs`.

## Done in owned files (NOT COMPILED, NOT TESTED: no cargo this task)

- Shared icon result cache: eviction was `HashMap` key order (arbitrary, could drop a hot icon).
  Now true LRU (`ResultCache::evict_least_recent`, `get` refreshes recency). `cached()` and the
  worker hit path both refresh recency.
- Byte budget 2 MiB -> 16 MiB (`RESULT_CACHE_BYTES`). 2 MiB held about eight 256 px rasters.
- Tests: `hot_entry_survives_cold_churn_because_hits_refresh_recency` added; byte-bound test
  resized to 128 x 256 KiB; oversized test uses 2048x2048 (16 MiB + header).

## Hunk for the icons owner: `crates/flamewm-integrations-linux/src/icons/decode.rs`

Cross-process duplicate decodes: every process (shell, launcher, notifications) rasterises the
same icon files independently; the result cache is per process. Plasma's `KImageCache` is a
`KSharedDataCache` (mmap'd, shared across processes, sized by config). Suggested port: reuse the
`decode_cache.rs` on-disk layout (`FWRGBA01` magic, LE w/h, straight RGBA8) keyed by source path,
size, and mtime for `decode_svg` / PNG icon output, under `$XDG_CACHE_HOME/flamewm/icons`, with the
same bounded eviction. Icons at 48 px are 9 KiB, so a bounded disk tier costs little.

## Hunk for the image-core owner notes

`svg.rs` `TREE_CACHE_CAP = 8` compares full byte slices on every lookup. A content hash
(for example, length plus FNV of the bytes) would make lookups O(1) in bytes. Not done: low cost
in practice.
