//! Frame producer seam shared by the compositor (exporter) and the portal consumer (screenshot).
//!
//! `flamewm-wm-wayland` implements [`DmabufFrameSource`] and `flamewm-screenshot` consumes it
//! through `feed_dmabuf`. Both sides depend on this crate, so neither needs the other.

use std::os::fd::OwnedFd;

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
/// allocated with; `stride` is bytes per row.
#[derive(Debug)]
pub struct DmabufFrame {
    pub fd: OwnedFd,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub modifier: u64,
}
