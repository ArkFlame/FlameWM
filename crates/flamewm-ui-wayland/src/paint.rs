//! Backend-neutral frame painter, shared by the lock screen and the Wayland UI backend.
//!
//! `flamewm-render-x11` turns a document into pixels through `XRender` and `Xft`. This module does
//! the same job with no X server at all: it lowers the document's paint commands to whole pixel
//! ops and rasterizes them into a straight RGBA8 frame, which is exactly what a Wayland
//! shared-memory buffer holds. The Wayland presenter is therefore buffer sizing and surface
//! plumbing; the pixels come from here.

use std::borrow::Cow;
use std::cell::RefCell;

pub use flamewm_render_core::ScrollDelta;
use flamewm_render_core::glyphs;
use flamewm_render_core::lower::{FrameSource, lower_commands, snap_commands_in_place};
use flamewm_render_core::soft::SoftPixels;
use flamewm_render_core::{
    InteractionState, LayoutEngine, PaintCommand, RuntimeDocument, build_paint_commands,
};

/// Frames are painted one at a time, so a single retained buffer is enough to reuse.
const POOL_DEPTH: usize = 1;

/// Recycles full-frame pixel buffers so each repaint does not page in a fresh one.
#[derive(Default)]
struct PixelPool {
    buffers: Vec<Vec<u8>>,
}

impl PixelPool {
    /// A `len`-byte buffer, every byte zero, reusing a retained allocation when one is kept.
    fn take_zeroed(&mut self, len: usize) -> Vec<u8> {
        let mut buffer = self.buffers.pop().unwrap_or_default();
        // `clear` then `resize` zeroes the whole length, so no byte of an earlier frame survives.
        buffer.clear();
        buffer.resize(len, 0);
        buffer
    }

    /// Keeps `buffer` for the next frame; drops it when the pool is full or it owns no memory.
    fn give(&mut self, buffer: Vec<u8>) {
        if buffer.capacity() > 0 && self.buffers.len() < POOL_DEPTH {
            self.buffers.push(buffer);
        }
    }
}

thread_local! {
    static FRAME_PIXELS: RefCell<PixelPool> = RefCell::new(PixelPool::default());
    // Retain corner coverage across edits and clock ticks. The renderer bounds its edge cache.
    static LOCK_PAINTER: RefCell<SoftPixels> = RefCell::new(SoftPixels::antialiased());
}

/// A painted frame, ready to copy into a shared memory buffer.
///
/// Dropping a frame returns its pixels to the pool, so the presenter reuses them for the next paint
/// without any change to the code that consumes the frame.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// Straight (non-premultiplied) RGBA8, row-major.
    pub pixels: Vec<u8>,
}

impl Drop for Frame {
    fn drop(&mut self) {
        let pixels = std::mem::take(&mut self.pixels);
        // A frame dropped during thread teardown has no pool left; its buffer is simply freed.
        let _ = FRAME_PIXELS.try_with(|pool| pool.borrow_mut().give(pixels));
    }
}

/// A source prepared for lowering. Image pixels are borrowed when they need no premultiplying,
/// so the lock background is not copied on every frame.
enum Prepared<'a> {
    Mask {
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        coverage: Vec<u8>,
        color: [u8; 4],
    },
    Image {
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        rgba: Cow<'a, [u8]>,
    },
}

impl Prepared<'_> {
    fn as_source(&self) -> FrameSource<'_> {
        match self {
            Self::Mask {
                x,
                y,
                width,
                height,
                coverage,
                color,
            } => FrameSource::Mask {
                x: *x,
                y: *y,
                width: *width,
                height: *height,
                alpha: coverage,
                color: *color,
            },
            Self::Image {
                x,
                y,
                width,
                height,
                rgba,
            } => FrameSource::Image {
                x: *x,
                y: *y,
                width: *width,
                height: *height,
                rgba: rgba.as_ref(),
            },
        }
    }
}

/// The coverage mask for one text run, at the pen position the painter uses.
fn glyph_source(text: &str, size: f32, x: f32, y: f32, color: [u8; 4]) -> Prepared<'static> {
    let (mask_x, mask_y, width, height, coverage) = match glyphs::text_mask(text, size, x, y) {
        Some(mask) => (mask.x, mask.y, mask.width, mask.height, mask.coverage),
        // No installed font: an empty mask keeps the source order aligned with the commands.
        None => (0, 0, 0, 0, Vec::new()),
    };
    Prepared::Mask {
        x: mask_x,
        y: mask_y,
        width,
        height,
        coverage,
        color,
    }
}

/// The document holds straight RGBA8 but `PixelOp::BlendImage` composites premultiplied pixels;
/// handing it straight edges left a dark fringe on every soft-edged image.
fn premultiplied(straight: &[u8]) -> Vec<u8> {
    let mut out = straight.to_vec();
    for px in out.as_chunks_mut::<4>().0 {
        let alpha = u16::from(px[3]);
        for c in &mut px[..3] {
            *c = ((u16::from(*c) * alpha + 127) / 255) as u8;
        }
    }
    out
}

