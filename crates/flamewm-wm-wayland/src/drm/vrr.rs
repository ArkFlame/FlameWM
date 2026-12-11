//! VRR range and clock-mode policy, render path v2 (`docs/fusion/RENDER_PATH_V2.md`).
//!
//! Pure: the caller reads the DRM properties and parses the EDID monitor range, then passes the
//! raw values here. No DRM handles, no I/O, no clock reads. The output is the
//! [`frame_clock::Mode`] the per-output clock runs on.
//!
//! Rules:
//! * VRR is used only when the connector reports `vrr_capable` non-zero AND the CRTC
//!   `VRR_ENABLED` property is non-zero. Anything else runs `Mode::Fixed` on the mode refresh.
//! * The range comes from the EDID monitor range when it is sane: whole Hz in `1..=1000`,
//!   `min <= max`, and `max` reaching the current mode refresh within 1 Hz.
//! * Otherwise the range falls back to `[40 % of mode refresh, mode refresh]`, with the 1 Hz floor.
//! * All values are millihertz, the unit `frame_clock` uses (59.94 Hz = 59_940).
//!
//! Registered in `drm/mod.rs` and used by `sync_frame_clock` (see `docs/fusion/hunks/vrr-hooks.md`).

use super::frame_clock::Mode;

/// Millihertz per hertz.
const MHZ_PER_HZ: u32 = 1_000;
/// Refresh floor (1 Hz), same floor `frame_clock` applies.
const MIN_REFRESH_MHZ: u32 = 1_000;
/// Refresh used when the mode reports none (matches the fixed fallback in `mod.rs`).
const DEFAULT_REFRESH_MHZ: u32 = 60_000;
/// Lowest EDID range bound accepted, in Hz.
const MIN_EDID_HZ: u32 = 1;
/// Highest sane EDID range bound, in Hz. Anything above is a parse error.
const MAX_SANE_HZ: u32 = 1_000;
/// Fallback minimum as `num / den` of the mode refresh: 2/5 = 40 percent.
const FALLBACK_MIN_NUM: u64 = 2;
const FALLBACK_MIN_DEN: u64 = 5;

/// Where a resolved range came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RangeSource {
    /// Taken from a sane EDID monitor range.
    Edid,
    /// No usable EDID range: derived from the mode refresh.
    ModeFallback,
}

/// Resolved VRR bounds in millihertz. `min_mhz <= max_mhz` always holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VrrRange {
    pub min_mhz: u32,
    pub max_mhz: u32,
    pub source: RangeSource,
}

impl VrrRange {
    /// Resolves the range for a mode. `edid_hz` is the EDID monitor range as whole Hz
    /// `(min, max)`, or `None` when absent or unparsed. `mode_refresh_mhz == 0` means unknown.
    pub(crate) fn resolve(mode_refresh_mhz: u32, edid_hz: Option<(u32, u32)>) -> Self {
        let mode = effective_refresh_mhz(mode_refresh_mhz);
        if let Some((lo, hi)) = edid_hz {
            let sane = edid_sane(lo, hi);
            let max_mhz = hi.saturating_mul(MHZ_PER_HZ);
            // The range must reach the mode refresh, within 1 Hz, and must not start above it, or the
            // mode cannot run as VRR.
            if sane
                && max_mhz.saturating_add(MHZ_PER_HZ) >= mode
                && lo.saturating_mul(MHZ_PER_HZ) <= mode
            {
                return Self {
                    min_mhz: lo * MHZ_PER_HZ,
                    max_mhz,
                    source: RangeSource::Edid,
                };
            }
        }
        let min_raw = (u64::from(mode) * FALLBACK_MIN_NUM / FALLBACK_MIN_DEN) as u32;
        Self {
            min_mhz: min_raw.max(MIN_REFRESH_MHZ).min(mode),
            max_mhz: mode,
            source: RangeSource::ModeFallback,
        }
    }
}

/// Raw inputs the caller reads from DRM and EDID. Property values are the raw `u64` DRM
/// returns; `None` means the property does not exist on the object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VrrInputs {
    /// Connector property `vrr_capable`.
    pub connector_vrr_capable: Option<u64>,
    /// CRTC property `VRR_ENABLED`.
    pub crtc_vrr_enabled: Option<u64>,
    /// Current mode refresh in millihertz, 0 when unknown.
    pub mode_refresh_mhz: u32,
    /// EDID monitor range in whole Hz, `(min, max)`, when parsed.
    pub edid_hz: Option<(u32, u32)>,
}

