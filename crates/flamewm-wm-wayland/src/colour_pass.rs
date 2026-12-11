//! The colour-filter composite pass: the frame is rendered into an offscreen texture, then drawn
//! back through a texture program that applies the filter's 4x4 matrix to every pixel.
//!
//! Precedent: `.vendor/vela-main/compositor/src/color.c` (per-pixel output matrix) and the KDE
//! Plasma `KWin` colour-blindness effect (filter applied after the scene is composed). Choice only:
//! the shader and the pass are re-implemented here, nothing is copied.
//!
//! The pass is skipped entirely for `ColourFilter::None`, so the default path is unchanged.

use std::borrow::BorrowMut;
use std::cell::RefCell;
use std::error::Error;
use std::thread::LocalKey;

use crate::render::CLEAR;
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::damage::OutputDamageTracker;
use smithay::backend::renderer::gles::{
    GlesError, GlesFrame, GlesRenderer, GlesTexProgram, GlesTexture, Uniform, UniformName,
    UniformType, UniformValue,
};
use smithay::backend::renderer::glow::GlowRenderer;
use smithay::backend::renderer::{
    Bind, ErasedContextId, ExportMem, Frame, Offscreen, Renderer, RendererSuper,
};
use smithay::backend::winit::WinitGraphicsBackend;
use smithay::utils::{Buffer, Physical, Point, Rectangle, Size, Transform};

use crate::colour_filter::ColourMatrix;
use crate::render::Elem;
use crate::zoom::Viewport;

/// Fragment shader: un-premultiply, apply the 4x4 matrix to `(r, g, b, 1)`, clamp, re-premultiply.
const SHADER: &str = r"#version 100

//_DEFINES_

#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif

uniform sampler2D tex;
uniform float alpha;
uniform mat4 colour_matrix;
varying vec2 v_coords;

void main() {
    vec4 color = texture2D(tex, v_coords);
    vec3 rgb = color.a > 0.0 ? color.rgb / color.a : vec3(0.0);
    vec3 mapped = clamp((colour_matrix * vec4(rgb, 1.0)).rgb, 0.0, 1.0);
    gl_FragColor = vec4(mapped * color.a, color.a) * alpha;
}
";

/// Name and type of every uniform the program reads, declared to Smithay at compile time.
const UNIFORM: (&str, UniformType) = ("colour_matrix", UniformType::Matrix4x4);

/// Compiles the filter program. The caller caches it: a shader build per frame would stall.
pub fn compile(renderer: &mut GlowRenderer) -> Result<GlesTexProgram, GlesError> {
    let names = [UniformName::new(UNIFORM.0, UNIFORM.1)];
    let renderer: &mut GlesRenderer = renderer.borrow_mut();
    renderer.compile_custom_texture_shader(SHADER, &names)
}

/// The matrix uniform for `matrix`. Rows are the natural order of [`ColourMatrix`], so the value
/// is supplied row-major (`transpose: true`) to the column-major GLSL `mat4`.
fn matrix_uniform(matrix: &ColourMatrix) -> Uniform<'static> {
    let flat: [f32; 16] = [
        matrix[0][0],
        matrix[0][1],
        matrix[0][2],
        matrix[0][3],
        matrix[1][0],
        matrix[1][1],
        matrix[1][2],
        matrix[1][3],
        matrix[2][0],
        matrix[2][1],
        matrix[2][2],
        matrix[2][3],
        matrix[3][0],
        matrix[3][1],
        matrix[3][2],
        matrix[3][3],
    ];
    Uniform::new(
        UNIFORM.0,
        UniformValue::Matrix4x4 {
            matrices: vec![flat],
            transpose: true,
        },
    )
}

/// The composite source rectangle for a magnifier viewport, in buffer pixels. The viewport has a
/// top-left origin, but the offscreen texture is sampled in GL row order (bottom-left origin), so
/// the rectangle's bottom edge is `frame_h - (y + h)`. Runtime proof: pointer at the top showed the
/// bottom band before this flip.
pub fn source_rect(view: Viewport, frame_h: f64) -> Rectangle<f64, Buffer> {
    let y = frame_h - view.y - view.h;
    Rectangle::new(Point::from((view.x, y)), Size::from((view.w, view.h)))
}

/// One cached full-output texture and the key it was created for.
type TextureSlot = RefCell<Option<(TargetKey, GlesTexture)>>;

