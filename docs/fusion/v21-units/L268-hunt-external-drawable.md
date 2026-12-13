V21-DONE
# L268-hunt-external-drawable

## Ownership
May edit crates/flamewm-render-x11/src/external_drawable.rs. Re-read before each edit; Edit only, never Write/delete an existing source file; never revert committed code. A called fn MUST exist: grep first.

## Mission
Defect hunt in crates/flamewm-render-x11/src/external_drawable.rs. Read the whole file first. Find THREE concrete defects (edge case, redundant per-frame work, stale state, unchecked index/arithmetic, missing error path), fix each with an Edit, cite file:line and failing input.

## Evidence

Route: AGENTS.md -> docs/fusion/V21-HANDOFF.md section 12 (static review/delivery) -> docs/ARCHITECTURE.md section 6 (Xlib/Xft FFI boundary) -> .opencode/HARNESS.md / .opencode/ROUTES.md.
Skills loaded: flamewm-source-first, flamewm-rust-systems.
Workspace identity: Cargo.toml version 0.2.48, edition 2024, rust-version 1.89 (scripts/version not executed: it shells python3, forbidden by this brief).
Source evidence: crates/flamewm-render-x11/src/external_drawable.rs (whole file), xrender.rs (set_drawable, ARGB32 source-picture cache and pixmap-invalidation drain), native/xresource.rs (create_pixmap ledger, image gauge), app/images.rs (upload paths, in-tree image cache), app/mod.rs (display_extent), external_decoration.rs (retarget/blit callers), flamewm-wm-x11/src/frame/chrome.rs (render order: retarget per frame).
Vendor corpus: none consulted. The defects are in-tree invariants, not upstream behavior, so there is no .vendor path/revision/license to record.

## Status

Landed, source-only: four defects fixed in crates/flamewm-render-x11/src/external_drawable.rs. NOT compiled, NOT tested, NOT cargo-formatted (the brief forbids cargo and git).

## Files changed

- crates/flamewm-render-x11/src/external_drawable.rs: keep the image LRU in sync with the cache, keep drawable-independent XRender images across retargets, paint oversized images transiently, cache core-path solid-color pixels.

## Defects fixed

1. Stale state - `image_lru_touch` trimmed the LRU by itself (old lines 106-109) while `enforce_image_limits` (old lines 430-440) evicts cache entries by popping that same queue. Failing input: 128 cached keys, then a 129th distinct blit. The touch pops the oldest key from the queue only, enforce frees the second-oldest, and the oldest entry can never be evicted again. After enough inserts the queue is empty while the cache is full, so every new entry is evicted immediately and pinned pixmaps live until target drop; if a pinned entry is large the byte cap stays exceeded. Fix: the queue now mirrors the cache exactly and eviction is owned only by `enforce_image_limits`.
2. Redundant per-frame work - `retarget` (old line 347) invalidated the whole image cache even when XRender was active, although XRender sources are always depth-32 ARGB32 pixmaps independent of the destination drawable. Failing input: renderer bound to frame A with a cached icon, retarget to frame B (different XID), blit the same icon - it re-uploads on every window switch (`flamewm-wm-x11/src/frame/chrome.rs` `render()` retargets per frame). Fix: invalidate only on the core path, whose pixmaps carry the drawable depth.
3. Missing error path / edge case - after insert, `enforce_image_limits` could evict the fresh entry itself; the re-resolve then returned Err (old lines 648-659). Failing input: a 2560x1440 RGBA blit (14.7 MB, over the 8 MiB cap) evicted the whole cache and then the entry, returning "entry exceeds byte cap; evicted" without painting. Fix: an entry larger than the whole cap is painted once from a transient pixmap and freed; it is never inserted.
4. Redundant per-frame work - core `fill_rounded_rect` (old line 487) called `alloc_pixel` -> `XAllocColor` on every fill. Failing input: repeated `fill_rect` with the same opaque color on a target without XRender - one server round trip per fill, and a colormap cell per call where the server does not share identical colors. Fix: per-target RGB -> pixel cache.

## Blockers

- None for the source edits. Verification is blocked by this brief: no cargo build/test/clippy, no tests, no runtime session, no git.

## Next worst problems found (not fixed)

- `external_symbolic_argb`: `off = sy * stride + sx * 4` is unchecked usize arithmetic when `stride * sh` already overflowed (`total = 0`). Failing input: `src_w = src_h = u32::MAX`, destination 2x2, empty src - debug-build overflow panic before the bounds check.
- `fill_rounded_rect` silently ignores `radius` on the core path: radius > 0 without XRender paints square corners instead of erroring.
- `free_all_images` / `enforce_image_limits` write the process-wide `render.x11.image_bytes` gauge with only this target's bytes, clobbering another cache owner such as X11App images.

## Future acceptance observations (not tests)

- XRender session: retarget A -> B -> A between frames; the icon/control pixmaps are reused across drawables (the allocator ledger and image gauge stay flat instead of re-growing).
- Image over 8 MiB: one visible paint, no cache entry, no eviction of the existing cache; the ledger returns to its previous total after the blit.
- Cache under 129+ distinct 1x1 images: entry count and bytes stay within both caps and the oldest keys keep being evicted (no pinned orphans).
- Core-X11 fill of the same color N times: one XAllocColor request and N XFillRectangle requests.
