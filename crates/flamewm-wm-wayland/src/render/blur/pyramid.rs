//! Dual-Kawase level sizing, pool keys, reuse decision and memory budget. Pure logic: the GL
//! textures themselves are owned by the slice that adds `GlesTexture` ping-pong.

use super::params::MAX_PASSES;

/// Smallest level dimension. Levels never shrink below this, so tiny outputs keep a usable
/// working buffer. A base dimension already below this is kept as-is (never inflated).
pub const MIN_LEVEL_DIM: u32 = 8;

/// Bytes per texel for the working format (8-bit RGBA).
pub const BYTES_PER_TEXEL: u64 = 4;

/// Each level needs a ping-pong pair of textures.
pub const PING_PONG_FACTOR: u64 = 2;

/// Default budget for all blur working levels of one output (64 MiB).
pub const DEFAULT_BUDGET_BYTES: u64 = 64 * 1024 * 1024;

/// Size of pyramid level `level` for a base size: `base >> level`, clamped to
/// `[min(MIN_LEVEL_DIM, base), base]`. Level 0 is the base size itself.
pub fn level_size(base: (u32, u32), level: u32) -> (u32, u32) {
    let w = base.0.max(1);
    let h = base.1.max(1);
    let shift = level.min(31);
    let lw = (w >> shift).max(MIN_LEVEL_DIM.min(w)).min(w);
    let lh = (h >> shift).max(MIN_LEVEL_DIM.min(h)).min(h);
    (lw, lh)
}

/// Working-level sizes for `passes` downsample steps. Element `i` is level `i + 1`, so the
/// blur starts at half resolution and never allocates a full-size working buffer.
/// `passes` is clamped to `MAX_PASSES`.
pub fn chain(base: (u32, u32), passes: usize) -> Vec<(u32, u32)> {
    let passes = passes.min(MAX_PASSES);
    (1..=(passes as u32))
        .map(|level| level_size(base, level))
        .collect()
}

/// Bytes of one level's texture (single buffer, no ping-pong).
pub fn level_bytes(size: (u32, u32)) -> u64 {
    u64::from(size.0) * u64::from(size.1) * BYTES_PER_TEXEL
}

/// Total bytes for the working pyramid of `passes` levels, including ping-pong pairs.
pub fn pyramid_bytes(base: (u32, u32), passes: usize) -> u64 {
    chain(base, passes)
        .into_iter()
        .map(level_bytes)
        .sum::<u64>()
        * PING_PONG_FACTOR
}

/// Largest pass count, not above `passes`, whose pyramid fits `budget_bytes`.
/// Returns 0 when even one pass does not fit. Pyramid size is non-decreasing in passes, so
/// the result is the maximal fitting count.
pub fn fit_passes(base: (u32, u32), passes: usize, budget_bytes: u64) -> usize {
    let mut fitted = passes.min(MAX_PASSES);
    while fitted > 0 && pyramid_bytes(base, fitted) > budget_bytes {
        fitted -= 1;
    }
    fitted
}

/// Identity of a reusable pyramid: which output, the physical base size, and the scale.
/// Scale is stored in thousandths so the key is `Eq + Hash`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PoolKey {
    pub output: u64,
    pub size: (u32, u32),
    pub scale_milli: u32,
}

impl PoolKey {
    /// Builds a key. A non-finite or non-positive scale falls back to 1.0.
    pub fn new(output: u64, size: (u32, u32), scale: f64) -> Self {
        let scale_milli = if scale.is_finite() && scale > 0.0 {
            (scale * 1000.0).round().min(f64::from(u32::MAX)) as u32
        } else {
            1000
        };
        Self {
            output,
            size,
            scale_milli,
        }
    }
}

/// What the pool must do to serve `wanted`, given the key of the pyramid it holds now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolAction {
    /// Nothing is held yet: allocate.
    Create,
    /// The held pyramid matches exactly: reuse it.
    Reuse,
    /// The held pyramid is for another output, size or scale: drop it and allocate.
    Reallocate,
}

