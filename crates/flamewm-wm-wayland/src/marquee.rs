//! Desktop selection rubber band drawn by the compositor. The desktop sends its rect in window
//! coordinates; this layer places it over the desktop window's origin and draws it in the snap
//! preview style: a 2px accent ring on an 8px radius, with an accent fill at the host's alpha
//! inset under the ring. The fill is four corner tiles plus three solid bands, so no full-frame
//! buffer is built. Buffers rebuild only when the size or fill alpha changes; a pure move keeps
//! them and only the element positions change.

use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::memory::{
    MemoryRenderBuffer, MemoryRenderBufferRenderElement,
};
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::{Id, Kind};
use smithay::backend::renderer::glow::GlowRenderer;
use smithay::backend::renderer::utils::CommitCounter;
use smithay::utils::{Physical, Point, Rectangle, Size, Transform};

use crate::model::Rect;
use crate::render::{Elem, premultiplied_argb_bytes};
use crate::snap_preview::{PREVIEW_RADIUS, PREVIEW_THICKNESS};
use crate::xwayland::Kind as WindowKind;
use flamewm_render_core::outline;

/// Accent of the rubber band: the same colour the snap preview uses.
const ACCENT: u32 = flamewm_api::settings::DEFAULT_ACCENT_RGB;
/// Upper bound on a side, matching the snap preview's guard.
const MAX_SIDE: i32 = 32_767;

/// Parses `FLAMEWM_MARQUEE_OVERLAY`. Only an explicit `0` or `false` turns the overlay off.
pub(crate) fn enabled_from_env(value: Option<&str>) -> bool {
    !matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("0" | "false")
    )
}

/// Process-wide kill switch, read from the environment once at first use.
pub(crate) fn enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED
        .get_or_init(|| enabled_from_env(std::env::var("FLAMEWM_MARQUEE_OVERLAY").ok().as_deref()))
}

/// Logical root origin of the desktop window; the origin when no desktop is mapped.
pub(crate) fn desktop_origin(state: &crate::state::State) -> (i32, i32) {
    state
        .unmanaged
        .iter()
        .find(|entry| entry.kind == WindowKind::Desktop)
        .map_or((0, 0), |entry| {
            let loc = entry.surface.geometry().loc;
            (loc.x, loc.y)
        })
}

/// Root-space top-left of a marquee given in desktop window coordinates.
pub(crate) fn root_origin(desktop: (i32, i32), rect: Rect) -> (i32, i32) {
    (
        desktop.0.saturating_add(rect.x),
        desktop.1.saturating_add(rect.y),
    )
}

/// Straight-alpha RGBA buffer piece positioned from its owner's origin.
struct Piece {
    offset: (i32, i32),
    size: (i32, i32),
    buffer: MemoryRenderBuffer,
}

/// A solid fill band. Its id and commit counter live as long as the band, so an unchanged band
/// reports no damage between frames.
struct Band {
    offset: (i32, i32),
    size: (i32, i32),
    id: Id,
    commit: CommitCounter,
    /// Premultiplied RGBA, as `SolidColorRenderElement` expects.
    color: [f32; 4],
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Shown {
    rect: Rect,
    fill_alpha: u8,
}

#[derive(Default)]
pub struct MarqueeLayer {
    shown: Option<Shown>,
    /// What the buffers were rasterised for; a pure move keeps them.
    key: Option<(i32, i32, u8)>,
    ring: Vec<Piece>,
    fill_tiles: Vec<Piece>,
    fill_bands: Vec<Band>,
}

impl MarqueeLayer {
    /// Shows the band at `rect` with the given fill alpha. Returns whether the visible band
    /// changed; a no-op repeat returns false.
    pub fn show(&mut self, rect: Rect, fill_alpha: u8) -> bool {
        let next = Shown { rect, fill_alpha };
        if self.shown == Some(next) {
            return false;
        }
        let key = (rect.w, rect.h, fill_alpha);
        if self.key != Some(key) {
            self.rebuild(rect.w, rect.h, fill_alpha);
            self.key = Some(key);
        }
        self.shown = Some(next);
        true
    }

