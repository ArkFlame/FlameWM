//! Animated window elements for open, minimize/restore and maximize/unmaximize.
//!
//! `state::transition` decides where each window is and how opaque. This module turns that pose
//! into draw elements: a window's client surfaces are moved and scaled with smithay's wrappers and
//! drawn through the clip program (`crate::clip`), whose `fade` uniform carries the transition. The
//! root surface keeps its rounded silhouette through the move, scaled with the pose.
//!
//! The window frame (outline, solid backdrop, titlebar) moves with the client run: `render` draws it
//! at the same pose (`posed_rect`) while the pose is opaque. A fading pose has no alpha for the frame,
//! so the frame stays out until that transition ends. The shadow is still held back during a transition.

use std::borrow::BorrowMut;
use std::cell::RefCell;

use smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement;
use smithay::backend::renderer::element::utils::{
    Relocate, RelocateRenderElement, RescaleRenderElement,
};
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::gles::{GlesError, GlesFrame, GlesTexProgram};
use smithay::backend::renderer::glow::{GlowFrame, GlowRenderer};
use smithay::backend::renderer::utils::{CommitCounter, DamageSet, OpaqueRegions};
use smithay::backend::renderer::{ErasedContextId, Renderer};
use smithay::utils::{Buffer, Physical, Point, Rectangle, Scale, Transform};

use super::{Elem, client_silhouette_radii, managed_client_elements};
use crate::clip::{self, Geometry, RoundedSurfaceElement};
use crate::model::{Rect, WindowId};
use crate::state::State;
use crate::state::transition::{self, Pose};

thread_local! {
    /// The program of the GL context that compiled it. A program name is valid only in its own
    /// context, and resume builds a new renderer and context, so the key is the context id, as in
    /// `colour_pass`. `None` records a failed compile for that context, so a broken shader costs one
    /// attempt instead of one per frame; animated windows then draw at their final pose.
    static PROGRAM: RefCell<Option<(ErasedContextId, Option<GlesTexProgram>)>> =
        const { RefCell::new(None) };
}

/// The clip program, which also carries the transition `fade`; compiled once per GL context.
pub(super) fn program(renderer: &mut GlowRenderer) -> Option<GlesTexProgram> {
    let context = Renderer::context_id(&*renderer).erased();
    PROGRAM.with_borrow_mut(|cache| {
        if !matches!(cache, Some((key, _)) if *key == context) {
            *cache = Some((context, clip::compile(renderer).ok()));
        }
        cache.as_ref().and_then(|(_, program)| program.clone())
    })
}

/// The clip inputs a draw does not change: the texture mapping, and the corner radii and band of the pose.
#[derive(Clone, Copy)]
struct Silhouette {
    buf_size: (f32, f32),
    y_inverted: bool,
    radii: [u8; 4],
    band: Option<[i32; 4]>,
}

/// Wraps an element and draws it through the clip program at `fade`, so the fade and the rounded
/// silhouette apply in one pass (only one texture-program override can be set at a time).
pub struct FadedElement<E> {
    inner: E,
    program: GlesTexProgram,
    fade: f32,
    /// `None` for an element without a texture: it never runs the program, so it draws as it is.
    silhouette: Option<Silhouette>,
}

impl<E: Element> Element for FadedElement<E> {
    fn id(&self) -> &Id {
        self.inner.id()
    }

    fn current_commit(&self) -> CommitCounter {
        self.inner.current_commit()
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.inner.geometry(scale)
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        self.inner.src()
    }

    fn transform(&self) -> Transform {
        self.inner.transform()
    }

    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        self.inner.damage_since(scale, commit)
    }

    /// A fading window has no opaque area: every pixel blends with what is beneath it.
    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        OpaqueRegions::default()
    }

    fn alpha(&self) -> f32 {
        self.inner.alpha() * self.fade
    }

    fn kind(&self) -> Kind {
        self.inner.kind()
    }
}

impl<E: RenderElement<GlowRenderer>> RenderElement<GlowRenderer> for FadedElement<E> {
    /// Never a direct-scanout candidate. The planner would take the buffer at the moved, scaled
    /// geometry and only the plane's alpha, so the pose would be wrong or the scaler would be asked
    /// for a transform it may not have. The composite path keeps the pose exact.
    fn underlying_storage(&self, _renderer: &mut GlowRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }

    fn draw(
        &self,
        frame: &mut GlowFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        // No texture, or an empty source with no pixels to map: the inner element draws as it is.
        let Some(silhouette) = self.silhouette else {
            return self.inner.draw(frame, src, dst, damage, opaque_regions);
        };
        if src.size.w <= 0.0 || src.size.h <= 0.0 {
            return self.inner.draw(frame, src, dst, damage, opaque_regions);
        }
        let geometry = Geometry::new(silhouette.buf_size, src, dst, silhouette.y_inverted);
        {
            let gles: &mut GlesFrame<'_, '_> = frame.borrow_mut();
            gles.override_default_tex_program(
                self.program.clone(),
                geometry.uniforms_faded(silhouette.radii, silhouette.band, self.fade),
            );
        }
        let drawn = self.inner.draw(frame, src, dst, damage, opaque_regions);
        // The override is frame state: leaving it set would fade every later element too.
        let gles: &mut GlesFrame<'_, '_> = frame.borrow_mut();
        gles.clear_tex_program_override();
        drawn
    }
}

/// A client surface moved, scaled and faded to an animated pose.
pub type AnimatedSurface = FadedElement<
    RelocateRenderElement<RescaleRenderElement<WaylandSurfaceRenderElement<GlowRenderer>>>,
>;

