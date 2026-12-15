//! Pure EDID parser for the monitor vertical refresh range. No DRM or smithay types: the caller
//! reads the connector `EDID` blob and passes the raw bytes here. The result feeds
//! `drm::vrr::VrrInputs::edid_hz` as `(min_hz, max_hz)`.
//!
//! Sources: EDID 1.4 display range limits descriptor (tag 0xFD, Table 3.22; byte 4 bit 0 adds
//! 255 Hz to the minimum vertical rate, bit 1 to the maximum), and CTA-861 extension blocks
//! (tag 0x02), whose descriptor area runs from the DTD offset in byte 2 to byte 126.
//! DisplayID-only ranges are not decoded here; see docs/fusion/hunks/edid-backend-hooks.md.

pub(crate) const BLOCK_LEN: usize = 128;

const HEADER: [u8; 8] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];
const RANGE_TAG: u8 = 0xFD;
const CTA_TAG: u8 = 0x02;
const DESCRIPTOR_LEN: usize = 18;
/// Last byte that may hold descriptor data; byte 127 of every block is its checksum.
const DESCRIPTOR_END: usize = BLOCK_LEN - 1;
const BASE_DESCRIPTORS: [usize; 4] = [54, 72, 90, 108];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EdidError {
    /// No bytes at all.
    Empty,
    /// Not a whole number of 128-byte blocks, or shorter than the base block.
    Length(usize),
    /// The base block does not start with the `00 FF FF FF FF FF FF 00` header.
    Header,
    /// The base block bytes do not sum to zero modulo 256.
    BaseChecksum,
}

/// Returns the monitor vertical refresh range `(min_hz, max_hz)`.
///
/// The base block is required and must be valid. Extension blocks are scanned only when their
/// checksum holds, so a damaged extension never supplies a range. `Ok(None)` means a valid EDID
/// with no usable range descriptor; a descriptor whose minimum is zero or whose maximum is below
/// its minimum is ignored.
pub(crate) fn vertical_range_hz(edid: &[u8]) -> Result<Option<(u32, u32)>, EdidError> {
    if edid.is_empty() {
        return Err(EdidError::Empty);
    }
    if edid.len() < BLOCK_LEN || !edid.len().is_multiple_of(BLOCK_LEN) {
        return Err(EdidError::Length(edid.len()));
    }
    let base = &edid[..BLOCK_LEN];
    if base[..HEADER.len()] != HEADER {
        return Err(EdidError::Header);
    }
    if !sums_to_zero(base) {
        return Err(EdidError::BaseChecksum);
    }
    if let Some(range) = BASE_DESCRIPTORS
        .iter()
        .find_map(|&at| range_descriptor(&base[at..at + DESCRIPTOR_LEN]))
    {
        return Ok(Some(range));
    }
    for block in edid[BLOCK_LEN..].as_chunks::<{ BLOCK_LEN }>().0 {
        if block[0] != CTA_TAG || !sums_to_zero(block) {
            continue;
        }
        if let Some(range) = cta_range(block) {
            return Ok(Some(range));
        }
    }
    Ok(None)
}

fn sums_to_zero(block: &[u8]) -> bool {
    block.iter().fold(0u8, |acc, byte| acc.wrapping_add(*byte)) == 0
}

/// Decodes one 18-byte display range limits descriptor. Byte 3 is the tag, byte 4 the offset
/// flags, bytes 5 and 6 the vertical minimum and maximum in Hz.
fn range_descriptor(desc: &[u8]) -> Option<(u32, u32)> {
    if desc.len() != DESCRIPTOR_LEN || desc[0] != 0 || desc[1] != 0 || desc[2] != 0 {
        return None;
    }
    if desc[3] != RANGE_TAG {
        return None;
    }
    let flags = desc[4];
    let min = u32::from(desc[5]) + if (flags & 0x01) != 0 { 255 } else { 0 };
    let max = u32::from(desc[6]) + if (flags & 0x02) != 0 { 255 } else { 0 };
    (min > 0 && max >= min).then_some((min, max))
}