thread_local! {
    /// The intermediate texture the composite pass draws the frame into, reused across frames.
    static SCRATCH: TextureSlot = const { RefCell::new(None) };
    /// The readback target of `composite_pixels`, reused across dumps.
    static OUTPUT: TextureSlot = const { RefCell::new(None) };
}

/// Identity of a reusable full-output texture. A cached texture is reused only when every field
/// matches. The context is the renderer's `ContextId`: smithay keeps one per EGL display, and a
/// texture belongs to the display that created it, so a rebuilt display gets a fresh key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TargetKey {
    size: (i32, i32),
    format: Fourcc,
    context: ErasedContextId,
}

impl TargetKey {
    /// The key a texture of `size` and `format` made by `renderer` would carry.
    pub(crate) fn new(renderer: &GlowRenderer, size: Size<i32, Physical>, format: Fourcc) -> Self {
        Self {
            size: (size.w, size.h),
            format,
            context: Renderer::context_id(renderer).erased(),
        }
    }
}

/// Whether a cached target may serve `wanted`. Pure, so the keying rule is tested without GL: a
/// missing entry, a size or format change, or another renderer context all force a new texture.
pub(crate) fn may_reuse(cached: Option<&TargetKey>, wanted: &TargetKey) -> bool {
    cached == Some(wanted)
}

/// The value of a thread-local slot read with `try_with`. An inaccessible slot (being torn down)
/// yields `None`, so the caller allocates a fresh target and skips caching instead of panicking.
pub(crate) fn cached_slot_value<T, E>(taken: Result<Option<T>, E>) -> Option<T> {
    taken.ok().flatten()
}

/// Clears all of `size` in `target` to `CLEAR`. The damage tracker paints only the output's mode
/// rectangle, and the texture may be larger or hold pixels from an earlier frame, so the rest of
/// the target must be cleared here or the readback and the composite would show stale pixels.
pub(crate) fn clear_target(
    renderer: &mut GlowRenderer,
    target: &mut <GlowRenderer as RendererSuper>::Framebuffer<'_>,
    size: Size<i32, Physical>,
) -> Result<(), Box<dyn Error>> {
    let full: Rectangle<i32, Physical> = Rectangle::from_size(size);
    let mut frame = renderer.render(target, size, Transform::Normal)?;
    frame.clear(CLEAR.into(), &[full])?;
    let _sync = frame.finish()?;
    Ok(())
}

/// Whether [`clear_target`] must run before a frame is drawn into a texture of `tex_size`. An
/// age-0 `render_output` clears and paints the whole output geometry, so a texture exactly the
/// output's transformed mode size is fully overwritten. Any other size, or an unknown mode, keeps
/// the clear.
pub(crate) fn needs_full_clear(
    tex_size: Size<i32, Physical>,
    output_size: Option<Size<i32, Physical>>,
) -> bool {
    output_size != Some(tex_size)
}

/// Takes a full-output texture from `slot` when its key matches, else allocates one. Taking the
/// texture out leaves the slot empty while it is in use, so no borrow is held across GL calls.
/// Reuse is safe only because every caller clears the whole target with [`clear_target`] after
/// binding it: the tracker repaints just the mode rectangle.
fn take_texture(
    renderer: &mut GlowRenderer,
    slot: &'static LocalKey<TextureSlot>,
    size: Size<i32, Physical>,
) -> Result<(TargetKey, GlesTexture), Box<dyn Error>> {
    let key = TargetKey::new(renderer, size, Fourcc::Abgr8888);
    let cached = cached_slot_value(slot.try_with(|cell| cell.borrow_mut().take()));
    if let Some((cached_key, texture)) = cached {
        if may_reuse(Some(&cached_key), &key) {
            return Ok((key, texture));
        }
    }
    let buffer_size: Size<i32, Buffer> = Size::from((size.w, size.h));
    let texture = renderer.create_buffer(Fourcc::Abgr8888, buffer_size)?;
    Ok((key, texture))
}

/// Stores `texture` back in `slot` for the next frame. A slot that cannot be accessed drops the
/// texture instead, so the next frame allocates.
fn give_back(slot: &'static LocalKey<TextureSlot>, key: TargetKey, texture: GlesTexture) {
    let _ = slot.try_with(|cell| *cell.borrow_mut() = Some((key, texture)));
}