/// Pure reuse decision.
pub fn pool_action(current: Option<PoolKey>, wanted: PoolKey) -> PoolAction {
    match current {
        None => PoolAction::Create,
        Some(key) if key == wanted => PoolAction::Reuse,
        Some(_) => PoolAction::Reallocate,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FHD: (u32, u32) = (1920, 1080);

    #[test]
    fn level_zero_is_base_and_levels_halve() {
        assert_eq!(level_size(FHD, 0), FHD);
        assert_eq!(level_size(FHD, 1), (960, 540));
        assert_eq!(level_size(FHD, 2), (480, 270));
        assert_eq!(level_size(FHD, 3), (240, 135));
        assert_eq!(level_size(FHD, 4), (120, 67));
    }

    #[test]
    fn levels_clamp_to_minimum_and_never_exceed_base() {
        assert_eq!(level_size((64, 64), 10), (MIN_LEVEL_DIM, MIN_LEVEL_DIM));
        assert_eq!(level_size((4, 4), 1), (4, 4));
        assert_eq!(level_size((4, 100), 1), (4, 50));
        assert_eq!(level_size((0, 0), 3), (1, 1));
        assert_eq!(level_size(FHD, 200), (MIN_LEVEL_DIM, MIN_LEVEL_DIM));
    }

    #[test]
    fn level_sizes_are_monotonic_non_increasing() {
        let mut prev = level_size(FHD, 0);
        for level in 1..=8 {
            let next = level_size(FHD, level);
            assert!(next.0 <= prev.0 && next.1 <= prev.1);
            prev = next;
        }
    }

    #[test]
    fn chain_has_one_entry_per_pass_capped_at_max() {
        assert_eq!(chain(FHD, 0), [] as [(u32, u32); 0]);
        assert_eq!(chain(FHD, 3), vec![(960, 540), (480, 270), (240, 135)]);
        assert_eq!(chain(FHD, 99).len(), MAX_PASSES);
    }

    #[test]
    fn pyramid_bytes_are_monotonic_and_match_formula() {
        assert_eq!(pyramid_bytes(FHD, 0), 0);
        let one = 960u64 * 540 * BYTES_PER_TEXEL * PING_PONG_FACTOR;
        assert_eq!(pyramid_bytes(FHD, 1), one);
        let mut prev = 0;
        for passes in 0..=MAX_PASSES {
            let bytes = pyramid_bytes(FHD, passes);
            assert!(bytes >= prev);
            prev = bytes;
        }
    }

    #[test]
    fn fit_passes_returns_maximal_fitting_count() {
        assert_eq!(fit_passes(FHD, MAX_PASSES, u64::MAX), MAX_PASSES);
        assert_eq!(fit_passes(FHD, MAX_PASSES, 0), 0);
        let budget = pyramid_bytes(FHD, 2);
        assert_eq!(fit_passes(FHD, MAX_PASSES, budget), 2);
        assert_eq!(fit_passes(FHD, MAX_PASSES, budget - 1), 1);
        for b in [0u64, 1 << 20, 8 << 20, DEFAULT_BUDGET_BYTES] {
            let p = fit_passes(FHD, MAX_PASSES, b);
            assert!(pyramid_bytes(FHD, p) <= b);
            if p < MAX_PASSES {
                assert!(pyramid_bytes(FHD, p + 1) > b);
            }
        }
    }

    #[test]
    fn pool_key_rounds_scale_and_falls_back_on_invalid() {
        let a = PoolKey::new(7, FHD, 1.25);
        assert_eq!(a.scale_milli, 1250);
        assert_eq!(PoolKey::new(7, FHD, 1.0).scale_milli, 1000);
        assert_eq!(PoolKey::new(7, FHD, f64::NAN).scale_milli, 1000);
        assert_eq!(PoolKey::new(7, FHD, -2.0).scale_milli, 1000);
        assert_eq!(PoolKey::new(7, FHD, 0.0).scale_milli, 1000);
        assert_eq!(a, PoolKey::new(7, FHD, 1.250_000_1));
    }

    #[test]
    fn pool_action_decisions() {
        let key = PoolKey::new(1, FHD, 1.0);
        assert_eq!(pool_action(None, key), PoolAction::Create);
        assert_eq!(pool_action(Some(key), key), PoolAction::Reuse);
        assert_eq!(
            pool_action(Some(PoolKey::new(2, FHD, 1.0)), key),
            PoolAction::Reallocate
        );
        assert_eq!(
            pool_action(Some(PoolKey::new(1, (800, 600), 1.0)), key),
            PoolAction::Reallocate
        );
        assert_eq!(
            pool_action(Some(PoolKey::new(1, FHD, 2.0)), key),
            PoolAction::Reallocate
        );
    }
}
