//! Present Windows overview paint (`hotCorner` Overview). While the overview is shown, the scene walk
//! leaves out the windows, popups and override-redirect surfaces of the primary output
//! (`scene_elements_with`). This module draws their replacements, front to back: the highlight ring of
//! the selected thumbnail, each window's surfaces scaled into its thumbnail, and a dim backdrop behind
//! all of them.
//!
//! Thumbnails reuse the window-transition mapping (`transition_overlay::animated`) at full opacity, so
//! the scale and the origin come from the same code that animates a window.

use smithay::backend::renderer::glow::GlowRenderer;
use smithay::utils::{Physical, Rectangle};

use super::transition_overlay;
use super::{Elem, SolidKey, client_backdrop_rect, managed_client_elements, stable_solid};
use crate::model::{Rect, WindowId};
use crate::state::State;
use crate::state::transition::{Pose, Quad};

/// Opacity of the black backdrop over the desktop behind the thumbnails.
const BACKDROP_ALPHA: f32 = 0.55;
/// Width of the highlight ring around the selected thumbnail, in physical pixels.
const RING_PX: i32 = 3;
/// Colour of the highlight ring.
const RING_COLOR: [f32; 4] = [1.0, 1.0, 1.0, 0.9];

/// Appends the overview's elements in front-to-back order: the selected ring and the thumbnails, then the
/// backdrop. `scale` is the primary output's scale and `visible` is its area in physical pixels. The caller
/// appends this before the walk, so the walk's layers (panels, dock) sit behind the backdrop and are dimmed
/// with the desktop.
pub(super) fn append_overview(
    state: &State,
    renderer: &mut GlowRenderer,
    out: &mut Vec<Elem>,
    scale: f64,
    visible: Rectangle<i32, Physical>,
) {
    let program = transition_overlay::program(renderer);
    let selected = state.overview.selected();
    let entries = state.overview.entries().iter();
    let thumbs = state.overview.thumbs().iter();
    for (index, (id, thumb)) in entries.zip(thumbs).enumerate() {
        let thumb = Rect::new(thumb.x, thumb.y, thumb.width, thumb.height);
        if index == selected {
            out.extend(ring(index, thumb, scale));
        }
        // Without the shader a thumbnail cannot be scaled, so only the backdrop and ring are drawn.
        if let Some(program) = program.as_ref() {
            append_thumb(state, renderer, out, *id, thumb, program, scale);
        }
    }
    out.push(Elem::Solid(stable_solid(
        SolidKey::OverviewBackdrop(visible.size.w, visible.size.h),
        visible,
        [0.0, 0.0, 0.0, BACKDROP_ALPHA],
    )));
}

/// One window's surfaces, drawn at `thumb` instead of at the window's rectangle. Decorations and other
/// element kinds are left out: they would stay at full size.
fn append_thumb(
    state: &State,
    renderer: &mut GlowRenderer,
    out: &mut Vec<Elem>,
    id: WindowId,
    thumb: Rect,
    program: &smithay::backend::renderer::gles::GlesTexProgram,
    scale: f64,
) {
    let (Some(window), Some(surface)) = (state.model.get(id), state.window_wl_surface(id)) else {
        return;
    };
    let shown = window.rect;
    let elements = managed_client_elements(state, id, renderer, &surface, shown, scale);
    out.extend(elements.into_iter().filter_map(|element| match element {
        Elem::Surface(inner) => {
            let pose = Pose {
                rect: Quad::from_rect(thumb),
                alpha: 1.0,
            };
            // Thumbnails keep no corner radius: they are scaled previews, not clipped windows.
            Some(Elem::Animated(transition_overlay::animated(
                program,
                inner,
                shown,
                pose,
                scale,
                [0; 4],
            )))
        }
        _ => None,
    }));
}

/// Four solid edges around the thumbnail `thumb` (grid index `index`), outside its rectangle so the
/// thumbnail itself stays unobscured.
fn ring(index: usize, thumb: Rect, scale: f64) -> [Elem; 4] {
    let inner = client_backdrop_rect(thumb, scale);
    let (x, y) = (inner.loc.x, inner.loc.y);
    let (w, h) = (inner.size.w, inner.size.h);
    let t = RING_PX;
    let edges = [
        (x - t, y - t, w + 2 * t, t),
        (x - t, y + h, w + 2 * t, t),
        (x - t, y, t, h),
        (x + w, y, t, h),
    ];
    std::array::from_fn(|edge| {
        let (ex, ey, ew, eh) = edges[edge];
        Elem::Solid(stable_solid(
            SolidKey::OverviewRing(index, edge as u8),
            Rectangle::new((ex, ey).into(), (ew, eh).into()),
            RING_COLOR,
        ))
    })
}