/// The premultiplied form of `straight`, borrowed when it is already the same bytes.
///
/// Premultiplying an opaque pixel is the identity, and the lock wallpaper is opaque, so the
/// per-frame copy of the whole background is skipped.
fn premultiplied_source(straight: &[u8]) -> Cow<'_, [u8]> {
    if straight.as_chunks::<4>().0.iter().all(|px| px[3] == 255) {
        Cow::Borrowed(straight)
    } else {
        Cow::Owned(premultiplied(straight))
    }
}

/// One source per `Text`, `TextShadow` and `Image` command, in command order.
fn prepare_sources<'a>(
    commands: &[PaintCommand],
    document: &'a RuntimeDocument,
) -> Vec<Prepared<'a>> {
    let mut sources = Vec::new();
    for command in commands {
        match command {
            PaintCommand::Text {
                x,
                y,
                color,
                size,
                text,
                ..
            }
            | PaintCommand::TextShadow {
                x,
                y,
                color,
                size,
                text,
                ..
            } => sources.push(glyph_source(
                text,
                *size,
                *x,
                *y,
                [color.r, color.g, color.b, color.a],
            )),
            PaintCommand::Image { rect, node, .. } => {
                // The document already holds the decoded pixels for this node.
                let (width, height, rgba) = match document.image_for_node(*node) {
                    Some((_asset, image_width, image_height, _revision, pixels)) => {
                        (image_width, image_height, premultiplied_source(pixels))
                    }
                    None => (0, 0, Cow::Owned(Vec::new())),
                };
                sources.push(Prepared::Image {
                    x: rect.x.round() as i32,
                    y: rect.y.round() as i32,
                    width,
                    height,
                    rgba,
                });
            }
            _ => {}
        }
    }
    sources
}

/// Returns every mask coverage to the pool, then applies the lowering/painting result.
/// All exits reach this once, so coverage is reclaimed exactly once on success and failure.
fn finish(
    prepared: Vec<Prepared<'_>>,
    width: u32,
    height: u32,
    result: Result<Vec<u8>, String>,
) -> Result<Frame, String> {
    for source in prepared {
        if let Prepared::Mask { coverage, .. } = source {
            glyphs::reclaim_coverage(coverage);
        }
    }
    Ok(Frame {
        width,
        height,
        pixels: result?,
    })
}

/// Lays out `document` for a `width` x `height` output and paints it into an RGBA8 frame.
///
/// The frame is fully repainted, so it can be handed to a compositor as the whole lock surface.
///
/// # Errors
/// Returns `Err` when a command cannot be expressed as whole pixels even after snapping, or when
/// an op fails. An error means no frame was produced; nothing partial is returned.
pub fn paint_document(
    document: &RuntimeDocument,
    width: u32,
    height: u32,
    scale: f32,
) -> Result<Frame, String> {
    if width == 0 || height == 0 {
        return Err("lock frame has no area".to_string());
    }
    let layout = LayoutEngine::compute(
        document,
        width as f32,
        height as f32,
        InteractionState::default(),
    );
    let mut commands = build_paint_commands(document, &layout, InteractionState::default());
    // The X11 painter resolves fractional geometry directly; a shm frame holds whole pixels.
    snap_commands_in_place(&mut commands, scale);

    let prepared = prepare_sources(&commands, document);
    // Lowering and painting failures share one exit through `finish`, which returns the coverage
    // already taken from the pool exactly once, whether or not a frame was produced.
    let result = {
        let sources: Vec<FrameSource<'_>> = prepared.iter().map(Prepared::as_source).collect();
        match lower_commands(&commands, scale, &sources, (width, height), None) {
            Err(error) => Err(format!("lower lock frame: {}", error.as_str())),
            Ok(ops) => {
                // Zeroed like the fresh allocation it replaces; the buffer itself is reused.
                let len = width as usize * height as usize * 4;
                let mut pixels = FRAME_PIXELS.with(|pool| pool.borrow_mut().take_zeroed(len));
                match LOCK_PAINTER
                    .with(|painter| painter.borrow_mut().paint(&mut pixels, width, height, &ops))
                {
                    Err(error) => {
                        FRAME_PIXELS.with(|pool| pool.borrow_mut().give(pixels));
                        Err(format!("paint lock frame: {error}"))
                    }
                    Ok(()) => Ok(pixels),
                }
            }
        }
    };
    // `sources` and `ops` are gone, so nothing still borrows the coverage.
    finish(prepared, width, height, result)
}

#[cfg(test)]
mod tests {
    #[test]
    fn image_pixels_are_premultiplied_for_the_software_blend() {
        assert_eq!(
            super::premultiplied(&[255, 255, 255, 128, 10, 20, 30, 255]),
            [128, 128, 128, 128, 10, 20, 30, 255]
        );
        assert_eq!(super::premultiplied(&[200, 100, 50, 0]), [0, 0, 0, 0]);
    }

