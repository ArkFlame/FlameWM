//! Frame producer seam shared by the compositor (exporter) and the portal consumer (screenshot).
//!
//! `flamewm-wm-wayland` implements [`DmabufFrameSource`] and `flamewm-screenshot` consumes it
//! through `feed_dmabuf`. Both sides depend on this crate, so neither needs the other.

use std::os::fd::OwnedFd;

pub mod book;

pub use book::{DamageRect, LeaseError, LeaseToken, PublishError, SlotBook};

/// A buffer layout a sink can accept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameFormat {
    /// Tightly packed RGBA8 in host memory (`Image::rgba`, stride `width * 4`).
    ShmRgba8,
    /// A dmabuf with the given DRM format modifier.
    DmaBuf { modifier: u64 },
}

/// A compositor-side producer that exports dmabufs (zero-copy). The compositor owns the
/// implementation (`flamewm-wm-wayland` screencopy, see `docs/VENDOR_FUSION_PORTAL_HOOKS.md`).
pub trait DmabufFrameSource {
    /// Formats this producer can export, in preference order. Only `DmaBuf` entries matter here.
    fn export_formats(&self) -> Vec<FrameFormat>;
    /// Exports the next frame. The frame owns its fd until it is handed back through `release`.
    fn next_dmabuf(&mut self) -> Result<DmabufFrame, String>;
    /// Returns a buffer to the producer once the sink is done with it (accepted or refused).
    fn release(&mut self, frame: DmabufFrame);
}

/// One exported dmabuf. `fd` owns the buffer; `modifier` is the DRM format modifier it was
/// allocated with; `stride` is bytes per row. `lease` names the lease the producer granted for
/// this frame, so `release` ends exactly that lease; `None` when the producer granted none.
#[derive(Debug)]
pub struct DmabufFrame {
    pub fd: OwnedFd,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub modifier: u64,
    pub lease: Option<LeaseToken>,
}

/// Why a dmabuf's declared geometry does not fit the buffer behind its fd.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DmabufSizeError {
    /// `width`, `height` or `stride` is zero.
    EmptyGeometry,
    /// A row is narrower than `width` pixels of 4 bytes, which no exported format allows.
    StrideBelowWidth { stride: u32, width: u32 },
    /// The fd holds fewer bytes than `stride * height` needs, so a read would run past it.
    FdTooSmall { required: u64, available: u64 },
}

/// Bytes a frame of `height` rows of `stride` bytes reads from its buffer.
#[must_use]
pub fn required_dmabuf_bytes(stride: u32, height: u32) -> u64 {
    u64::from(stride) * u64::from(height)
}

/// Bytes per pixel of every dmabuf format the producer exports (`flamewm-wm-wayland` filters to
/// the 32-bit ARGB/XRGB 8888 and 2101010 codes, all single-plane).
const DMABUF_BYTES_PER_PIXEL: u64 = 4;

/// Checks that a buffer of `fd_size` bytes (the size `lseek(fd, 0, SEEK_END)` reports, as
/// wlroots reads it) can back a frame of `width` x `height` with `stride` bytes per row.
pub fn validate_dmabuf_size(
    width: u32,
    height: u32,
    stride: u32,
    fd_size: u64,
) -> Result<(), DmabufSizeError> {
    if width == 0 || height == 0 || stride == 0 {
        return Err(DmabufSizeError::EmptyGeometry);
    }
    // A u32 width times 4 always fits u64; the checked form makes the bound explicit.
    let min_stride = u64::from(width)
        .checked_mul(DMABUF_BYTES_PER_PIXEL)
        .unwrap_or(u64::MAX);
    if u64::from(stride) < min_stride {
        return Err(DmabufSizeError::StrideBelowWidth { stride, width });
    }
    let required = required_dmabuf_bytes(stride, height);
    if fd_size < required {
        return Err(DmabufSizeError::FdTooSmall {
            required,
            available: fd_size,
        });
    }
    Ok(())
}

impl DmabufFrame {
    /// Validates this frame's geometry against the size of its backing buffer.
    pub fn validate_size(&self, fd_size: u64) -> Result<(), DmabufSizeError> {
        validate_dmabuf_size(self.width, self.height, self.stride, fd_size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_buffer_exactly_as_large_as_stride_times_height_is_accepted() {
        assert_eq!(validate_dmabuf_size(4, 2, 16, 32), Ok(()));
    }

    #[test]
    fn a_larger_buffer_is_accepted_and_row_padding_counts() {
        // A 4 px wide row padded to 32 bytes needs 64 bytes over two rows.
        assert_eq!(validate_dmabuf_size(4, 2, 32, 64), Ok(()));
        assert_eq!(validate_dmabuf_size(4, 2, 16, 1024), Ok(()));
    }

    #[test]
    fn one_byte_short_is_refused_with_both_sizes() {
        assert_eq!(
            validate_dmabuf_size(4, 2, 16, 31),
            Err(DmabufSizeError::FdTooSmall {
                required: 32,
                available: 31
            })
        );
    }

    #[test]
    fn an_empty_buffer_is_refused_as_empty_geometry() {
        assert_eq!(
            validate_dmabuf_size(0, 2, 16, 32),
            Err(DmabufSizeError::EmptyGeometry)
        );
        assert_eq!(
            validate_dmabuf_size(4, 0, 16, 32),
            Err(DmabufSizeError::EmptyGeometry)
        );
        assert_eq!(
            validate_dmabuf_size(4, 2, 0, 0),
            Err(DmabufSizeError::EmptyGeometry)
        );
    }

    #[test]
    fn a_stride_narrower_than_the_width_is_refused() {
        assert_eq!(
            validate_dmabuf_size(8, 2, 4, 64),
            Err(DmabufSizeError::StrideBelowWidth {
                stride: 4,
                width: 8
            })
        );
    }

    #[test]
    fn a_stride_below_four_bytes_per_pixel_is_refused_and_exact_and_padded_strides_pass() {
        // 4 px at 4 bytes each is 16 bytes: 15 is short, 16 is exact, 32 is padded.
        assert_eq!(
            validate_dmabuf_size(4, 2, 15, 64),
            Err(DmabufSizeError::StrideBelowWidth {
                stride: 15,
                width: 4
            })
        );
        assert_eq!(validate_dmabuf_size(4, 2, 16, 32), Ok(()));
        assert_eq!(validate_dmabuf_size(4, 2, 32, 64), Ok(()));
    }

    #[test]
    fn the_largest_geometry_does_not_overflow() {
        // width * 4 and height * stride need 64 bits; an fd of zero bytes must be refused.
        assert_eq!(
            validate_dmabuf_size(u32::MAX, u32::MAX, u32::MAX, 0),
            Err(DmabufSizeError::StrideBelowWidth {
                stride: u32::MAX,
                width: u32::MAX
            })
        );
        assert_eq!(
            validate_dmabuf_size(1, u32::MAX, u32::MAX, 0),
            Err(DmabufSizeError::FdTooSmall {
                required: u64::from(u32::MAX) * u64::from(u32::MAX),
                available: 0
            })
        );
    }

    #[test]
    fn frame_method_uses_its_own_geometry() {
        let frame = DmabufFrame {
            fd: std::os::fd::OwnedFd::from(std::fs::File::open("/dev/null").unwrap()),
            width: 4,
            height: 2,
            stride: 16,
            modifier: 0,
            lease: None,
        };
        assert_eq!(frame.validate_size(32), Ok(()));
        assert!(frame.validate_size(31).is_err());
    }
}
