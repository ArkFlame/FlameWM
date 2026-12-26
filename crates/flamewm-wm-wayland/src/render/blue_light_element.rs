//! Per-output software colour gains when a CRTC gamma table is unavailable.
//!
//! This element multiplies the already composed destination. It deliberately advertises no
//! opaque region, so the damage tracker still paints the scene underneath it.

use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement};
use smithay::backend::renderer::gles::GlesError;
use smithay::backend::renderer::glow::{GlowFrame, GlowRenderer};
use smithay::backend::renderer::utils::{CommitCounter, DamageSet, OpaqueRegions};
use smithay::utils::{Buffer, Physical, Rectangle, Scale, Transform};

pub struct BlueLightElement(pub SolidColorRenderElement);

impl Element for BlueLightElement {
    fn id(&self) -> &Id {
        self.0.id()
    }
    fn current_commit(&self) -> CommitCounter {
        self.0.current_commit()
    }
    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.0.geometry(scale)
    }
    fn src(&self) -> Rectangle<f64, Buffer> {
        self.0.src()
    }
    fn transform(&self) -> Transform {
        self.0.transform()
    }
    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        self.0.damage_since(scale, commit)
    }
    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        OpaqueRegions::default()
    }
    fn alpha(&self) -> f32 {
        self.0.alpha()
    }
    fn kind(&self) -> Kind {
        self.0.kind()
    }
}

impl RenderElement<GlowRenderer> for BlueLightElement {
    #[allow(unsafe_code)] // The only GL state changed is the blend function, restored after drawing.
    fn draw(
        &self,
        frame: &mut GlowFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque: &[Rectangle<i32, Physical>],
    ) -> Result<(), GlesError> {
        use smithay::reexports::glow::{self, HasContext};
        frame.with_context(|gl| unsafe {
            // RGB = source * destination; preserve destination alpha.
            gl.blend_func_separate(glow::DST_COLOR, glow::ZERO, glow::ZERO, glow::ONE);
        })?;
        let result = <SolidColorRenderElement as RenderElement<GlowRenderer>>::draw(
            &self.0, frame, src, dst, damage, opaque,
        );
        frame.with_context(|gl| unsafe {
            gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
        })?;
        result
    }
}
