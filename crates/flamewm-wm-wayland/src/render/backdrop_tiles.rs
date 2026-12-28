//! Per-tile blur cache for the desktop backdrop.
//!
//! The desktop capture is split into square tiles of stored texels. A tile's blurred pixels depend
//! only on the stored texels within blur reach of it, and those texels depend only on the surfaces
//! whose physical rects reach that area: their identity, rect, commit and order. Each tile is keyed by
//! exactly those inputs, so a tile whose neighbourhood is unchanged is copied from the cache and never
//! blurred again. Bare-wallpaper tiles are the per-output wallpaper plate: they share one key on every
//! workspace, and every window that does not reach them reuses them.
//!
//! The cache lives on the render thread. Its keys hold Wayland object ids, which never leave that
//! thread; the blur worker only receives the rectangles of the tiles that missed.

use super::backdrop::{DESKTOP_SCALE, StampRect};
use smithay::backend::renderer::utils::CommitCounter;
use smithay::reexports::wayland_server::backend::ObjectId;

/// Stored texels per tile side: 256 physical pixels at the capture's 1/4 storage. A 1080p capture is
/// 8 x 5 tiles, and a titlebar touches only a few of them.
pub(super) const TILE_TEXELS: usize = 64;

/// Bytes of blurred pixels the cache keeps. Least recently used tiles are evicted beyond it.
pub(super) const TILE_CACHE_BUDGET_BYTES: usize = 16 * 1024 * 1024;

/// A tile of the stored capture, in stored texels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TileRect {
    pub(super) x: usize,
    pub(super) y: usize,
    pub(super) w: usize,
    pub(super) h: usize,
}

/// One surface of the desktop scene as a tile key sees it: its identity, rect and commit.
#[derive(Clone, PartialEq)]
pub(super) struct TileEntry {
    pub(super) surface: ObjectId,
    pub(super) rect: StampRect,
    pub(super) commit: CommitCounter,
}

/// Everything that decides the blurred pixels of one tile. Two equal keys blur to identical pixels.
#[derive(Clone, PartialEq)]
pub(super) struct TileKey {
    tile: TileRect,
    /// Stored image size: the blur clamps to its edges, so an edge tile differs from an interior one.
    stored: (usize, usize),
    /// Physical origin of the capture: the same tile of a moved capture shows other pixels.
    origin: (i32, i32),
    /// Blur radius in stored texels, as bits so the key compares exactly.
    radius_bits: u32,
    /// The surfaces that reach the tile, front to back, with their own rects and commits.
    entries: Vec<TileEntry>,
}

/// One tile of a capture: its cache key, and its blurred pixels when the cache already held them.
pub(super) struct TilePlan {
    pub(super) rect: TileRect,
    pub(super) key: TileKey,
    /// Straight RGBA of the tile, `w * h * 4` bytes, when the cache hit.
    pub(super) pixels: Option<Vec<u8>>,
}

/// Tiles covering the stored image of `stored` texels, row by row. Edge tiles are the remainder.
pub(super) fn tile_grid((sw, sh): (usize, usize)) -> Vec<TileRect> {
    let mut tiles = Vec::new();
    for y in (0..sh).step_by(TILE_TEXELS) {
        for x in (0..sw).step_by(TILE_TEXELS) {
            tiles.push(TileRect {
                x,
                y,
                w: TILE_TEXELS.min(sw - x),
                h: TILE_TEXELS.min(sh - y),
            });
        }
    }
    tiles
}

/// Whether two physical rects share area. An empty rect shares none, so it never reaches a tile.
fn overlaps(a: StampRect, b: StampRect) -> bool {
    a.2 > 0
        && a.3 > 0
        && b.2 > 0
        && b.3 > 0
        && a.0 < b.0 + b.2
        && b.0 < a.0 + a.2
        && a.1 < b.1 + b.3
        && b.1 < a.1 + a.3
}