/// Scans the CTA-861 descriptor area. Byte 2 is the DTD offset; zero or below 4 means no
/// descriptors. Slots are 18 bytes and must end before the checksum byte.
fn cta_range(block: &[u8]) -> Option<(u32, u32)> {
    let dtd_offset = usize::from(block[2]);
    if dtd_offset < 4 {
        return None;
    }
    (dtd_offset..)
        .step_by(DESCRIPTOR_LEN)
        .take_while(|at| at + DESCRIPTOR_LEN <= DESCRIPTOR_END)
        .find_map(|at| range_descriptor(&block[at..at + DESCRIPTOR_LEN]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real range descriptor from `.vendor/gamescope/src/edid.cpp` (its 90 Hz base EDID):
    /// min 45 Hz, max 90 Hz, horizontal 118-119 kHz, pixel clock 140 MHz.
    const RANGE_45_90: [u8; 18] = [
        0x00, 0x00, 0x00, 0xFD, 0x00, 45, 90, 118, 119, 14, 0x00, 10, 0x20, 0x20, 0x20, 0x20, 0x20,
        0x20,
    ];
    /// Monitor name descriptor (tag 0xFC) from the same fixture.
    const NAME: [u8; 18] = [
        0x00, 0x00, 0x00, 0xFC, 0x00, b'G', b'a', b'm', b'e', b's', b'c', b'o', b'p', b'e', 0x0A,
        0x20, 0x20, 0x20,
    ];
    const ZERO: [u8; 18] = [0; 18];

    fn range_with(flags: u8, min: u8, max: u8) -> [u8; 18] {
        let mut d = RANGE_45_90;
        d[4] = flags;
        d[5] = min;
        d[6] = max;
        d
    }

    /// Sets byte 127 so the block sums to zero modulo 256.
    fn seal(block: &mut [u8; BLOCK_LEN]) {
        let sum = block[..BLOCK_LEN - 1]
            .iter()
            .fold(0u8, |acc, byte| acc.wrapping_add(*byte));
        block[BLOCK_LEN - 1] = 0u8.wrapping_sub(sum);
    }

    /// EDID 1.4 base block with the four given descriptors in the standard slots.
    fn base_block(descriptors: [[u8; 18]; 4]) -> [u8; BLOCK_LEN] {
        let mut block = [0u8; BLOCK_LEN];
        block[..HEADER.len()].copy_from_slice(&HEADER);
        block[18] = 1;
        block[19] = 4;
        for (slot, desc) in BASE_DESCRIPTORS.iter().zip(descriptors.iter()) {
            block[*slot..*slot + DESCRIPTOR_LEN].copy_from_slice(desc);
        }
        seal(&mut block);
        block
    }

    /// CTA-861 extension block (tag 0x02, revision 3) with an optional range descriptor at
    /// byte 22, the second slot after a DTD offset of 4. The caller seals it.
    fn cta_block(dtd_offset: u8, range: Option<[u8; 18]>) -> [u8; BLOCK_LEN] {
        let mut block = [0u8; BLOCK_LEN];
        block[0] = CTA_TAG;
        block[1] = 3;
        block[2] = dtd_offset;
        if let Some(desc) = range {
            block[22..40].copy_from_slice(&desc);
        }
        block
    }

    fn concat(base: [u8; BLOCK_LEN], ext: [u8; BLOCK_LEN]) -> Vec<u8> {
        let mut out = base.to_vec();
        out.extend_from_slice(&ext);
        out
    }

    #[test]
    fn base_block_range_in_third_slot() {
        let edid = base_block([ZERO, NAME, RANGE_45_90, ZERO]);
        assert_eq!(vertical_range_hz(&edid), Ok(Some((45, 90))));
    }

    #[test]
    fn range_in_last_slot_is_found() {
        let edid = base_block([ZERO, ZERO, ZERO, RANGE_45_90]);
        assert_eq!(vertical_range_hz(&edid), Ok(Some((45, 90))));
    }

    #[test]
    fn offset_flags_add_255_hz() {
        // Bit 0 adds 255 to the minimum, bit 1 to the maximum: 45+255 and 90+255.
        let edid = base_block([range_with(0x03, 45, 90), ZERO, ZERO, ZERO]);
        assert_eq!(vertical_range_hz(&edid), Ok(Some((300, 345))));
    }

    #[test]
    fn name_and_blank_descriptors_give_none() {
        let edid = base_block([ZERO, NAME, ZERO, ZERO]);
        assert_eq!(vertical_range_hz(&edid), Ok(None));
    }

    #[test]
    fn zero_minimum_is_ignored() {
        let edid = base_block([range_with(0, 0, 90), ZERO, ZERO, ZERO]);
        assert_eq!(vertical_range_hz(&edid), Ok(None));
    }

    #[test]
    fn maximum_below_minimum_is_ignored() {
        let edid = base_block([range_with(0, 90, 45), ZERO, ZERO, ZERO]);
        assert_eq!(vertical_range_hz(&edid), Ok(None));
    }

    #[test]
    fn bad_header_is_rejected() {
        let mut edid = base_block([ZERO, ZERO, RANGE_45_90, ZERO]);
        edid[0] = 0x01;
        seal(&mut edid);
        assert_eq!(vertical_range_hz(&edid), Err(EdidError::Header));
    }

    #[test]
    fn base_checksum_mismatch_is_rejected() {
        let mut edid = base_block([ZERO, ZERO, RANGE_45_90, ZERO]);
        edid[10] ^= 0x01;
        assert_eq!(vertical_range_hz(&edid), Err(EdidError::BaseChecksum));
    }

    #[test]
    fn lengths_that_are_not_whole_blocks_are_rejected() {
        assert_eq!(vertical_range_hz(&[]), Err(EdidError::Empty));
        assert_eq!(vertical_range_hz(&[0u8; 100]), Err(EdidError::Length(100)));
        assert_eq!(vertical_range_hz(&[0u8; 129]), Err(EdidError::Length(129)));
    }

    #[test]
    fn cta_extension_range_is_used_when_base_has_none() {
        let base = base_block([ZERO, NAME, ZERO, ZERO]);
        let mut ext = cta_block(4, Some(RANGE_45_90));
        seal(&mut ext);
        assert_eq!(vertical_range_hz(&concat(base, ext)), Ok(Some((45, 90))));
    }

    #[test]
    fn base_range_wins_over_extension() {
        let base = base_block([RANGE_45_90, ZERO, ZERO, ZERO]);
        let mut ext = cta_block(4, Some(range_with(0, 48, 75)));
        seal(&mut ext);
        assert_eq!(vertical_range_hz(&concat(base, ext)), Ok(Some((45, 90))));
    }

    #[test]
    fn extension_with_bad_checksum_is_ignored() {
        let base = base_block([ZERO, ZERO, ZERO, ZERO]);
        let ext = cta_block(4, Some(RANGE_45_90)); // not sealed: byte 127 is 0
        assert_eq!(vertical_range_hz(&concat(base, ext)), Ok(None));
    }

    #[test]
    fn extension_without_cta_tag_is_ignored() {
        let base = base_block([ZERO, ZERO, ZERO, ZERO]);
        let mut ext = cta_block(4, Some(RANGE_45_90));
        ext[0] = 0x70; // DisplayID extension, not decoded here
        seal(&mut ext);
        assert_eq!(vertical_range_hz(&concat(base, ext)), Ok(None));
    }

    #[test]
    fn zero_dtd_offset_means_no_descriptor_area() {
        let base = base_block([ZERO, ZERO, ZERO, ZERO]);
        let mut ext = cta_block(0, Some(RANGE_45_90));
        seal(&mut ext);
        assert_eq!(vertical_range_hz(&concat(base, ext)), Ok(None));
    }
}