/// Drops the cached composite and readback textures. Called after the renderer is replaced on a
/// device resume, so the next frame allocates from the new context.
pub(crate) fn drop_cached_targets() {
    for slot in [&SCRATCH, &OUTPUT] {
        let _ = slot.try_with(|cell| cell.borrow_mut().take());
    }
}

/// Readback of the composited frame: `elements` go to an offscreen texture, which is drawn through
/// the filter program into a second offscreen texture and read back as RGBA rows, the same byte
/// layout as `with_offscreen_pixels`. Used by PPM dumps so they show what the filter produces.
pub fn composite_pixels(
    renderer: &mut GlowRenderer,
    program: &GlesTexProgram,
    matrix: &ColourMatrix,
    source: Rectangle<f64, Buffer>,
    output: &smithay::output::Output,
    elements: &[Elem],
    size: Size<i32, Physical>,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let buffer_size: Size<i32, Buffer> = Size::from((size.w, size.h));
    let (source_key, mut source_tex) = take_texture(renderer, &SCRATCH, size)?;
    let mut tracker = OutputDamageTracker::from_output(output);
    {
        let mut target = renderer.bind(&mut source_tex)?;
        let mode = output
            .current_mode()
            .map(|m| output.current_transform().transform_size(m.size));
        if needs_full_clear(size, mode) {
            clear_target(renderer, &mut target, size)?;
        }
        tracker.render_output(renderer, &mut target, 0, elements, CLEAR)?;
    }
    let (out_key, mut out_tex) = take_texture(renderer, &OUTPUT, size)?;
    {
        let mut target = renderer.bind(&mut out_tex)?;
        let full: Rectangle<i32, Physical> = Rectangle::from_size(size);
        let mut frame = renderer.render(&mut target, size, Transform::Normal)?;
        frame.clear(CLEAR.into(), &[full])?;
        {
            let gles: &mut GlesFrame<'_, '_> = frame.borrow_mut();
            let uniforms = [matrix_uniform(matrix)];
            gles.render_texture_from_to(
                &source_tex,
                source,
                full,
                &[full],
                &[],
                Transform::Normal,
                1.0,
                Some(program),
                &uniforms,
            )?;
        }
        let _sync = frame.finish()?;
    }
    let pixels = {
        let target = renderer.bind(&mut out_tex)?;
        let mapping = renderer.copy_framebuffer(
            &target,
            Rectangle::from_size(buffer_size),
            Fourcc::Abgr8888,
        )?;
        renderer.map_texture(&mapping)?.to_vec()
    };
    give_back(&SCRATCH, source_key, source_tex);
    give_back(&OUTPUT, out_key, out_tex);
    Ok(pixels)
}