/// The key of `tile`. `origin` is the capture's layout-space physical origin, so stored texel `x`
/// covers physical pixels `origin.0 + DESKTOP_SCALE * x` onwards. `margin_px` is the blur reach in
/// physical pixels: a surface further away than that cannot change the tile's pixels.
pub(super) fn tile_key(
    tile: TileRect,
    stored: (usize, usize),
    radius_bits: u32,
    origin: (i32, i32),
    margin_px: i32,
    entries: &[TileEntry],
) -> TileKey {
    let texel = DESKTOP_SCALE as i32;
    let region = (
        origin.0 + tile.x as i32 * texel - margin_px,
        origin.1 + tile.y as i32 * texel - margin_px,
        tile.w as i32 * texel + 2 * margin_px,
        tile.h as i32 * texel + 2 * margin_px,
    );
    TileKey {
        tile,
        stored,
        radius_bits,
        origin,
        entries: entries
            .iter()
            .filter(|entry| overlaps(entry.rect, region))
            .cloned()
            .collect(),
    }
}

/// Bounded LRU store of blurred tiles, keyed by exact [`TileKey`] equality.
pub(super) struct TileCache {
    slots: Vec<TileSlot>,
    bytes: usize,
    /// Advances on every lookup and store, so `used` orders the slots by recency.
    clock: u64,
    budget: usize,
}

struct TileSlot {
    key: TileKey,
    pixels: Vec<u8>,
    used: u64,
}

impl TileCache {
    pub(super) fn new(budget: usize) -> Self {
        Self {
            slots: Vec::new(),
            bytes: 0,
            clock: 0,
            budget,
        }
    }

    /// The pixels stored under `key`, refreshing its recency. A copy: the slot stays cached.
    pub(super) fn get(&mut self, key: &TileKey) -> Option<Vec<u8>> {
        self.clock += 1;
        let clock = self.clock;
        let slot = self.slots.iter_mut().find(|slot| slot.key == *key)?;
        slot.used = clock;
        Some(slot.pixels.clone())
    }

    /// Stores `pixels` under `key`, then evicts the least recently used slots while over budget. The
    /// slot just stored is the most recent, so it survives unless it alone exceeds the budget.
    pub(super) fn insert(&mut self, key: TileKey, pixels: Vec<u8>) {
        self.clock += 1;
        if let Some(slot) = self.slots.iter_mut().find(|slot| slot.key == key) {
            slot.used = self.clock;
            return;
        }
        self.bytes += pixels.len();
        self.slots.push(TileSlot {
            key,
            pixels,
            used: self.clock,
        });
        while self.bytes > self.budget && self.slots.len() > 1 {
            let oldest = self
                .slots
                .iter()
                .enumerate()
                .min_by_key(|(_, slot)| slot.used)
                .map(|(index, _)| index);
            let Some(oldest) = oldest else { break };
            let removed = self.slots.swap_remove(oldest);
            self.bytes -= removed.pixels.len();
        }
    }

    /// Bytes of blurred pixels currently held.
    #[cfg(test)]
    fn bytes(&self) -> usize {
        self.bytes
    }
}

thread_local! {
    /// The render thread's tile cache. Read and written only on the render thread.
    static TILE_CACHE: std::cell::RefCell<TileCache> =
        std::cell::RefCell::new(TileCache::new(TILE_CACHE_BUDGET_BYTES));
}

/// Plans every tile of a capture of `stored` texels: each tile's key, and its cached pixels when the
/// cache holds them. Tiles without pixels are the ones to blur.
pub(super) fn plan_tiles(
    stored: (usize, usize),
    origin: (i32, i32),
    margin_px: i32,
    radius_bits: u32,
    entries: &[TileEntry],
) -> Vec<TilePlan> {
    TILE_CACHE.with_borrow_mut(|cache| {
        tile_grid(stored)
            .into_iter()
            .map(|rect| {
                let key = tile_key(rect, stored, radius_bits, origin, margin_px, entries);
                let pixels = cache.get(&key);
                TilePlan { rect, key, pixels }
            })
            .collect::<Vec<_>>()
    })
}

/// The rects of the tiles that must be blurred, in plan order.
pub(super) fn miss_tiles(plans: &[TilePlan]) -> Vec<TileRect> {
    plans
        .iter()
        .filter(|plan| plan.pixels.is_none())
        .map(|plan| plan.rect)
        .collect()
}