/// A DRM boolean property: present and non-zero.
pub(crate) fn flag(raw: Option<u64>) -> bool {
    raw.is_some_and(|value| value != 0)
}

/// Whether VRR is active on this CRTC: connector capable and CRTC enabled.
pub(crate) fn vrr_active(inputs: &VrrInputs) -> bool {
    flag(inputs.connector_vrr_capable) && flag(inputs.crtc_vrr_enabled)
}

/// The clock mode for this output. VRR bounds when active, otherwise fixed on the mode refresh.
/// A sane EDID window that starts above the active refresh (a 120-144 Hz panel at 60 Hz) cannot
/// run this mode in VRR, so the clock stays fixed instead of getting a minimum above the mode.
pub(crate) fn clock_mode(inputs: &VrrInputs) -> Mode {
    let refresh_mhz = effective_refresh_mhz(inputs.mode_refresh_mhz);
    if vrr_active(inputs) && !edid_window_above(inputs.edid_hz, refresh_mhz) {
        let range = VrrRange::resolve(inputs.mode_refresh_mhz, inputs.edid_hz);
        Mode::Vrr {
            min_mhz: range.min_mhz,
            max_mhz: range.max_mhz,
        }
    } else {
        Mode::Fixed { refresh_mhz }
    }
}

/// Whether an EDID `(min, max)` Hz range passes the sanity rules: `min` in `1..=max`, `max` <= 1000.
fn edid_sane(lo: u32, hi: u32) -> bool {
    lo >= MIN_EDID_HZ && lo <= hi && hi <= MAX_SANE_HZ
}

/// True when a sane EDID window's minimum is above the mode refresh (mHz): VRR cannot run this mode.
fn edid_window_above(edid_hz: Option<(u32, u32)>, mode_mhz: u32) -> bool {
    match edid_hz {
        Some((lo, hi)) => edid_sane(lo, hi) && lo.saturating_mul(MHZ_PER_HZ) > mode_mhz,
        None => false,
    }
}

fn effective_refresh_mhz(mode_refresh_mhz: u32) -> u32 {
    if mode_refresh_mhz == 0 {
        DEFAULT_REFRESH_MHZ
    } else {
        mode_refresh_mhz.max(MIN_REFRESH_MHZ)
    }
}

/// Frames VRR stays on after the last eligible frame before it is dropped (V16-063 item 1).
pub(super) const VRR_EXIT_FRAMES: u32 = 8;
/// Environment override for the exit hold. Unset, empty or unparsable keeps the default.
pub(super) const VRR_EXIT_FRAMES_ENV: &str = "FLAMEWM_VRR_EXIT_FRAMES";
/// Largest accepted exit hold; larger values clamp to it.
pub(super) const VRR_EXIT_FRAMES_MAX: u32 = 64;

/// Parses the exit hold. Unset or non-numeric values give [`VRR_EXIT_FRAMES`]; numeric values clamp
/// into `0..=64`, where 0 restores the old behaviour of dropping VRR on the first ineligible frame.
pub(super) fn parse_vrr_exit_frames(value: Option<&str>) -> u32 {
    match value.and_then(|raw| raw.trim().parse::<i128>().ok()) {
        Some(frames) => frames.clamp(0, i128::from(VRR_EXIT_FRAMES_MAX)) as u32,
        None => VRR_EXIT_FRAMES,
    }
}

/// The effective exit hold, read from [`VRR_EXIT_FRAMES_ENV`] once per process.
pub(super) fn vrr_exit_frames() -> u32 {
    static FRAMES: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *FRAMES.get_or_init(|| {
        parse_vrr_exit_frames(std::env::var(VRR_EXIT_FRAMES_ENV).ok().as_deref())
    })
}

