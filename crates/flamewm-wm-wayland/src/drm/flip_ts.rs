//! Flip timestamp and sequence conversion, render path v2 (`docs/fusion/RENDER_PATH_V2.md`).
//!
//! Pure: turns a DRM flip completion into the `(seq: u32, ts_ns: u64)` pair that
//! `frame_clock::FrameClock::on_flip_u32` takes. No DRM handles, no clock reads.
//!
//! Rules:
//! * The legacy DRM vblank event carries `tv_sec`, `tv_usec` (both `u32`) and a 32-bit
//!   `sequence`. `tv_usec` must be below one second; a zero timestamp is treated as unset.
//! * `ts_ns = tv_sec * 1e9 + tv_usec * 1e3`. The product fits `u64` for every `u32` input.
//! * A timestamp on the realtime clock is rebased to monotonic with the offset the caller
//!   measured once (`realtime - monotonic`). A result that would be negative is rejected.
//! * The 32-bit sequence wraps. [`widen_sequence`] unwraps it against the last accepted value
//!   with the same rule `on_flip_u32` uses: a forward delta is an advance across the wrap, and a
//!   delta of zero or behind-the-anchor is stale.
//!
//! Registered in `drm/mod.rs`; the realtime arm of the flip feed uses [`realtime_to_monotonic`].
//! See `docs/fusion/hunks/flip-ts-hooks.md`.

/// Nanoseconds per second.
pub(crate) const NS_PER_SEC: u64 = 1_000_000_000;
/// Nanoseconds per microsecond.
pub(crate) const NS_PER_USEC: u64 = 1_000;
/// Microseconds per second. `tv_usec` must be strictly below this.
pub(crate) const USEC_PER_SEC: u32 = 1_000_000;

/// One flip completion in the clock's units.
#[cfg_attr(not(test), allow(dead_code))] // raw vblank stamp path: no call site yet
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FlipStamp {
    /// DRM vblank sequence, 32-bit as the kernel delivers it. Widen with [`widen_sequence`].
    pub seq: u32,
    /// Hardware timestamp in nanoseconds on the monotonic timebase.
    pub ts_ns: u64,
}

/// Builds a stamp from the legacy DRM vblank event fields. `None` when `tv_usec` is out of range
/// or the timestamp is zero (unset).
#[cfg_attr(not(test), allow(dead_code))] // raw vblank stamp path: no call site yet
pub(crate) fn stamp_from_vblank(tv_sec: u32, tv_usec: u32, seq: u32) -> Option<FlipStamp> {
    if tv_usec >= USEC_PER_SEC {
        return None;
    }
    let ts_ns = u64::from(tv_sec) * NS_PER_SEC + u64::from(tv_usec) * NS_PER_USEC;
    if ts_ns == 0 {
        return None;
    }
    Some(FlipStamp { seq, ts_ns })
}

/// Rebases a realtime-clock nanosecond timestamp to monotonic, using the offset
/// `realtime_minus_monotonic_ns` the caller measured. `None` when the result is negative.
pub(crate) fn realtime_to_monotonic(
    realtime_ns: u64,
    realtime_minus_monotonic_ns: i64,
) -> Option<u64> {
    let mono = i128::from(realtime_ns) - i128::from(realtime_minus_monotonic_ns);
    u64::try_from(mono).ok()
}