    /// Hides the band and drops its buffers. Returns whether it was visible.
    pub fn hide(&mut self) -> bool {
        if self.shown.take().is_none() {
            return false;
        }
        self.key = None;
        self.ring.clear();
        self.fill_tiles.clear();
        self.fill_bands.clear();
        true
    }

    /// Whether a band is shown. A visible band wakes the paint and blocks the fast path.
    pub fn is_visible(&self) -> bool {
        self.shown.is_some()
    }

    fn rebuild(&mut self, w: i32, h: i32, fill_alpha: u8) {
        self.ring.clear();
        self.fill_tiles.clear();
        self.fill_bands.clear();
        if w <= 0 || h <= 0 || w > MAX_SIDE || h > MAX_SIDE {
            return;
        }
        let (uw, uh) = (w as u32, h as u32);
        self.ring = outline::outline_strips(
            uw,
            uh,
            PREVIEW_RADIUS,
            PREVIEW_THICKNESS,
            ACCENT,
            flamewm_ui_core::style::PREVIEW_OUTLINE_ALPHA,
        )
        .into_iter()
        .map(|(x, y, pw, ph, rgba)| piece((x as i32, y as i32), (pw as i32, ph as i32), &rgba))
        .collect();

        // The fill is the interior inside the ring: the same rounded rect inset by the border.
        let border = PREVIEW_THICKNESS as i32;
        let (iw, ih) = (w - 2 * border, h - 2 * border);
        if fill_alpha == 0 || iw <= 0 || ih <= 0 {
            return;
        }
        let (iwu, ihu) = (iw as u32, ih as u32);
        let inner_radius = PREVIEW_RADIUS.saturating_sub(PREVIEW_THICKNESS);
        let corner = inner_radius.min(iwu.min(ihu) / 2) as i32;
        let tile = |x0: i32, y0: i32| {
            let rgba = outline::fill_rgba_region(
                iwu,
                ihu,
                inner_radius,
                ACCENT,
                fill_alpha,
                (x0 as u32, y0 as u32, corner as u32, corner as u32),
            );
            piece((x0 + border, y0 + border), (corner, corner), &rgba)
        };
        if corner > 0 {
            self.fill_tiles = vec![
                tile(0, 0),
                tile(iw - corner, 0),
                tile(0, ih - corner),
                tile(iw - corner, ih - corner),
            ];
        }
        let color = premultiplied(ACCENT, fill_alpha);
        let mut band = |offset: (i32, i32), size: (i32, i32)| {
            if size.0 > 0 && size.1 > 0 {
                self.fill_bands.push(Band {
                    offset: (offset.0 + border, offset.1 + border),
                    size,
                    id: Id::new(),
                    commit: CommitCounter::default(),
                    color,
                });
            }
        };
        band((0, corner), (iw, ih - 2 * corner));
        band((corner, 0), (iw - 2 * corner, corner));
        band((corner, ih - corner), (iw - 2 * corner, corner));
    }