/// Writes one tile's `w * h * 4` straight RGBA bytes into the `stored_width`-texel image `out`.
fn copy_tile(
    out: &mut [u8],
    stored_width: usize,
    rect: TileRect,
    tile: &[u8],
) -> Result<(), &'static str> {
    let row = rect.w * 4;
    if tile.len() != rect.h * row {
        return Err("a backdrop tile has the wrong size");
    }
    if row == 0 {
        return Ok(());
    }
    for (y, source) in tile.chunks_exact(row).enumerate() {
        let start = ((rect.y + y) * stored_width + rect.x) * 4;
        out[start..start + row].copy_from_slice(source);
    }
    Ok(())
}

/// Assembles the stored image of `stored` texels from `plans`. Cached tiles are copied as they were.
/// The tiles that missed take their pixels from `blurred`, which holds them in plan order, and each
/// one is then cached. Errors when `blurred` does not hold exactly the missing tiles.
pub(super) fn compose_tiles(
    stored: (usize, usize),
    plans: Vec<TilePlan>,
    blurred: &[u8],
) -> Result<Vec<u8>, &'static str> {
    let (sw, sh) = stored;
    let mut out = vec![0u8; sw * sh * 4];
    let mut cursor = 0;
    for TilePlan { rect, key, pixels } in plans {
        match pixels {
            Some(pixels) => copy_tile(&mut out, sw, rect, &pixels)?,
            None => {
                let end = cursor + rect.w * rect.h * 4;
                let tile = blurred
                    .get(cursor..end)
                    .ok_or("the blur returned too few backdrop tiles")?;
                cursor = end;
                copy_tile(&mut out, sw, rect, tile)?;
                let owned = tile.to_vec();
                TILE_CACHE.with_borrow_mut(|cache| cache.insert(key, owned));
            }
        }
    }
    if cursor != blurred.len() {
        return Err("the blur returned too many backdrop tiles");
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tile(x: usize, y: usize) -> TileRect {
        TileRect {
            x,
            y,
            w: TILE_TEXELS,
            h: TILE_TEXELS,
        }
    }

    fn entry(rect: StampRect, commit: usize) -> TileEntry {
        let mut counter = CommitCounter::default();
        for _ in 0..commit {
            counter.increment();
        }
        TileEntry {
            surface: ObjectId::null(),
            rect,
            commit: counter,
        }
    }

    #[test]
    fn grid_partitions_the_stored_image_exactly() {
        let (sw, sh) = (150, 70);
        let tiles = tile_grid((sw, sh));
        assert_eq!(tiles.len(), 3 * 2);
        let area: usize = tiles.iter().map(|t| t.w * t.h).sum();
        assert_eq!(area, sw * sh);
        for t in &tiles {
            assert!(t.x + t.w <= sw && t.y + t.h <= sh, "{t:?} leaves the image");
        }
        assert_eq!(
            tiles.last().copied(),
            Some(TileRect {
                x: 128,
                y: 64,
                w: 22,
                h: 6
            })
        );
    }

    #[test]
    fn a_surface_beyond_the_blur_reach_leaves_the_key_alone() {
        let stored = (400, 400);
        let margin = 36;
        // The tile covers physical x 0..256; its reach ends at x 292.
        let near = entry((290, 0, 10, 10), 1);
        let far = entry((400, 0, 10, 10), 1);
        let bare = tile_key(tile(0, 0), stored, 7, (0, 0), margin, &[]);
        assert!(
            bare != tile_key(tile(0, 0), stored, 7, (2, 0), margin, &[]),
            "origin"
        );
        let with_far = tile_key(tile(0, 0), stored, 7, (0, 0), margin, &[far]);
        let with_near = tile_key(tile(0, 0), stored, 7, (0, 0), margin, &[near]);
        assert!(
            bare == with_far,
            "a surface beyond the reach must not change the key"
        );
        assert!(
            bare != with_near,
            "a surface inside the reach must change the key"
        );
    }

    #[test]
    fn the_key_follows_commit_rect_and_radius() {
        let stored = (400, 400);
        let base = tile_key(
            tile(0, 0),
            stored,
            7,
            (0, 0),
            36,
            &[entry((10, 10, 50, 50), 1)],
        );
        let committed = tile_key(
            tile(0, 0),
            stored,
            7,
            (0, 0),
            36,
            &[entry((10, 10, 50, 50), 2)],
        );
        let moved = tile_key(
            tile(0, 0),
            stored,
            7,
            (0, 0),
            36,
            &[entry((12, 10, 50, 50), 1)],
        );
        let radius = tile_key(
            tile(0, 0),
            stored,
            8,
            (0, 0),
            36,
            &[entry((10, 10, 50, 50), 1)],
        );
        assert!(base != committed && base != moved && base != radius);
    }

    #[test]
    fn an_empty_rect_never_reaches_a_tile() {
        let stored = (400, 400);
        let empty = tile_key(
            tile(0, 0),
            stored,
            7,
            (0, 0),
            36,
            &[entry((10, 10, 0, 50), 1)],
        );
        let bare = tile_key(tile(0, 0), stored, 7, (0, 0), 36, &[]);
        assert!(empty == bare);
    }

    #[test]
    fn the_cache_evicts_the_least_recently_used_tile_beyond_budget() {
        let mut cache = TileCache::new(32);
        let key = |x: usize| tile_key(tile(x, 0), (400, 400), 7, (0, 0), 36, &[]);
        cache.insert(key(0), vec![0; 16]);
        cache.insert(key(64), vec![1; 16]);
        assert!(cache.get(&key(0)).is_some(), "refresh tile 0");
        cache.insert(key(128), vec![2; 16]);
        assert_eq!(cache.bytes(), 32);
        assert!(
            cache.get(&key(64)).is_none(),
            "tile 64 was least recently used"
        );
        assert!(cache.get(&key(0)).is_some());
        assert!(cache.get(&key(128)).is_some());
    }

    #[test]
    fn compose_places_cached_and_blurred_tiles_and_caches_the_new_ones() {
        // A 4 x 2 stored image split into two 2 x 2 tiles: the left one cached, the right one blurred.
        let stored = (4, 2);
        let left = TileRect {
            x: 0,
            y: 0,
            w: 2,
            h: 2,
        };
        let right = TileRect {
            x: 2,
            y: 0,
            w: 2,
            h: 2,
        };
        let key = |rect: TileRect| tile_key(rect, stored, 3, (0, 0), 36, &[]);
        let plans = vec![
            TilePlan {
                rect: left,
                key: key(left),
                pixels: Some(vec![1; 16]),
            },
            TilePlan {
                rect: right,
                key: key(right),
                pixels: None,
            },
        ];
        assert_eq!(miss_tiles(&plans), vec![right]);
        let out = compose_tiles(stored, plans, &[2; 16]).expect("two tiles compose");
        for row in 0..2 {
            let start = row * 4 * 4;
            assert_eq!(&out[start..start + 8], &[1; 8], "left half of row {row}");
            assert_eq!(
                &out[start + 8..start + 16],
                &[2; 8],
                "right half of row {row}"
            );
        }
        let cached = TILE_CACHE.with_borrow_mut(|cache| cache.get(&key(right)));
        assert_eq!(cached, Some(vec![2; 16]));
    }

    #[test]
    fn compose_rejects_a_blur_with_the_wrong_tile_count() {
        let stored = (2, 2);
        let rect = TileRect {
            x: 0,
            y: 0,
            w: 2,
            h: 2,
        };
        let plan = || {
            vec![TilePlan {
                rect,
                key: tile_key(rect, stored, 9, (0, 0), 36, &[]),
                pixels: None,
            }]
        };
        assert!(compose_tiles(stored, plan(), &[0; 8]).is_err());
        assert!(compose_tiles(stored, plan(), &[0; 20]).is_err());
        assert!(compose_tiles(stored, plan(), &[0; 16]).is_ok());
    }
}