/// Renders `elements` into an offscreen texture the size of the output, then draws that texture
/// into the winit backend's framebuffer through the filter program. The caller submits the frame
/// with full damage: a partial repaint would leave unfiltered pixels on screen.
pub fn draw_composite(
    backend: &mut WinitGraphicsBackend<GlowRenderer>,
    program: &GlesTexProgram,
    matrix: &ColourMatrix,
    source: Rectangle<f64, Buffer>,
    tracker: &mut OutputDamageTracker,
    elements: &[Elem],
    size: Size<i32, Physical>,
) -> Result<(), Box<dyn Error>> {
    let (renderer, mut framebuffer) = backend.bind()?;
    let (key, mut texture) = take_texture(renderer, &SCRATCH, size)?;
    {
        let mut target = renderer.bind(&mut texture)?;
        clear_target(renderer, &mut target, size)?;
        tracker.render_output(renderer, &mut target, 0, elements, CLEAR)?;
    }
    let full: Rectangle<i32, Physical> = Rectangle::from_size(size);
    let mut frame = renderer.render(&mut framebuffer, size, Transform::Normal)?;
    // No framebuffer clear: `texture` was cleared to opaque `CLEAR` above, so the filter quad's
    // source alpha is 1 everywhere and its blend overwrites every framebuffer pixel it covers.
    {
        let gles: &mut GlesFrame<'_, '_> = frame.borrow_mut();
        let uniforms = [matrix_uniform(matrix)];
        gles.render_texture_from_to(
            &texture,
            source,
            full,
            &[full],
            &[],
            Transform::Normal,
            1.0,
            Some(program),
            &uniforms,
        )?;
    }
    // The swap in `submit` orders the GL work, so the sync point needs no separate wait here.
    let _sync = frame.finish()?;
    give_back(&SCRATCH, key, texture);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::colour_filter::ColourFilter;
    use smithay::backend::renderer::ContextId;

    #[test]
    fn source_rect_flips_the_top_left_viewport_into_gl_row_order() {
        let view = Viewport {
            x: 10.0,
            y: 20.0,
            w: 100.0,
            h: 50.0,
        };
        let rect = source_rect(view, 360.0);
        assert_eq!((rect.loc.x, rect.loc.y), (10.0, 290.0));
        assert_eq!((rect.size.w, rect.size.h), (100.0, 50.0));
        // The viewport at the top of the frame samples the top rows: its flipped bottom edge is at
        // the top of the GL rectangle, so a full-height view maps onto itself.
        let full = source_rect(
            Viewport {
                x: 0.0,
                y: 0.0,
                w: 640.0,
                h: 360.0,
            },
            360.0,
        );
        assert_eq!((full.loc.x, full.loc.y), (0.0, 0.0));
    }

    #[test]
    fn uniform_is_row_major_and_named_as_the_shader_declares_it() {
        let uniform = matrix_uniform(&ColourFilter::Invert.matrix().unwrap());
        assert_eq!(uniform.name, "colour_matrix");
        assert!(SHADER.contains("uniform mat4 colour_matrix;"));
        match uniform.value {
            UniformValue::Matrix4x4 {
                matrices,
                transpose,
            } => {
                assert!(transpose, "row-major data needs transpose for GLSL mat4");
                assert_eq!(matrices[0][0], -1.0);
                assert_eq!(matrices[0][3], 1.0, "invert offset sits in the last column");
            }
            other => panic!("expected a 4x4 matrix, got {other:?}"),
        }
    }

    fn key(w: i32, h: i32, format: Fourcc, context: &ErasedContextId) -> TargetKey {
        TargetKey {
            size: (w, h),
            format,
            context: context.clone(),
        }
    }

    #[test]
    fn target_is_reused_only_for_the_same_size_format_and_renderer_context() {
        let context = ContextId::<GlesTexture>::new().erased();
        let other_display = ContextId::<GlesTexture>::new().erased();
        let base = key(1920, 1080, Fourcc::Abgr8888, &context);
        assert!(may_reuse(
            Some(&base),
            &key(1920, 1080, Fourcc::Abgr8888, &context)
        ));
        assert!(!may_reuse(None, &base), "an empty slot allocates");
        assert!(!may_reuse(
            Some(&base),
            &key(1280, 1080, Fourcc::Abgr8888, &context)
        ));
        assert!(!may_reuse(
            Some(&base),
            &key(1920, 1081, Fourcc::Abgr8888, &context)
        ));
        assert!(!may_reuse(
            Some(&base),
            &key(1920, 1080, Fourcc::Xbgr8888, &context)
        ));
        assert!(
            !may_reuse(
                Some(&base),
                &key(1920, 1080, Fourcc::Abgr8888, &other_display)
            ),
            "a rebuilt display must not reuse textures of the old one"
        );
    }

    #[test]
    fn full_clear_is_skipped_only_for_a_texture_exactly_the_output_size() {
        let mode: Size<i32, Physical> = Size::from((1920, 1080));
        assert!(!needs_full_clear(mode, Some(mode)));
        assert!(
            needs_full_clear(Size::from((2048, 1080)), Some(mode)),
            "larger keeps the clear"
        );
        assert!(
            needs_full_clear(Size::from((1280, 720)), Some(mode)),
            "smaller keeps the clear"
        );
        assert!(
            needs_full_clear(mode, None),
            "an unknown mode keeps the clear"
        );
    }

    #[test]
    fn an_inaccessible_slot_yields_no_cached_target() {
        assert_eq!(cached_slot_value::<u8, ()>(Ok(Some(3))), Some(3));
        assert_eq!(
            cached_slot_value::<u8, ()>(Ok(None)),
            None,
            "an empty slot allocates"
        );
        assert_eq!(
            cached_slot_value::<u8, ()>(Err(())),
            None,
            "a torn-down slot allocates"
        );
    }
}
