//! Hardware gamma LUT packing for the blue-light veil (V16-121 stage 2).
//!
//! Inert by design: nothing calls these yet, and the whole path stays off unless
//! `FLAMEWM_GAMMA_LUT=1` is set. The kernel reads the CRTC `GAMMA_LUT` blob as an array of
//! `struct drm_color_lut { __u16 red, green, blue, reserved; }`, eight bytes per entry, one
//! entry per `GAMMA_LUT_SIZE`. The commit side lives in `outputs.rs` next to the power writes.

#![cfg_attr(not(test), allow(dead_code))] // stage 2: the writer that calls these is stage 3

/// Environment switch for the hardware GAMMA_LUT path. Unset or any value but `1` means off.
pub(super) const GAMMA_LUT_ENV: &str = "FLAMEWM_GAMMA_LUT";

/// Bytes per `drm_color_lut` entry.
pub(super) const LUT_ENTRY_BYTES: usize = 8;

const _: () = assert!(std::mem::size_of::<ColorLut>() == LUT_ENTRY_BYTES);
// The blob is built from the in-memory struct, so the byte order must be little-endian.
const _: () = assert!(cfg!(target_endian = "little"));

/// Whether the hardware gamma path may be used at all. Off unless `FLAMEWM_GAMMA_LUT=1`.
pub(super) fn gamma_lut_enabled() -> bool {
    std::env::var(GAMMA_LUT_ENV).is_ok_and(|value| value == "1")
}

/// One `struct drm_color_lut` entry: four `u16` fields in declaration order, no padding.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ColorLut {
    pub(super) red: u16,
    pub(super) green: u16,
    pub(super) blue: u16,
    pub(super) reserved: u16,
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
                ColorLut { red: 1, green: 3, blue: 5, reserved: 0 },
                ColorLut { red: 2, green: 4, blue: 6, reserved: 0 },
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
}
