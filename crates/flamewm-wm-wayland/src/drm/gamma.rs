//! Hardware gamma LUT for the blue-light filter (V16-121 stages 2 and 3).
//!
//! On by default, as `KWin`'s night light is: an output takes the path when its CRTC has
//! `GAMMA_LUT`, and any failed commit drops that output back to the software veil. Set
//! `FLAMEWM_GAMMA_LUT=0` to keep the veil everywhere. The kernel reads the table as an array of
//! `struct drm_color_lut { __u16 red, green, blue, reserved; }`, eight bytes per entry, one
//! entry per `GAMMA_LUT_SIZE`. The commit side lives in `outputs.rs` next to the power writes.

/// Environment switch for the hardware `GAMMA_LUT` path. Only the exact value `0` turns it off.
pub(super) const GAMMA_LUT_ENV: &str = "FLAMEWM_GAMMA_LUT";

/// Bytes per `drm_color_lut` entry.
pub(super) const LUT_ENTRY_BYTES: usize = 8;

const _: () = assert!(std::mem::size_of::<ColorLut>() == LUT_ENTRY_BYTES);
// The blob is built from the in-memory struct, so the byte order must be little-endian.
const _: () = assert!(cfg!(target_endian = "little"));

/// Pure form of the switch: the path is on unless the value is exactly `0`.
pub(super) fn gamma_lut_enabled_from(value: Option<&str>) -> bool {
    value != Some("0")
}

/// Whether the hardware gamma path may be used at all. On unless `FLAMEWM_GAMMA_LUT=0`. The
/// environment is read once per process, so the answer cannot change between paints.
pub(super) fn gamma_lut_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        let value = std::env::var(GAMMA_LUT_ENV).ok();
        gamma_lut_enabled_from(value.as_deref())
    })
}

/// One `struct drm_color_lut` entry: four `u16` fields in declaration order, no padding.
// The fields reach the kernel as raw bytes through `create_property_blob`, never by name.
#[allow(dead_code)]
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ColorLut {
    pub(super) red: u16,
    pub(super) green: u16,
    pub(super) blue: u16,
    pub(super) reserved: u16,
}

/// Which blue-light path one output takes this paint (V16-121 stage 3). `Veil` is the software
/// overlay and the only path while the opt-in is off; `Lut` puts the curve in the CRTC table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BlueLightPath {
    Veil,
    Lut,
}

/// Pure path choice. `Lut` needs the switch on, a usable CRTC table, and no commit failure remembered
/// for this output. Every other combination keeps the software veil.
pub(super) const fn decide_blue_light_path(
    enabled: bool,
    has_props: bool,
    last_commit_failed: bool,
) -> BlueLightPath {
    if enabled && has_props && !last_commit_failed {
        BlueLightPath::Lut
    } else {
        BlueLightPath::Veil
    }
}

/// The intensity last written to one output's CRTC table and whether a write ever failed. The
/// default is `applied: None` (unknown): a table left by a crashed run or a previous session is
/// not trusted, so the first paint rewrites it, even at intensity 0 (identity).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct BlueLightLut {
    /// Intensity currently in the hardware table, or `None` when it is unknown.
    pub(super) applied: Option<u8>,
    /// Software brightness gain (percent) baked into that table; 100 is no gain.
    pub(super) gain: u8,
    /// Set by the first failed commit; the output then stays on the veil until it is rescanned.
    pub(super) failed: bool,
}

/// True when the table must be rewritten for `intensity` and `gain`: once per change, never per frame,
/// and never after a failure (that would be a retry storm). An unknown table is always rewritten.
pub(super) const fn lut_write_due(state: BlueLightLut, intensity: u8, gain: u8) -> bool {
    !state.failed
        && !matches!(state.applied, Some(applied) if applied == intensity && state.gain == gain)
}

/// Packs the three per-channel curves (index = input code) into LUT entries. `None` when the
/// curves are empty or differ in length, so a malformed table is never sent to the kernel.
pub(super) fn pack_lut(curves: &[Vec<u16>; 3]) -> Option<Vec<ColorLut>> {
    let len = curves[0].len();
    if len == 0 || curves[1].len() != len || curves[2].len() != len {
        return None;
    }
    Some(
        (0..len)
            .map(|i| ColorLut {
                red: curves[0][i],
                green: curves[1][i],
                blue: curves[2][i],
                reserved: 0,
            })
            .collect(),
    )
}

