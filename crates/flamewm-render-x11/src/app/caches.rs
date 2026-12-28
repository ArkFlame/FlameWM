use flamewm_render_core::{ChangeMark, InteractionState, PaintCommand};

use crate::native::xresource::X11ResourceAllocator;
use crate::xlib::{Display, Pixmap};

use super::scroll;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct ImageCacheKey {
    pub(super) node: u32,
    pub(super) asset: u16,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) revision: u64,
    pub(super) treatment: u8,
    pub(super) fg_r: u8,
    pub(super) fg_g: u8,
    pub(super) fg_b: u8,
    pub(super) fg_a: u8,
}

#[derive(Clone, Copy)]
pub(super) struct CachedImage {
    pub(super) pixmap: Pixmap,
    pub(super) picture: u64,
    pub(super) mask: Pixmap,
    pub(super) mask_bytes: usize,
    pub(super) bytes: usize,
    /// `X11App::image_use_clock` stamp of the last insert or hit; smallest is evicted first.
    pub(super) last_used: u64,
}

/// Inputs that determine retained layout geometry. The canonical document `ChangeMark`
/// classifies since-capture mutations through `RuntimeDocument::change_since`: paint-only
/// edits (colors) stay layout-equal, isolated geometry moves only advance geometry, and
/// layout or font changes force a full compute. The font stamp covers the family setters,
/// which bump neither revision (`set_ui_font_family` bumps nothing); a per-node family
/// (`set_text_family`) changes measured advances, so it is a font-stamp change too.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LayoutKey {
    pub(crate) mark: ChangeMark,
    pub(crate) viewport: (u32, u32),
    pub(crate) scale_bits: u32,
    /// `RuntimeDocument::font_layout_stamp` over the live font inputs at capture time.
    pub(crate) font_stamp: u64,
}

/// Retained paint cache entry: commands rendered once per document mark;
/// frames borrow without cloning.
#[derive(Clone, Debug)]
pub(crate) struct CachedPaint {
    pub(crate) commands: Vec<PaintCommand>,
    /// Contiguous node output ranges; equal generations with equal shapes emit identical commands.
    pub(crate) spans: Vec<scroll::Span>,
    pub(crate) mark: ChangeMark,
    pub(crate) interaction: InteractionState,
    pub(crate) scroll_fingerprint: u64,
}

pub(super) unsafe fn free_cached_image(
    display: *mut Display,
    allocator: &mut X11ResourceAllocator,
    image: CachedImage,
) {
    unsafe {
        let _ = image.picture;
        allocator.free_pixmap(
            display,
            image.pixmap,
            image.bytes.saturating_sub(image.mask_bytes),
        );
        if image.mask != 0 {
            allocator.free_pixmap(display, image.mask, image.mask_bytes);
        }
    }
}
