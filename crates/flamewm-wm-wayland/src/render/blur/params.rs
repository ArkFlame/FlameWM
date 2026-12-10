//! Dual-Kawase pass schedule: maps a blur radius in physical pixels to a pass count and a
//! sampling offset. Pure math with no renderer types, so it is unit-tested without a GPU.
//!
//! Contract: radius 0 (or any non-finite or negative radius) means no blur and yields
//! `passes == 0`. Otherwise the pass count never decreases as the radius grows, the offset
//! never decreases, and both stay inside the bounds exported below.

/// Upper bound on downsample/upsample pairs. Each downsample halves the working resolution.
pub const MAX_PASSES: usize = 4;

/// Upper bound on the sampling offset, in texels of the current working level.
pub const MAX_OFFSET: f32 = 8.0;

/// Lower bound on the sampling offset when blur is active.
pub const MIN_OFFSET: f32 = 1.0;

/// Upper bound on how far past a window edge the blur may sample, in physical pixels.
pub const MAX_EDGE_EXTENSION_PX: u32 = 256;

/// Radius thresholds (px). A radius strictly above threshold `i` adds pass `i + 2`.
const TIER_THRESHOLDS_PX: [f32; MAX_PASSES - 1] = [6.0, 12.0, 24.0];

/// Radius per unit of offset. `offset = radius / RADIUS_PER_OFFSET`, clamped to the bounds.
const RADIUS_PER_OFFSET: f32 = 8.0;

/// Resolved schedule for one blur radius.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlurSchedule {
    passes: usize,
    offset: f32,
}

impl BlurSchedule {
    /// Number of downsample (and matching upsample) passes. Zero means no blur.
    pub fn passes(&self) -> usize {
        self.passes
    }

    /// Sampling offset shared by every active pass. Zero when `passes() == 0`.
    pub fn offset(&self) -> f32 {
        self.offset
    }

    /// Per-pass offset table. Entries past `passes()` are zero.
    pub fn offsets(&self) -> [f32; MAX_PASSES] {
        let mut table = [0.0; MAX_PASSES];
        for slot in table.iter_mut().take(self.passes) {
            *slot = self.offset;
        }
        table
    }
}

/// Clamps a radius to a usable value: non-finite and negative inputs become 0.
pub fn sanitize_radius(radius_px: f32) -> f32 {
    if radius_px.is_finite() && radius_px > 0.0 {
        radius_px
    } else {
        0.0
    }
}

/// Pass count for a radius. 0 for no blur, otherwise 1..=`MAX_PASSES`, non-decreasing.
pub fn pass_count(radius_px: f32) -> usize {
    let radius = sanitize_radius(radius_px);
    if radius == 0.0 {
        return 0;
    }
    let mut passes = 1;
    for threshold in TIER_THRESHOLDS_PX {
        if radius > threshold {
            passes += 1;
        }
    }
    passes
}

/// Sampling offset for a radius. 0 for no blur, otherwise within `MIN_OFFSET..=MAX_OFFSET`,
/// non-decreasing in the radius.
pub fn offset_for(radius_px: f32) -> f32 {
    let radius = sanitize_radius(radius_px);
    if radius == 0.0 {
        return 0.0;
    }
    (radius / RADIUS_PER_OFFSET).clamp(MIN_OFFSET, MAX_OFFSET)
}

/// Full schedule for a radius in physical pixels.
pub fn schedule(radius_px: f32) -> BlurSchedule {
    let passes = pass_count(radius_px);
    let offset = offset_for(radius_px);
    BlurSchedule { passes, offset }
}

/// Sampling reach past the window edge, in physical pixels: the radius rounded up, bounded by
/// `MAX_EDGE_EXTENSION_PX`. Zero when no blur is requested.
pub fn edge_extension_px(radius_px: f32) -> u32 {
    let radius = sanitize_radius(radius_px);
    (radius.ceil() as u32).min(MAX_EDGE_EXTENSION_PX)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SWEEP_STEP: f32 = 0.5;
    const SWEEP_MAX: f32 = 200.0;

    fn sweep() -> impl Iterator<Item = f32> {
        (0..=((SWEEP_MAX / SWEEP_STEP) as u32)).map(|i| i as f32 * SWEEP_STEP)
    }

    #[test]
    fn zero_and_invalid_radius_mean_no_blur() {
        for radius in [0.0, -1.0, -0.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let s = schedule(radius);
            assert_eq!(s.passes(), 0, "radius {radius}");
            assert_eq!(s.offset(), 0.0, "radius {radius}");
            assert_eq!(edge_extension_px(radius), 0, "radius {radius}");
        }
    }

    #[test]
    fn pass_count_is_monotonic_and_bounded() {
        let mut previous = 0;
        for radius in sweep() {
            let passes = pass_count(radius);
            assert!(passes >= previous, "pass count fell at radius {radius}");
            assert!(passes <= MAX_PASSES, "too many passes at radius {radius}");
            previous = passes;
        }
        assert_eq!(previous, MAX_PASSES);
    }

    #[test]
    fn offset_is_monotonic_and_bounded() {
        let mut previous = 0.0;
        for radius in sweep() {
            let offset = offset_for(radius);
            assert!(offset >= previous, "offset fell at radius {radius}");
            assert!(offset <= MAX_OFFSET, "offset too large at radius {radius}");
            if radius > 0.0 {
                assert!(offset >= MIN_OFFSET, "offset too small at radius {radius}");
            }
            previous = offset;
        }
    }

    #[test]
    fn tier_boundaries_are_exact() {
        assert_eq!(pass_count(0.5), 1);
        assert_eq!(pass_count(6.0), 1);
        assert_eq!(pass_count(6.5), 2);
        assert_eq!(pass_count(12.0), 2);
        assert_eq!(pass_count(12.5), 3);
        assert_eq!(pass_count(24.0), 3);
        assert_eq!(pass_count(24.5), 4);
        assert_eq!(pass_count(10_000.0), MAX_PASSES);
    }

    #[test]
    fn schedule_is_deterministic() {
        for radius in sweep() {
            assert_eq!(schedule(radius), schedule(radius));
        }
    }

    #[test]
    fn offset_table_fills_active_passes_only() {
        let s = schedule(20.0);
        assert_eq!(s.passes(), 3);
        let table = s.offsets();
        for (index, value) in table.iter().enumerate() {
            if index < s.passes() {
                assert_eq!(*value, s.offset());
            } else {
                assert_eq!(*value, 0.0);
            }
        }
        assert!(table.iter().all(|v| *v <= MAX_OFFSET));
    }

    #[test]
    fn edge_extension_rounds_up_and_is_bounded() {
        assert_eq!(edge_extension_px(0.2), 1);
        assert_eq!(edge_extension_px(16.0), 16);
        assert_eq!(edge_extension_px(16.1), 17);
        assert_eq!(edge_extension_px(1.0e9), MAX_EDGE_EXTENSION_PX);
    }
}