    #[test]
    fn opaque_image_pixels_are_borrowed_not_copied() {
        let opaque = [10, 20, 30, 255, 40, 50, 60, 255];
        let borrowed = super::premultiplied_source(&opaque);
        assert!(matches!(borrowed, std::borrow::Cow::Borrowed(_)));
        assert_eq!(&*borrowed, &opaque);

        let soft = [255, 255, 255, 128];
        let owned = super::premultiplied_source(&soft);
        assert!(matches!(owned, std::borrow::Cow::Owned(_)));
        assert_eq!(&*owned, &[128, 128, 128, 128]);
    }

    #[test]
    fn pooled_buffer_is_reused_with_the_same_allocation() {
        let mut pool = super::PixelPool::default();
        let first = pool.take_zeroed(64);
        let address = first.as_ptr();
        pool.give(first);
        let second = pool.take_zeroed(64);
        assert_eq!(second.as_ptr(), address);
        assert_eq!(second.len(), 64);
    }

    #[test]
    fn pooled_buffer_is_zeroed_on_every_take() {
        let mut pool = super::PixelPool::default();
        let mut dirty = pool.take_zeroed(32);
        dirty.fill(0xAB);
        pool.give(dirty);
        let clean = pool.take_zeroed(32);
        assert!(clean.iter().all(|&byte| byte == 0));
    }

    #[test]
    fn pooled_buffer_follows_an_output_size_change() {
        let mut pool = super::PixelPool::default();
        let big = pool.take_zeroed(4096);
        pool.give(big);
        let small = pool.take_zeroed(16);
        assert_eq!(small.len(), 16);
        assert!(small.iter().all(|&byte| byte == 0));
        pool.give(small);
        let grown = pool.take_zeroed(8192);
        assert_eq!(grown.len(), 8192);
        assert!(grown.iter().all(|&byte| byte == 0));
    }

    #[test]
    fn pool_keeps_only_its_depth_and_no_empty_buffers() {
        let mut pool = super::PixelPool::default();
        pool.give(Vec::new());
        assert_eq!(pool.buffers.len(), 0);
        pool.give(vec![0u8; 8]);
        pool.give(vec![0u8; 8]);
        assert_eq!(pool.buffers.len(), super::POOL_DEPTH);
    }

    use super::*;
    use flamewm_render_core::{CompiledDocument, CompiledNode, NodeKind, RuntimeDocument, Style};
    use std::sync::Arc;

    /// The smallest valid document: one root node with a solid fill.
    fn root_fill(color: [u8; 4]) -> RuntimeDocument {
        let node = CompiledNode {
            kind: NodeKind::Element,
            parent: None,
            first_child: None,
            next_sibling: None,
            id: "root".into(),
            action: "".into(),
            text: "".into(),
            image: None,
            style: Arc::new(Style {
                background: flamewm_render_core::ColorValue::Literal(flamewm_render_core::Color {
                    r: color[0],
                    g: color[1],
                    b: color[2],
                    a: color[3],
                }),
                ..Style::default()
            }),
            hover_style: None,
            active_style: None,
            focus_style: None,
        };
        RuntimeDocument::new(CompiledDocument {
            source_fingerprint: 0,
            root: 0,
            variables: Vec::new(),
            assets: Vec::new(),
            nodes: vec![node],
        })
        .expect("valid document")
    }

    #[test]
    fn an_empty_output_is_refused() {
        let document = root_fill([1, 2, 3, 255]);
        assert!(paint_document(&document, 0, 100, 1.0).is_err());
        assert!(paint_document(&document, 100, 0, 1.0).is_err());
    }

    #[test]
    fn a_frame_has_one_rgba_quad_per_pixel() {
        let document = root_fill([1, 2, 3, 255]);
        let frame = paint_document(&document, 64, 48, 1.0).expect("paint");
        assert_eq!(frame.width, 64);
        assert_eq!(frame.height, 48);
        assert_eq!(frame.pixels.len(), 64 * 48 * 4);
    }

    #[test]
    fn a_root_fill_reaches_the_frame() {
        let document = root_fill([12, 200, 40, 255]);
        let frame = paint_document(&document, 8, 8, 1.0).expect("paint");
        assert_eq!(&frame.pixels[0..4], &[12, 200, 40, 255]);
    }

    #[test]
    fn a_failed_lowering_returns_mask_coverage_to_the_pool() {
        let warm = glyphs::text_mask("A", 24.0, 0.0, 24.0).expect("font required for this test");
        glyphs::reclaim_coverage(warm.coverage);
        let before = glyphs::pooled_coverage_buffers();

        // `finish` is the single exit paint_document uses for lowering and painting results.
        let mask = glyphs::text_mask("A", 24.0, 0.0, 24.0).expect("mask");
        let prepared = vec![Prepared::Mask {
            x: mask.x,
            y: mask.y,
            width: mask.width,
            height: mask.height,
            coverage: mask.coverage,
            color: [0, 0, 0, 255],
        }];
        let result = finish(
            prepared,
            8,
            8,
            Err("lower lock frame: SourceMismatch".into()),
        );
        assert!(result.is_err());
        assert_eq!(
            glyphs::pooled_coverage_buffers(),
            before,
            "a failed lowering must return its mask coverage exactly once"
        );
    }
}