/// Holds VRR across short ineligible stretches. An eligible frame arms `hold` with `hold_frames`;
/// each ineligible frame keeps VRR on while `hold` is non-zero and counts it down. Returns whether
/// VRR is wanted on this frame. With `hold_frames == 0` the result is always `eligible`.
pub(super) fn vrr_with_exit_hold(eligible: bool, hold: &mut u32, hold_frames: u32) -> bool {
    if eligible {
        *hold = hold_frames;
        true
    } else if *hold > 0 {
        *hold -= 1;
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs(capable: Option<u64>, enabled: Option<u64>, edid: Option<(u32, u32)>) -> VrrInputs {
        VrrInputs {
            connector_vrr_capable: capable,
            crtc_vrr_enabled: enabled,
            mode_refresh_mhz: 144_000,
            edid_hz: edid,
        }
    }

    #[test]
    fn exit_hold_keeps_vrr_for_n_frames_after_last_eligible() {
        let mut hold = 0;
        assert!(vrr_with_exit_hold(true, &mut hold, 3));
        assert!(vrr_with_exit_hold(false, &mut hold, 3));
        assert!(vrr_with_exit_hold(false, &mut hold, 3));
        assert!(vrr_with_exit_hold(false, &mut hold, 3));
        assert!(!vrr_with_exit_hold(false, &mut hold, 3));
        assert!(!vrr_with_exit_hold(false, &mut hold, 3));
    }

    #[test]
    fn exit_hold_rearms_on_every_eligible_frame() {
        let mut hold = 0;
        assert!(vrr_with_exit_hold(true, &mut hold, 2));
        assert!(vrr_with_exit_hold(false, &mut hold, 2));
        assert!(vrr_with_exit_hold(true, &mut hold, 2));
        assert_eq!(hold, 2);
        assert!(vrr_with_exit_hold(false, &mut hold, 2));
        assert!(vrr_with_exit_hold(false, &mut hold, 2));
        assert!(!vrr_with_exit_hold(false, &mut hold, 2));
    }

    #[test]
    fn zero_exit_hold_drops_on_first_ineligible_frame() {
        let mut hold = 0;
        assert!(vrr_with_exit_hold(true, &mut hold, 0));
        assert!(!vrr_with_exit_hold(false, &mut hold, 0));
    }

    #[test]
    fn never_eligible_stays_off() {
        let mut hold = 0;
        assert!(!vrr_with_exit_hold(false, &mut hold, 8));
        assert_eq!(hold, 0);
    }

    #[test]
    fn exit_frames_parse_clamps_and_defaults() {
        assert_eq!(parse_vrr_exit_frames(None), VRR_EXIT_FRAMES);
        assert_eq!(parse_vrr_exit_frames(Some("")), VRR_EXIT_FRAMES);
        assert_eq!(parse_vrr_exit_frames(Some("junk")), VRR_EXIT_FRAMES);
        assert_eq!(parse_vrr_exit_frames(Some("0")), 0);
        assert_eq!(parse_vrr_exit_frames(Some(" 12 ")), 12);
        assert_eq!(parse_vrr_exit_frames(Some("-5")), 0);
        assert_eq!(parse_vrr_exit_frames(Some("999")), VRR_EXIT_FRAMES_MAX);
    }

    #[test]
    fn flag_is_present_and_nonzero() {
        assert!(!flag(None));
        assert!(!flag(Some(0)));
        assert!(flag(Some(1)));
        assert!(flag(Some(2)));
    }

    #[test]
    fn missing_capable_property_runs_fixed() {
        let mode = clock_mode(&inputs(None, Some(1), Some((48, 144))));
        assert_eq!(
            mode,
            Mode::Fixed {
                refresh_mhz: 144_000
            }
        );
    }

    #[test]
    fn capable_but_disabled_crtc_runs_fixed() {
        let mode = clock_mode(&inputs(Some(1), Some(0), Some((48, 144))));
        assert_eq!(
            mode,
            Mode::Fixed {
                refresh_mhz: 144_000
            }
        );
    }

    #[test]
    fn capable_and_enabled_uses_edid_range() {
        let mode = clock_mode(&inputs(Some(1), Some(1), Some((48, 144))));
        assert_eq!(
            mode,
            Mode::Vrr {
                min_mhz: 48_000,
                max_mhz: 144_000
            }
        );
    }

    #[test]
    fn edid_range_resolves_with_edid_source() {
        let range = VrrRange::resolve(144_000, Some((48, 144)));
        assert_eq!(range.source, RangeSource::Edid);
        assert_eq!((range.min_mhz, range.max_mhz), (48_000, 144_000));
    }

    #[test]
    fn edid_max_one_hz_short_is_accepted() {
        // 143 Hz + 1 Hz tolerance reaches the 144 Hz mode.
        let range = VrrRange::resolve(144_000, Some((48, 143)));
        assert_eq!(range.source, RangeSource::Edid);
        assert_eq!(range.max_mhz, 143_000);
    }

    #[test]
    fn edid_max_below_mode_falls_back() {
        // 142 Hz + 1 Hz is still short of 144 Hz.
        let range = VrrRange::resolve(144_000, Some((48, 142)));
        assert_eq!(range.source, RangeSource::ModeFallback);
        assert_eq!(range.max_mhz, 144_000);
    }

    #[test]
    fn missing_edid_falls_back_to_forty_percent() {
        let range = VrrRange::resolve(144_000, None);
        assert_eq!(range.source, RangeSource::ModeFallback);
        assert_eq!((range.min_mhz, range.max_mhz), (57_600, 144_000));
    }

    #[test]
    fn zero_lower_bound_is_rejected() {
        assert_eq!(
            VrrRange::resolve(144_000, Some((0, 144))).source,
            RangeSource::ModeFallback
        );
    }

    #[test]
    fn inverted_range_is_rejected() {
        assert_eq!(
            VrrRange::resolve(144_000, Some((144, 48))).source,
            RangeSource::ModeFallback
        );
    }

    #[test]
    fn absurd_upper_bound_is_rejected() {
        assert_eq!(
            VrrRange::resolve(144_000, Some((48, 1_001))).source,
            RangeSource::ModeFallback
        );
    }

    #[test]
    fn fallback_minimum_respects_one_hz_floor() {
        // 2 Hz mode: 40 percent is 800 mHz, raised to the 1 Hz floor and capped at the mode.
        let range = VrrRange::resolve(2_000, None);
        assert_eq!((range.min_mhz, range.max_mhz), (1_000, 2_000));
    }

    #[test]
    fn unknown_mode_refresh_defaults_to_sixty() {
        let mode = clock_mode(&VrrInputs {
            connector_vrr_capable: None,
            crtc_vrr_enabled: None,
            mode_refresh_mhz: 0,
            edid_hz: None,
        });
        assert_eq!(
            mode,
            Mode::Fixed {
                refresh_mhz: 60_000
            }
        );
    }

    #[test]
    fn edid_window_above_active_mode_is_rejected_by_resolve() {
        let range = VrrRange::resolve(60_000, Some((120, 144)));
        assert_eq!(range.source, RangeSource::ModeFallback);
        assert!(range.min_mhz <= 60_000 && range.max_mhz == 60_000);
    }

    #[test]
    fn edid_window_above_active_mode_runs_fixed() {
        let mode = clock_mode(&VrrInputs {
            connector_vrr_capable: Some(1),
            crtc_vrr_enabled: Some(1),
            mode_refresh_mhz: 60_000,
            edid_hz: Some((120, 144)),
        });
        assert_eq!(
            mode,
            Mode::Fixed {
                refresh_mhz: 60_000
            }
        );
    }

    #[test]
    fn edid_window_predicate_covers_only_windows_starting_above_mode() {
        assert!(edid_window_above(Some((120, 144)), 60_000));
        assert!(!edid_window_above(Some((48, 144)), 60_000));
        assert!(!edid_window_above(Some((120, 144)), 120_000));
        assert!(!edid_window_above(None, 60_000));
        // Insane window (upper bound above 1000 Hz) never counts as a range above the mode.
        assert!(!edid_window_above(Some((120, 1_001)), 60_000));
    }

    #[test]
    fn range_invariant_min_never_exceeds_max() {
        for mode in [1_000u32, 2_000, 59_940, 144_000, 360_000] {
            for edid in [None, Some((1, 1)), Some((200, 240)), Some((30, 1_000))] {
                let range = VrrRange::resolve(mode, edid);
                assert!(range.min_mhz <= range.max_mhz, "{mode} {edid:?} {range:?}");
                assert!(
                    range.min_mhz >= MIN_REFRESH_MHZ,
                    "{mode} {edid:?} {range:?}"
                );
            }
        }
    }
}