/// Unwraps a 32-bit DRM sequence against the last accepted (widened) sequence.
///
/// * No anchor: the value is returned as is, widened.
/// * Forward delta (wrapping `i32` delta > 0): advanced across the 2^32 wrap if needed.
/// * Delta of zero or behind the anchor: `None`, the flip is stale.
#[cfg_attr(not(test), allow(dead_code))] // mirrors on_flip_u32 for diagnostics: no call site yet
pub(crate) fn widen_sequence(anchor: Option<u64>, seq: u32) -> Option<u64> {
    let Some(prev) = anchor else {
        return Some(u64::from(seq));
    };
    let delta = seq.wrapping_sub(prev as u32) as i32;
    if delta <= 0 {
        return None;
    }
    Some(prev.wrapping_add(u64::from(delta as u32)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamp_converts_seconds_and_microseconds() {
        let stamp = stamp_from_vblank(3, 250_000, 42).expect("valid stamp");
        assert_eq!(stamp.seq, 42);
        assert_eq!(stamp.ts_ns, 3 * NS_PER_SEC + 250_000 * NS_PER_USEC);
        assert_eq!(stamp.ts_ns, 3_250_000_000);
    }

    #[test]
    fn stamp_rejects_usec_at_or_above_one_second() {
        assert_eq!(stamp_from_vblank(1, USEC_PER_SEC, 1), None);
        assert_eq!(stamp_from_vblank(1, u32::MAX, 1), None);
    }

    #[test]
    fn stamp_rejects_zero_timestamp() {
        assert_eq!(stamp_from_vblank(0, 0, 7), None);
    }

    #[test]
    fn stamp_accepts_zero_seconds_with_usec() {
        let stamp = stamp_from_vblank(0, 1, 7).expect("valid stamp");
        assert_eq!(stamp.ts_ns, 1_000);
    }

    #[test]
    fn stamp_max_values_do_not_overflow() {
        let stamp = stamp_from_vblank(u32::MAX, USEC_PER_SEC - 1, u32::MAX).expect("valid stamp");
        let expected = u64::from(u32::MAX) * NS_PER_SEC + u64::from(USEC_PER_SEC - 1) * NS_PER_USEC;
        assert_eq!(stamp.ts_ns, expected);
        assert_eq!(stamp.seq, u32::MAX);
    }

    #[test]
    fn stamp_is_monotonic_in_time() {
        let a = stamp_from_vblank(10, 999_999, 1).unwrap();
        let b = stamp_from_vblank(11, 0, 2).unwrap();
        assert!(b.ts_ns > a.ts_ns);
    }

    #[test]
    fn realtime_rebase_applies_positive_offset() {
        // Realtime is one hour ahead of monotonic.
        let offset = 3_600 * NS_PER_SEC as i64;
        assert_eq!(
            realtime_to_monotonic(3_600 * NS_PER_SEC + 5, offset),
            Some(5)
        );
    }

    #[test]
    fn realtime_rebase_applies_negative_offset() {
        assert_eq!(realtime_to_monotonic(100, -50), Some(150));
    }

    #[test]
    fn realtime_rebase_rejects_negative_result() {
        assert_eq!(realtime_to_monotonic(10, 20), None);
    }

    #[test]
    fn realtime_rebase_handles_extreme_offsets() {
        assert_eq!(realtime_to_monotonic(u64::MAX, i64::MIN), None);
        assert_eq!(
            realtime_to_monotonic(0, i64::MIN),
            Some(i64::MIN.unsigned_abs() as u64)
        );
        assert_eq!(
            realtime_to_monotonic(u64::MAX, i64::MAX),
            Some(u64::MAX - i64::MAX as u64)
        );
    }

    #[test]
    fn widen_without_anchor_is_identity() {
        assert_eq!(widen_sequence(None, 0), Some(0));
        assert_eq!(widen_sequence(None, u32::MAX), Some(u64::from(u32::MAX)));
    }

    #[test]
    fn widen_forward_step_within_range() {
        assert_eq!(widen_sequence(Some(100), 101), Some(101));
        assert_eq!(widen_sequence(Some(100), 150), Some(150));
    }

    #[test]
    fn widen_across_u32_wrap_advances() {
        assert_eq!(widen_sequence(Some(0xFFFF_FFFE), 1), Some(0x1_0000_0001));
    }

    #[test]
    fn widen_repeated_sequence_is_stale() {
        assert_eq!(widen_sequence(Some(100), 100), None);
    }

    #[test]
    fn widen_older_sequence_is_stale() {
        assert_eq!(widen_sequence(Some(100), 99), None);
        assert_eq!(widen_sequence(Some(0x1_0000_0001), 0xFFFF_FFFF), None);
    }

    #[test]
    fn widen_keeps_growing_over_many_wraps() {
        let mut anchor = None;
        let mut seq: u32 = 0xFFFF_0000;
        let mut last = 0u64;
        for _ in 0..0x2_0000u32 {
            let widened = widen_sequence(anchor, seq).expect("forward step");
            assert!(widened >= last);
            last = widened;
            anchor = Some(widened);
            seq = seq.wrapping_add(1);
        }
        // 0x2_0000 steps from 0xFFFF_0000 end at 0xFFFF_0000 + 0x1_FFFF, past the 2^32 wrap.
        assert_eq!(last, 0xFFFF_0000 + 0x1_FFFF);
    }
}