    /// The band as overlay elements, placed over `desktop` (the desktop window origin). Empty
    /// while hidden.
    pub fn elements(
        &self,
        renderer: &mut GlowRenderer,
        scale: f64,
        desktop: (i32, i32),
    ) -> Vec<Elem> {
        let Some(shown) = self.shown else {
            return Vec::new();
        };
        let origin = root_origin(desktop, shown.rect);
        let fill_origin = (
            origin.0 + PREVIEW_THICKNESS as i32,
            origin.1 + PREVIEW_THICKNESS as i32,
        );
        let mut out = Vec::new();
        for piece in &self.ring {
            out.extend(memory_elem(renderer, piece, origin, scale));
        }
        for piece in &self.fill_tiles {
            out.extend(memory_elem(renderer, piece, fill_origin, scale));
        }
        for band in &self.fill_bands {
            out.push(solid_elem(band, fill_origin, scale));
        }
        out
    }
}

fn piece(offset: (i32, i32), size: (i32, i32), rgba: &[u8]) -> Piece {
    Piece {
        offset,
        size,
        buffer: MemoryRenderBuffer::from_slice(
            &premultiplied_argb_bytes(rgba),
            Fourcc::Argb8888,
            size,
            1,
            Transform::Normal,
            None,
        ),
    }
}

fn premultiplied(rgb: u32, alpha: u8) -> [f32; 4] {
    let a = f32::from(alpha) / 255.0;
    let channel = |shift: u32| ((rgb >> shift) & 0xff) as f32 / 255.0 * a;
    [channel(16), channel(8), channel(0), a]
}

fn memory_elem(
    renderer: &mut GlowRenderer,
    piece: &Piece,
    origin: (i32, i32),
    scale: f64,
) -> Option<Elem> {
    let at = (origin.0 + piece.offset.0, origin.1 + piece.offset.1);
    MemoryRenderBufferRenderElement::from_buffer(
        renderer,
        Point::from((f64::from(at.0) * scale, f64::from(at.1) * scale)),
        &piece.buffer,
        None,
        None,
        Some(Size::from(piece.size)),
        Kind::Unspecified,
    )
    .ok()
    .map(Elem::Memory)
}

fn solid_elem(band: &Band, origin: (i32, i32), scale: f64) -> Elem {
    let edge = |v: i32| (f64::from(v) * scale).round() as i32;
    let (x0, y0) = (origin.0 + band.offset.0, origin.1 + band.offset.1);
    let (x1, y1) = (x0 + band.size.0, y0 + band.size.1);
    let geometry: Rectangle<i32, Physical> = Rectangle::new(
        Point::from((edge(x0), edge(y0))),
        Size::from((edge(x1) - edge(x0), edge(y1) - edge(y0))),
    );
    Elem::Solid(SolidColorRenderElement::new(
        band.id.clone(),
        geometry,
        band.commit,
        band.color,
        Kind::Unspecified,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECT: Rect = Rect {
        x: 10,
        y: 20,
        w: 200,
        h: 100,
    };

    #[test]
    fn the_rect_lands_over_the_desktop_origin() {
        assert_eq!(root_origin((100, 50), RECT), (110, 70));
        assert_eq!(root_origin((0, 0), RECT), (10, 20));
    }

    #[test]
    fn a_move_keeps_buffers_and_a_resize_rebuilds() {
        let mut layer = MarqueeLayer::default();
        assert!(layer.show(RECT, 20));
        assert!(!layer.ring.is_empty(), "the ring is rasterised");
        assert!(!layer.fill_tiles.is_empty(), "the corner fill is built");
        assert!(!layer.show(RECT, 20), "same rect is a no-op");
        assert!(layer.show(Rect { x: 15, ..RECT }, 20), "a move is a change");
        assert_eq!(layer.key, Some((200, 100, 20)), "a move keeps the buffers");
        assert!(layer.show(Rect { w: 300, ..RECT }, 20));
        assert_eq!(layer.key, Some((300, 100, 20)), "a resize rebuilds");
    }

    #[test]
    fn hide_drops_the_buffers_once() {
        let mut layer = MarqueeLayer::default();
        assert!(!layer.hide(), "hiding a hidden band changes nothing");
        layer.show(RECT, 20);
        assert!(layer.hide());
        assert!(!layer.is_visible());
        assert!(layer.ring.is_empty() && layer.fill_bands.is_empty());
        assert!(!layer.hide());
    }

    #[test]
    fn zero_fill_draws_the_ring_only() {
        let mut layer = MarqueeLayer::default();
        layer.show(RECT, 0);
        assert!(!layer.ring.is_empty());
        assert!(layer.fill_tiles.is_empty() && layer.fill_bands.is_empty());
    }

    #[test]
    fn the_kill_switch_reads_only_an_explicit_off() {
        assert!(enabled_from_env(None));
        assert!(enabled_from_env(Some("1")));
        assert!(!enabled_from_env(Some("0")));
        assert!(!enabled_from_env(Some(" FALSE ")));
    }
}