/// The `drm_color_lut` byte layout of the three curves: each field as little-endian `u16`,
/// `LUT_ENTRY_BYTES` per entry. `None` for the same shape errors as `pack_lut`.
#[cfg(test)]
pub(super) fn pack_lut_bytes(curves: &[Vec<u16>; 3]) -> Option<Vec<u8>> {
    let entries = pack_lut(curves)?;
    let mut bytes = Vec::with_capacity(entries.len() * LUT_ENTRY_BYTES);
    for entry in &entries {
        for field in [entry.red, entry.green, entry.blue, entry.reserved] {
            bytes.extend_from_slice(&field.to_le_bytes());
        }
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn curves(len: usize) -> [Vec<u16>; 3] {
        let ramp: Vec<u16> = (0..len).map(|i| i as u16).collect();
        [ramp.clone(), ramp.clone(), ramp]
    }

    #[test]
    fn entry_is_eight_bytes_with_no_padding() {
        assert_eq!(std::mem::size_of::<ColorLut>(), LUT_ENTRY_BYTES);
    }

    #[test]
    fn bytes_are_little_endian_rgb_then_reserved() {
        let lut = [vec![0x0102_u16], vec![0x0304], vec![0x0506]];
        let bytes = pack_lut_bytes(&lut).expect("well-formed curves pack");
        assert_eq!(bytes, vec![0x02, 0x01, 0x04, 0x03, 0x06, 0x05, 0x00, 0x00]);
    }

    #[test]
    fn byte_length_is_eight_per_entry() {
        for len in [2_usize, 256, 1024] {
            let bytes = pack_lut_bytes(&curves(len)).expect("packs");
            assert_eq!(bytes.len(), len * LUT_ENTRY_BYTES);
        }
    }

    #[test]
    fn typed_entries_match_the_channel_curves() {
        let lut = [vec![1_u16, 2], vec![3, 4], vec![5, 6]];
        let entries = pack_lut(&lut).expect("packs");
        assert_eq!(
            entries,
            vec![
                ColorLut {
                    red: 1,
                    green: 3,
                    blue: 5,
                    reserved: 0
                },
                ColorLut {
                    red: 2,
                    green: 4,
                    blue: 6,
                    reserved: 0
                },
            ]
        );
    }

    #[test]
    fn empty_or_mismatched_curves_are_rejected() {
        assert!(pack_lut(&[vec![], vec![], vec![]]).is_none());
        assert!(pack_lut(&[vec![0, 1], vec![0], vec![0, 1]]).is_none());
        assert!(pack_lut(&[vec![0], vec![0], vec![0, 1]]).is_none());
        assert!(pack_lut_bytes(&[vec![0, 1], vec![0, 1], vec![0]]).is_none());
    }

    #[test]
    fn full_scale_values_survive_packing() {
        let lut = [vec![65535_u16], vec![0], vec![32768]];
        let bytes = pack_lut_bytes(&lut).expect("packs");
        assert_eq!(bytes, vec![0xff, 0xff, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00]);
    }

    #[test]
    fn the_flag_name_is_fixed() {
        assert_eq!(GAMMA_LUT_ENV, "FLAMEWM_GAMMA_LUT");
    }

    #[test]
    fn switch_off_always_keeps_the_veil() {
        for has in [false, true] {
            for failed in [false, true] {
                assert_eq!(
                    decide_blue_light_path(false, has, failed),
                    BlueLightPath::Veil
                );
            }
        }
    }

    #[test]
    fn no_table_keeps_the_veil() {
        assert_eq!(
            decide_blue_light_path(true, false, false),
            BlueLightPath::Veil
        );
    }

    #[test]
    fn enabled_with_table_takes_the_lut() {
        assert_eq!(
            decide_blue_light_path(true, true, false),
            BlueLightPath::Lut
        );
    }

    #[test]
    fn a_remembered_failure_falls_back_to_the_veil() {
        assert_eq!(
            decide_blue_light_path(true, true, true),
            BlueLightPath::Veil
        );
    }

    #[test]
    fn table_is_written_only_on_intensity_change() {
        let fresh = BlueLightLut::default();
        assert_eq!(fresh.applied, None);
        assert!(
            lut_write_due(fresh, 0, 100),
            "unknown table at identity is still rewritten"
        );
        assert!(lut_write_due(fresh, 40, 100));
        let applied = BlueLightLut {
            applied: Some(40),
            gain: 100,
            failed: false,
        };
        assert!(
            !lut_write_due(applied, 40, 100),
            "same intensity is not rewritten"
        );
        assert!(
            lut_write_due(applied, 0, 100),
            "clearing back to identity is a write"
        );
    }

    #[test]
    fn brightness_gain_is_part_of_the_table_identity() {
        let at_full = BlueLightLut {
            applied: Some(0),
            gain: 100,
            failed: false,
        };
        assert!(!lut_write_due(at_full, 0, 100));
        assert!(
            lut_write_due(at_full, 0, 60),
            "a brightness change rewrites the table"
        );
        let dimmed = BlueLightLut {
            applied: Some(0),
            gain: 60,
            failed: false,
        };
        assert!(!lut_write_due(dimmed, 0, 60));
        assert!(
            lut_write_due(dimmed, 0, 100),
            "returning to full brightness clears the table"
        );
    }

    #[test]
    fn a_table_left_by_a_crashed_run_is_cleared_at_zero() {
        let stale = BlueLightLut::default();
        assert!(
            lut_write_due(stale, 0, 100),
            "intensity 0 must clear a leftover table"
        );
        let known_identity = BlueLightLut {
            applied: Some(0),
            gain: 100,
            failed: false,
        };
        assert!(!lut_write_due(known_identity, 0, 100));
    }

    #[test]
    fn a_failed_output_is_never_rewritten() {
        let failed = BlueLightLut {
            applied: Some(0),
            gain: 100,
            failed: true,
        };
        assert!(!lut_write_due(failed, 40, 100));
        assert!(!lut_write_due(failed, 0, 100));
        let failed_unknown = BlueLightLut {
            applied: None,
            gain: 100,
            failed: true,
        };
        assert!(!lut_write_due(failed_unknown, 0, 100));
    }

    #[test]
    fn gamma_lut_is_on_unless_switched_off() {
        assert!(
            gamma_lut_enabled_from(None),
            "the hardware path is the default"
        );
        assert!(gamma_lut_enabled_from(Some("1")));
        assert!(!gamma_lut_enabled_from(Some("0")));
        assert!(
            gamma_lut_enabled_from(Some("true")),
            "only the exact 0 switches it off"
        );
    }
}