/// Maps one surface element from its final rectangle `shown` to `pose`.
///
/// The rescale is about the output-physical origin of `shown`, so a point at offset `d` from the
/// window's corner lands at `d * s` from the animated corner. The relocate then moves that corner
/// to the animated origin. Both are computed from physical origins so the mapping is exact at any
/// output scale.
pub(super) fn animated(
    program: &GlesTexProgram,
    element: WaylandSurfaceRenderElement<GlowRenderer>,
    shown: Rect,
    pose: Pose,
    scale: f64,
    radii: [u8; 4],
) -> AnimatedSurface {
    let physical = |value: f64| (value * scale).round() as i32;
    let origin = Point::<i32, Physical>::from((
        physical(f64::from(shown.x)),
        physical(f64::from(shown.y)),
    ));
    let target = Point::<i32, Physical>::from((
        physical(pose.rect.x),
        physical(pose.rect.y),
    ));
    let sx = if shown.w > 0 {
        pose.rect.w / f64::from(shown.w)
    } else {
        1.0
    };
    let sy = if shown.h > 0 {
        pose.rect.h / f64::from(shown.h)
    } else {
        1.0
    };
    // Taken before `element` moves into the wrappers. A shrinking window keeps its corners in proportion.
    let silhouette = silhouette_for(&element, radii, sx.min(sy));
    let rescaled = RescaleRenderElement::from_element(element, origin, Scale { x: sx, y: sy });
    let moved = RelocateRenderElement::from_element(
        rescaled,
        Point::<i32, Physical>::from((target.x - origin.x, target.y - origin.y)),
        Relocate::Relative,
    );
    FadedElement {
        inner: moved,
        program: program.clone(),
        fade: pose.alpha.clamp(0.0, 1.0) as f32,
        silhouette,
    }
}

/// The clip inputs for one animated surface. A clippable root keeps its corner radii, scaled by
/// `factor` (the pose's smaller axis ratio) and rounded to physical pixels. A buffer that is rotated or
/// flipped cannot be mapped back onto the element, so it keeps no radius and an unbounded band. A
/// surface without a texture is drawn as a solid colour and gets no silhouette.
fn silhouette_for(
    element: &WaylandSurfaceRenderElement<GlowRenderer>,
    radii: [u8; 4],
    factor: f64,
) -> Option<Silhouette> {
    let (buf_size, y_inverted) = clip::texture_mapping(element)?;
    if !RoundedSurfaceElement::clippable(element) {
        return Some(Silhouette {
            buf_size,
            y_inverted,
            radii: [0; 4],
            band: Some(clip::UNBOUNDED_BAND),
        });
    }
    Some(Silhouette {
        buf_size,
        y_inverted,
        radii: pose_radii(radii, factor),
        band: None,
    })
}

/// Each corner radius scaled by the pose's `factor` and rounded to whole physical pixels.
fn pose_radii(radii: [u8; 4], factor: f64) -> [u8; 4] {
    radii.map(|radius| {
        (f64::from(radius) * factor)
            .round()
            .clamp(0.0, f64::from(u8::MAX)) as u8
    })
}

/// Replaces a window's client elements with their animated versions while a transition runs.
/// Returns `elements` unchanged when the window is not animating or the shader is unavailable.
/// `radii` is the root surface's silhouette at the final pose, in physical pixels; `root` identifies it.
pub(crate) fn animate_run(
    renderer: &mut GlowRenderer,
    id: WindowId,
    shown: Rect,
    scale: f64,
    root: &Id,
    radii: [u8; 4],
    elements: Vec<Elem>,
) -> Vec<Elem> {
    let Some(pose) = transition::pose_of(id) else {
        return elements;
    };
    let Some(program) = program(renderer) else {
        return elements;
    };
    elements
        .into_iter()
        .filter_map(|element| match element {
            Elem::Surface(inner) => {
                // Only the toplevel's own surface carries the window silhouette; subsurfaces get none.
                let radii = if inner.id() == root { radii } else { [0; 4] };
                Some(Elem::Animated(animated(
                    &program, inner, shown, pose, scale, radii,
                )))
            }
            // Letterbox bars would stay at the final rectangle while the client moves, so they wait
            // for the end. Client surfaces (XWayland included) are the only kind wrapped above.
            Elem::Solid(_) => None,
            other => Some(other),
        })
        .collect()
}

/// Draws windows that are minimizing. The model hides them, so they are not in the walk; this
/// puts their surfaces back at the animated pose until the transition ends.
pub(crate) fn append_minimizing(
    state: &State,
    renderer: &mut GlowRenderer,
    out: &mut Vec<Elem>,
    scale: f64,
) {
    for (id, _) in transition::minimizing() {
        let (Some(window), Some(surface)) = (state.model.get(id), state.window_wl_surface(id))
        else {
            continue;
        };
        let shown = window.rect;
        let elements = managed_client_elements(state, id, renderer, &surface, shown, scale);
        let root = Id::from_wayland_resource(&surface);
        let radii = client_silhouette_radii(window, scale);
        out.extend(animate_run(
            renderer, id, shown, scale, &root, radii, elements,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::pose_radii;

    /// At 125% output scale a 12 logical radius is 15 physical px. A window animating to 0.8 keeps its
    /// proportions (15 * 0.8 = 12), and a radius rounds to a whole pixel (7.5 rounds to 8).
    #[test]
    fn pose_radii_follow_the_pose_scale_and_round_to_whole_pixels() {
        assert_eq!(pose_radii([15, 0, 15, 0], 1.0), [15, 0, 15, 0]);
        assert_eq!(pose_radii([15; 4], 0.8), [12; 4]);
        assert_eq!(pose_radii([15; 4], 0.5), [8; 4]);
        assert_eq!(pose_radii([200; 4], 2.0), [255; 4], "clamped to u8");
    }
}
